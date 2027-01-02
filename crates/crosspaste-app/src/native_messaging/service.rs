//! Cross-platform `NativeMessagingHostService`: registers `com.crosspaste.desktop` for
//! Chromium-family browsers, publishes live `native-host-state.json`, and observes inbound
//! extension conflict reports.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_platform::process::is_process_alive;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::account::CloudSession;
use crate::cli::{NativeMessagingCliTarget, resolve_native_messaging_cli_target};
use crate::concurrency::lock;
use crate::config::ConfigManager;
use crate::paths;
use crate::persist::OneFilePersist;
use crate::pid_file::PID_FILE_NAME;

use super::protocol::{
    DEV_CHROME_EXTENSION_IDS_ENV, DEV_EXTENSION_STATUS_DIR_NAME, DEV_STATE_FILE_NAME,
    DISABLE_NATIVE_MESSAGING_REGISTRATION_ENV, EXTENSION_STATUS_DIR_NAME, ExtensionConflictEvent,
    HOST_NAME, MANIFEST_FILE_NAME, NativeHostState, STATE_FILE_NAME, build_manifest_json,
    evaluate_extension_conflict, native_host_state_from_runtime, read_extension_status_report,
    resolve_allowed_extension_ids, write_restricted_json_atomic,
};

/// Browser `NativeMessagingHosts` directories relative to `$HOME` on macOS.
pub const MACOS_MANIFEST_REL_DIRS: &[&str] = &[
    "Library/Application Support/Google/Chrome/NativeMessagingHosts",
    "Library/Application Support/Chromium/NativeMessagingHosts",
    "Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts",
    "Library/Application Support/Microsoft Edge/NativeMessagingHosts",
    "Library/Application Support/Arc/User Data/NativeMessagingHosts",
];

/// Browser `NativeMessagingHosts` directories relative to `$HOME` on Linux.
pub const LINUX_MANIFEST_REL_DIRS: &[&str] = &[
    ".config/google-chrome/NativeMessagingHosts",
    ".config/chromium/NativeMessagingHosts",
    ".config/BraveSoftware/Brave-Browser/NativeMessagingHosts",
    ".config/microsoft-edge/NativeMessagingHosts",
];

/// HKCU registry subkeys checked by Chromium-family browsers on Windows.
pub const WINDOWS_REGISTRY_KEYS: &[&str] = &[
    r"Software\Google\Chrome\NativeMessagingHosts\com.crosspaste.desktop",
    r"Software\Chromium\NativeMessagingHosts\com.crosspaste.desktop",
    r"Software\Microsoft\Edge\NativeMessagingHosts\com.crosspaste.desktop",
    r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.crosspaste.desktop",
];

const EXTENSION_CONFLICT_POLL_INTERVAL: Duration = Duration::from_secs(2);
const UNIX_BRIDGE_SCRIPT_NAME: &str = "native-messaging-host.sh";
const WINDOWS_BRIDGE_SCRIPT_NAME: &str = "native-messaging-host.bat";

/// Target OS family for Native Messaging Host registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeMessagingPlatform {
    Macos,
    Linux,
    Windows,
}

impl NativeMessagingPlatform {
    pub fn current() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Self::Macos)
        } else if cfg!(target_os = "linux") {
            Some(Self::Linux)
        } else if cfg!(windows) {
            Some(Self::Windows)
        } else {
            None
        }
    }

    pub fn unix_manifest_dirs(self, home: &Path) -> Vec<PathBuf> {
        let rels = match self {
            Self::Macos => MACOS_MANIFEST_REL_DIRS,
            Self::Linux => LINUX_MANIFEST_REL_DIRS,
            Self::Windows => return Vec::new(),
        };
        rels.iter().map(|rel| home.join(rel)).collect()
    }
}

/// Returns `true` when [`DISABLE_NATIVE_MESSAGING_REGISTRATION_ENV`] is set to `1`, `true`, or `yes`.
pub fn native_messaging_registration_disabled_by_env() -> bool {
    parse_truthy_env(
        std::env::var(DISABLE_NATIVE_MESSAGING_REGISTRATION_ENV)
            .ok()
            .as_deref(),
    )
}

