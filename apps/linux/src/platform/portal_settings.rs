//! XDG Desktop Portal helpers for system color-scheme (`org.freedesktop.portal.Settings`)
//! and safe external URI/path launching (`org.freedesktop.portal.OpenURI` + `xdg-open`).

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tracing::{debug, info, warn};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::platform::wayland_portal::{PortalError, portal_request, register_portal_app_id};

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS_IFACE: &str = "org.freedesktop.portal.Settings";
const OPEN_URI_IFACE: &str = "org.freedesktop.portal.OpenURI";
const APPEARANCE_NAMESPACE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME_KEY: &str = "color-scheme";

/// Allow interactive portal app-chooser dialogs enough time for the user to respond.
const OPEN_PORTAL_TIMEOUT: Duration = Duration::from_secs(60);
/// Short window to observe immediate `xdg-open` launch failures (e.g. exit code 3/4 when no
/// browser or email client is configured) without hanging if `xdg-open` waits for the launched app.
const XDG_OPEN_VERIFY_WINDOW: Duration = Duration::from_millis(1_500);
const XDG_OPEN_POLL_INTERVAL: Duration = Duration::from_millis(25);

static NEXT_OPEN_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Freedesktop `org.freedesktop.appearance.color-scheme` preference value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalColorScheme {
    /// 0: No preference (caller should fall back to GTK settings).
    NoPreference,
    /// 1: Prefer dark appearance.
    PreferDark,
    /// 2: Prefer light appearance.
    PreferLight,
}

impl PortalColorScheme {
    pub const fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::PreferDark,
            2 => Self::PreferLight,
            _ => Self::NoPreference,
        }
    }

    pub const fn as_dark_preference(self) -> Option<bool> {
        match self {
            Self::PreferDark => Some(true),
            Self::PreferLight => Some(false),
            Self::NoPreference => None,
        }
    }
}

/// Unwraps a portal `Read` / `SettingChanged` variant (which may be nested `v(v(u32))` or `v(u32)`).
fn extract_u32_variant(value: &Value<'_>) -> Option<u32> {
    match value {
        Value::U32(v) => Some(*v),
        Value::I32(v) if *v >= 0 => Some(*v as u32),
        Value::U64(v) => u32::try_from(*v).ok(),
        Value::Value(inner) => extract_u32_variant(inner),
        _ => None,
    }
}

/// Handle to the background `org.freedesktop.portal.Settings` color-scheme watcher.
pub struct PortalColorSchemeHandle {
    stop_flag: Arc<AtomicBool>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl PortalColorSchemeHandle {
    /// Starts a background D-Bus watcher for `org.freedesktop.portal.Settings`
    /// (`org.freedesktop.appearance` / `color-scheme`).
    ///
    /// Invokes `on_change(pref)` with `Some(true)` (prefer dark), `Some(false)` (prefer light),
    /// or `None` (no preference -> fall back to GTK settings) on startup and on every subsequent
    /// `SettingChanged` signal. Silently no-ops when D-Bus or `xdg-desktop-portal` is unavailable.
    pub fn start(on_change: Box<dyn Fn(Option<bool>) + Send + Sync>) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop_flag.clone();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();

        let thread = thread::Builder::new()
            .name("crosspaste-portal-settings".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    if let Err(err) =
                        run_color_scheme_monitor(stop_for_thread, shutdown_rx, on_change).await
                    {
                        debug!("XDG portal Settings color-scheme monitor inactive: {err}");
                    }
                });
            })
            .ok();

        Self {
            stop_flag,
            shutdown_tx: Some(shutdown_tx),
            thread,
        }
    }

    pub fn shutdown(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PortalColorSchemeHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn run_color_scheme_monitor(
    stop_flag: Arc<AtomicBool>,
    mut shutdown_rx: tokio::sync::oneshot::Receiver<()>,
    on_change: Box<dyn Fn(Option<bool>) + Send + Sync>,
) -> zbus::Result<()> {
    let conn = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(&conn, PORTAL_DEST, PORTAL_PATH, SETTINGS_IFACE).await?;

    // Subscribe to SettingChanged BEFORE initial Read so no transition is missed.
    let mut stream = proxy.receive_signal("SettingChanged").await?;

    // Portal v2 provides `ReadOne(namespace, key) -> v`; v1 provides `Read(namespace, key) -> v(v)`.
    let initial = match proxy
        .call::<_, _, OwnedValue>("ReadOne", &(APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY))
        .await
    {
        Ok(val) => Some(val),
        Err(_) => proxy
            .call::<_, _, OwnedValue>("Read", &(APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY))
            .await
            .ok(),
    };

    if let Some(val) = initial
        && let Some(raw) = extract_u32_variant(&Value::from(val))
    {
        let pref = PortalColorScheme::from_u32(raw).as_dark_preference();
        info!(?pref, "Initial system color-scheme loaded from XDG portal");
        on_change(pref);
    }

    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        tokio::select! {
            _ = &mut shutdown_rx => break,
            maybe_msg = stream.next() => {
                let Some(msg) = maybe_msg else {
                    break;
                };
                if let Ok((ns, key, value)) = msg.body().deserialize::<(String, String, OwnedValue)>()
                    && ns == APPEARANCE_NAMESPACE
                    && key == COLOR_SCHEME_KEY
                    && let Some(raw) = extract_u32_variant(&Value::from(value))
                {
                    let pref = PortalColorScheme::from_u32(raw).as_dark_preference();
                    info!(?pref, "XDG portal system color-scheme changed");
                    on_change(pref);
                }
            }
        }
    }

    Ok(())
}

