//! Shared pure validation & formatting rules for Extensions (MCP / Proxy), Kotlin-compatible
//! `system:` font URIs, and Main Window drag-and-drop classification.
//!
//! Centralizes stateless rules that were previously duplicated across macOS, Windows, and Linux.

use std::borrow::Cow;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use crate::share::encode_rfc3986_query_value;
use crate::updates::normalize_proxy_type;

// ---------------------------------------------------------------------------
// Built-in MCP Server Configuration
// ---------------------------------------------------------------------------

pub const MCP_DEFAULT_PORT: u16 = 13130;
pub const MCP_MIN_PORT: u16 = 1024;
pub const MCP_MAX_PORT: u16 = 65535;
pub const MCP_HTTP_PATH: &str = "/mcp";

/// Resolves a persisted MCP port (`raw_port < 1024` falls back to [`MCP_DEFAULT_PORT`]).
pub const fn mcp_resolve_port(raw_port: u16) -> u16 {
    if raw_port >= MCP_MIN_PORT {
        raw_port
    } else {
        MCP_DEFAULT_PORT
    }
}

/// Formats the local HTTP endpoint URL for the built-in MCP Server.
pub fn mcp_endpoint_url(port: u16) -> String {
    format!(
        "http://127.0.0.1:{}{}",
        mcp_resolve_port(port),
        MCP_HTTP_PATH
    )
}

/// Formats the `claude mcp add` CLI snippet for connecting Claude Code to CrossPaste MCP.
pub fn mcp_claude_command(port: u16) -> String {
    format!(
        "claude mcp add --transport http crosspaste {}",
        mcp_endpoint_url(port)
    )
}

/// Parses a user-entered MCP port string, accepting only `1024..=65535`.
pub fn mcp_parse_valid_port(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: u16 = trimmed.parse().ok()?;
    (parsed >= MCP_MIN_PORT).then_some(parsed)
}

// ---------------------------------------------------------------------------
// Manual Proxy Validation & Strict URL Builder
// ---------------------------------------------------------------------------

pub const PROXY_PROTOCOL_HTTP: &str = "HTTP";
pub const PROXY_PROTOCOL_SOCKS: &str = "SOCKS";

/// Normalized, validated manual proxy host and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedManualProxy {
    /// Trimmed host with any outer IPv6 brackets `[...]` stripped.
    pub host: String,
    /// Trimmed port string (`"1"`..`"65535"`).
    pub port: String,
    /// Parsed port number (`1..=65535`).
    pub port_num: u16,
}

/// Validates a manual proxy `(host, port)` pair across IPv4, strict DNS hostnames, bare IPv6,
/// and bracketed IPv6.
///
/// Rejects malformed hosts containing schemes, paths, embedded ports, credentials, whitespace,
/// query/fragment delimiters, IPv6 `%` zone/scope IDs (rejected by `reqwest::Proxy`, which would
/// otherwise fall back to a direct connection), or invalid ports.
pub fn validate_manual_proxy(raw_host: &str, raw_port: &str) -> Option<ValidatedManualProxy> {
    let trimmed_port = raw_port.trim();
    if trimmed_port.is_empty() || !trimmed_port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port_num: u16 = trimmed_port.parse().ok()?;
    if port_num == 0 {
        return None;
    }

    let candidate = raw_host.trim();
    if candidate.is_empty() {
        return None;
    }

    if candidate.chars().any(|ch| {
        ch.is_whitespace() || ch.is_control() || matches!(ch, '/' | '\\' | '?' | '#' | '@' | '%')
    }) {
        return None;
    }

    if candidate.starts_with('[') || candidate.ends_with(']') {
        if !candidate.starts_with('[') || !candidate.ends_with(']') || candidate.len() <= 2 {
            return None;
        }
        let inner = &candidate[1..candidate.len() - 1];
        if Ipv6Addr::from_str(inner).is_err() {
            return None;
        }
        return Some(ValidatedManualProxy {
            host: inner.to_owned(),
            port: trimmed_port.to_owned(),
            port_num,
        });
    }

    if Ipv6Addr::from_str(candidate).is_ok() {
        return Some(ValidatedManualProxy {
            host: candidate.to_owned(),
            port: trimmed_port.to_owned(),
            port_num,
        });
    }

    if candidate.contains(':') {
        return None;
    }

    if Ipv4Addr::from_str(candidate).is_ok() || is_valid_dns_hostname(candidate) {
        return Some(ValidatedManualProxy {
            host: candidate.to_owned(),
            port: trimmed_port.to_owned(),
            port_num,
        });
    }

    None
}