/// Evaluates whether a GUI instance should register host-global browser Native Messaging
/// manifests / Windows HKCU registry keys under the current process environment.
///
/// Registration is skipped when:
/// - [`DISABLE_NATIVE_MESSAGING_REGISTRATION_ENV`] is truthy (`1`/`true`/`yes`), or
/// - [`paths::USER_DATA_DIR_ENV`] isolates the instance into a temporary/custom data directory
///   without an explicit [`DEV_CHROME_EXTENSION_IDS_ENV`] opt-in (preventing packaging smoke
///   tests and isolated instances from overwriting the host user's real browser registration).
pub fn should_register_native_messaging_host_for_env() -> bool {
    should_register_native_messaging_host_with(
        std::env::var(DISABLE_NATIVE_MESSAGING_REGISTRATION_ENV)
            .ok()
            .as_deref(),
        paths::user_data_dir_override().is_some(),
        std::env::var(DEV_CHROME_EXTENSION_IDS_ENV).ok().as_deref(),
    )
}

pub(crate) fn should_register_native_messaging_host_with(
    disable_env: Option<&str>,
    has_user_data_dir_override: bool,
    dev_extension_ids_env: Option<&str>,
) -> bool {
    if parse_truthy_env(disable_env) {
        return false;
    }
    if has_user_data_dir_override
        && !dev_extension_ids_env.is_some_and(|raw| !raw.trim().is_empty())
    {
        return false;
    }
    true
}

