//! Launch-at-login service, ported from Kotlin `DesktopAppStartUpService` / `MacAppStartUpService` /
//! `WindowsAppStartUpService` / `LinuxAppStartUpService`.
//!
//! Only interactive GUI sessions invoke this service (Kotlin guards `followConfig()` behind
//! `!headless`), and non-production (`debug_assertions`) builds are a no-op so development
//! never modifies the user's real macOS Login Items (`SMAppService.mainApp` / legacy
//! `~/Library/LaunchAgents`), Windows `HKCU\...\Run` / MSIX `StartupTask`, or Linux
//! `~/.config/autostart` entry.

mod linux;
mod macos;
mod windows;

#[cfg(test)]
mod tests;

use std::io;
use std::sync::{Mutex, OnceLock};

use crate::config::{AppConfig, ConfigManager};
use crate::state::StateManager;

pub use linux::{
    LINUX_AUTOSTART_FILE, LinuxAppStartUpService, LinuxPersistentExecutable,
    is_appimage_extract_and_run, resolve_linux_persistent_executable,
    resolve_linux_persistent_executable_info,
};
pub use macos::{MACOS_BUNDLE_ID, MacAppStartUpService};
pub use windows::{
    WINDOWS_RUN_SUBKEY, WINDOWS_STORE_PFN, WINDOWS_STORE_STARTUP_TASK_ID, WindowsAppStartUpService,
    format_windows_startup_command, is_legacy_windows_store_run_value,
    is_windows_microsoft_store_path,
};

pub(super) const MINIMIZE_ARG: &str = "--minimize";

static LAUNCH_AT_LOGIN_SYNC_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Reason the operating system refused a requested launch-at-login state transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAtLoginBlockedReason {
    /// Disabled by the user in Windows Settings > Apps > Startup or Task Manager.
    DisabledByUser,
    /// Disabled by system / Group Policy.
    DisabledByPolicy,
    /// Required enabled by system / Group Policy.
    EnabledByPolicy,
    /// Disabled or awaiting consent in macOS System Settings > General > Login Items & Extensions.
    RequiresApproval,
}

impl LaunchAtLoginBlockedReason {
    pub fn user_message(self) -> &'static str {
        match self {
            Self::DisabledByUser => {
                "Launch at startup is disabled in Windows Settings or Task Manager. Re-enable CrossPaste in Windows Settings > Apps > Startup."
            }
            Self::DisabledByPolicy => {
                "Launch at startup is disabled by your system administrator's policy."
            }
            Self::EnabledByPolicy => {
                "Launch at startup is required by your system administrator's policy and cannot be disabled here."
            }
            Self::RequiresApproval => {
                "Launch at startup is disabled or requires approval in macOS System Settings. Enable CrossPaste in System Settings > General > Login Items & Extensions."
            }
        }
    }
}

/// Result of synchronizing `enable_auto_start_up` with the OS launch-at-login backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchAtLoginSyncOutcome {
    pub requested_enabled: bool,
    /// Authoritative OS state when known (`None` if querying/updating failed with an OS error).
    pub effective_enabled: Option<bool>,
    pub blocked_reason: Option<LaunchAtLoginBlockedReason>,
    pub error: Option<String>,
}

impl LaunchAtLoginSyncOutcome {
    pub fn applied(enabled: bool) -> Self {
        Self {
            requested_enabled: enabled,
            effective_enabled: Some(enabled),
            blocked_reason: None,
            error: None,
        }
    }

    pub fn blocked(
        requested_enabled: bool,
        effective_enabled: bool,
        reason: LaunchAtLoginBlockedReason,
    ) -> Self {
        Self {
            requested_enabled,
            effective_enabled: Some(effective_enabled),
            blocked_reason: Some(reason),
            error: None,
        }
    }

    pub fn failed(
        requested_enabled: bool,
        effective_enabled: Option<bool>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            requested_enabled,
            effective_enabled,
            blocked_reason: None,
            error: Some(message.into()),
        }
    }

    /// Returns a user-facing rejection message when the OS did not apply `requested_enabled`.
    pub fn rejection_message(&self) -> Option<String> {
        if let Some(reason) = self.blocked_reason {
            return Some(reason.user_message().to_owned());
        }
        if let Some(err) = &self.error {
            return Some(err.clone());
        }
        if self.effective_enabled == Some(!self.requested_enabled) {
            return Some("Failed to update launch-at-startup state.".to_owned());
        }
        None
    }
}

