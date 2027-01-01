//! Release update metadata parsing and comparison.
//!
//! Mirrors Kotlin `UpdateMetadataFetcher.kt` and `DesktopAppUrls.kt`:
//! - Primary endpoint: `https://oss.crosspaste.com/site/metadata.properties`
//! - Fallback endpoint: `https://crosspaste.com/api/desktop.json`
//! - Pure Rust parsing & semver evaluation so native shells can perform HTTPS requests using
//!   OS TLS + proxy stacks without pulling OpenSSL/rustls into the core binary.

use serde::Deserialize;

use crate::changelog::is_newer_version;
pub use crosspaste_core::net::url_validity::is_valid_http_url;

pub const UPDATE_METADATA_PROPERTIES_URL: &str =
    "https://oss.crosspaste.com/site/metadata.properties";
pub const UPDATE_VERSION_API_URL: &str = "https://crosspaste.com/api/desktop.json";
pub const RELEASES_PAGE_URL: &str = "https://github.com/CrossPaste/crosspaste-desktop/releases";
pub const MACOS_SPARKLE_APPCAST_URL: &str = "https://oss.crosspaste.com/site/appcast-macos.xml";
pub const WINDOWS_SPARKLE_APPCAST_URL: &str = "https://oss.crosspaste.com/site/appcast-windows.xml";
pub const MICROSOFT_STORE_URI: &str = "ms-windows-store://pdp?productId=9P6X7D7DMCCR";

/// Latest-release coordinates matching Kotlin `ReleaseMetadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseMetadata {
    pub version: String,
    pub revision: String,
    pub tag: String,
}

/// Canonical URLs used by native shells to check for updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateEndpoints {
    pub metadata_properties_url: String,
    pub version_api_url: String,
    pub releases_url: String,
    pub macos_appcast_url: String,
    pub windows_appcast_url: String,
    pub microsoft_store_uri: String,
}

impl Default for UpdateEndpoints {
    fn default() -> Self {
        Self {
            metadata_properties_url: UPDATE_METADATA_PROPERTIES_URL.to_owned(),
            version_api_url: UPDATE_VERSION_API_URL.to_owned(),
            releases_url: RELEASES_PAGE_URL.to_owned(),
            macos_appcast_url: MACOS_SPARKLE_APPCAST_URL.to_owned(),
            windows_appcast_url: WINDOWS_SPARKLE_APPCAST_URL.to_owned(),
            microsoft_store_uri: MICROSOFT_STORE_URI.to_owned(),
        }
    }
}

/// Evaluated result comparing remote release metadata against the running app version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCheckEvaluation {
    pub has_update: bool,
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub release_url: String,
}

#[derive(Debug, Deserialize)]
struct DesktopVersionApi {
    version: String,
    revision: String,
    #[serde(default)]
    tag: Option<String>,
}

/// Parses GitHub/Conveyor `metadata.properties` (`app.version` + `app.revision`).
pub fn parse_metadata_properties(body: &str) -> Option<ReleaseMetadata> {
    let mut version: Option<String> = None;
    let mut revision: Option<String> = None;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let Some((key, value)) = split_property_line(line) else {
            continue;
        };
        match key {
            "app.version" => version = Some(value.to_owned()),
            "app.revision" => revision = Some(value.to_owned()),
            _ => {}
        }
    }

    let version = version.filter(|s| !s.is_empty())?;
    let revision = revision.filter(|s| !s.is_empty())?;
    let tag = format!("{version}.{revision}");
    Some(ReleaseMetadata {
        version,
        revision,
        tag,
    })
}

fn split_property_line(line: &str) -> Option<(&str, &str)> {
    let sep_idx = line.find(['=', ':'])?;
    let key = line[..sep_idx].trim();
    let value = line[sep_idx + 1..].trim();
    if key.is_empty() {
        return None;
    }
    Some((key, value))
}

/// Parses `https://crosspaste.com/api/desktop.json` payload matching Kotlin `DesktopVersionApi`.
pub fn parse_desktop_version_json(body: &str) -> Option<ReleaseMetadata> {
    let api: DesktopVersionApi = serde_json::from_str(body).ok()?;
    let version = api.version.trim();
    let revision = api.revision.trim();
    if version.is_empty() || revision.is_empty() {
        return None;
    }
    let tag = api
        .tag
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| format!("{version}.{revision}"));
    Some(ReleaseMetadata {
        version: version.to_owned(),
        revision: revision.to_owned(),
        tag,
    })
}

/// Validates that a release tag is safe to interpolate as a single GitHub `/releases/tag/<tag>`
/// path segment (rejecting path traversal, separators, query/fragment delimiters, percent escapes,
/// whitespace, and control characters).
pub fn is_safe_release_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag != "."
        && tag != ".."
        && !tag.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#' | '%')
        })
}

