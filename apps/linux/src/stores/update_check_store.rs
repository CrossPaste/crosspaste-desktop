//! Release update metadata fetching, proxy formatting, and periodic check policy for Linux.
//!
//! Mirrors Kotlin `DesktopAppUpdateService.kt` and `UpdateMetadataFetcher.kt`:
//! - Checks on startup (once settings/proxy are loaded) and every 2 hours in the background.
//! - Primary endpoint: `UPDATE_METADATA_PROPERTIES_URL` (`metadata.properties`), falling back to
//!   `UPDATE_VERSION_API_URL` (`desktop.json`) when unreachable.
//! - Honors `CROSSPASTE_UPDATE_BASE_URL` (strict single-source override with no fallback, matching
//!   Kotlin's test/staging override).
//! - Applies the configured manual HTTP/SOCKS5 proxy when valid.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;

use crosspaste_ui_core::{
    UPDATE_METADATA_PROPERTIES_URL, UPDATE_VERSION_API_URL, UpdateCheckEvaluation,
    evaluate_release_metadata, is_valid_http_url, normalize_proxy_type, parse_desktop_version_json,
    parse_metadata_properties, validate_manual_proxy,
};

/// Maximum response body size accepted from remote update metadata endpoints (matches macOS/Windows).
pub const MAX_UPDATE_RESPONSE_BYTES: usize = 256 * 1024;

/// Interval between automatic background update checks (matches Kotlin `TimeUnit.HOURS.toMillis(2)`).
pub const PERIODIC_UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(2 * 60 * 60);

/// Initial delay after host startup before the first background update check runs, giving
/// persisted settings (including manual proxy configuration) time to arrive.
pub const STARTUP_UPDATE_CHECK_DELAY: Duration = Duration::from_secs(5);

/// Optional environment variable pointing to a staging or local update metadata base URL
/// (e.g. `http://127.0.0.1:8080/site`). When set to an `http://` or `https://` URL, CrossPaste
/// fetches `<base>/metadata.properties` exclusively without falling back to `crosspaste.com`.
pub const UPDATE_BASE_URL_ENV: &str = "CROSSPASTE_UPDATE_BASE_URL";

/// Distinguishes user-initiated update checks from silent periodic background checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCheckMode {
    Manual,
    Background,
}

impl UpdateCheckMode {
    /// Promotes an in-flight check mode when a new trigger arrives while a check is already running.
    pub const fn merge(self, incoming: Self) -> Self {
        match (self, incoming) {
            (Self::Manual, _) | (_, Self::Manual) => Self::Manual,
            (Self::Background, Self::Background) => Self::Background,
        }
    }
}

/// Result of completing an in-flight release update check inside [`UpdateCheckStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCheckCompletion {
    pub mode: UpdateCheckMode,
    pub result: Result<Option<UpdateCheckEvaluation>, String>,
}

/// GTK-free presentation store for release update checks and cached update evaluation state.
///
/// Canonical L2 store matching macOS `UpdateCheckStore.swift` and Windows `UpdateCheckStore.cs`.
#[derive(Debug, Default)]
pub struct UpdateCheckStore {
    in_flight: Option<UpdateCheckMode>,
    latest_update: Option<UpdateCheckEvaluation>,
}