/// Selected `org.freedesktop.portal.OpenURI` method for an external open request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortalOpenKind {
    /// `OpenURI` for `http(s)://` / `mailto:` links.
    Uri,
    /// `OpenFile` for opening a local file OR directory directly.
    FileOrDirectory,
    /// `OpenDirectory` for revealing an item inside its containing folder in the file manager.
    RevealContainingDirectory,
}

/// Interprets an `org.freedesktop.portal.Request.Response` status code.
///
/// - `0`: success -> handled (do not fall back)
/// - `1`: user cancelled interactive dialog -> handled (respect cancellation, do not fall back)
/// - `>= 2`: portal error -> fall back to `xdg-open`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortalOpenOutcome {
    Handled,
    Fallback,
}

const fn classify_portal_open_response(response_code: u32) -> PortalOpenOutcome {
    match response_code {
        0 | 1 => PortalOpenOutcome::Handled,
        _ => PortalOpenOutcome::Fallback,
    }
}

/// Returns `true` when `host` is a syntactically valid bare domain name (e.g. `crosspaste.com`,
/// `sub.example.co.uk`) or IPv4 address, rejecting relative filesystem paths (`reports`, `.`, `..`,
/// `.hidden`), version-like tokens (`v1.0`), and invalid host characters.
fn is_valid_bare_domain_host(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.contains(':')
        || host.contains('@')
        || host.contains('\\')
    {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    if labels.len() == 4
        && labels.iter().all(|l| {
            !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()) && l.parse::<u8>().is_ok()
        })
    {
        return true;
    }
    for label in &labels {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.chars().all(|c| c.is_alphanumeric() || c == '-')
        {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.chars().count() >= 2 && tld.chars().any(char::is_alphabetic)
}

/// Validates and normalizes an external URL before opening it via the XDG OpenURI portal or
/// `xdg-open`, enforcing an explicit scheme whitelist (`http://`, `https://`, `mailto:`, `ftp://`)
/// matching Windows `OpenTargetResolver` and macOS `PasteFileKindHelper`.
///
/// Bare host/path strings without a scheme (e.g. `"crosspaste.com/docs"` or
/// `"example.com/docs?next=https://other.example"`) are normalized to `https://...` only when
/// the authority before the first `/`, `?`, or `#` is a valid domain/IPv4 host. Relative paths
/// (`reports/summary.pdf`, `../notes.txt`), disallowed schemes (`file://`, `smb://`, `javascript:`),
/// control characters, and local filesystem paths are rejected and never routed to local file opening.
pub fn normalize_external_url(raw_url: &str) -> Result<String, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Invalid external URL".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("mailto:") {
        if rest.is_empty() {
            return Err("Invalid mailto URL".to_owned());
        }
        return Ok(trimmed.to_owned());
    }
    for prefix in ["http://", "https://", "ftp://"] {
        if lower.starts_with(prefix) {
            let after_scheme = &trimmed[prefix.len()..];
            let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
            if authority.is_empty() {
                return Err("Invalid external URL authority".to_owned());
            }
            return Ok(trimmed.to_owned());
        }
    }
    // Check only the authority segment (before the first '/', '?', or '#') so query parameters
    // like `?next=https://other.example` are allowed while explicit disallowed schemes and
    // relative paths (`reports/summary.pdf`, `../notes.txt`) are rejected.
    let authority = trimmed.split(['/', '?', '#']).next().unwrap_or("");
    if is_valid_bare_domain_host(authority) {
        return Ok(format!("https://{trimmed}"));
    }
    Err(format!("Disallowed URL scheme: {trimmed}"))
}