/// Validates and builds a strict manual proxy URL (`http://.../` or `socks5://.../`).
pub fn build_manual_proxy_url(proxy_type: &str, raw_host: &str, raw_port: &str) -> Option<String> {
    let validated = validate_manual_proxy(raw_host, raw_port)?;
    let scheme = if normalize_proxy_type(proxy_type) == PROXY_PROTOCOL_SOCKS {
        "socks5"
    } else {
        "http"
    };
    if validated.host.contains(':') {
        Some(format!(
            "{scheme}://[{}]:{}/",
            validated.host, validated.port_num
        ))
    } else {
        Some(format!(
            "{scheme}://{}:{}/",
            validated.host, validated.port_num
        ))
    }
}

fn is_valid_dns_hostname(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    let ascii: Cow<'_, str> = if host.is_ascii() {
        Cow::Borrowed(host)
    } else {
        let Ok(converted) = idna::domain_to_ascii(host) else {
            return false;
        };
        Cow::Owned(converted)
    };

    // Allow a single trailing root dot (FQDN, e.g. `proxy.example.com.`), while still rejecting
    // bare `.`, leading dots, internal empty labels (`..`), and double trailing dots (`..`).
    let normalized = ascii.strip_suffix('.').unwrap_or(ascii.as_ref());
    if normalized.is_empty() || normalized.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = normalized.split('.').collect();
    if labels.iter().any(|l| l.is_empty() || l.len() > 63) {
        return false;
    }
    for label in &labels {
        let bytes = label.as_bytes();
        if bytes.first() == Some(&b'-') || bytes.last() == Some(&b'-') {
            return false;
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
        {
            return false;
        }
    }
    // Reject malformed all-numeric dotted strings that failed IPv4 parsing (e.g. `999.999.999.999`).
    !labels.iter().all(|l| l.bytes().all(|b| b.is_ascii_digit()))
}

/// Returns `true` when `host` is a syntactically valid bare domain name (including IDNA / Unicode
/// combining-mark domains such as `हिन्दी.भारत`, `தமிழ்.இந்தியா`, and NFD `cafe\u{0301}.fr`) or
/// strict IPv4 address, rejecting relative paths (`reports`, `.`, `..`, `.hidden`), version-like
/// tokens (`v1.0`), and invalid host characters.
pub fn is_valid_bare_domain_host(host: &str) -> bool {
    if host.is_empty()
        || host.contains(':')
        || host.contains('@')
        || host.contains('\\')
        || host.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let ascii: Cow<'_, str> = if host.is_ascii() {
        Cow::Borrowed(host)
    } else {
        let Ok(converted) = idna::domain_to_ascii(host) else {
            return false;
        };
        Cow::Owned(converted)
    };
    if ascii.is_empty() || ascii.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = ascii.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    if labels.iter().any(|l| l.is_empty() || l.len() > 63) {
        return false;
    }
    if labels.len() == 4 && labels.iter().all(|l| l.bytes().all(|b| b.is_ascii_digit())) {
        return Ipv4Addr::from_str(ascii.as_ref()).is_ok();
    }
    for label in &labels {
        let bytes = label.as_bytes();
        if bytes.first() == Some(&b'-')
            || bytes.last() == Some(&b'-')
            || !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.len() >= 2 && tld.bytes().any(|b| b.is_ascii_alphabetic())
}