/// Serializes OS launch-at-login startup reconciliation under `LAUNCH_AT_LOGIN_SYNC_LOCK`.
///
/// For OS-managed login items (macOS `SMAppService.mainApp` and packaged Windows Store MSIX
/// `StartupTask`), the OS state is authoritative on routine startups so user changes in System
/// Settings / Windows Settings / Task Manager are respected and reflected back into `config.json`;
/// the app only pushes `enable` automatically on brand-new first launches or when migrating away
/// from a legacy entry (`~/Library/LaunchAgents/<bundleID>.plist` on macOS or a legacy Store
/// `HKCU\...\Run` value on Windows).
pub fn sync_launch_at_login_on_startup(
    config_manager: &ConfigManager,
    is_first_launch: bool,
) -> LaunchAtLoginSyncOutcome {
    sync_launch_at_login_on_startup_with(config_manager, |configured_enabled| {
        match DesktopAppStartUpService::for_current_app() {
            Ok(startup) => startup.sync_on_startup(configured_enabled, is_first_launch),
            Err(error) => {
                tracing::warn!(%error, "Failed to update launch-at-login registration");
                LaunchAtLoginSyncOutcome::failed(
                    configured_enabled,
                    None,
                    format!("Failed to update launch-at-login registration: {error}"),
                )
            }
        }
    })
}

/// Synchronizes launch-at-login on startup while persisting macOS first-launch retry state in
/// `state.json`.
///
/// If a brand-new macOS first launch cannot obtain an authoritative `SMAppService.mainApp`
/// outcome (for example, when launched from a mounted DMG or App Translocation before moving
/// `CrossPaste.app` into `/Applications`), `state.platform.macos.pendingLoginItemRegistration`
/// is recorded as `true` so the next launch retries initial registration instead of treating
/// `NotRegistered` as a manual System Settings disable.
pub fn sync_launch_at_login_on_startup_with_state(
    config_manager: &ConfigManager,
    state_manager: &StateManager,
    is_first_launch: bool,
) -> LaunchAtLoginSyncOutcome {
    sync_launch_at_login_on_startup_with_state_using(
        config_manager,
        state_manager,
        is_first_launch,
        |configured_enabled, attempt_initial_enable| match DesktopAppStartUpService::for_current_app(
        ) {
            Ok(startup) => startup.sync_on_startup(configured_enabled, attempt_initial_enable),
            Err(error) => {
                tracing::warn!(%error, "Failed to update launch-at-login registration");
                LaunchAtLoginSyncOutcome::failed(
                    configured_enabled,
                    None,
                    format!("Failed to update launch-at-login registration: {error}"),
                )
            }
        },
    )
}

fn sync_launch_at_login_on_startup_with_state_using(
    config_manager: &ConfigManager,
    state_manager: &StateManager,
    is_first_launch: bool,
    apply: impl FnOnce(bool, bool) -> LaunchAtLoginSyncOutcome,
) -> LaunchAtLoginSyncOutcome {
    let pending_retry = state_manager
        .current()
        .platform
        .macos
        .pending_login_item_registration;
    let attempt_initial_enable = is_first_launch || pending_retry;
    let outcome = sync_launch_at_login_on_startup_with(config_manager, |configured_enabled| {
        apply(configured_enabled, attempt_initial_enable)
    });
    let next_pending =
        attempt_initial_enable && outcome.requested_enabled && outcome.effective_enabled.is_none();
    if next_pending != pending_retry
        && let Err(error) = state_manager.update(|st| {
            st.platform.macos.pending_login_item_registration = next_pending;
        })
    {
        tracing::warn!(
            next_pending,
            %error,
            "Failed to persist pending_login_item_registration state"
        );
    }
    outcome
}

/// Convenience wrapper for routine startup synchronization (`is_first_launch = false`).
pub fn sync_launch_at_login_from_config(
    config_manager: &ConfigManager,
) -> LaunchAtLoginSyncOutcome {
    sync_launch_at_login_on_startup(config_manager, false)
}

/// Performs a read-only OS launch-at-login check under `LAUNCH_AT_LOGIN_SYNC_LOCK` and reconciles
/// `config.json` when the OS reports an authoritative state that differs from `config.json`.
///
/// Never calls `register()` / `unregister()` or removes legacy plists; safe to invoke whenever
/// the Settings UI opens or returns to the foreground (for example, after the user approves
/// CrossPaste in macOS System Settings > General > Login Items & Extensions or toggles it in
/// Windows Settings > Apps > Startup).
pub fn reconcile_launch_at_login_from_os(config_manager: &ConfigManager) -> Option<bool> {
    reconcile_launch_at_login_from_os_with(config_manager, || {
        DesktopAppStartUpService::for_current_app()
            .ok()
            .and_then(|startup| startup.query_os_auto_start_up())
    })
}