/// Opens an external URL strictly using the whitelisted schemes (`http`, `https`, `mailto`, `ftp`),
/// never falling back to local file opening (`OpenFile`).
pub fn open_external_url(raw_url: &str) -> Result<(), String> {
    let normalized = normalize_external_url(raw_url)?;
    if try_open_via_portal(&normalized, PortalOpenKind::Uri) == PortalOpenOutcome::Handled {
        return Ok(());
    }
    spawn_xdg_open(&normalized)
}

/// Opens a local file or directory via `org.freedesktop.portal.OpenURI.OpenFile` (falling back
/// to `xdg-open`), passing `path` verbatim so filenames with leading/trailing spaces are preserved.
pub fn open_local_path(path: &str) -> Result<(), String> {
    open_local_path_raw(path)
}

/// Opens a URL or local file/directory directly, using `org.freedesktop.portal.OpenURI`
/// (`OpenURI` for web links, `OpenFile` for local files and directories) and keeping the D-Bus
/// connection alive until `Request.Response` completes, falling back to `xdg-open` on failure.
///
/// Trims surrounding whitespace only for web URLs; local paths are passed verbatim so filenames
/// or directories with leading/trailing spaces are never corrupted.
pub fn open_external_target(target: &str) -> Result<(), String> {
    if target.is_empty() {
        return Err("Empty target".to_owned());
    }
    let trimmed = target.trim();
    if is_web_uri(trimmed) {
        return open_external_url(trimmed);
    }
    if trimmed.is_empty() && !Path::new(target).exists() {
        return Err("Empty target".to_owned());
    }
    open_local_path_raw(target)
}

fn open_local_path_raw(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("Empty target".to_owned());
    }
    if try_open_via_portal(path, PortalOpenKind::FileOrDirectory) == PortalOpenOutcome::Handled {
        return Ok(());
    }
    spawn_xdg_open(path)
}

/// Reveals `item_path` inside its containing directory in the file manager.
///
/// For ordinary files/directories, passes `item_path`'s FD to
/// `org.freedesktop.portal.OpenURI.OpenDirectory` (which highlights the item inside its parent
/// folder per the portal spec) and falls back to opening the parent directory via `xdg-open`.
///
/// When `item_path` itself is a symbolic link, `File::open` would dereference it so the portal
/// would reveal the symlink target's directory instead of the copied batch's directory. In that
/// case, open the symlink's own parent directory directly via `open_local_path_raw` (`OpenFile`),
/// preserving any trailing spaces in directory names.
pub fn reveal_in_file_manager(item_path: &str) -> Result<(), String> {
    if item_path.is_empty() {
        return Err("Empty target".to_owned());
    }

    match resolve_reveal_strategy(Path::new(item_path)) {
        RevealStrategy::OpenParentDirectory(parent) => {
            open_local_path_raw(&parent.to_string_lossy())
        }
        RevealStrategy::RevealItem => {
            if try_open_via_portal(item_path, PortalOpenKind::RevealContainingDirectory)
                == PortalOpenOutcome::Handled
            {
                return Ok(());
            }

            let fallback_dir = Path::new(item_path)
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(item_path);
            spawn_xdg_open(fallback_dir)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RevealStrategy {
    RevealItem,
    OpenParentDirectory(std::path::PathBuf),
}

fn resolve_reveal_strategy(path: &Path) -> RevealStrategy {
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
        && let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
    {
        return RevealStrategy::OpenParentDirectory(parent.to_path_buf());
    }
    RevealStrategy::RevealItem
}

fn spawn_xdg_open(target: &str) -> Result<(), String> {
    let xdg_target = normalize_xdg_open_arg(target);
    spawn_command_and_verify_launch("xdg-open", &[&xdg_target], XDG_OPEN_VERIFY_WINDOW)
}

/// Spawns `program` with `args` and polls its exit status for up to `verify_window`.
///
/// - Exit status `0` -> `Ok(())`.
/// - Non-zero exit status within `verify_window` -> `Err(...)` (catches `xdg-open` exit codes 2/3/4
///   when no browser or email handler is available).
/// - Still running past `verify_window` -> `Ok(())` (some desktop environments keep `xdg-open`
///   alive while the launched application is open; we must not block indefinitely or kill the app).
pub(crate) fn spawn_command_and_verify_launch(
    program: &str,
    args: &[&str],
    verify_window: Duration,
) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| err.to_string())?;

    let deadline = Instant::now() + verify_window;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                return Err(format!("{program} exited with status {status}"));
            }
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    return Ok(());
                }
                thread::sleep(XDG_OPEN_POLL_INTERVAL.min(deadline - now));
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}