/// Validates and normalizes an external URL before opening it in the system browser/handler,
/// enforcing an explicit scheme whitelist (`http://`, `https://`, `mailto:`, `ftp://`).
///
/// Bare host/path strings without a scheme (e.g. `"crosspaste.com/docs"`,
/// `"example.com/docs?next=https://other.example"`, or IDN hosts like `"हिन्दी.भारत"`) are
/// normalized to `https://...` only when the authority before the first `/`, `?`, or `#` passes
/// IDNA-aware [`is_valid_bare_domain_host`]. Relative paths (`reports/summary.pdf`,
/// `../notes.txt`), disallowed schemes (`file://`, `smb://`, `javascript:`), control characters,
/// embedded whitespace, and malformed authorities are rejected (`None`).
pub fn normalize_external_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }

    let authority_segment = trimmed.split(['/', '?', '#']).next().unwrap_or("");
    if authority_segment.contains(':') {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("mailto:") {
            return (!rest.is_empty()).then(|| trimmed.to_owned());
        }
        for prefix in ["http://", "https://", "ftp://"] {
            if lower.starts_with(prefix) {
                let after_scheme = &trimmed[prefix.len()..];
                let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
                if !has_valid_url_authority(authority) {
                    return None;
                }
                return Some(trimmed.to_owned());
            }
        }
        return None;
    }

    if is_valid_bare_domain_host(authority_segment) {
        return Some(format!("https://{trimmed}"));
    }
    None
}

fn has_valid_url_authority(authority: &str) -> bool {
    if authority.is_empty() {
        return false;
    }
    let host_port = match authority.rsplit_once('@') {
        Some((userinfo, rest)) if !userinfo.is_empty() && !rest.is_empty() => rest,
        Some(_) => return false,
        None => authority,
    };
    if let Some(rest) = host_port.strip_prefix('[') {
        let Some((ipv6, suffix)) = rest.split_once(']') else {
            return false;
        };
        if ipv6.is_empty() {
            return false;
        }
        return suffix.is_empty()
            || suffix
                .strip_prefix(':')
                .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    }
    if let Some((host, port)) = host_port.rsplit_once(':') {
        return !host.is_empty() && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    }
    !host_port.is_empty()
}

// ---------------------------------------------------------------------------
// Kotlin-Compatible `system:` Font URI Helpers
// ---------------------------------------------------------------------------

pub const SYSTEM_FONT_URI_PREFIX: &str = "system:";

/// Encodes a system font family name into Kotlin's persisted `system:<encoded>` URI format.
/// Empty or `"System"` / `"Default"` values normalize to an empty string (system default).
pub fn encode_system_font_uri(family_name: &str) -> String {
    let trimmed = family_name.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("system")
        || trimmed.eq_ignore_ascii_case("default")
    {
        return String::new();
    }
    format!(
        "{SYSTEM_FONT_URI_PREFIX}{}",
        encode_rfc3986_query_value(trimmed)
    )
}

/// Resolves a persisted `font` configuration value (either a Kotlin-compatible `system:<encoded>`
/// URI or a plain font family name) into a clean font family name, or `None` for default/system
/// or unsupported legacy URI schemes (`file:`, `resource:`, etc.).
pub fn resolve_font_family_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let candidate = if let Some((scheme, encoded)) = trimmed.split_once(':') {
        if !scheme.eq_ignore_ascii_case("system") {
            return None;
        }
        percent_decode_utf8(encoded).trim().to_owned()
    } else {
        trimmed.to_owned()
    };

    if candidate.is_empty()
        || candidate.eq_ignore_ascii_case("system")
        || candidate.eq_ignore_ascii_case("default")
        || candidate.chars().any(char::is_control)
    {
        return None;
    }

    Some(candidate)
}

/// Returns the user-facing font label for a persisted font URI, falling back to `default_label`.
pub fn font_display_name(raw: &str, default_label: &str) -> String {
    resolve_font_family_name(raw).unwrap_or_else(|| default_label.to_owned())
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Main Window Drag-and-Drop Classification
// ---------------------------------------------------------------------------

/// Decision for a payload dropped onto the Main Window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MainWindowDropDecision {
    None,
    SelectImportArchive { path: String },
    RejectImportDrop,
    ConsumePaste,
}