/// Evaluates parsed release metadata against `current_version`.
pub fn evaluate_release_metadata(
    current_version: &str,
    metadata: &ReleaseMetadata,
) -> UpdateCheckEvaluation {
    let has_update = is_newer_version(&metadata.version, current_version);
    let release_url = if is_safe_release_tag(&metadata.tag) {
        format!("{RELEASES_PAGE_URL}/tag/{}", metadata.tag)
    } else {
        RELEASES_PAGE_URL.to_owned()
    };
    UpdateCheckEvaluation {
        has_update,
        current_version: current_version.to_owned(),
        latest_version: metadata.version.clone(),
        latest_tag: metadata.tag.clone(),
        release_url,
    }
}

/// Normalizes a manual proxy type string (`"HTTP"` or `"SOCKS"`).
pub fn normalize_proxy_type(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case("SOCKS") {
        "SOCKS"
    } else {
        "HTTP"
    }
}

/// Validates a manual proxy port string (must be empty or `1..=65535`).
pub fn is_valid_proxy_port(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.parse::<u16>().is_ok_and(|port| port > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_metadata_properties_matching_kotlin() {
        let props = "\
# Conveyor release metadata
app.version = 3.1.0
app.revision = 42
";
        let meta = parse_metadata_properties(props).unwrap();
        assert_eq!(meta.version, "3.1.0");
        assert_eq!(meta.revision, "42");
        assert_eq!(meta.tag, "3.1.0.42");

        let eval = evaluate_release_metadata("3.0.0", &meta);
        assert!(eval.has_update);
        assert_eq!(
            eval.release_url,
            "https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.1.0.42"
        );
    }

    #[test]
    fn parses_desktop_version_json_with_and_without_tag() {
        let without_tag = r#"{"version":"3.0.1","revision":"7"}"#;
        let meta = parse_desktop_version_json(without_tag).unwrap();
        assert_eq!(meta.tag, "3.0.1.7");

        let with_tag = r#"{"version":"2.3.1","revision":"1","tag":"v2.3.1.1"}"#;
        let meta2 = parse_desktop_version_json(with_tag).unwrap();
        assert_eq!(meta2.tag, "v2.3.1.1");
        assert!(!evaluate_release_metadata("3.0.0", &meta2).has_update);
    }

    #[test]
    fn proxy_validation_handles_http_socks_and_ports() {
        assert_eq!(normalize_proxy_type("socks"), "SOCKS");
        assert_eq!(normalize_proxy_type("HTTP"), "HTTP");
        assert_eq!(normalize_proxy_type("unknown"), "HTTP");
        assert!(is_valid_proxy_port("7890"));
        assert!(!is_valid_proxy_port("0"));
        assert!(!is_valid_proxy_port("70000"));
        assert!(!is_valid_proxy_port(""));
    }

    #[test]
    fn default_endpoints_include_sparkle_appcasts_and_store_uri() {
        let endpoints = UpdateEndpoints::default();
        assert_eq!(endpoints.macos_appcast_url, MACOS_SPARKLE_APPCAST_URL);
        assert_eq!(endpoints.windows_appcast_url, WINDOWS_SPARKLE_APPCAST_URL);
        assert_eq!(endpoints.microsoft_store_uri, MICROSOFT_STORE_URI);
    }

    #[test]
    fn unsafe_release_tags_fall_back_to_releases_root_url() {
        for unsafe_tag in [
            "../../../../attacker/repo/releases",
            "3.1.0/../../evil",
            "3.1.0\\evil",
            "3.1.0?next=https://evil.example",
            "3.1.0#frag",
            "3.1.0%2f..%2fevil",
            "v3.1.0 1",
            "v3.1.0\r\n",
            ".",
            "..",
        ] {
            let meta = ReleaseMetadata {
                version: "3.1.0".to_owned(),
                revision: "1".to_owned(),
                tag: unsafe_tag.to_owned(),
            };
            let eval = evaluate_release_metadata("3.0.1", &meta);
            assert!(eval.has_update);
            assert_eq!(
                eval.release_url, RELEASES_PAGE_URL,
                "unsafe tag {unsafe_tag:?} must fall back to RELEASES_PAGE_URL"
            );
        }

        let safe_meta = ReleaseMetadata {
            version: "3.1.0".to_owned(),
            revision: "1".to_owned(),
            tag: "v3.1.0-rc.1+build_2".to_owned(),
        };
        assert_eq!(
            evaluate_release_metadata("3.0.1", &safe_meta).release_url,
            "https://github.com/CrossPaste/crosspaste-desktop/releases/tag/v3.1.0-rc.1+build_2"
        );
    }
}