/// State-aware variant of [`reconcile_launch_at_login_from_os`] that preserves a pending
/// first-launch macOS login-item retry (`state.platform.macos.pendingLoginItemRegistration`)
/// while the OS still reports unregistered (`false`) and the user's configured intent remains
/// `enable_auto_start_up = true`.
///
/// Once the OS reports `true` (e.g. the user manually enabled CrossPaste in System Settings) or
/// `enable_auto_start_up` is already `false`, the pending retry flag is cleared cleanly under
/// the same `LAUNCH_AT_LOGIN_SYNC_LOCK`.
pub fn reconcile_launch_at_login_from_os_with_state(
    config_manager: &ConfigManager,
    state_manager: &StateManager,
) -> Option<bool> {
    reconcile_launch_at_login_from_os_with_state_using(config_manager, state_manager, || {
        DesktopAppStartUpService::for_current_app()
            .ok()
            .and_then(|startup| startup.query_os_auto_start_up())
    })
}

fn reconcile_launch_at_login_from_os_with(
    config_manager: &ConfigManager,
    query_os: impl FnOnce() -> Option<bool>,
) -> Option<bool> {
    let _guard = LAUNCH_AT_LOGIN_SYNC_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let actual = query_os()?;
    if config_manager.current().general.enable_auto_start_up != actual
        && let Err(error) = config_manager.update(|cfg| {
            cfg.general.enable_auto_start_up = actual;
        })
    {
        tracing::warn!(
            actual,
            %error,
            "Failed to reconcile enable_auto_start_up with live OS launch-at-login state"
        );
    }
    Some(actual)
}

fn reconcile_launch_at_login_from_os_with_state_using(
    config_manager: &ConfigManager,
    state_manager: &StateManager,
    query_os: impl FnOnce() -> Option<bool>,
) -> Option<bool> {
    let _guard = LAUNCH_AT_LOGIN_SYNC_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let actual = query_os()?;
    let configured = config_manager.current().general.enable_auto_start_up;
    let pending_retry = state_manager
        .current()
        .platform
        .macos
        .pending_login_item_registration;
    if pending_retry && configured && !actual {
        // Brand-new first launch failed to register (e.g. from a mounted DMG / App Translocation)
        // and the next launch is scheduled to retry initial registration. Do not overwrite
        // `enable_auto_start_up = true` or clear the retry flag just because the OS still reports
        // `NotRegistered` (`false`) before the retry runs.
        return Some(actual);
    }
    if configured != actual
        && let Err(error) = config_manager.update(|cfg| {
            cfg.general.enable_auto_start_up = actual;
        })
    {
        tracing::warn!(
            actual,
            %error,
            "Failed to reconcile enable_auto_start_up with live OS launch-at-login state"
        );
    }
    if pending_retry
        && let Err(error) = state_manager.update(|st| {
            st.platform.macos.pending_login_item_registration = false;
        })
    {
        tracing::warn!(
            %error,
            "Failed to clear pending_login_item_registration after OS reconciliation"
        );
    }
    Some(actual)
}

fn sync_launch_at_login_on_startup_with(
    config_manager: &ConfigManager,
    apply: impl FnOnce(bool) -> LaunchAtLoginSyncOutcome,
) -> LaunchAtLoginSyncOutcome {
    let _guard = LAUNCH_AT_LOGIN_SYNC_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let enabled = config_manager.current().general.enable_auto_start_up;
    let outcome = apply(enabled);
    if let Some(actual) = outcome.effective_enabled
        && actual != enabled
        && let Err(error) = config_manager.update(|cfg| {
            cfg.general.enable_auto_start_up = actual;
        })
    {
        tracing::warn!(
            actual,
            %error,
            "Failed to reconcile enable_auto_start_up with OS launch-at-login state"
        );
    }
    outcome
}