/// Returns `true` when `path` ends with a non-empty stem and `.data` extension (case-insensitive),
/// handling both POSIX `/` and Windows `\` separators uniformly.
pub fn is_supported_import_archive_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let Some((stem, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty() && ext.eq_ignore_ascii_case("data")
}

/// Decides how the Main Window should handle a dropped payload:
/// - On the Import route, a single regular `.data` file selects that archive for import; any other
///   non-empty drop is rejected (`RejectImportDrop`) so backup archives are never accidentally
///   recorded and synced to paired devices.
/// - Off the Import route, when `allow_import_outside_import_page` is `true` and a single regular
///   `.data` file is dropped (with no non-file payload), routes to `SelectImportArchive`; otherwise
///   ingests any non-empty payload as `ConsumePaste`.
pub fn decide_main_window_drop(
    has_non_file_content: bool,
    file_paths: &[String],
    single_file_is_regular: bool,
    on_import_page: bool,
    allow_import_outside_import_page: bool,
) -> MainWindowDropDecision {
    let has_any = has_non_file_content || !file_paths.is_empty();
    let single_archive = if file_paths.len() == 1
        && single_file_is_regular
        && is_supported_import_archive_path(&file_paths[0])
    {
        Some(file_paths[0].clone())
    } else {
        None
    };

    if on_import_page {
        if let Some(path) = single_archive {
            return MainWindowDropDecision::SelectImportArchive { path };
        }
        return if has_any {
            MainWindowDropDecision::RejectImportDrop
        } else {
            MainWindowDropDecision::None
        };
    }

    if allow_import_outside_import_page
        && !has_non_file_content
        && let Some(path) = single_archive
    {
        return MainWindowDropDecision::SelectImportArchive { path };
    }

    if has_any {
        MainWindowDropDecision::ConsumePaste
    } else {
        MainWindowDropDecision::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_config_helpers_enforce_port_bounds() {
        assert_eq!(mcp_resolve_port(0), 13130);
        assert_eq!(mcp_resolve_port(80), 13130);
        assert_eq!(mcp_resolve_port(1024), 1024);
        assert_eq!(mcp_resolve_port(14140), 14140);
        assert_eq!(mcp_endpoint_url(0), "http://127.0.0.1:13130/mcp");
        assert_eq!(
            mcp_claude_command(14140),
            "claude mcp add --transport http crosspaste http://127.0.0.1:14140/mcp"
        );
        assert_eq!(mcp_parse_valid_port(" 13130 "), Some(13130));
        assert_eq!(mcp_parse_valid_port("1023"), None);
        assert_eq!(mcp_parse_valid_port("70000"), None);
        assert_eq!(mcp_parse_valid_port("+13130"), None);
        assert_eq!(mcp_parse_valid_port(""), None);
    }

    #[test]
    fn manual_proxy_validator_accepts_ipv4_dns_ipv6_and_rejects_malformed_hosts() {
        let ipv4 = validate_manual_proxy(" 127.0.0.1 ", " 7890 ").unwrap();
        assert_eq!(ipv4.host, "127.0.0.1");
        assert_eq!(ipv4.port, "7890");
        assert_eq!(ipv4.port_num, 7890);
        assert_eq!(
            build_manual_proxy_url("HTTP", "127.0.0.1", "7890").as_deref(),
            Some("http://127.0.0.1:7890/")
        );

        assert_eq!(
            build_manual_proxy_url("SOCKS", "::1", "1080").as_deref(),
            Some("socks5://[::1]:1080/")
        );
        assert_eq!(
            build_manual_proxy_url("SOCKS", "[::1]", "1080").as_deref(),
            Some("socks5://[::1]:1080/")
        );

        assert_eq!(validate_manual_proxy("fe80::1%12", "7890"), None);
        assert_eq!(validate_manual_proxy("[fe80::1%12]", "7890"), None);
        assert_eq!(build_manual_proxy_url("http", "[fe80::1%12]", "7890"), None);

        assert_eq!(
            build_manual_proxy_url("HTTP", "proxy.internal.example", "7890").as_deref(),
            Some("http://proxy.internal.example:7890/")
        );
        assert_eq!(
            build_manual_proxy_url("HTTP", "proxy.example.com.", "7890").as_deref(),
            Some("http://proxy.example.com.:7890/")
        );
        assert_eq!(
            build_manual_proxy_url("HTTP", "bücher.example", "7890").as_deref(),
            Some("http://bücher.example:7890/")
        );
        assert_eq!(
            build_manual_proxy_url("SOCKS", "bücher.example.", "1080").as_deref(),
            Some("socks5://bücher.example.:1080/")
        );
        assert_eq!(
            build_manual_proxy_url("HTTP", "代理.example", "7890").as_deref(),
            Some("http://代理.example:7890/")
        );

        for bad in [
            "",
            ".",
            "..",
            ".example.com",
            "proxy.example.com..",
            "127.0.0.1.",
            "127.0.0.1/admin",
            "http://127.0.0.1",
            "127.0.0.1:8080",
            "[::1]:1080",
            "user@127.0.0.1",
            "127.0.0.1?a=1",
            "127.0.0.1#frag",
            "127.0.0.1 extra",
            "[::1",
            "fe80::1%eth0",
            "fe80::1%",
            "fe80::1%12%3",
            "127.0.0.1%12",
            "999.999.999.999",
            "999.999.999.999.",
            "-bad.example.com",
            "bad..example.com",
            "bücher..example",
        ] {
            assert!(
                validate_manual_proxy(bad, "7890").is_none(),
                "expected malformed host '{bad}' to be rejected"
            );
        }

        for bad_port in ["", "0", "65536", "99999", "-1", "+80", "abc"] {
            assert!(
                validate_manual_proxy("127.0.0.1", bad_port).is_none(),
                "expected invalid port '{bad_port}' to be rejected"
            );
        }
    }

    #[test]
    fn font_uri_helpers_round_trip_and_filter_legacy_schemes() {
        assert_eq!(encode_system_font_uri(""), "");
        assert_eq!(encode_system_font_uri("   "), "");
        assert_eq!(encode_system_font_uri("System"), "");
        assert_eq!(encode_system_font_uri("default"), "");
        assert_eq!(
            encode_system_font_uri("Helvetica Neue"),
            "system:Helvetica%20Neue"
        );
        assert_eq!(
            encode_system_font_uri("Noto Sans CJK SC"),
            "system:Noto%20Sans%20CJK%20SC"
        );

        assert_eq!(resolve_font_family_name(""), None);
        assert_eq!(resolve_font_family_name("  System "), None);
        assert_eq!(resolve_font_family_name("default"), None);
        assert_eq!(resolve_font_family_name("Bad\nFont"), None);
        assert_eq!(resolve_font_family_name("file:///tmp/custom.ttf"), None);
        assert_eq!(resolve_font_family_name("resource:fonts/inter.ttf"), None);
        assert_eq!(
            resolve_font_family_name("system:DejaVu%20Sans%20Mono").as_deref(),
            Some("DejaVu Sans Mono")
        );
        assert_eq!(
            resolve_font_family_name("system:%E6%80%9D%E6%BA%90%E9%BB%91%E4%BD%93").as_deref(),
            Some("思源黑体")
        );
        assert_eq!(
            resolve_font_family_name("system:思源黑体").as_deref(),
            Some("思源黑体")
        );
        assert_eq!(resolve_font_family_name("Menlo").as_deref(), Some("Menlo"));
        assert_eq!(font_display_name("", "Default"), "Default");
        assert_eq!(
            font_display_name("system:DejaVu%20Sans", "System"),
            "DejaVu Sans"
        );
    }

    #[test]
    fn main_window_drop_classification_handles_import_and_paste_routes() {
        assert!(is_supported_import_archive_path(r"C:\exports\backup.data"));
        assert!(is_supported_import_archive_path(r"C:\exports\BACKUP.DATA"));
        assert!(is_supported_import_archive_path("/tmp/backup.data"));
        assert!(!is_supported_import_archive_path("/tmp/backup.zip"));
        assert!(!is_supported_import_archive_path("/tmp/.data"));
        assert!(!is_supported_import_archive_path(""));

        let single_data = vec!["/tmp/backup.data".to_owned()];
        let two_files = vec!["/tmp/a.txt".to_owned(), "/tmp/b.png".to_owned()];

        assert_eq!(
            decide_main_window_drop(false, &[], false, false, false),
            MainWindowDropDecision::None
        );
        assert_eq!(
            decide_main_window_drop(false, &single_data, true, true, false),
            MainWindowDropDecision::SelectImportArchive {
                path: "/tmp/backup.data".to_owned()
            }
        );
        assert_eq!(
            decide_main_window_drop(false, &single_data, false, true, false),
            MainWindowDropDecision::RejectImportDrop
        );
        assert_eq!(
            decide_main_window_drop(false, &two_files, true, true, false),
            MainWindowDropDecision::RejectImportDrop
        );
        assert_eq!(
            decide_main_window_drop(false, &single_data, true, false, false),
            MainWindowDropDecision::ConsumePaste
        );
        assert_eq!(
            decide_main_window_drop(false, &single_data, true, false, true),
            MainWindowDropDecision::SelectImportArchive {
                path: "/tmp/backup.data".to_owned()
            }
        );
    }

    #[test]
    fn bare_domain_host_accepts_idn_combining_marks_and_rejects_relative_paths() {
        for valid in [
            "crosspaste.com",
            "sub.example.co.uk",
            "192.168.1.10",
            "हिन्दी.भारत",
            "தமிழ்.இந்தியா",
            "cafe\u{0301}.fr",
            "café.fr",
            "例子.中国",
        ] {
            assert!(
                is_valid_bare_domain_host(valid),
                "expected bare domain to be accepted: {valid:?}"
            );
        }

        for rejected in [
            "",
            "reports",
            ".",
            "..",
            ".hidden",
            "foo.",
            "foo..bar",
            "v1.0",
            "999.999.999.999",
            "-bad.com",
            "bad-.com",
            "a@b.com",
            "a:80.com",
            "a\\b.com",
        ] {
            assert!(
                !is_valid_bare_domain_host(rejected),
                "expected invalid bare domain to be rejected: {rejected:?}"
            );
        }
    }

    #[test]
    fn normalize_external_url_enforces_scheme_whitelist_and_bare_domains() {
        assert_eq!(
            normalize_external_url("https://crosspaste.com/docs").as_deref(),
            Some("https://crosspaste.com/docs")
        );
        assert_eq!(
            normalize_external_url("HTTP://example.com").as_deref(),
            Some("HTTP://example.com")
        );
        assert_eq!(
            normalize_external_url("mailto:support@crosspaste.com").as_deref(),
            Some("mailto:support@crosspaste.com")
        );
        assert_eq!(
            normalize_external_url("ftp://files.example.com/pub").as_deref(),
            Some("ftp://files.example.com/pub")
        );
        assert_eq!(
            normalize_external_url("http://[::1]:8080/health").as_deref(),
            Some("http://[::1]:8080/health")
        );
        assert_eq!(
            normalize_external_url("crosspaste.com/docs").as_deref(),
            Some("https://crosspaste.com/docs")
        );
        assert_eq!(
            normalize_external_url("example.com/docs?next=https://other.example").as_deref(),
            Some("https://example.com/docs?next=https://other.example")
        );
        assert_eq!(
            normalize_external_url("192.168.1.10/status").as_deref(),
            Some("https://192.168.1.10/status")
        );
        assert_eq!(
            normalize_external_url("हिन्दी.भारत/मार्ग").as_deref(),
            Some("https://हिन्दी.भारत/मार्ग")
        );
        assert_eq!(
            normalize_external_url("தமிழ்.இந்தியா").as_deref(),
            Some("https://தமிழ்.இந்தியா")
        );
        assert_eq!(
            normalize_external_url("cafe\u{0301}.fr/menu").as_deref(),
            Some("https://cafe\u{0301}.fr/menu")
        );

        for rejected in [
            "",
            "   ",
            "file:///Applications/Calculator.app",
            "file:///C:/Windows/notepad.exe",
            "smb://host/share",
            "javascript:alert(1)",
            "/usr/bin/sh",
            "reports/summary.pdf",
            "../notes.txt",
            "./notes.txt",
            ".hidden/file.txt",
            "foo..bar/baz",
            "v1.0/notes",
            "https://",
            "https:///path",
            "https://:80/path",
            "https://@example.com",
            "http:example.com",
            "mailto:",
            "https://example.com/\nfoo",
            "https://example.com/a\x00b",
            "https://example.com/a b",
            "http://[::1",
        ] {
            assert_eq!(
                normalize_external_url(rejected),
                None,
                "expected disallowed URL to be rejected: {rejected:?}"
            );
        }
    }
}