pub(crate) fn parse_truthy_env(raw: Option<&str>) -> bool {
    raw.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

/// Resolves the secondary installed default user-data directory where debug builds running
/// against `<repo>/.dev-data` mirror `native-host-state.dev.json` (mirrors
/// `dev_cli_endpoint_pointer_path`), or `None` in release builds / tests / `CROSSPASTE_USER_DATA_DIR`.
pub fn dev_native_host_pointer_dir(primary_user_dir: &Path) -> Option<PathBuf> {
    if !cfg!(debug_assertions) || cfg!(test) {
        return None;
    }
    if paths::user_data_dir_override().is_some() {
        return None;
    }
    if primary_user_dir != paths::default_dev_data_dir() {
        return None;
    }
    let installed_dir = paths::installed_default_user_dir().ok()?;
    if installed_dir == primary_user_dir {
        return None;
    }
    Some(installed_dir)
}

/// Shell single-quote escaping (`'` -> `'\''`) for safe POSIX wrapper scripts.
fn posix_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Generates a minimal executable POSIX wrapper for Linux AppImage installs that forwards
/// Chrome's Native Messaging invocation to `<appimage> --cli native-messaging-host "$@"`.
pub fn build_linux_appimage_wrapper_script(appimage_path: &Path) -> String {
    let quoted = posix_single_quote(&appimage_path.to_string_lossy());
    format!("#!/bin/sh\nexec {quoted} --cli native-messaging-host \"$@\"\n")
}

/// Safe Unix fallback bridge script used only when the bundled `crosspaste-cli` binary is absent.
///
/// Emits standard 4-byte LE JSON frames (`{"status":"running"}`) while `pid_file` references a
/// live process, exiting immediately once the desktop exits.
pub fn build_unix_fallback_bridge_script(pid_file_path: &Path) -> String {
    let quoted_pid = posix_single_quote(&pid_file_path.to_string_lossy());
    format!(
        r#"#!/bin/sh
cat > /dev/null &
PID_FILE={quoted_pid}
send_message() {{
    msg="$1"
    len=${{#msg}}
    printf "\\$(printf '%03o' $((len & 255)))\\$(printf '%03o' $(((len >> 8) & 255)))\\$(printf '%03o' $(((len >> 16) & 255)))\\$(printf '%03o' $(((len >> 24) & 255)))"
    printf '%s' "$msg"
}}
is_running() {{
    [ -f "$PID_FILE" ] || return 1
    pid=$(tr -d ' \t\r\n' < "$PID_FILE" 2>/dev/null) || return 1
    [ -n "$pid" ] || return 1
    kill -0 "$pid" 2>/dev/null
}}
while true; do
    if ! is_running; then
        exit 0
    fi
    send_message '{{"status":"running"}}'
    sleep 4
done
"#
    )
}

/// Safe Windows fallback bridge script used only when `crosspaste-cli.exe` is absent.
///
/// Locates `crosspaste.pid` via `%~dp0` (expanded in Unicode at runtime by `cmd.exe`) to avoid
/// OEM code-page garbling on non-ASCII user profile paths.
pub fn build_windows_fallback_bridge_script(pid_file_name: &str) -> String {
    format!(
        "@echo off\r\npowershell -NoProfile -Command \"$stdin=[Console]::OpenStandardInput(); $null=$stdin.CopyToAsync([System.IO.Stream]::Null); $stdout=[Console]::OpenStandardOutput(); $msg=[System.Text.Encoding]::UTF8.GetBytes('{{\\\"status\\\":\\\"running\\\"}}'); $lenBytes=[System.BitConverter]::GetBytes($msg.Length); $pidFile='%~dp0{pid_file_name}'; while($true){{ if(-not(Test-Path $pidFile)){{exit}}; $appPid=[int](Get-Content $pidFile -ErrorAction SilentlyContinue); if(-not(Get-Process -Id $appPid -ErrorAction SilentlyContinue)){{exit}}; $stdout.Write($lenBytes,0,4); $stdout.Write($msg,0,$msg.Length); $stdout.Flush(); Start-Sleep -Seconds 4 }}\"\r\n"
    )
}

/// Strips Windows `\\?\` / `\\?\UNC\` verbatim prefixes on standard-length Win32 paths so
/// Chromium receives a clean native executable or manifest path.
pub(crate) fn strip_windows_verbatim_prefix(path: &str) -> String {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        // Keep device namespaces like `\\?\Volume{...}` intact.
        if rest.as_bytes().get(1) == Some(&b':') {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

/// Outcome of a [`register_host_for_platform`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationReport {
    pub host_executable_path: Option<PathBuf>,
    pub used_fallback_script: bool,
    pub skipped_msix_virtualized: bool,
    pub written_manifests: Vec<PathBuf>,
    pub written_registry_keys: Vec<String>,
}

/// Resolves the host path to place in `com.crosspaste.desktop.json`, preferring the bundled thin
/// CLI binary and falling back cleanly to a script when the CLI binary is unavailable.
pub(crate) fn prepare_host_executable(
    platform: NativeMessagingPlatform,
    user_dir: &Path,
    cli_target: Option<NativeMessagingCliTarget>,
) -> io::Result<(PathBuf, bool)> {
    match cli_target {
        Some(NativeMessagingCliTarget::DirectBinary(path)) => {
            let clean = if platform == NativeMessagingPlatform::Windows {
                PathBuf::from(strip_windows_verbatim_prefix(&path.to_string_lossy()))
            } else {
                path
            };
            Ok((clean, false))
        }
        Some(NativeMessagingCliTarget::LinuxAppImage(appimage)) => {
            let script_path = user_dir.join(UNIX_BRIDGE_SCRIPT_NAME);
            let content = build_linux_appimage_wrapper_script(&appimage);
            write_executable_script(&script_path, content.as_bytes(), false)?;
            Ok((script_path, false))
        }
        None => {
            warn!(
                ?platform,
                "Bundled crosspaste CLI binary not found; falling back to legacy Native Messaging bridge script"
            );
            match platform {
                NativeMessagingPlatform::Windows => {
                    let script_path = user_dir.join(WINDOWS_BRIDGE_SCRIPT_NAME);
                    let content = build_windows_fallback_bridge_script(PID_FILE_NAME);
                    write_executable_script(&script_path, content.as_bytes(), true)?;
                    Ok((script_path, true))
                }
                NativeMessagingPlatform::Macos | NativeMessagingPlatform::Linux => {
                    let script_path = user_dir.join(UNIX_BRIDGE_SCRIPT_NAME);
                    let content = build_unix_fallback_bridge_script(&user_dir.join(PID_FILE_NAME));
                    write_executable_script(&script_path, content.as_bytes(), false)?;
                    Ok((script_path, true))
                }
            }
        }
    }
}

fn write_executable_script(path: &Path, bytes: &[u8], is_windows: bool) -> io::Result<()> {
    OneFilePersist::new(path.to_path_buf()).save_bytes(bytes)?;
    #[cfg(unix)]
    if !is_windows {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = is_windows;
    Ok(())
}

/// Registers `com.crosspaste.desktop` manifests (and HKCU keys on Windows) using injectable
/// directories, CLI target, MSIX packaging flag, dev extension IDs, and registry writer for
/// deterministic testing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn register_host_for_platform<FReg>(
    platform: NativeMessagingPlatform,
    home_dir: &Path,
    user_dir: &Path,
    cli_target: Option<NativeMessagingCliTarget>,
    msix_packaged: bool,
    dev_extension_ids_env: Option<&str>,
    mut write_windows_registry: FReg,
) -> io::Result<RegistrationReport>
where
    FReg: FnMut(&str, &str) -> io::Result<()>,
{
    if platform == NativeMessagingPlatform::Windows && msix_packaged {
        // Microsoft Store MSIX packages virtualize HKCU writes into a private container hive
        // invisible to external browsers unless the Store-restricted `unvirtualizedResources`
        // capability is declared. Skip virtualized HKCU writes explicitly rather than reporting a
        // false registration success.
        warn!(
            host = HOST_NAME,
            "Skipping Windows HKCU Native Messaging Host registration for Microsoft Store (MSIX) build: MSIX virtualizes HKCU registry writes away from external browsers without the restricted unvirtualizedResources capability"
        );
        return Ok(RegistrationReport {
            host_executable_path: None,
            used_fallback_script: false,
            skipped_msix_virtualized: true,
            written_manifests: Vec::new(),
            written_registry_keys: Vec::new(),
        });
    }

    let (host_executable_path, used_fallback_script) =
        prepare_host_executable(platform, user_dir, cli_target)?;
    let extension_ids = resolve_allowed_extension_ids(dev_extension_ids_env);
    let host_path_str = host_executable_path.to_string_lossy();
    let manifest_json = build_manifest_json(&extension_ids, &host_path_str)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let mut written_manifests = Vec::new();
    let mut written_registry_keys = Vec::new();

    match platform {
        NativeMessagingPlatform::Windows => {
            let manifest_path = user_dir.join(MANIFEST_FILE_NAME);
            OneFilePersist::new(manifest_path.clone()).save_bytes(manifest_json.as_bytes())?;
            let manifest_abs = if manifest_path.is_absolute() {
                manifest_path.clone()
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&manifest_path))
                    .unwrap_or_else(|_| manifest_path.clone())
            };
            let manifest_reg_value = strip_windows_verbatim_prefix(&manifest_abs.to_string_lossy());
            written_manifests.push(manifest_path);

            for &key_path in WINDOWS_REGISTRY_KEYS {
                match write_windows_registry(key_path, &manifest_reg_value) {
                    Ok(()) => written_registry_keys.push(key_path.to_owned()),
                    Err(error) => {
                        warn!(
                            key = key_path,
                            %error,
                            "Failed to register Windows Native Messaging Host registry key"
                        );
                    }
                }
            }
        }
        NativeMessagingPlatform::Macos | NativeMessagingPlatform::Linux => {
            for dir in platform.unix_manifest_dirs(home_dir) {
                let Some(parent) = dir.parent() else {
                    continue;
                };
                if !parent.is_dir() {
                    continue;
                }
                if let Err(error) = fs::create_dir_all(&dir) {
                    warn!(
                        dir = %dir.display(),
                        %error,
                        "Failed to create NativeMessagingHosts directory"
                    );
                    continue;
                }
                let manifest_path = dir.join(MANIFEST_FILE_NAME);
                match OneFilePersist::new(manifest_path.clone())
                    .save_bytes(manifest_json.as_bytes())
                {
                    Ok(()) => written_manifests.push(manifest_path),
                    Err(error) => {
                        warn!(
                            path = %manifest_path.display(),
                            %error,
                            "Failed to write Native Messaging Host manifest"
                        );
                    }
                }
            }
        }
    }

    Ok(RegistrationReport {
        host_executable_path: Some(host_executable_path),
        used_fallback_script,
        skipped_msix_virtualized: false,
        written_manifests,
        written_registry_keys,
    })
}

fn current_os_is_msix_packaged() -> bool {
    #[cfg(windows)]
    {
        crosspaste_platform::windows_env::has_package_identity()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn write_current_os_windows_registry(key_path: &str, manifest_path: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        crosspaste_platform::windows_env::write_hkcu_string(key_path, "", manifest_path)
    }
    #[cfg(not(windows))]
    {
        let _ = (key_path, manifest_path);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows registry is only available on Windows",
        ))
    }
}

/// Manages Native Messaging Host manifest registration, `native-host-state.json` publication,
/// and same-machine extension conflict detection for a running CrossPaste desktop instance.
pub struct NativeMessagingHostService {
    user_dir: PathBuf,
    dev_pointer_dir: Option<PathBuf>,
    cloud_session: Arc<CloudSession>,
    config_manager: Arc<ConfigManager>,
    poll_interval: Duration,
    conflict_tx: watch::Sender<Option<ExtensionConflictEvent>>,
    state_written: Mutex<bool>,
    observer_task: Mutex<Option<JoinHandle<()>>>,
    register_task: Mutex<Option<JoinHandle<()>>>,
}

impl NativeMessagingHostService {
    pub fn new(
        user_dir: PathBuf,
        dev_pointer_dir: Option<PathBuf>,
        cloud_session: Arc<CloudSession>,
        config_manager: Arc<ConfigManager>,
    ) -> Arc<Self> {
        Self::with_poll_interval(
            user_dir,
            dev_pointer_dir,
            cloud_session,
            config_manager,
            EXTENSION_CONFLICT_POLL_INTERVAL,
        )
    }

    pub(crate) fn with_poll_interval(
        user_dir: PathBuf,
        dev_pointer_dir: Option<PathBuf>,
        cloud_session: Arc<CloudSession>,
        config_manager: Arc<ConfigManager>,
        poll_interval: Duration,
    ) -> Arc<Self> {
        let (conflict_tx, _) = watch::channel(None);
        Arc::new(Self {
            user_dir,
            dev_pointer_dir,
            cloud_session,
            config_manager,
            poll_interval,
            conflict_tx,
            state_written: Mutex::new(false),
            observer_task: Mutex::new(None),
            register_task: Mutex::new(None),
        })
    }

    pub fn state_file_path(&self) -> PathBuf {
        self.user_dir.join(STATE_FILE_NAME)
    }

    pub fn dev_state_file_path(&self) -> Option<PathBuf> {
        self.dev_pointer_dir
            .as_ref()
            .map(|dir| dir.join(DEV_STATE_FILE_NAME))
    }

    pub fn extension_status_dirs(&self) -> Vec<PathBuf> {
        let mut out = vec![self.user_dir.join(EXTENSION_STATUS_DIR_NAME)];
        if let Some(dev_dir) = &self.dev_pointer_dir {
            out.push(dev_dir.join(DEV_EXTENSION_STATUS_DIR_NAME));
        }
        out
    }

    /// Computes the current [`NativeHostState`] from live `CloudSession` and `ConfigManager`.
    pub fn current_state(&self) -> NativeHostState {
        let snapshot = self.cloud_session.current_snapshot();
        let cloud_sync_enabled = self.config_manager.current().sync.is_cloud_sync_active();
        native_host_state_from_runtime(std::process::id(), &snapshot, cloud_sync_enabled)
    }

    /// Returns the currently active same-machine extension conflict, if any.
    pub fn current_extension_conflict(&self) -> Option<ExtensionConflictEvent> {
        self.conflict_tx.borrow().clone()
    }

    /// Subscribes to live same-machine extension conflict transitions.
    pub fn subscribe_extension_conflict(&self) -> watch::Receiver<Option<ExtensionConflictEvent>> {
        self.conflict_tx.subscribe()
    }

    /// Publishes initial `native-host-state.json`, optionally registers OS browser manifests
    /// (on GUI launch), and starts reactive state + conflict observation.
    pub fn start(self: &Arc<Self>, register_manifests: bool) {
        let initial = self.current_state();
        let initial_written = self.write_state_files(&initial).then_some(initial);

        if register_manifests {
            let user_dir = self.user_dir.clone();
            let mut reg_slot = lock(&self.register_task);
            if let Some(prev) = reg_slot.take() {
                prev.abort();
            }
            *reg_slot = Some(tokio::task::spawn_blocking(move || {
                register_current_platform(&user_dir);
            }));
        }

        let mut obs_slot = lock(&self.observer_task);
        if obs_slot.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let this = Arc::clone(self);
        *obs_slot = Some(tokio::spawn(async move {
            this.run_observer_loop(initial_written).await;
        }));
    }

    /// Stops background tasks and deletes `native-host-state.json` (and any dev mirror) written by
    /// this instance so connected bridges disconnect immediately.
    pub async fn stop(&self) {
        let handles = [
            lock(&self.observer_task).take(),
            lock(&self.register_task).take(),
        ];
        for handle in handles.into_iter().flatten() {
            handle.abort();
            let _ = handle.await;
        }
        self.remove_state_files();
        self.conflict_tx.send_replace(None);
    }

    /// Atomically publishes `state` to the primary state file (and dev pointer mirror if active).
    /// Returns `true` only when every target file wrote cleanly so failed writes are retried.
    fn write_state_files(&self, state: &NativeHostState) -> bool {
        let primary = self.state_file_path();
        let mut all_ok = true;
        if let Err(error) = write_restricted_json_atomic(&primary, state) {
            all_ok = false;
            warn!(
                path = %primary.display(),
                %error,
                "Failed to write native-host-state.json; will retry"
            );
        } else {
            *lock(&self.state_written) = true;
        }
        if let Some(dev_path) = self.dev_state_file_path() {
            if let Err(error) = write_restricted_json_atomic(&dev_path, state) {
                all_ok = false;
                warn!(
                    path = %dev_path.display(),
                    %error,
                    "Failed to write dev native-host-state mirror; will retry"
                );
            } else {
                *lock(&self.state_written) = true;
            }
        }
        all_ok
    }

    fn remove_state_files(&self) {
        let mut written = lock(&self.state_written);
        if !*written {
            return;
        }
        *written = false;
        drop(written);

        delete_quietly(&self.state_file_path());
        if let Some(dev_path) = self.dev_state_file_path() {
            delete_quietly(&dev_path);
        }
    }

    async fn run_observer_loop(self: Arc<Self>, mut last_written: Option<NativeHostState>) {
        let mut session_rx = self.cloud_session.subscribe();
        let mut config_rx = self.config_manager.subscribe();
        let mut poll_tick = tokio::time::interval(self.poll_interval);
        poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            let live_state = {
                let snapshot = session_rx.borrow_and_update().clone();
                let cfg_enabled = config_rx.borrow_and_update().1.sync.is_cloud_sync_active();
                native_host_state_from_runtime(std::process::id(), &snapshot, cfg_enabled)
            };
            if last_written.as_ref() != Some(&live_state) && self.write_state_files(&live_state) {
                last_written = Some(live_state.clone());
            }

            self.refresh_extension_conflict(&live_state);

            tokio::select! {
                res = session_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
                res = config_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
                _ = poll_tick.tick() => {}
            }
        }
    }

    pub(crate) fn refresh_extension_conflict(&self, desktop_state: &NativeHostState) {
        self.refresh_extension_conflict_with(desktop_state, is_process_alive);
    }

    pub(crate) fn refresh_extension_conflict_with<FAlive>(
        &self,
        desktop_state: &NativeHostState,
        is_alive: FAlive,
    ) where
        FAlive: Fn(u32) -> bool,
    {
        let mut active_conflicts: Vec<ExtensionConflictEvent> = Vec::new();
        for dir in self.extension_status_dirs() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Some(report) = read_extension_status_report(&path) else {
                    continue;
                };
                if !is_alive(report.bridge_pid) {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                if let Some(event) = evaluate_extension_conflict(desktop_state, &report) {
                    active_conflicts.push(event);
                }
            }
        }

        // Deterministic aggregation across multiple simultaneous browser connections: prefer
        // lexicographically stable identity, breaking ties by most recent report timestamp.
        active_conflicts.sort_by(|a, b| {
            a.extension_id
                .cmp(&b.extension_id)
                .then_with(|| a.account_fingerprint.cmp(&b.account_fingerprint))
                .then_with(|| b.reported_at_ms.cmp(&a.reported_at_ms))
        });
        let detected = active_conflicts.into_iter().next();

        let previous = self.conflict_tx.borrow().clone();
        if previous != detected {
            let identity_changed = previous
                .as_ref()
                .map(|e| (&e.extension_id, &e.account_fingerprint))
                != detected
                    .as_ref()
                    .map(|e| (&e.extension_id, &e.account_fingerprint));
            if identity_changed {
                match (&previous, &detected) {
                    (_, Some(event)) => {
                        warn!(
                            extension_id = event.extension_id.as_deref().unwrap_or("unknown"),
                            account_fingerprint =
                                event.account_fingerprint.as_deref().unwrap_or("none"),
                            "Same-machine Chrome extension also has cloud clipboard sync enabled; duplicate uploads may occur unless extension pauses capture"
                        );
                    }
                    (Some(_), None) => {
                        info!(
                            "Same-machine Chrome extension cloud clipboard sync conflict cleared"
                        );
                    }
                    (None, None) => {}
                }
            }
            self.conflict_tx.send_replace(detected);
        }
    }
}