/// Atomically applies an explicit user request to set `enable_auto_start_up` to
/// `requested_enabled`, serializing the OS update and `ConfigManager` persistence under
/// `LAUNCH_AT_LOGIN_SYNC_LOCK`.
///
/// When `apply_os` is `true`, the OS backend is invoked with the caller's explicit
/// `requested_enabled` before committing to `config_manager`:
/// - On success, `mutate_other_fields` and `cfg.general.enable_auto_start_up = requested_enabled`
///   are committed atomically under the lock.
/// - On OS rejection (e.g. `DisabledByUser` / `DisabledByPolicy` / `EnabledByPolicy`), only the
///   authoritative OS state (if known and differing) is reconciled into `config_manager`, without
///   partially committing other fields, and the returned outcome carries `rejection_message()`.
pub fn update_launch_at_login_atomically<F>(
    config_manager: &ConfigManager,
    requested_enabled: bool,
    apply_os: bool,
    mutate_other_fields: F,
) -> io::Result<(u64, AppConfig, LaunchAtLoginSyncOutcome)>
where
    F: FnOnce(&mut AppConfig) + Send,
{
    update_launch_at_login_atomically_with(
        config_manager,
        requested_enabled,
        apply_os,
        mutate_other_fields,
        || {
            DesktopAppStartUpService::for_current_app()
                .ok()
                .and_then(|startup| startup.query_os_auto_start_up())
        },
        |enabled| match DesktopAppStartUpService::for_current_app() {
            Ok(startup) => startup.follow_config_checked(enabled),
            Err(error) => {
                tracing::warn!(%error, "Failed to update launch-at-login registration");
                LaunchAtLoginSyncOutcome::failed(
                    enabled,
                    None,
                    format!("Failed to update launch-at-login registration: {error}"),
                )
            }
        },
    )
}

fn update_launch_at_login_atomically_with<F>(
    config_manager: &ConfigManager,
    requested_enabled: bool,
    apply_os: bool,
    mutate_other_fields: F,
    query_previous_os: impl FnOnce() -> Option<bool>,
    mut apply: impl FnMut(bool) -> LaunchAtLoginSyncOutcome,
) -> io::Result<(u64, AppConfig, LaunchAtLoginSyncOutcome)>
where
    F: FnOnce(&mut AppConfig) + Send,
{
    let _guard = LAUNCH_AT_LOGIN_SYNC_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let previous_enabled = config_manager.current().general.enable_auto_start_up;
    let rollback_target = if apply_os {
        query_previous_os().unwrap_or(previous_enabled)
    } else {
        previous_enabled
    };
    let outcome = if apply_os {
        apply(requested_enabled)
    } else {
        LaunchAtLoginSyncOutcome::applied(requested_enabled)
    };
    if outcome.rejection_message().is_some() {
        if let Some(actual) = outcome.effective_enabled
            && config_manager.current().general.enable_auto_start_up != actual
            && let Err(error) = config_manager.update(|cfg| {
                cfg.general.enable_auto_start_up = actual;
            })
        {
            tracing::warn!(
                actual,
                %error,
                "Failed to reconcile enable_auto_start_up with OS launch-at-login state"
            );
        }
        let (rev, cfg) = config_manager.current_with_revision();
        return Ok((rev, cfg, outcome));
    }
    match config_manager.update_with_revision(|cfg| {
        mutate_other_fields(cfg);
        cfg.general.enable_auto_start_up = requested_enabled;
    }) {
        Ok((rev, cfg)) => Ok((rev, cfg, outcome)),
        Err(persist_err) => {
            if apply_os && rollback_target != requested_enabled {
                let rollback = apply(rollback_target);
                if let Some(rollback_err) = rollback.rejection_message() {
                    tracing::error!(
                        requested_enabled,
                        rollback_target,
                        %persist_err,
                        %rollback_err,
                        "Failed to roll back OS launch-at-login state after config persistence failure"
                    );
                    return Err(io::Error::new(
                        persist_err.kind(),
                        format!(
                            "{persist_err} (also failed to roll back OS launch-at-login state to {rollback_target}: {rollback_err})"
                        ),
                    ));
                }
            }
            Err(persist_err)
        }
    }
}

/// Cross-platform wrapper matching Kotlin `DesktopAppStartUpService`.
///
/// Operations are gated by `is_production` (`!cfg!(debug_assertions)`) so debug builds never
/// touch OS login items.
pub struct DesktopAppStartUpService {
    is_production: bool,
    macos: Option<MacAppStartUpService>,
    windows: Option<WindowsAppStartUpService>,
    linux: Option<LinuxAppStartUpService>,
}

