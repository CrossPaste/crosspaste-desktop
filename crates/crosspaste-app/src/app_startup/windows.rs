//! Windows launch-at-login backend (MSIX `StartupTask` + `HKCU\...\Run` registry).

use std::io;
use std::path::{Path, PathBuf};

use crosspaste_core::app_info::APP_NAME;

#[cfg(windows)]
use super::LaunchAtLoginBlockedReason;
use super::{LaunchAtLoginSyncOutcome, MINIMIZE_ARG};

/// Microsoft Store Package Family Name used by legacy `HKCU\...\Run` entries.
pub const WINDOWS_STORE_PFN: &str = "ShenzhenCompileFutureTech.CrossPaste_gphsk9mrjnczc";
const WINDOWS_STORE_PACKAGE_NAME_PREFIX: &str = "shenzhencompilefuturetech.crosspaste_";
const WINDOWS_STORE_PUBLISHER_ID_SUFFIX: &str = "_gphsk9mrjnczc";
/// MSIX `desktop:StartupTask` TaskId declared in `apps/windows/packaging/msix/AppxManifest.xml.template`.
pub const WINDOWS_STORE_STARTUP_TASK_ID: &str = "CrossPasteStartupTask";
/// HKCU registry subkey for per-user Windows login startup entries.
pub const WINDOWS_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn should_push_store_startup_enable(
    is_first_launch: bool,
    has_legacy_run: bool,
    configured_enabled: bool,
) -> bool {
    (is_first_launch || has_legacy_run) && configured_enabled
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(super) fn reconcile_store_startup_with(
    configured_enabled: bool,
    is_first_launch: bool,
    has_legacy_run: bool,
    enable_task: impl FnOnce() -> LaunchAtLoginSyncOutcome,
    query_task_enabled: impl FnOnce() -> io::Result<bool>,
    remove_legacy_run: impl FnOnce(),
) -> LaunchAtLoginSyncOutcome {
    if should_push_store_startup_enable(is_first_launch, has_legacy_run, configured_enabled) {
        let outcome = enable_task();
        // Only remove the legacy Store Run entry once WinRT returns an authoritative state
        // (enabled or explicitly blocked by user/policy). On a transient WinRT error
        // (`effective_enabled.is_none()`), keep the legacy entry so the next startup retries.
        if has_legacy_run && outcome.effective_enabled.is_some() {
            remove_legacy_run();
        }
        return outcome;
    }
    if has_legacy_run {
        remove_legacy_run();
    }
    match query_task_enabled() {
        Ok(actual_enabled) => LaunchAtLoginSyncOutcome {
            requested_enabled: configured_enabled,
            effective_enabled: Some(actual_enabled),
            blocked_reason: None,
            error: None,
        },
        Err(error) => {
            tracing::error!(
                %error,
                "Failed to query Windows MSIX StartupTask state on startup"
            );
            LaunchAtLoginSyncOutcome::failed(
                configured_enabled,
                None,
                format!("Failed to query Windows MSIX StartupTask state: {error}"),
            )
        }
    }
}

fn is_windows_drive_prefix(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_crosspaste_store_package_dir(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    lower.starts_with(WINDOWS_STORE_PACKAGE_NAME_PREFIX)
        && lower.ends_with(WINDOWS_STORE_PUBLISHER_ID_SUFFIX)
}

/// Returns whether `exe_path` looks like a Microsoft Store packaged install under a WindowsApps
/// package volume (default `<Drive>:\Program Files\WindowsApps`, secondary volume
/// `<Drive>:\WindowsApps`, or any `WindowsApps\<CrossPastePackageFullName>` directory).
pub fn is_windows_microsoft_store_path(exe_path: &Path) -> bool {
    let raw = exe_path.to_string_lossy();
    let normalized = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let segments: Vec<&str> = normalized
        .split(['\\', '/'])
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.len() >= 2 && is_windows_drive_prefix(segments[0]) {
        if segments[1].eq_ignore_ascii_case("WindowsApps") {
            return true;
        }
        if segments.len() >= 3
            && segments[1].eq_ignore_ascii_case("Program Files")
            && segments[2].eq_ignore_ascii_case("WindowsApps")
        {
            return true;
        }
    }
    segments.windows(2).any(|pair| {
        pair[0].eq_ignore_ascii_case("WindowsApps") && is_crosspaste_store_package_dir(pair[1])
    })
}

fn extract_windows_run_exe_path(command: &str) -> &str {
    let trimmed = command.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("");
    }
    // Unquoted command lines (such as legacy Kotlin entries or paths containing `Program Files`)
    // may contain spaces before `.exe`; stop at the `.exe` boundary when present.
    let lower = trimmed.to_ascii_lowercase();
    if let Some(exe_idx) = lower.find(".exe") {
        let end = exe_idx + ".exe".len();
        if end == trimmed.len() || trimmed.as_bytes()[end].is_ascii_whitespace() {
            return &trimmed[..end];
        }
    }
    trimmed
}

/// Returns whether an `HKCU\...\Run` value points to a legacy Microsoft Store startup entry
/// (`explorer.exe shell:appsFolder\<PFN>!...` or a Store package binary under `WindowsApps` on
/// any install volume).
pub fn is_legacy_windows_store_run_value(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let legacy_aumid_prefix = format!(
        r"shell:appsfolder\{}!",
        WINDOWS_STORE_PFN.to_ascii_lowercase()
    );
    if lower.contains(&legacy_aumid_prefix) {
        return true;
    }
    let exe_part = extract_windows_run_exe_path(trimmed);
    is_windows_microsoft_store_path(Path::new(exe_part))
}

/// Formats the `REG_SZ` value stored under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
/// for non-Store Windows installs (`"<exe>" --minimize`). Packaged Microsoft Store builds use the
/// MSIX `windows.startupTask` extension instead of `HKCU\...\Run` and return `None`.
pub fn format_windows_startup_command(exe_path: &Path, is_microsoft_store: bool) -> Option<String> {
    if is_microsoft_store {
        None
    } else {
        Some(format!("\"{}\" {MINIMIZE_ARG}", exe_path.display()))
    }
}

/// Windows login startup manager: uses MSIX `Windows.ApplicationModel.StartupTask` for packaged
/// Microsoft Store builds (while cleaning up legacy Store `HKCU\...\Run` entries) and per-user
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` for standalone/installer builds.
pub struct WindowsAppStartUpService {
    #[cfg_attr(not(windows), allow(dead_code))]
    subkey: String,
    #[cfg_attr(not(windows), allow(dead_code))]
    value_name: String,
    executable_path: PathBuf,
    is_microsoft_store: bool,
}

impl WindowsAppStartUpService {
    pub fn new(executable_path: impl Into<PathBuf>, is_microsoft_store: bool) -> Self {
        Self::with_registry_target(
            WINDOWS_RUN_SUBKEY,
            APP_NAME,
            executable_path,
            is_microsoft_store,
        )
    }

    pub fn with_registry_target(
        subkey: impl Into<String>,
        value_name: impl Into<String>,
        executable_path: impl Into<PathBuf>,
        is_microsoft_store: bool,
    ) -> Self {
        Self {
            subkey: subkey.into(),
            value_name: value_name.into(),
            executable_path: executable_path.into(),
            is_microsoft_store,
        }
    }

    pub fn for_current_app() -> io::Result<Self> {
        let executable_path = std::env::current_exe()?;
        #[cfg(windows)]
        let is_microsoft_store =
            win_reg::has_package_identity() || is_windows_microsoft_store_path(&executable_path);
        #[cfg(not(windows))]
        let is_microsoft_store = is_windows_microsoft_store_path(&executable_path);
        Ok(Self::new(executable_path, is_microsoft_store))
    }

    pub fn expected_reg_value(&self) -> Option<String> {
        format_windows_startup_command(&self.executable_path, self.is_microsoft_store)
    }

    pub fn startup_task_id(&self) -> Option<&'static str> {
        self.is_microsoft_store
            .then_some(WINDOWS_STORE_STARTUP_TASK_ID)
    }

    pub fn follow_config(&self, enable_auto_start_up: bool) {
        let _ = self.follow_config_checked(enable_auto_start_up);
    }

    pub fn follow_config_checked(&self, enable_auto_start_up: bool) -> LaunchAtLoginSyncOutcome {
        if enable_auto_start_up {
            self.make_auto_start_up_checked()
        } else {
            self.remove_auto_start_up_checked()
        }
    }

    /// Reconciles launch-at-login on application startup.
    ///
    /// For packaged Microsoft Store builds, probes for any legacy Store `HKCU\...\Run` entry,
    /// enables `StartupTask` once on brand-new first launch or legacy-Run migration when
    /// `configured_enabled` is `true` (deferring legacy Run deletion until WinRT returns an
    /// authoritative state so transient errors retry on the next startup), and otherwise treats
    /// the current OS `StartupTask` state as authoritative without overwriting changes made in
    /// Windows Settings or Task Manager.
    #[cfg(windows)]
    pub fn sync_on_startup(
        &self,
        configured_enabled: bool,
        is_first_launch: bool,
    ) -> LaunchAtLoginSyncOutcome {
        if let Some(task_id) = self.startup_task_id() {
            let has_legacy_run = self.has_legacy_store_run_entry();
            return reconcile_store_startup_with(
                configured_enabled,
                is_first_launch,
                has_legacy_run,
                || self.enable_store_startup_task(task_id),
                || win_startup_task::is_startup_task_enabled(task_id),
                || {
                    let _ = self.cleanup_legacy_store_run_entry();
                },
            );
        }
        self.follow_config_checked(configured_enabled)
    }

    #[cfg(not(windows))]
    pub fn sync_on_startup(
        &self,
        configured_enabled: bool,
        _is_first_launch: bool,
    ) -> LaunchAtLoginSyncOutcome {
        LaunchAtLoginSyncOutcome::applied(configured_enabled)
    }

    #[cfg(windows)]
    fn has_legacy_store_run_entry(&self) -> bool {
        match win_reg::read_hkcu_string(&self.subkey, &self.value_name) {
            Ok(Some(existing)) => is_legacy_windows_store_run_value(&existing),
            Ok(None) => false,
            Err(error) => {
                tracing::error!(
                    subkey = %self.subkey,
                    value_name = %self.value_name,
                    %error,
                    "Failed to inspect HKCU Run registry value for legacy Store entry"
                );
                false
            }
        }
    }

    /// Queries the current live OS auto-startup state (`None` when querying fails).
    #[cfg(windows)]
    pub fn query_os_auto_start_up(&self) -> Option<bool> {
        if let Some(task_id) = self.startup_task_id() {
            return win_startup_task::is_startup_task_enabled(task_id).ok();
        }
        let expected = self.expected_reg_value()?;
        match win_reg::read_hkcu_string(&self.subkey, &self.value_name) {
            Ok(Some(value)) => Some(value.trim().eq_ignore_ascii_case(&expected)),
            Ok(None) => Some(false),
            Err(_) => None,
        }
    }

    #[cfg(not(windows))]
    pub fn query_os_auto_start_up(&self) -> Option<bool> {
        None
    }

    /// Removes legacy Microsoft Store `HKCU\...\Run` entries left by 2.x/3.0.0 builds without
    /// touching an unrelated standalone installer's Run entry. Returns `true` when a legacy Store
    /// entry was present and successfully removed.
    #[cfg(windows)]
    pub(super) fn cleanup_legacy_store_run_entry(&self) -> bool {
        match win_reg::read_hkcu_string(&self.subkey, &self.value_name) {
            Ok(Some(existing)) if is_legacy_windows_store_run_value(&existing) => {
                tracing::info!(
                    subkey = %self.subkey,
                    value_name = %self.value_name,
                    "Removing legacy Microsoft Store Run registry entry"
                );
                if let Err(error) = win_reg::delete_hkcu_value(&self.subkey, &self.value_name) {
                    tracing::error!(
                        subkey = %self.subkey,
                        value_name = %self.value_name,
                        %error,
                        "Failed to remove legacy Microsoft Store Run registry entry"
                    );
                    false
                } else {
                    true
                }
            }
            Ok(_) => false,
            Err(error) => {
                tracing::error!(
                    subkey = %self.subkey,
                    value_name = %self.value_name,
                    %error,
                    "Failed to inspect HKCU Run registry value for legacy Store cleanup"
                );
                false
            }
        }
    }

    #[cfg(windows)]
    fn enable_store_startup_task(&self, task_id: &str) -> LaunchAtLoginSyncOutcome {
        match win_startup_task::enable_startup_task(task_id) {
            Ok(
                win_startup_task::StartupTaskStateKind::Enabled
                | win_startup_task::StartupTaskStateKind::EnabledByPolicy,
            ) => {
                tracing::info!(task_id, "Enabled Windows MSIX StartupTask");
                LaunchAtLoginSyncOutcome::applied(true)
            }
            Ok(win_startup_task::StartupTaskStateKind::DisabledByUser) => {
                tracing::warn!(
                    task_id,
                    "Windows MSIX StartupTask is disabled by user in Windows Settings or Task Manager"
                );
                LaunchAtLoginSyncOutcome::blocked(
                    true,
                    false,
                    LaunchAtLoginBlockedReason::DisabledByUser,
                )
            }
            Ok(win_startup_task::StartupTaskStateKind::DisabledByPolicy) => {
                tracing::warn!(
                    task_id,
                    "Windows MSIX StartupTask is disabled by system policy"
                );
                LaunchAtLoginSyncOutcome::blocked(
                    true,
                    false,
                    LaunchAtLoginBlockedReason::DisabledByPolicy,
                )
            }
            Ok(win_startup_task::StartupTaskStateKind::Disabled) => {
                tracing::warn!(
                    task_id,
                    "Windows MSIX StartupTask remained disabled after RequestEnableAsync"
                );
                LaunchAtLoginSyncOutcome::failed(
                    true,
                    Some(false),
                    "Windows did not enable launch at startup for CrossPaste.",
                )
            }
            Err(error) => {
                tracing::error!(
                    task_id,
                    %error,
                    "Failed to enable Windows MSIX StartupTask"
                );
                LaunchAtLoginSyncOutcome::failed(
                    true,
                    None,
                    format!("Failed to enable Windows launch at startup: {error}"),
                )
            }
        }
    }

    #[cfg(windows)]
    pub fn is_auto_start_up(&self) -> bool {
        if let Some(task_id) = self.startup_task_id() {
            return match win_startup_task::is_startup_task_enabled(task_id) {
                Ok(enabled) => enabled,
                Err(error) => {
                    tracing::error!(
                        task_id,
                        %error,
                        "Failed to query Windows MSIX StartupTask state"
                    );
                    false
                }
            };
        }
        let Some(expected) = self.expected_reg_value() else {
            return false;
        };
        match win_reg::read_hkcu_string(&self.subkey, &self.value_name) {
            Ok(Some(value)) => value.trim().eq_ignore_ascii_case(&expected),
            Ok(None) => false,
            Err(error) => {
                tracing::error!(
                    subkey = %self.subkey,
                    value_name = %self.value_name,
                    %error,
                    "Failed to query Windows auto startup registry value"
                );
                false
            }
        }
    }

    #[cfg(not(windows))]
    pub fn is_auto_start_up(&self) -> bool {
        false
    }

    #[cfg(windows)]
    pub fn make_auto_start_up(&self) {
        let _ = self.make_auto_start_up_checked();
    }

    #[cfg(windows)]
    pub fn make_auto_start_up_checked(&self) -> LaunchAtLoginSyncOutcome {
        if let Some(task_id) = self.startup_task_id() {
            let outcome = self.enable_store_startup_task(task_id);
            if outcome.effective_enabled.is_some() {
                let _ = self.cleanup_legacy_store_run_entry();
            }
            return outcome;
        }
        if self.is_auto_start_up() {
            return LaunchAtLoginSyncOutcome::applied(true);
        }
        let Some(value) = self.expected_reg_value() else {
            return LaunchAtLoginSyncOutcome::applied(true);
        };
        tracing::info!(
            subkey = %self.subkey,
            value_name = %self.value_name,
            value = %value,
            "Make Windows auto startup"
        );
        if let Err(error) = win_reg::write_hkcu_string(&self.subkey, &self.value_name, &value) {
            tracing::error!(
                subkey = %self.subkey,
                value_name = %self.value_name,
                %error,
                "Failed to make Windows auto startup"
            );
            return LaunchAtLoginSyncOutcome::failed(
                true,
                None,
                format!("Failed to enable Windows launch at startup: {error}"),
            );
        }
        LaunchAtLoginSyncOutcome::applied(true)
    }

    #[cfg(not(windows))]
    pub fn make_auto_start_up(&self) {}

    #[cfg(not(windows))]
    pub fn make_auto_start_up_checked(&self) -> LaunchAtLoginSyncOutcome {
        LaunchAtLoginSyncOutcome::applied(true)
    }

    #[cfg(windows)]
    pub fn remove_auto_start_up(&self) {
        let _ = self.remove_auto_start_up_checked();
    }

    #[cfg(windows)]
    pub fn remove_auto_start_up_checked(&self) -> LaunchAtLoginSyncOutcome {
        if let Some(task_id) = self.startup_task_id() {
            let _ = self.cleanup_legacy_store_run_entry();
            return match win_startup_task::disable_startup_task(task_id) {
                Ok(win_startup_task::StartupTaskStateKind::EnabledByPolicy) => {
                    tracing::warn!(
                        task_id,
                        "Windows MSIX StartupTask is enforced enabled by system policy"
                    );
                    LaunchAtLoginSyncOutcome::blocked(
                        false,
                        true,
                        LaunchAtLoginBlockedReason::EnabledByPolicy,
                    )
                }
                Ok(win_startup_task::StartupTaskStateKind::Enabled) => {
                    tracing::warn!(
                        task_id,
                        "Windows MSIX StartupTask remained enabled after Disable"
                    );
                    LaunchAtLoginSyncOutcome::failed(
                        false,
                        Some(true),
                        "Windows did not disable launch at startup for CrossPaste.",
                    )
                }
                Ok(_) => {
                    tracing::info!(task_id, "Disabled Windows MSIX StartupTask");
                    LaunchAtLoginSyncOutcome::applied(false)
                }
                Err(error) => {
                    tracing::error!(
                        task_id,
                        %error,
                        "Failed to disable Windows MSIX StartupTask"
                    );
                    LaunchAtLoginSyncOutcome::failed(
                        false,
                        None,
                        format!("Failed to disable Windows launch at startup: {error}"),
                    )
                }
            };
        }
        // Delete any existing entry under `value_name`, including legacy Kotlin Run entries whose
        // command line did not pass `--minimize` or quotes.
        match win_reg::read_hkcu_string(&self.subkey, &self.value_name) {
            Ok(None) => return LaunchAtLoginSyncOutcome::applied(false),
            Ok(Some(_)) => {}
            Err(error) => {
                tracing::error!(
                    subkey = %self.subkey,
                    value_name = %self.value_name,
                    %error,
                    "Failed to inspect Windows auto startup registry value before removal"
                );
            }
        }
        tracing::info!(
            subkey = %self.subkey,
            value_name = %self.value_name,
            "Remove Windows auto startup"
        );
        if let Err(error) = win_reg::delete_hkcu_value(&self.subkey, &self.value_name) {
            tracing::error!(
                subkey = %self.subkey,
                value_name = %self.value_name,
                %error,
                "Failed to remove Windows auto startup"
            );
            return LaunchAtLoginSyncOutcome::failed(
                false,
                None,
                format!("Failed to disable Windows launch at startup: {error}"),
            );
        }
        LaunchAtLoginSyncOutcome::applied(false)
    }

    #[cfg(not(windows))]
    pub fn remove_auto_start_up(&self) {}

    #[cfg(not(windows))]
    pub fn remove_auto_start_up_checked(&self) -> LaunchAtLoginSyncOutcome {
        LaunchAtLoginSyncOutcome::applied(false)
    }
}

#[cfg(windows)]
use crosspaste_platform::windows_env as win_reg;
#[cfg(windows)]
use crosspaste_platform::windows_startup_task as win_startup_task;