impl UpdateCheckStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Begins an update check in `mode`.
    ///
    /// Returns `true` if the caller should spawn a background fetch, or `false` if a check is
    /// already in flight (in which case the in-flight mode is promoted via [`UpdateCheckMode::merge`]
    /// so a manual check requested during a background check still surfaces UI feedback).
    pub fn begin_check(&mut self, mode: UpdateCheckMode) -> bool {
        if let Some(active) = self.in_flight {
            self.in_flight = Some(active.merge(mode));
            return false;
        }
        self.in_flight = Some(mode);
        true
    }

    /// Completes the active update check, updating `latest_update` on `Ok(...)` and returning the
    /// resolved mode + result for UI feedback.
    pub fn complete_check(
        &mut self,
        result: Result<Option<UpdateCheckEvaluation>, String>,
    ) -> UpdateCheckCompletion {
        let mode = self.in_flight.take().unwrap_or(UpdateCheckMode::Manual);
        if let Ok(ref eval) = result {
            self.latest_update = eval.clone();
        }
        UpdateCheckCompletion { mode, result }
    }

    pub fn in_flight_mode(&self) -> Option<UpdateCheckMode> {
        self.in_flight
    }

    pub fn latest_update(&self) -> Option<&UpdateCheckEvaluation> {
        self.latest_update.as_ref()
    }

    pub fn set_latest_update(&mut self, eval: Option<UpdateCheckEvaluation>) {
        self.latest_update = eval;
    }
}

/// Resolved endpoints for a single update check pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedUpdateEndpoints {
    pub metadata_properties_url: String,
    pub version_api_url: Option<String>,
}

/// Resolves update endpoints from an optional base URL override (typically `CROSSPASTE_UPDATE_BASE_URL`).
pub fn resolve_update_endpoints(override_base_url: Option<&str>) -> ResolvedUpdateEndpoints {
    if let Some(raw) = override_base_url.map(str::trim).filter(|s| !s.is_empty())
        && is_supported_http_url(raw)
    {
        let base = raw.trim_end_matches('/');
        let metadata_properties_url = if base.ends_with("/metadata.properties") {
            base.to_owned()
        } else {
            format!("{base}/metadata.properties")
        };
        return ResolvedUpdateEndpoints {
            metadata_properties_url,
            version_api_url: None,
        };
    }

    ResolvedUpdateEndpoints {
        metadata_properties_url: UPDATE_METADATA_PROPERTIES_URL.to_owned(),
        version_api_url: Some(UPDATE_VERSION_API_URL.to_owned()),
    }
}

/// Resolves update endpoints from the current process environment.
pub fn resolve_update_endpoints_from_env() -> ResolvedUpdateEndpoints {
    let override_url = std::env::var(UPDATE_BASE_URL_ENV).ok();
    resolve_update_endpoints(override_url.as_deref())
}

/// Distinguishes disabled, valid, and invalid manual proxy configurations so callers never
/// silently bypass an explicitly enabled manual proxy when saved settings are malformed
/// (matching Windows `ManualProxyResolution` and macOS `hasValidManualProxy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManualProxyResolution {
    Disabled,
    Valid(String),
    Invalid,
}

/// Validates and resolves a manual proxy configuration into a `curl --proxy` URL.
pub fn resolve_manual_proxy_url(
    use_manual_proxy: bool,
    proxy_type: &str,
    host: &str,
    port: &str,
) -> ManualProxyResolution {
    if !use_manual_proxy {
        return ManualProxyResolution::Disabled;
    }
    let Some(validated) = validate_manual_proxy(host, port) else {
        return ManualProxyResolution::Invalid;
    };
    let scheme = if normalize_proxy_type(proxy_type).eq_ignore_ascii_case("SOCKS") {
        "socks5h"
    } else {
        "http"
    };
    let formatted_host = if validated.host.contains(':') {
        format!("[{}]", validated.host)
    } else {
        validated.host
    };
    ManualProxyResolution::Valid(format!(
        "{scheme}://{formatted_host}:{}",
        validated.port_num
    ))
}

/// Formats a manual proxy URL for `curl --proxy` when enabled and valid.
pub fn build_manual_proxy_url(
    use_manual_proxy: bool,
    proxy_type: &str,
    host: &str,
    port: &str,
) -> Option<String> {
    match resolve_manual_proxy_url(use_manual_proxy, proxy_type, host, port) {
        ManualProxyResolution::Valid(url) => Some(url),
        ManualProxyResolution::Disabled | ManualProxyResolution::Invalid => None,
    }
}