impl DesktopAppStartUpService {
    pub fn for_current_app() -> io::Result<Self> {
        if cfg!(debug_assertions) {
            return Ok(Self {
                is_production: false,
                macos: None,
                windows: None,
                linux: None,
            });
        }
        let macos = if cfg!(target_os = "macos") {
            Some(MacAppStartUpService::for_current_app()?)
        } else {
            None
        };
        let windows = if cfg!(windows) {
            Some(WindowsAppStartUpService::for_current_app()?)
        } else {
            None
        };
        let linux = if cfg!(target_os = "linux") {
            Some(LinuxAppStartUpService::for_current_app()?)
        } else {
            None
        };
        Ok(Self {
            is_production: true,
            macos,
            windows,
            linux,
        })
    }

    #[cfg(test)]
    fn with_macos(is_production: bool, macos: MacAppStartUpService) -> Self {
        Self {
            is_production,
            macos: Some(macos),
            windows: None,
            linux: None,
        }
    }

    #[cfg(all(test, windows))]
    fn with_windows(is_production: bool, windows: WindowsAppStartUpService) -> Self {
        Self {
            is_production,
            macos: None,
            windows: Some(windows),
            linux: None,
        }
    }

    #[cfg(test)]
    fn with_linux(is_production: bool, linux: LinuxAppStartUpService) -> Self {
        Self {
            is_production,
            macos: None,
            windows: None,
            linux: Some(linux),
        }
    }

    pub fn sync_on_startup(
        &self,
        configured_enabled: bool,
        is_first_launch: bool,
    ) -> LaunchAtLoginSyncOutcome {
        if !self.is_production {
            return LaunchAtLoginSyncOutcome::applied(configured_enabled);
        }
        if let Some(macos) = &self.macos {
            return macos.sync_on_startup(configured_enabled, is_first_launch);
        }
        if let Some(windows) = &self.windows {
            return windows.sync_on_startup(configured_enabled, is_first_launch);
        }
        if let Some(linux) = &self.linux {
            linux.follow_config(configured_enabled);
        }
        LaunchAtLoginSyncOutcome::applied(configured_enabled)
    }

    pub fn follow_config(&self, enable_auto_start_up: bool) {
        let _ = self.follow_config_checked(enable_auto_start_up);
    }

    pub fn follow_config_checked(&self, enable_auto_start_up: bool) -> LaunchAtLoginSyncOutcome {
        if !self.is_production {
            return LaunchAtLoginSyncOutcome::applied(enable_auto_start_up);
        }
        if let Some(macos) = &self.macos {
            return macos.follow_config_checked(enable_auto_start_up);
        }
        if let Some(windows) = &self.windows {
            return windows.follow_config_checked(enable_auto_start_up);
        }
        if let Some(linux) = &self.linux {
            linux.follow_config(enable_auto_start_up);
        }
        LaunchAtLoginSyncOutcome::applied(enable_auto_start_up)
    }

    pub fn query_os_auto_start_up(&self) -> Option<bool> {
        if !self.is_production {
            return None;
        }
        if let Some(macos) = &self.macos {
            return macos.query_os_auto_start_up();
        }
        if let Some(windows) = &self.windows {
            return windows.query_os_auto_start_up();
        }
        if let Some(linux) = &self.linux {
            return Some(linux.is_auto_start_up());
        }
        None
    }

    pub fn is_auto_start_up(&self) -> bool {
        if !self.is_production {
            return false;
        }
        self.macos
            .as_ref()
            .is_some_and(MacAppStartUpService::is_auto_start_up)
            || self
                .windows
                .as_ref()
                .is_some_and(WindowsAppStartUpService::is_auto_start_up)
            || self
                .linux
                .as_ref()
                .is_some_and(LinuxAppStartUpService::is_auto_start_up)
    }

    pub fn make_auto_start_up(&self) {
        if !self.is_production {
            return;
        }
        if let Some(macos) = &self.macos {
            macos.make_auto_start_up();
        }
        if let Some(windows) = &self.windows {
            windows.make_auto_start_up();
        }
        if let Some(linux) = &self.linux {
            linux.make_auto_start_up();
        }
    }

    pub fn remove_auto_start_up(&self) {
        if !self.is_production {
            return;
        }
        if let Some(macos) = &self.macos {
            macos.remove_auto_start_up();
        }
        if let Some(windows) = &self.windows {
            windows.remove_auto_start_up();
        }
        if let Some(linux) = &self.linux {
            linux.remove_auto_start_up();
        }
    }
}