/// Ensures non-URI paths starting with `-` are prefixed with `./` so `xdg-open` shell scripts
/// never misinterpret a filename as a CLI flag.
fn normalize_xdg_open_arg(target: &str) -> String {
    if !is_web_uri(target) && target.starts_with('-') {
        format!("./{target}")
    } else {
        target.to_owned()
    }
}

fn is_web_uri(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("ftp://")
}

fn try_open_via_portal(target: &str, kind: PortalOpenKind) -> PortalOpenOutcome {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return PortalOpenOutcome::Fallback;
    }
    let target_owned = target.to_owned();
    if kind != PortalOpenKind::Uri && !Path::new(&target_owned).exists() {
        return PortalOpenOutcome::Fallback;
    }

    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return PortalOpenOutcome::Fallback;
    };

    rt.block_on(async move {
        let Ok(conn) = zbus::Connection::session().await else {
            return PortalOpenOutcome::Fallback;
        };
        let Some(unique_name) = conn.unique_name().map(|n| n.as_str().to_owned()) else {
            return PortalOpenOutcome::Fallback;
        };
        register_portal_app_id(&conn).await;

        let Ok(proxy) = zbus::Proxy::new(&conn, PORTAL_DEST, PORTAL_PATH, OPEN_URI_IFACE).await
        else {
            return PortalOpenOutcome::Fallback;
        };

        let seq = NEXT_OPEN_TOKEN.fetch_add(1, Ordering::Relaxed);
        let token = format!("crosspaste_open_{}_{}", std::process::id(), seq);

        let res = portal_request(
            &conn,
            &unique_name,
            &token,
            OPEN_PORTAL_TIMEOUT,
            None,
            |handle_token| async move {
                let mut options: HashMap<&str, Value<'_>> = HashMap::new();
                options.insert("handle_token", Value::from(handle_token.as_str()));

                match kind {
                    PortalOpenKind::Uri => proxy
                        .call::<_, _, OwnedObjectPath>(
                            "OpenURI",
                            &("", target_owned.as_str(), options),
                        )
                        .await
                        .map_err(|err| PortalError::Unavailable(err.to_string())),
                    PortalOpenKind::FileOrDirectory | PortalOpenKind::RevealContainingDirectory => {
                        let file = std::fs::File::open(&target_owned)
                            .map_err(|err| PortalError::Unavailable(err.to_string()))?;
                        let fd = zbus::zvariant::Fd::from(&file);
                        let method = match kind {
                            PortalOpenKind::FileOrDirectory => "OpenFile",
                            PortalOpenKind::RevealContainingDirectory => "OpenDirectory",
                            PortalOpenKind::Uri => unreachable!(),
                        };
                        proxy
                            .call::<_, _, OwnedObjectPath>(method, &("", fd, options))
                            .await
                            .map_err(|err| PortalError::Unavailable(err.to_string()))
                    }
                }
            },
        )
        .await;

        match res {
            Ok((code, _)) => {
                let outcome = classify_portal_open_response(code);
                if outcome == PortalOpenOutcome::Fallback {
                    warn!(
                        code,
                        ?kind,
                        "OpenURI portal returned error response; falling back to xdg-open"
                    );
                }
                outcome
            }
            Err(err) => {
                warn!(
                    ?kind,
                    "OpenURI portal request failed ({err}); falling back to xdg-open"
                );
                PortalOpenOutcome::Fallback
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_portal_color_scheme_values() {
        assert_eq!(PortalColorScheme::from_u32(0).as_dark_preference(), None);
        assert_eq!(
            PortalColorScheme::from_u32(1).as_dark_preference(),
            Some(true)
        );
        assert_eq!(
            PortalColorScheme::from_u32(2).as_dark_preference(),
            Some(false)
        );
        assert_eq!(PortalColorScheme::from_u32(99).as_dark_preference(), None);
    }

    #[test]
    fn unwraps_nested_u32_variants() {
        let direct = Value::U32(1);
        assert_eq!(extract_u32_variant(&direct), Some(1));

        let nested = Value::Value(Box::new(Value::U32(2)));
        assert_eq!(extract_u32_variant(&nested), Some(2));

        let non_numeric = Value::Str("dark".into());
        assert_eq!(extract_u32_variant(&non_numeric), None);
    }

    #[test]
    fn normalizes_leading_dash_paths_for_xdg_open() {
        assert_eq!(normalize_xdg_open_arg("-weird.png"), "./-weird.png");
        assert_eq!(normalize_xdg_open_arg("/tmp/-weird.png"), "/tmp/-weird.png");
        assert_eq!(
            normalize_xdg_open_arg("https://crosspaste.com"),
            "https://crosspaste.com"
        );
    }

    #[test]
    fn classifies_portal_open_response_codes() {
        assert_eq!(classify_portal_open_response(0), PortalOpenOutcome::Handled);
        // Response 1 = user cancelled app chooser; do not re-launch with xdg-open.
        assert_eq!(classify_portal_open_response(1), PortalOpenOutcome::Handled);
        assert_eq!(
            classify_portal_open_response(2),
            PortalOpenOutcome::Fallback
        );
    }

    #[test]
    fn reveal_strategy_opens_link_parent_for_symlinks_and_reveals_regular_files() {
        let base = std::env::temp_dir().join(format!(
            "crosspaste-portal-symlink-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let batch_dir = base.join("batch ");
        let target_dir = base.join("elsewhere");
        std::fs::create_dir_all(&batch_dir).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();

        let regular = batch_dir.join("note.txt");
        let target = target_dir.join("real.txt");
        let link = batch_dir.join("link.txt");
        std::fs::write(&regular, b"hi").unwrap();
        std::fs::write(&target, b"target").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert_eq!(
            resolve_reveal_strategy(&regular),
            RevealStrategy::RevealItem
        );
        assert_eq!(
            resolve_reveal_strategy(&link),
            RevealStrategy::OpenParentDirectory(batch_dir.clone())
        );
        assert!(batch_dir.to_string_lossy().ends_with("batch "));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn spawn_command_and_verify_launch_reports_nonzero_exit_and_accepts_success_or_running() {
        assert!(
            spawn_command_and_verify_launch("sh", &["-c", "exit 0"], Duration::from_millis(500),)
                .is_ok()
        );

        let err =
            spawn_command_and_verify_launch("sh", &["-c", "exit 3"], Duration::from_millis(500))
                .expect_err("exit code 3 (xdg-open missing handler) must return Err");
        assert!(err.contains("3"), "unexpected error message: {err}");

        let started = Instant::now();
        assert!(
            spawn_command_and_verify_launch("sh", &["-c", "sleep 2"], Duration::from_millis(80),)
                .is_ok()
        );
        assert!(
            started.elapsed() < Duration::from_millis(600),
            "long-running launched app must not block past verify_window"
        );
    }

    #[test]
    fn normalize_external_url_enforces_scheme_whitelist_and_bare_domains() {
        assert_eq!(
            normalize_external_url("https://crosspaste.com/docs").unwrap(),
            "https://crosspaste.com/docs"
        );
        assert_eq!(
            normalize_external_url("HTTP://example.com").unwrap(),
            "HTTP://example.com"
        );
        assert_eq!(
            normalize_external_url("mailto:support@crosspaste.com").unwrap(),
            "mailto:support@crosspaste.com"
        );
        assert_eq!(
            normalize_external_url("ftp://files.example.com/pub").unwrap(),
            "ftp://files.example.com/pub"
        );
        assert_eq!(
            normalize_external_url("crosspaste.com/docs").unwrap(),
            "https://crosspaste.com/docs"
        );
        assert_eq!(
            normalize_external_url("example.com/docs?next=https://other.example").unwrap(),
            "https://example.com/docs?next=https://other.example"
        );
        assert_eq!(
            normalize_external_url("192.168.1.10/status").unwrap(),
            "https://192.168.1.10/status"
        );

        for rejected in [
            "",
            "   ",
            "file:///usr/bin/sh",
            "file:///etc/passwd",
            "/usr/bin/sh",
            "reports/summary.pdf",
            "../notes.txt",
            "./notes.txt",
            ".hidden/file.txt",
            "foo..bar/baz",
            "v1.0/notes",
            "smb://host/share",
            "javascript:alert(1)",
            "https://",
            "mailto:",
            "https://example.com/\nfoo",
        ] {
            assert!(
                normalize_external_url(rejected).is_err(),
                "expected URL to be rejected: {rejected:?}"
            );
        }
    }
}