impl Drop for NativeMessagingHostService {
    fn drop(&mut self) {
        if let Some(handle) = lock(&self.observer_task).take() {
            handle.abort();
        }
        if let Some(handle) = lock(&self.register_task).take() {
            handle.abort();
        }
        self.remove_state_files();
    }
}

fn register_current_platform(user_dir: &Path) {
    let Some(platform) = NativeMessagingPlatform::current() else {
        return;
    };
    let home = match paths::home_dir() {
        Ok(home) => home,
        Err(error) => {
            warn!(%error, "Skipping Native Messaging Host registration: home directory unavailable");
            return;
        }
    };
    let msix_packaged = current_os_is_msix_packaged();
    let cli_target = (!msix_packaged)
        .then(resolve_native_messaging_cli_target)
        .flatten();
    let dev_env = std::env::var(DEV_CHROME_EXTENSION_IDS_ENV).ok();
    match register_host_for_platform(
        platform,
        &home,
        user_dir,
        cli_target,
        msix_packaged,
        dev_env.as_deref(),
        write_current_os_windows_registry,
    ) {
        Ok(report) if report.skipped_msix_virtualized => {}
        Ok(report) => {
            info!(
                host = HOST_NAME,
                executable = %report
                    .host_executable_path
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                fallback = report.used_fallback_script,
                manifests = report.written_manifests.len(),
                registry_keys = report.written_registry_keys.len(),
                "Native Messaging Host registered"
            );
        }
        Err(error) => {
            warn!(
                host = HOST_NAME,
                %error,
                "Failed to register Native Messaging Host"
            );
        }
    }
}

fn delete_quietly(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        warn!(path = %path.display(), %error, "Failed to remove native host state file");
    }
}