/// Evaluates the latest release against `current_version` using the provided HTTP fetcher.
pub fn check_latest_release_with_fetcher<F>(
    current_version: &str,
    endpoints: &ResolvedUpdateEndpoints,
    mut fetch: F,
) -> Result<Option<UpdateCheckEvaluation>, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let primary_err = match fetch(&endpoints.metadata_properties_url) {
        Ok(body) => {
            if let Some(meta) = parse_metadata_properties(&body) {
                let eval = evaluate_release_metadata(current_version, &meta);
                return Ok(eval.has_update.then_some(eval));
            }
            "Unable to parse metadata.properties".to_owned()
        }
        Err(err) => err,
    };

    let Some(version_api_url) = endpoints.version_api_url.as_deref() else {
        return Err(primary_err);
    };

    let body = fetch(version_api_url)?;
    let meta = parse_desktop_version_json(&body)
        .ok_or_else(|| "Unable to parse release metadata".to_owned())?;
    let eval = evaluate_release_metadata(current_version, &meta);
    Ok(eval.has_update.then_some(eval))
}

/// Runs a live release check via `curl` honoring `CROSSPASTE_UPDATE_BASE_URL` and optional proxy.
pub fn check_latest_release(
    current_version: &str,
    proxy: Option<&str>,
) -> Result<Option<UpdateCheckEvaluation>, String> {
    let endpoints = resolve_update_endpoints_from_env();
    check_latest_release_with_fetcher(current_version, &endpoints, |url| {
        fetch_url_with_curl(url, proxy)
    })
}

fn is_supported_http_url(url: &str) -> bool {
    is_valid_http_url(url)
}

fn read_bounded_response<R: Read>(reader: R, max_bytes: usize) -> Result<String, String> {
    let mut buf = Vec::new();
    let limit = max_bytes.saturating_add(1) as u64;
    reader
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|err| format!("Failed reading update response: {err}"))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "Update metadata response exceeded {max_bytes} byte limit"
        ));
    }
    String::from_utf8(buf).map_err(|err| format!("Invalid UTF-8 response: {err}"))
}

fn fetch_url_with_curl(url: &str, proxy: Option<&str>) -> Result<String, String> {
    if !is_supported_http_url(url) {
        return Err("Unsupported update URL scheme".to_owned());
    }
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--connect-timeout",
        "5",
        "--max-time",
        "8",
        "-H",
        "Cache-Control: no-cache, no-store",
    ]);
    if let Some(p) = proxy {
        cmd.args(["--proxy", p]);
    }
    cmd.arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|err| format!("curl failed: {err}"))?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("curl stdout pipe unavailable".to_owned());
    };
    let read_result = read_bounded_response(stdout, MAX_UPDATE_RESPONSE_BYTES);
    if read_result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return read_result;
    }
    let status = child
        .wait()
        .map_err(|err| format!("curl wait failed: {err}"))?;
    if !status.success() {
        return Err(format!("HTTP check exited with status {status}"));
    }
    read_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_default_endpoints_when_override_absent_or_invalid() {
        let default = resolve_update_endpoints(None);
        assert_eq!(
            default.metadata_properties_url,
            UPDATE_METADATA_PROPERTIES_URL
        );
        assert_eq!(
            default.version_api_url.as_deref(),
            Some(UPDATE_VERSION_API_URL)
        );

        let blank = resolve_update_endpoints(Some("   "));
        assert_eq!(blank, default);

        let file_scheme = resolve_update_endpoints(Some("file:///etc/passwd"));
        assert_eq!(file_scheme, default);

        let with_whitespace = resolve_update_endpoints(Some("https://example.com/a b"));
        assert_eq!(with_whitespace, default);

        let empty_host = resolve_update_endpoints(Some("https://"));
        assert_eq!(empty_host, default);

        let slash_host = resolve_update_endpoints(Some("https:///etc/passwd"));
        assert_eq!(slash_host, default);

        let control_char = resolve_update_endpoints(Some("https://example.com/a\x07b"));
        assert_eq!(control_char, default);
    }

    #[test]
    fn resolves_override_base_url_as_single_source_without_fallback() {
        let ep = resolve_update_endpoints(Some("http://127.0.0.1:8080/site/"));
        assert_eq!(
            ep.metadata_properties_url,
            "http://127.0.0.1:8080/site/metadata.properties"
        );
        assert_eq!(ep.version_api_url, None);

        let direct =
            resolve_update_endpoints(Some("https://staging.crosspaste.com/metadata.properties"));
        assert_eq!(
            direct.metadata_properties_url,
            "https://staging.crosspaste.com/metadata.properties"
        );
        assert_eq!(direct.version_api_url, None);
    }

    #[test]
    fn builds_manual_proxy_urls_for_http_socks_and_ipv6() {
        assert_eq!(
            build_manual_proxy_url(false, "HTTP", "127.0.0.1", "7890"),
            None
        );
        assert_eq!(
            build_manual_proxy_url(true, "HTTP", "127.0.0.1", "7890").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            build_manual_proxy_url(true, "socks", "127.0.0.1", "1080").as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        assert_eq!(
            build_manual_proxy_url(true, "HTTP", "::1", "8080").as_deref(),
            Some("http://[::1]:8080")
        );
        assert_eq!(build_manual_proxy_url(true, "HTTP", "127.0.0.1", "0"), None);
        assert_eq!(
            build_manual_proxy_url(true, "HTTP", "bad host", "7890"),
            None
        );
        assert_eq!(
            resolve_manual_proxy_url(false, "HTTP", "", ""),
            ManualProxyResolution::Disabled
        );
        assert_eq!(
            resolve_manual_proxy_url(true, "HTTP", "[::1]", "8080"),
            ManualProxyResolution::Valid("http://[::1]:8080".to_owned())
        );
        for invalid_host in [
            "",
            "http://127.0.0.1",
            "127.0.0.1:8080",
            "user@127.0.0.1",
            "fe80::1%12",
            "bad\x07host",
        ] {
            assert_eq!(
                resolve_manual_proxy_url(true, "HTTP", invalid_host, "7890"),
                ManualProxyResolution::Invalid,
                "expected invalid manual proxy for host {invalid_host:?}"
            );
        }
        assert_eq!(
            resolve_manual_proxy_url(true, "HTTP", "127.0.0.1", "0"),
            ManualProxyResolution::Invalid
        );
    }

    #[test]
    fn read_bounded_response_enforces_size_cap() {
        let ok_body = "app.version = 3.1.0\napp.revision = 1\n";
        assert_eq!(
            read_bounded_response(ok_body.as_bytes(), MAX_UPDATE_RESPONSE_BYTES).unwrap(),
            ok_body
        );

        let exact = vec![b'a'; MAX_UPDATE_RESPONSE_BYTES];
        assert_eq!(
            read_bounded_response(exact.as_slice(), MAX_UPDATE_RESPONSE_BYTES)
                .unwrap()
                .len(),
            MAX_UPDATE_RESPONSE_BYTES
        );

        let oversized = vec![b'a'; MAX_UPDATE_RESPONSE_BYTES + 1];
        let err = read_bounded_response(oversized.as_slice(), MAX_UPDATE_RESPONSE_BYTES)
            .expect_err("oversized metadata payload must be rejected");
        assert!(err.contains("exceeded"));
    }

    #[test]
    fn primary_metadata_short_circuits_and_detects_newer_or_equal_versions() {
        let endpoints = resolve_update_endpoints(None);
        let mut called = Vec::new();
        let res = check_latest_release_with_fetcher("3.0.0", &endpoints, |url| {
            called.push(url.to_owned());
            Ok("app.version = 3.1.0\napp.revision = 42\n".to_owned())
        })
        .expect("primary check should succeed");

        assert_eq!(called, vec![UPDATE_METADATA_PROPERTIES_URL]);
        let eval = res.expect("newer version expected");
        assert!(eval.has_update);
        assert_eq!(eval.latest_version, "3.1.0");
        assert_eq!(eval.latest_tag, "3.1.0.42");

        let up_to_date = check_latest_release_with_fetcher("3.1.0", &endpoints, |_| {
            Ok("app.version = 3.1.0\napp.revision = 42\n".to_owned())
        })
        .expect("equal version should succeed");
        assert_eq!(up_to_date, None);
    }

    #[test]
    fn falls_back_to_version_api_only_when_override_not_set() {
        let default_ep = resolve_update_endpoints(None);
        let mut called = Vec::new();
        let res = check_latest_release_with_fetcher("3.0.0", &default_ep, |url| {
            called.push(url.to_owned());
            if url == UPDATE_METADATA_PROPERTIES_URL {
                Err("primary timeout".to_owned())
            } else {
                Ok(r#"{"version":"3.2.0","revision":"9"}"#.to_owned())
            }
        })
        .expect("fallback should succeed");

        assert_eq!(
            called,
            vec![UPDATE_METADATA_PROPERTIES_URL, UPDATE_VERSION_API_URL]
        );
        assert_eq!(res.expect("update expected").latest_version, "3.2.0");

        let override_ep = resolve_update_endpoints(Some("http://127.0.0.1:9000"));
        let mut override_called = Vec::new();
        let err = check_latest_release_with_fetcher("3.0.0", &override_ep, |url| {
            override_called.push(url.to_owned());
            Err("connection refused".to_owned())
        })
        .expect_err("override must not fall back");
        assert_eq!(
            override_called,
            vec!["http://127.0.0.1:9000/metadata.properties"]
        );
        assert!(err.contains("connection refused"));
    }

    #[test]
    fn update_check_mode_promotion_prefers_manual() {
        assert_eq!(
            UpdateCheckMode::Background.merge(UpdateCheckMode::Background),
            UpdateCheckMode::Background
        );
        assert_eq!(
            UpdateCheckMode::Background.merge(UpdateCheckMode::Manual),
            UpdateCheckMode::Manual
        );
        assert_eq!(
            UpdateCheckMode::Manual.merge(UpdateCheckMode::Background),
            UpdateCheckMode::Manual
        );
    }

    #[test]
    fn update_check_store_deduplicates_in_flight_checks_and_caches_latest_eval() {
        let mut store = UpdateCheckStore::new();
        assert!(store.begin_check(UpdateCheckMode::Background));
        assert_eq!(store.in_flight_mode(), Some(UpdateCheckMode::Background));

        // Second check while in flight does not spawn a duplicate fetch, but promotes mode to Manual.
        assert!(!store.begin_check(UpdateCheckMode::Manual));
        assert_eq!(store.in_flight_mode(), Some(UpdateCheckMode::Manual));

        let eval = UpdateCheckEvaluation {
            has_update: true,
            current_version: "3.0.0".into(),
            latest_version: "3.1.0".into(),
            latest_tag: "v3.1.0".into(),
            release_url: "https://crosspaste.com/download".into(),
        };
        let done = store.complete_check(Ok(Some(eval.clone())));
        assert_eq!(done.mode, UpdateCheckMode::Manual);
        assert_eq!(store.in_flight_mode(), None);
        assert_eq!(store.latest_update(), Some(&eval));

        // Error preserves prior cached evaluation and clears in-flight state.
        assert!(store.begin_check(UpdateCheckMode::Background));
        let err_done = store.complete_check(Err("network down".into()));
        assert_eq!(err_done.mode, UpdateCheckMode::Background);
        assert!(err_done.result.is_err());
        assert_eq!(store.latest_update(), Some(&eval));
    }
}
