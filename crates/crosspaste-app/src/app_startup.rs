//! Launch-at-login service, ported from Kotlin `DesktopAppStartUpService` / `MacAppStartUpService` /
//! `WindowsAppStartUpService` / `LinuxAppStartUpService`.
//!
//! Only interactive GUI sessions invoke this service (Kotlin guards `followConfig()` behind
//! `!headless`), and non-production (`debug_assertions`) builds are a no-op so development
//! never modifies the user's real macOS Login Items (`SMAppService.mainApp` / legacy
//! `~/Library/LaunchAgents`), Windows `HKCU\...\Run` / MSIX `StartupTask`, or Linux
//! `~/.config/autostart` entry.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crosspaste_core::app_info::APP_NAME;

use crate::config::{AppConfig, ConfigManager};
use crate::paths;
use crate::persist::OneFilePersist;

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

/// Convenience wrapper for routine startup synchronization (`is_first_launch = false`).
pub fn sync_launch_at_login_from_config(
    config_manager: &ConfigManager,
) -> LaunchAtLoginSyncOutcome {
    sync_launch_at_login_on_startup(config_manager, false)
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

fn should_push_store_startup_enable(
    is_first_launch: bool,
    has_legacy_run: bool,
    configured_enabled: bool,
) -> bool {
    (is_first_launch || has_legacy_run) && configured_enabled
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn reconcile_store_startup_with(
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

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn should_push_macos_login_item_enable(
    is_first_launch: bool,
    has_legacy_plist: bool,
    legacy_plist_denied_by_user: bool,
    configured_enabled: bool,
) -> bool {
    if !configured_enabled {
        return false;
    }
    if has_legacy_plist {
        return !legacy_plist_denied_by_user;
    }
    is_first_launch
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn reconcile_macos_login_item_with(
    configured_enabled: bool,
    is_first_launch: bool,
    has_legacy_plist: bool,
    legacy_plist_denied_by_user: bool,
    enable_login_item: impl FnOnce() -> LaunchAtLoginSyncOutcome,
    query_login_item_enabled: impl FnOnce() -> io::Result<bool>,
    remove_legacy_plist: impl FnOnce(),
) -> LaunchAtLoginSyncOutcome {
    if should_push_macos_login_item_enable(
        is_first_launch,
        has_legacy_plist,
        legacy_plist_denied_by_user,
        configured_enabled,
    ) {
        let outcome = enable_login_item();
        // Only remove the legacy `~/Library/LaunchAgents/<bundleID>.plist` once
        // `SMAppService.mainApp` returns an authoritative state (enabled or requires approval).
        // On a transient OS or signature error (`effective_enabled.is_none()`), keep the legacy
        // plist so the next startup retries migration cleanly.
        if has_legacy_plist && outcome.effective_enabled.is_some() {
            remove_legacy_plist();
        }
        return outcome;
    }
    if has_legacy_plist {
        remove_legacy_plist();
    }
    match query_login_item_enabled() {
        Ok(actual_enabled) => LaunchAtLoginSyncOutcome {
            requested_enabled: configured_enabled,
            effective_enabled: Some(actual_enabled),
            blocked_reason: None,
            error: None,
        },
        Err(error) => {
            tracing::error!(
                %error,
                "Failed to query macOS SMAppService.mainApp state on startup"
            );
            LaunchAtLoginSyncOutcome::failed(
                configured_enabled,
                None,
                format!("Failed to query macOS launch-at-login state: {error}"),
            )
        }
    }
}

/// macOS bundle identifier used by Kotlin (`-Dmac.bundleID=com.crosspaste.mac`) and packaged macOS
/// app bundles (`CFBundleIdentifier`).
pub const MACOS_BUNDLE_ID: &str = "com.crosspaste.mac";
const LAUNCH_AGENTS_REL_DIR: &str = "Library/LaunchAgents";
const MINIMIZE_ARG: &str = "--minimize";

/// Microsoft Store Package Family Name used by legacy `HKCU\...\Run` entries.
pub const WINDOWS_STORE_PFN: &str = "ShenzhenCompileFutureTech.CrossPaste_gphsk9mrjnczc";
const WINDOWS_STORE_PACKAGE_NAME_PREFIX: &str = "shenzhencompilefuturetech.crosspaste_";
const WINDOWS_STORE_PUBLISHER_ID_SUFFIX: &str = "_gphsk9mrjnczc";
/// MSIX `desktop:StartupTask` TaskId declared in `apps/windows/packaging/msix/AppxManifest.xml.template`.
pub const WINDOWS_STORE_STARTUP_TASK_ID: &str = "CrossPasteStartupTask";
/// HKCU registry subkey for per-user Windows login startup entries.
pub const WINDOWS_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// macOS login-item manager backed by `SMAppService.mainApp` (macOS 13+), with automatic
/// migration and cleanup of legacy `~/Library/LaunchAgents/<bundleID>.plist` files left by
/// Kotlin 2.x and Rust 3.0.0/3.0.1 builds.
pub struct MacAppStartUpService {
    legacy_plist_path: PathBuf,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    is_bundled_app: bool,
}

impl MacAppStartUpService {
    pub fn new(home_dir: &Path, bundle_id: impl Into<String>, is_bundled_app: bool) -> Self {
        let bundle_id = bundle_id.into();
        let legacy_plist_path = home_dir
            .join(LAUNCH_AGENTS_REL_DIR)
            .join(format!("{bundle_id}.plist"));
        Self {
            legacy_plist_path,
            is_bundled_app,
        }
    }

    pub fn for_current_app() -> io::Result<Self> {
        let home_dir = paths::home_dir()?;
        #[cfg(target_os = "macos")]
        let (bundle_id, is_bundled_app) = (
            mac_login_item::main_bundle_id().unwrap_or_else(|| MACOS_BUNDLE_ID.to_owned()),
            mac_login_item::is_running_from_app_bundle(),
        );
        #[cfg(not(target_os = "macos"))]
        let (bundle_id, is_bundled_app) = (MACOS_BUNDLE_ID.to_owned(), false);
        Ok(Self::new(&home_dir, bundle_id, is_bundled_app))
    }

    pub fn legacy_plist_path(&self) -> &Path {
        &self.legacy_plist_path
    }

    pub fn has_legacy_launch_agent_plist(&self) -> bool {
        fs::symlink_metadata(&self.legacy_plist_path).is_ok_and(|meta| !meta.is_dir())
    }

    /// Removes a legacy `~/Library/LaunchAgents/<bundleID>.plist` left by 2.x/3.0.0/3.0.1 builds
    /// so macOS stops showing a developer-name entry under **App Background Activity**.
    ///
    /// Returns:
    /// - `Ok(true)` when a legacy plist was present and successfully deleted.
    /// - `Ok(false)` when no legacy plist file existed.
    /// - `Err(error)` when inspecting or deleting the legacy plist failed with an OS error.
    pub fn cleanup_legacy_launch_agent_plist(&self) -> io::Result<bool> {
        match fs::symlink_metadata(&self.legacy_plist_path) {
            Ok(meta) if meta.is_dir() => return Ok(false),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => {
                tracing::error!(
                    path = %self.legacy_plist_path.display(),
                    %error,
                    "Failed to inspect legacy macOS LaunchAgent plist before removal"
                );
                return Err(error);
            }
        }
        tracing::info!(
            path = %self.legacy_plist_path.display(),
            "Removing legacy macOS LaunchAgent plist"
        );
        match fs::remove_file(&self.legacy_plist_path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => {
                tracing::error!(
                    path = %self.legacy_plist_path.display(),
                    %error,
                    "Failed to remove legacy macOS LaunchAgent plist"
                );
                Err(error)
            }
        }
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

    /// Reconciles launch-at-login on macOS startup.
    ///
    /// - When running outside a packaged `.app` bundle (for example, direct release binaries or
    ///   `cargo test --release`), acts as a safe no-op without modifying `config.json` or host
    ///   login items.
    /// - On a brand-new first launch or legacy `~/Library/LaunchAgents/<bundleID>.plist` migration
    ///   (unless the user explicitly disabled the legacy item in System Settings), registers
    ///   `SMAppService.mainApp` and deletes the legacy plist once macOS returns an authoritative
    ///   state.
    /// - On routine startups, treats `SMAppService.mainApp.status` as authoritative so user
    ///   changes in macOS System Settings > General > Login Items & Extensions are preserved.
    #[cfg(target_os = "macos")]
    pub fn sync_on_startup(
        &self,
        configured_enabled: bool,
        is_first_launch: bool,
    ) -> LaunchAtLoginSyncOutcome {
        if !self.is_bundled_app {
            tracing::debug!(
                "Skipping macOS SMAppService startup sync because process is not running from a .app bundle"
            );
            return LaunchAtLoginSyncOutcome::applied(configured_enabled);
        }
        let has_legacy_plist = self.has_legacy_launch_agent_plist();
        let legacy_plist_denied_by_user = if has_legacy_plist {
            matches!(
                mac_login_item::query_legacy_plist_status(&self.legacy_plist_path),
                Ok(mac_login_item::LoginItemStatus::RequiresApproval)
            )
        } else {
            false
        };
        reconcile_macos_login_item_with(
            configured_enabled,
            is_first_launch,
            has_legacy_plist,
            legacy_plist_denied_by_user,
            || self.enable_login_item(),
            mac_login_item::is_main_app_enabled,
            || {
                let _ = self.cleanup_legacy_launch_agent_plist();
            },
        )
    }

    #[cfg(not(target_os = "macos"))]
    pub fn sync_on_startup(
        &self,
        configured_enabled: bool,
        _is_first_launch: bool,
    ) -> LaunchAtLoginSyncOutcome {
        LaunchAtLoginSyncOutcome::applied(configured_enabled)
    }

    /// Queries the current live OS auto-startup state (`None` when unbundled or querying fails).
    #[cfg(target_os = "macos")]
    pub fn query_os_auto_start_up(&self) -> Option<bool> {
        if !self.is_bundled_app {
            return None;
        }
        mac_login_item::is_main_app_enabled().ok()
    }

    #[cfg(not(target_os = "macos"))]
    pub fn query_os_auto_start_up(&self) -> Option<bool> {
        None
    }

    #[cfg(target_os = "macos")]
    pub fn is_auto_start_up(&self) -> bool {
        if !self.is_bundled_app {
            return false;
        }
        match mac_login_item::is_main_app_enabled() {
            Ok(enabled) => enabled,
            Err(error) => {
                tracing::error!(
                    %error,
                    "Failed to query macOS SMAppService.mainApp state"
                );
                false
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn is_auto_start_up(&self) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    fn enable_login_item(&self) -> LaunchAtLoginSyncOutcome {
        map_macos_enable_result(mac_login_item::enable_main_app())
    }

    #[cfg(target_os = "macos")]
    pub fn make_auto_start_up(&self) {
        let _ = self.make_auto_start_up_checked();
    }

    #[cfg(target_os = "macos")]
    pub fn make_auto_start_up_checked(&self) -> LaunchAtLoginSyncOutcome {
        if !self.is_bundled_app {
            return LaunchAtLoginSyncOutcome::failed(
                true,
                None,
                "Launch at startup requires running CrossPaste from an installed .app bundle.",
            );
        }
        let outcome = self.enable_login_item();
        if outcome.effective_enabled.is_some() {
            let _ = self.cleanup_legacy_launch_agent_plist();
        }
        outcome
    }

    #[cfg(not(target_os = "macos"))]
    pub fn make_auto_start_up(&self) {}

    #[cfg(not(target_os = "macos"))]
    pub fn make_auto_start_up_checked(&self) -> LaunchAtLoginSyncOutcome {
        LaunchAtLoginSyncOutcome::applied(true)
    }

    #[cfg(target_os = "macos")]
    pub fn remove_auto_start_up(&self) {
        let _ = self.remove_auto_start_up_checked();
    }

    #[cfg(target_os = "macos")]
    pub fn remove_auto_start_up_checked(&self) -> LaunchAtLoginSyncOutcome {
        if !self.is_bundled_app {
            return LaunchAtLoginSyncOutcome::failed(
                false,
                None,
                "Launch at startup requires running CrossPaste from an installed .app bundle.",
            );
        }
        let legacy_cleanup = self.cleanup_legacy_launch_agent_plist();
        let disable_result = mac_login_item::disable_main_app();
        combine_macos_disable_results(legacy_cleanup, disable_result)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn remove_auto_start_up(&self) {}

    #[cfg(not(target_os = "macos"))]
    pub fn remove_auto_start_up_checked(&self) -> LaunchAtLoginSyncOutcome {
        LaunchAtLoginSyncOutcome::applied(false)
    }
}

#[cfg(target_os = "macos")]
use crosspaste_platform::macos_login_item as mac_login_item;

#[cfg(target_os = "macos")]
fn map_macos_enable_result(
    result: io::Result<mac_login_item::LoginItemStatus>,
) -> LaunchAtLoginSyncOutcome {
    match result {
        Ok(mac_login_item::LoginItemStatus::Enabled) => {
            tracing::info!("Enabled macOS SMAppService.mainApp login item");
            LaunchAtLoginSyncOutcome::applied(true)
        }
        Ok(mac_login_item::LoginItemStatus::RequiresApproval) => {
            tracing::warn!(
                "macOS SMAppService.mainApp login item requires approval in System Settings"
            );
            LaunchAtLoginSyncOutcome::blocked(
                true,
                false,
                LaunchAtLoginBlockedReason::RequiresApproval,
            )
        }
        Ok(status) => {
            tracing::warn!(
                ?status,
                "macOS SMAppService.mainApp did not confirm registration after register"
            );
            // Leave `effective_enabled` as `None` so legacy plist migration and `config.json`
            // retain `enable_auto_start_up = true` for retry on the next startup.
            LaunchAtLoginSyncOutcome::failed(
                true,
                None,
                format!(
                    "macOS did not confirm launch at startup for CrossPaste (status: {status:?})."
                ),
            )
        }
        Err(error) => {
            tracing::error!(
                %error,
                "Failed to register macOS SMAppService.mainApp login item"
            );
            LaunchAtLoginSyncOutcome::failed(
                true,
                None,
                format!("Failed to enable macOS launch at startup: {error}"),
            )
        }
    }
}

#[cfg(target_os = "macos")]
fn combine_macos_disable_results(
    legacy_cleanup: io::Result<bool>,
    disable_result: io::Result<mac_login_item::LoginItemStatus>,
) -> LaunchAtLoginSyncOutcome {
    let service_outcome = match disable_result {
        Ok(
            mac_login_item::LoginItemStatus::NotRegistered
            | mac_login_item::LoginItemStatus::NotFound,
        ) => {
            tracing::info!("Unregistered macOS SMAppService.mainApp login item");
            LaunchAtLoginSyncOutcome::applied(false)
        }
        Ok(mac_login_item::LoginItemStatus::RequiresApproval) => {
            tracing::info!(
                "macOS SMAppService.mainApp is disabled (RequiresApproval) after unregister"
            );
            LaunchAtLoginSyncOutcome::applied(false)
        }
        Ok(mac_login_item::LoginItemStatus::Enabled) => {
            tracing::warn!("macOS SMAppService.mainApp remained enabled after unregister");
            LaunchAtLoginSyncOutcome::failed(
                false,
                Some(true),
                "macOS did not disable launch at startup for CrossPaste.",
            )
        }
        Err(error) => {
            tracing::error!(
                %error,
                "Failed to unregister macOS SMAppService.mainApp login item"
            );
            LaunchAtLoginSyncOutcome::failed(
                false,
                None,
                format!("Failed to disable macOS launch at startup: {error}"),
            )
        }
    };
    if let Err(cleanup_err) = legacy_cleanup {
        if let Some(service_err) = service_outcome.rejection_message() {
            return LaunchAtLoginSyncOutcome::failed(
                false,
                service_outcome.effective_enabled,
                format!(
                    "{service_err} (also failed to remove legacy LaunchAgent plist: {cleanup_err})"
                ),
            );
        }
        return LaunchAtLoginSyncOutcome::failed(
            false,
            None,
            format!("Failed to remove legacy macOS LaunchAgent plist: {cleanup_err}"),
        );
    }
    service_outcome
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
    fn cleanup_legacy_store_run_entry(&self) -> bool {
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

/// Linux XDG autostart desktop entry filename used by Kotlin (`LinuxAppStartUpService`).
pub const LINUX_AUTOSTART_FILE: &str = "crosspaste.desktop";
const LINUX_AUTOSTART_REL_DIR: &str = ".config/autostart";

/// Linux XDG autostart manager (`$XDG_CONFIG_HOME/autostart/crosspaste.desktop`, defaulting to
/// `~/.config/autostart/crosspaste.desktop`), ported from Kotlin `LinuxAppStartUpService`.
pub struct LinuxAppStartUpService {
    desktop_file_path: PathBuf,
    executable_path: PathBuf,
    appimage_extract_and_run: bool,
}

impl LinuxAppStartUpService {
    pub fn new(home_dir: &Path, executable_path: impl Into<PathBuf>) -> Self {
        let desktop_file_path = home_dir
            .join(LINUX_AUTOSTART_REL_DIR)
            .join(LINUX_AUTOSTART_FILE);
        Self {
            desktop_file_path,
            executable_path: executable_path.into(),
            appimage_extract_and_run: false,
        }
    }

    pub fn with_config_dir(config_dir: &Path, executable_path: impl Into<PathBuf>) -> Self {
        let desktop_file_path = config_dir.join("autostart").join(LINUX_AUTOSTART_FILE);
        Self {
            desktop_file_path,
            executable_path: executable_path.into(),
            appimage_extract_and_run: false,
        }
    }

    pub fn with_appimage_extract_and_run(mut self, enabled: bool) -> Self {
        self.appimage_extract_and_run = enabled;
        self
    }

    pub fn for_current_app() -> io::Result<Self> {
        let current_exe = std::env::current_exe()?;
        let resolved = resolve_linux_persistent_executable_info(
            &current_exe,
            std::env::var_os("APPIMAGE").as_deref(),
            std::env::var_os("APPDIR").as_deref(),
            std::env::var_os("APPIMAGE_EXTRACT_AND_RUN").as_deref(),
        );
        let service = if let Some(xdg_config) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            Self::with_config_dir(&xdg_config, resolved.path)
        } else {
            let home_dir = paths::home_dir()?;
            Self::new(&home_dir, resolved.path)
        };
        Ok(service.with_appimage_extract_and_run(resolved.appimage_extract_and_run))
    }

    pub fn desktop_file_path(&self) -> &Path {
        &self.desktop_file_path
    }

    pub fn follow_config(&self, enable_auto_start_up: bool) {
        if enable_auto_start_up {
            self.make_auto_start_up();
        } else {
            self.remove_auto_start_up();
        }
    }

    pub fn is_auto_start_up(&self) -> bool {
        self.desktop_file_path.exists()
    }

    pub fn make_auto_start_up(&self) {
        let content = if let Ok(existing) = fs::read_to_string(&self.desktop_file_path) {
            let Some(refreshed) = refresh_linux_autostart_desktop(
                &existing,
                &self.executable_path,
                self.appimage_extract_and_run,
            ) else {
                return;
            };
            if refreshed == existing {
                return;
            }
            refreshed
        } else {
            render_linux_autostart_desktop(&self.executable_path, self.appimage_extract_and_run)
        };
        tracing::info!(
            path = %self.desktop_file_path.display(),
            "Make Linux auto startup"
        );
        if let Err(error) =
            OneFilePersist::new(self.desktop_file_path.clone()).save_bytes(content.as_bytes())
        {
            tracing::error!(
                path = %self.desktop_file_path.display(),
                %error,
                "Failed to make Linux auto startup"
            );
        }
    }

    pub fn remove_auto_start_up(&self) {
        if !self.is_auto_start_up() {
            return;
        }
        tracing::info!(
            path = %self.desktop_file_path.display(),
            "Remove Linux auto startup"
        );
        match fs::remove_file(&self.desktop_file_path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::error!(
                    path = %self.desktop_file_path.display(),
                    %error,
                    "Failed to remove Linux auto startup"
                );
            }
        }
    }
}

/// Resolved persistent Linux launch target plus AppImage runtime mode metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPersistentExecutable {
    pub path: PathBuf,
    pub is_appimage: bool,
    pub appimage_extract_and_run: bool,
}

/// Detects whether an AppImage process is running in extract-and-run mode (for environments
/// without FUSE such as Ubuntu without `libfuse2` or containers), either via
/// `APPIMAGE_EXTRACT_AND_RUN` or via the AppImage Type-2 runtime's `appimage_extracted_*` dir.
pub fn is_appimage_extract_and_run(appdir: &Path, extract_env: Option<&std::ffi::OsStr>) -> bool {
    if let Some(raw) = extract_env.and_then(|v| v.to_str()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed != "0"
            && !trimmed.eq_ignore_ascii_case("false")
            && !trimmed.eq_ignore_ascii_case("no")
        {
            return true;
        }
    }
    appdir
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("appimage_extracted_"))
}

/// Resolves the persistent executable path and AppImage runtime flags for Linux autostart and
/// AppImage-aware launchers.
///
/// When running inside an AppImage (`APPIMAGE` and `APPDIR` are set by the AppImage runtime and
/// `current_exe` resides inside `APPDIR`), returns the validated outer `APPIMAGE` file path so the
/// entry does not point at an ephemeral `/tmp/.mount_*` or `/tmp/appimage_extracted_*` path.
pub fn resolve_linux_persistent_executable_info(
    current_exe: &Path,
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
    extract_env: Option<&std::ffi::OsStr>,
) -> LinuxPersistentExecutable {
    if let (Some(appimage_os), Some(appdir_os)) = (appimage, appdir)
        && !appimage_os.is_empty()
        && !appdir_os.is_empty()
    {
        let appimage_path = PathBuf::from(appimage_os);
        let appdir_path = PathBuf::from(appdir_os);
        if appimage_path.is_absolute()
            && appimage_path.is_file()
            && appdir_path.is_absolute()
            && appdir_path.is_dir()
        {
            let exe_cmp =
                fs::canonicalize(current_exe).unwrap_or_else(|_| current_exe.to_path_buf());
            let dir_cmp = fs::canonicalize(&appdir_path).unwrap_or_else(|_| appdir_path.clone());
            if exe_cmp.starts_with(&dir_cmp) {
                let extract_and_run = is_appimage_extract_and_run(&appdir_path, extract_env);
                return LinuxPersistentExecutable {
                    path: appimage_path,
                    is_appimage: true,
                    appimage_extract_and_run: extract_and_run,
                };
            }
        }
    }
    LinuxPersistentExecutable {
        path: current_exe.to_path_buf(),
        is_appimage: false,
        appimage_extract_and_run: false,
    }
}

/// Convenience wrapper returning only the persistent executable path.
pub fn resolve_linux_persistent_executable(
    current_exe: &Path,
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
) -> PathBuf {
    resolve_linux_persistent_executable_info(current_exe, appimage, appdir, None).path
}

const APPIMAGE_EXTRACT_AND_RUN_ARG: &str = "--appimage-extract-and-run";

fn render_linux_autostart_exec_value(
    executable_path: &Path,
    appimage_extract_and_run: bool,
) -> String {
    let exe_arg = format_desktop_exec_arg(&executable_path.to_string_lossy());
    let exec_cmd = if appimage_extract_and_run {
        format!("{exe_arg} {APPIMAGE_EXTRACT_AND_RUN_ARG} {MINIMIZE_ARG}")
    } else {
        format!("{exe_arg} {MINIMIZE_ARG}")
    };
    escape_desktop_entry_string(&exec_cmd)
}

fn render_linux_autostart_desktop(
    executable_path: &Path,
    appimage_extract_and_run: bool,
) -> String {
    let exec_value = render_linux_autostart_exec_value(executable_path, appimage_extract_and_run);
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={APP_NAME}\n\
         Exec={exec_value}\n\
         Categories=Utility;\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n\
         X-GNOME-Autostart-Delay=10\n\
         X-MATE-Autostart-Delay=10\n\
         X-KDE-autostart-after=panel"
    )
}

/// Refreshes only app-managed keys (`Exec` and legacy semicolon-less `Categories=Utility`) inside
/// an existing CrossPaste `[Desktop Entry]` autostart file, preserving desktop-environment or user
/// keys such as `Hidden=true` and `X-GNOME-Autostart-enabled=false`.
///
/// Returns `None` when `existing` is not a CrossPaste-managed desktop entry so unrelated custom
/// files are left untouched.
fn refresh_linux_autostart_desktop(
    existing: &str,
    executable_path: &Path,
    appimage_extract_and_run: bool,
) -> Option<String> {
    let expected_name = format!("Name={APP_NAME}");
    let mut in_desktop_entry = false;
    let mut saw_desktop_entry = false;
    let mut is_crosspaste_name = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_desktop_entry = trimmed == "[Desktop Entry]";
            if in_desktop_entry {
                saw_desktop_entry = true;
            }
            continue;
        }
        if in_desktop_entry && trimmed == expected_name {
            is_crosspaste_name = true;
        }
    }
    if !saw_desktop_entry || !is_crosspaste_name {
        return None;
    }

    let exec_line = format!(
        "Exec={}",
        render_linux_autostart_exec_value(executable_path, appimage_extract_and_run)
    );
    let mut in_group = false;
    let mut saw_exec = false;
    let mut out_lines: Vec<String> = Vec::new();

    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_group && !saw_exec {
                out_lines.push(exec_line.clone());
                saw_exec = true;
            }
            in_group = trimmed == "[Desktop Entry]";
            out_lines.push(line.to_owned());
            continue;
        }
        if in_group {
            if trimmed.starts_with("Exec=") {
                if !saw_exec {
                    out_lines.push(exec_line.clone());
                    saw_exec = true;
                }
                continue;
            }
            if trimmed == "Categories=Utility" {
                out_lines.push("Categories=Utility;".to_owned());
                continue;
            }
        }
        out_lines.push(line.to_owned());
    }
    if in_group && !saw_exec {
        out_lines.push(exec_line);
    }

    let mut refreshed = out_lines.join("\n");
    if existing.ends_with('\n') {
        refreshed.push('\n');
    }
    Some(refreshed)
}

/// Formats an executable path for the `Exec` command-line layer of the freedesktop Desktop Entry
/// specification (before Desktop Entry `string` value escaping).
///
/// Leaves clean paths untouched (matching Kotlin's `Exec=/path/to/crosspaste --minimize`) and
/// quotes/escapes paths containing whitespace or freedesktop reserved characters, plus escaping
/// literal `%` as `%%` so it is not interpreted as a desktop field code.
fn format_desktop_exec_arg(raw: &str) -> String {
    let needs_quoting = raw.is_empty()
        || raw.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '\\'
                        | '>'
                        | '<'
                        | '~'
                        | '|'
                        | '&'
                        | ';'
                        | '$'
                        | '*'
                        | '?'
                        | '#'
                        | '('
                        | ')'
                        | '`'
                )
        });
    if !needs_quoting {
        return raw.replace('%', "%%");
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Escapes a value according to the freedesktop Desktop Entry `string` type rules (`\\`, `\n`,
/// `\r`, `\t`, and leading space `\s`), so parsers like GLib `GKeyFile` decode the exact `Exec`
/// command string without rejecting command-layer escapes such as `\$` or `\"`.
fn escape_desktop_entry_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, ch) in raw.char_indices() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' ' if idx == 0 => out.push_str("\\s"),
            _ => out.push(ch),
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_legacy_plist_detection_and_cleanup() {
        let home = tempfile::tempdir().unwrap();
        let service = MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, true);

        assert_eq!(
            service.legacy_plist_path(),
            home.path()
                .join("Library/LaunchAgents/com.crosspaste.mac.plist")
        );
        assert!(!service.has_legacy_launch_agent_plist());
        assert!(!service.cleanup_legacy_launch_agent_plist().unwrap());

        fs::create_dir_all(service.legacy_plist_path().parent().unwrap()).unwrap();
        fs::write(service.legacy_plist_path(), "<plist/>").unwrap();
        assert!(service.has_legacy_launch_agent_plist());

        assert!(service.cleanup_legacy_launch_agent_plist().unwrap());
        assert!(!service.has_legacy_launch_agent_plist());
        assert!(!service.legacy_plist_path().exists());

        // Cleaning up again when already absent is a no-op.
        assert!(!service.cleanup_legacy_launch_agent_plist().unwrap());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_unconfirmed_enable_preserves_legacy_plist_and_disable_surfaces_cleanup_error() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.general.enable_auto_start_up = true;
        let mgr = ConfigManager::for_user_dir(dir.path(), initial);

        // Unconfirmed post-register statuses (`NotFound` / `NotRegistered`) must return
        // `effective_enabled = None` so legacy plist migration and config remain intact for retry.
        for status in [
            mac_login_item::LoginItemStatus::NotFound,
            mac_login_item::LoginItemStatus::NotRegistered,
        ] {
            let mut legacy_present = true;
            let outcome = sync_launch_at_login_on_startup_with(&mgr, |configured| {
                assert!(configured);
                reconcile_macos_login_item_with(
                    configured,
                    false,
                    legacy_present,
                    false,
                    || map_macos_enable_result(Ok(status)),
                    || panic!("should not query while attempting migration enable"),
                    || legacy_present = false,
                )
            });
            assert_eq!(outcome.effective_enabled, None);
            assert!(outcome.rejection_message().is_some());
            assert!(legacy_present);
            assert!(mgr.current().general.enable_auto_start_up);
        }

        // Failing to delete a legacy LaunchAgent plist must surface as a disable failure rather
        // than falsely reporting success when `SMAppService.mainApp` is already unregistered.
        let home = tempfile::tempdir().unwrap();
        let service = MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, true);
        let agents_dir = service.legacy_plist_path().parent().unwrap();
        fs::create_dir_all(agents_dir).unwrap();
        fs::write(service.legacy_plist_path(), "<plist/>").unwrap();

        let err_outcome = combine_macos_disable_results(
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "permission denied",
            )),
            Ok(mac_login_item::LoginItemStatus::NotRegistered),
        );
        assert_eq!(err_outcome.effective_enabled, None);
        assert!(
            err_outcome
                .rejection_message()
                .unwrap()
                .contains("legacy macOS LaunchAgent plist")
        );

        let combined_outcome = combine_macos_disable_results(
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "permission denied",
            )),
            Ok(mac_login_item::LoginItemStatus::Enabled),
        );
        assert_eq!(combined_outcome.effective_enabled, Some(true));
        assert!(
            combined_outcome
                .rejection_message()
                .unwrap()
                .contains("legacy LaunchAgent plist")
        );

        // Also exercise the real read-only LaunchAgents directory path on non-root hosts.
        struct RestoreMode(PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }
        fs::set_permissions(agents_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let _restore = RestoreMode(agents_dir.to_path_buf());
        match service.cleanup_legacy_launch_agent_plist() {
            Err(err) => {
                assert!(service.legacy_plist_path().exists());
                let disable_outcome = combine_macos_disable_results(
                    Err(err),
                    Ok(mac_login_item::LoginItemStatus::NotRegistered),
                );
                assert!(disable_outcome.rejection_message().is_some());
            }
            Ok(true) => {
                // Root users bypass POSIX directory mode 0o555; deterministic error propagation is
                // already exercised by the `combine_macos_disable_results` assertions above.
                assert!(!service.legacy_plist_path().exists());
            }
            Ok(false) => panic!("legacy plist existed before cleanup"),
        }
    }

    #[test]
    fn macos_login_item_reconciliation_migrates_legacy_and_respects_os_consent() {
        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.general.enable_auto_start_up = true;
        let mgr = ConfigManager::for_user_dir(dir.path(), initial);

        // 1. Upgrade from legacy LaunchAgent (user had not disabled it in System Settings):
        //    registers SMAppService.mainApp and deletes the legacy plist once authoritative.
        let mut legacy_present = true;
        let mut registered = false;
        let migrate_ok = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            assert!(configured);
            reconcile_macos_login_item_with(
                configured,
                false,
                legacy_present,
                false,
                || {
                    registered = true;
                    LaunchAtLoginSyncOutcome::applied(true)
                },
                || panic!("should register during legacy migration"),
                || legacy_present = false,
            )
        });
        assert!(registered);
        assert!(!legacy_present);
        assert_eq!(migrate_ok.effective_enabled, Some(true));
        assert!(mgr.current().general.enable_auto_start_up);

        // 2. Routine startup after user disables CrossPaste in macOS System Settings:
        //    observes `false` and reconciles config without pushing enable back.
        let mut pushed_enable = false;
        let obs_disabled = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            assert!(configured);
            reconcile_macos_login_item_with(
                configured,
                false,
                false,
                false,
                || {
                    pushed_enable = true;
                    LaunchAtLoginSyncOutcome::applied(true)
                },
                || Ok(false),
                || panic!("no legacy plist to remove"),
            )
        });
        assert!(!pushed_enable);
        assert_eq!(obs_disabled.effective_enabled, Some(false));
        assert!(!mgr.current().general.enable_auto_start_up);

        // 3. User re-enables CrossPaste in macOS System Settings: routine startup observes `true`
        //    and reconciles config back to `true`.
        let obs_reenabled = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            assert!(!configured);
            reconcile_macos_login_item_with(
                configured,
                false,
                false,
                false,
                || panic!("should not push enable when configured is false"),
                || Ok(true),
                || panic!("no legacy plist to remove"),
            )
        });
        assert_eq!(obs_reenabled.effective_enabled, Some(true));
        assert!(mgr.current().general.enable_auto_start_up);

        // 4. Upgrade when user previously toggled the legacy LaunchAgent OFF in System Settings
        //    (`legacy_plist_denied_by_user = true`): deletes the legacy plist so the developer
        //    name entry disappears, respects user consent (no register push), and reconciles off.
        let mut denied_legacy_present = true;
        let mut pushed_when_denied = false;
        let denied_outcome = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            assert!(configured);
            reconcile_macos_login_item_with(
                configured,
                false,
                denied_legacy_present,
                true,
                || {
                    pushed_when_denied = true;
                    LaunchAtLoginSyncOutcome::applied(true)
                },
                || Ok(false),
                || denied_legacy_present = false,
            )
        });
        assert!(!pushed_when_denied);
        assert!(!denied_legacy_present);
        assert_eq!(denied_outcome.effective_enabled, Some(false));
        assert!(!mgr.current().general.enable_auto_start_up);

        // 5. Legacy migration hitting a transient SMAppService error preserves the legacy plist
        //    and `enable_auto_start_up = true` so the next launch retries cleanly.
        mgr.update(|c| c.general.enable_auto_start_up = true)
            .unwrap();
        let mut retry_legacy_present = true;
        let transient_fail = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            reconcile_macos_login_item_with(
                configured,
                false,
                retry_legacy_present,
                false,
                || LaunchAtLoginSyncOutcome::failed(true, None, "transient XPC error"),
                || panic!("should not query while attempting migration enable"),
                || retry_legacy_present = false,
            )
        });
        assert!(transient_fail.rejection_message().is_some());
        assert!(retry_legacy_present);
        assert!(mgr.current().general.enable_auto_start_up);

        // 6. Legacy migration returning RequiresApproval deletes the legacy plist and reconciles
        //    config to `false` with an actionable approval message.
        let approval_outcome = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            assert!(configured);
            reconcile_macos_login_item_with(
                configured,
                false,
                retry_legacy_present,
                false,
                || {
                    LaunchAtLoginSyncOutcome::blocked(
                        true,
                        false,
                        LaunchAtLoginBlockedReason::RequiresApproval,
                    )
                },
                || panic!("should retry migration while legacy plist remains"),
                || retry_legacy_present = false,
            )
        });
        assert!(!retry_legacy_present);
        assert_eq!(approval_outcome.effective_enabled, Some(false));
        assert!(
            approval_outcome
                .rejection_message()
                .unwrap()
                .contains("System Settings > General > Login Items & Extensions")
        );
        assert!(!mgr.current().general.enable_auto_start_up);

        // 7. Brand-new first launch with `configured = true` registers SMAppService.mainApp once.
        let mut first_registered = false;
        let first_outcome = reconcile_macos_login_item_with(
            true,
            true,
            false,
            false,
            || {
                first_registered = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || panic!("should not fall back to read-only query on first launch"),
            || panic!("no legacy plist on brand-new install"),
        );
        assert!(first_registered);
        assert_eq!(first_outcome.effective_enabled, Some(true));

        // 8. Upgrade when user had disabled auto-start (`configured = false`) deletes stale
        //    legacy plist without registering.
        let mut off_registered = false;
        let mut off_cleaned = false;
        let off_outcome = reconcile_macos_login_item_with(
            false,
            false,
            true,
            false,
            || {
                off_registered = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || Ok(false),
            || off_cleaned = true,
        );
        assert!(!off_registered);
        assert!(off_cleaned);
        assert_eq!(off_outcome.effective_enabled, Some(false));
    }

    #[test]
    fn non_production_and_unbundled_macos_service_guards() {
        let home = tempfile::tempdir().unwrap();
        let macos = MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, false);
        let plist_path = macos.legacy_plist_path().to_path_buf();
        fs::create_dir_all(plist_path.parent().unwrap()).unwrap();
        fs::write(&plist_path, "existing").unwrap();

        // Debug / non-production wrapper is always a complete no-op.
        let dev = DesktopAppStartUpService::with_macos(
            false,
            MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, true),
        );
        assert_eq!(
            dev.sync_on_startup(true, true),
            LaunchAtLoginSyncOutcome::applied(true)
        );
        assert_eq!(
            dev.follow_config_checked(true),
            LaunchAtLoginSyncOutcome::applied(true)
        );
        assert_eq!(dev.query_os_auto_start_up(), None);
        assert!(!dev.is_auto_start_up());
        dev.remove_auto_start_up();
        assert_eq!(fs::read_to_string(&plist_path).unwrap(), "existing");

        // Production wrapper running outside a `.app` bundle never touches host login items or
        // deletes legacy plists on startup, and rejects explicit toggles with a clear error on macOS.
        let unbundled_prod = DesktopAppStartUpService::with_macos(true, macos);
        assert_eq!(
            unbundled_prod.sync_on_startup(true, true),
            LaunchAtLoginSyncOutcome::applied(true)
        );
        assert_eq!(unbundled_prod.query_os_auto_start_up(), None);
        assert!(!unbundled_prod.is_auto_start_up());
        assert_eq!(fs::read_to_string(&plist_path).unwrap(), "existing");

        #[cfg(target_os = "macos")]
        {
            let enable_err = unbundled_prod.follow_config_checked(true);
            assert!(
                enable_err
                    .rejection_message()
                    .unwrap()
                    .contains(".app bundle")
            );
            let disable_err = unbundled_prod.follow_config_checked(false);
            assert!(
                disable_err
                    .rejection_message()
                    .unwrap()
                    .contains(".app bundle")
            );
            assert_eq!(fs::read_to_string(&plist_path).unwrap(), "existing");
        }
    }

    #[test]
    fn sync_launch_at_login_reads_latest_committed_config_under_lock() {
        use std::sync::Arc;
        use std::sync::mpsc;

        use crate::config::AppConfig;

        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.general.enable_auto_start_up = true;
        let mgr = Arc::new(ConfigManager::for_user_dir(dir.path(), initial));

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let applied = Arc::new(Mutex::new(Vec::<bool>::new()));

        let mgr_a = mgr.clone();
        let applied_a = applied.clone();
        let t1 = std::thread::spawn(move || {
            sync_launch_at_login_on_startup_with(&mgr_a, |enabled| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                applied_a.lock().unwrap().push(enabled);
                LaunchAtLoginSyncOutcome::applied(enabled)
            });
        });

        // Wait until first sync holds the lock, then commit `false` and start a second sync.
        entered_rx.recv().unwrap();
        mgr.update(|c| c.general.enable_auto_start_up = false)
            .unwrap();

        let mgr_b = mgr.clone();
        let applied_b = applied.clone();
        let t2 = std::thread::spawn(move || {
            sync_launch_at_login_on_startup_with(&mgr_b, |enabled| {
                applied_b.lock().unwrap().push(enabled);
                LaunchAtLoginSyncOutcome::applied(enabled)
            });
        });

        release_tx.send(()).unwrap();
        t1.join().unwrap();
        t2.join().unwrap();

        // Final applied state must match the latest committed config (`false`), never the older
        // `true` value out of order.
        assert_eq!(*applied.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn store_startup_reconciliation_respects_os_reenable_and_migrates_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.general.enable_auto_start_up = true;
        let mgr = ConfigManager::for_user_dir(dir.path(), initial);

        // 1. User disabled StartupTask in Task Manager before launching CrossPaste: routine
        // startup observes `false` from OS and reconciles config to `false` without pushing to OS.
        let mut pushed_enable = false;
        let obs_disabled = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            reconcile_store_startup_with(
                configured,
                false,
                false,
                || {
                    pushed_enable = true;
                    LaunchAtLoginSyncOutcome::applied(true)
                },
                || Ok(false),
                || panic!("no legacy run entry to remove"),
            )
        });
        assert!(!pushed_enable);
        assert_eq!(obs_disabled.effective_enabled, Some(false));
        assert!(!mgr.current().general.enable_auto_start_up);

        // 2. User re-enables CrossPaste in Windows Settings > Apps > Startup. Next routine launch
        // observes `true` from OS, reconciles config back to `true`, and never disables the task.
        let mut pushed_again = false;
        let obs_reenabled = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            assert!(!configured);
            reconcile_store_startup_with(
                configured,
                false,
                false,
                || {
                    pushed_again = true;
                    LaunchAtLoginSyncOutcome::applied(true)
                },
                || Ok(true),
                || panic!("no legacy run entry to remove"),
            )
        });
        assert!(!pushed_again);
        assert_eq!(obs_reenabled.effective_enabled, Some(true));
        assert!(mgr.current().general.enable_auto_start_up);

        // 3. Legacy Store Run migration experiencing a transient WinRT error preserves the legacy
        // Run entry and config `true` so the next launch retries and deletes it once succeeded.
        let mut legacy_run_present = true;
        let transient_fail = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            reconcile_store_startup_with(
                configured,
                false,
                legacy_run_present,
                || LaunchAtLoginSyncOutcome::failed(true, None, "transient WinRT error"),
                || panic!("should not query while attempting migration enable"),
                || legacy_run_present = false,
            )
        });
        assert!(transient_fail.rejection_message().is_some());
        assert!(legacy_run_present);
        assert!(mgr.current().general.enable_auto_start_up);

        let retry_ok = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            assert!(configured);
            reconcile_store_startup_with(
                configured,
                false,
                legacy_run_present,
                || LaunchAtLoginSyncOutcome::applied(true),
                || panic!("should retry enable while legacy run entry remains"),
                || legacy_run_present = false,
            )
        });
        assert!(retry_ok.rejection_message().is_none());
        assert!(!legacy_run_present);
        assert!(mgr.current().general.enable_auto_start_up);

        // 4. Brand-new first launch with `configured = true` pushes enable once.
        let mut called_enable = false;
        let first_outcome = reconcile_store_startup_with(
            true,
            true,
            false,
            || {
                called_enable = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || panic!("should not fall back to read-only query when enabling"),
            || panic!("no legacy run entry on brand-new install"),
        );
        assert!(called_enable);
        assert_eq!(first_outcome.effective_enabled, Some(true));

        // 5. Upgrade when user had disabled auto-start (`configured = false`) removes legacy Run
        // without pushing enable.
        let mut called_enable_when_off = false;
        let mut cleaned_legacy_when_off = false;
        let off_outcome = reconcile_store_startup_with(
            false,
            false,
            true,
            || {
                called_enable_when_off = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || Ok(false),
            || cleaned_legacy_when_off = true,
        );
        assert!(!called_enable_when_off);
        assert!(cleaned_legacy_when_off);
        assert_eq!(off_outcome.effective_enabled, Some(false));
    }

    #[test]
    fn concurrent_explicit_updates_never_clobber_or_misreport_success() {
        use std::sync::Arc;
        use std::sync::mpsc;

        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.general.enable_auto_start_up = true;
        let mgr = Arc::new(ConfigManager::for_user_dir(dir.path(), initial));

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let seen_requests = Arc::new(Mutex::new(Vec::<bool>::new()));

        let mgr_a = mgr.clone();
        let seen_a = seen_requests.clone();
        let t_a = std::thread::spawn(move || {
            update_launch_at_login_atomically_with(
                &mgr_a,
                true,
                true,
                |_| {},
                || Some(false),
                |req| {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    seen_a.lock().unwrap().push(req);
                    LaunchAtLoginSyncOutcome::blocked(
                        req,
                        false,
                        LaunchAtLoginBlockedReason::DisabledByUser,
                    )
                },
            )
            .unwrap()
            .2
        });

        // Wait until request A holds the sync lock, then issue concurrent request B (`true`).
        entered_rx.recv().unwrap();
        let mgr_b = mgr.clone();
        let seen_b = seen_requests.clone();
        let t_b = std::thread::spawn(move || {
            update_launch_at_login_atomically_with(
                &mgr_b,
                true,
                true,
                |_| {},
                || Some(false),
                |req| {
                    seen_b.lock().unwrap().push(req);
                    LaunchAtLoginSyncOutcome::blocked(
                        req,
                        false,
                        LaunchAtLoginBlockedReason::DisabledByUser,
                    )
                },
            )
            .unwrap()
            .2
        });

        release_tx.send(()).unwrap();
        let out_a = t_a.join().unwrap();
        let out_b = t_b.join().unwrap();

        // Both callers must observe their explicit `true` request and receive rejection, never
        // seeing A's reconciled `false` and falsely succeeding.
        assert_eq!(*seen_requests.lock().unwrap(), vec![true, true]);
        assert!(out_a.rejection_message().is_some());
        assert!(out_b.rejection_message().is_some());
        assert!(!mgr.current().general.enable_auto_start_up);

        // Policy-enforced disable is rejected without altering config or other patch fields.
        mgr.update(|c| c.general.enable_auto_start_up = true)
            .unwrap();
        let (_, cfg_after_reject, blocked_disable) = update_launch_at_login_atomically_with(
            &mgr,
            false,
            true,
            |c| c.general.enable_debug_mode = true,
            || Some(true),
            |req| {
                assert!(!req);
                LaunchAtLoginSyncOutcome::blocked(
                    false,
                    true,
                    LaunchAtLoginBlockedReason::EnabledByPolicy,
                )
            },
        )
        .unwrap();
        assert!(blocked_disable.rejection_message().is_some());
        assert!(cfg_after_reject.general.enable_auto_start_up);
        assert!(!cfg_after_reject.general.enable_debug_mode);

        // Transient OS failure with unknown state leaves prior config value intact.
        let (_, cfg_after_err, err_outcome) = update_launch_at_login_atomically_with(
            &mgr,
            false,
            true,
            |_| {},
            || Some(true),
            |req| {
                assert!(!req);
                LaunchAtLoginSyncOutcome::failed(false, None, "WinRT failure")
            },
        )
        .unwrap();
        assert_eq!(
            err_outcome.rejection_message().as_deref(),
            Some("WinRT failure")
        );
        assert!(cfg_after_err.general.enable_auto_start_up);
    }

    #[test]
    fn explicit_update_rolls_back_os_state_when_config_persist_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.general.enable_auto_start_up = false;
        let mgr = ConfigManager::for_user_dir(dir.path(), initial);

        // Place a directory at `config.json` so atomic config persistence deterministically fails
        // across Unix (including root CI) and Windows.
        fs::create_dir(dir.path().join("config.json")).unwrap();

        let mut os_calls = Vec::new();
        let err = update_launch_at_login_atomically_with(
            &mgr,
            true,
            true,
            |_| {},
            || Some(false),
            |enabled| {
                os_calls.push(enabled);
                LaunchAtLoginSyncOutcome::applied(enabled)
            },
        )
        .unwrap_err();
        assert_eq!(os_calls, vec![true, false]);
        assert!(!mgr.current().general.enable_auto_start_up);
        assert!(!err.to_string().contains("also failed to roll back"));

        // When rollback itself fails, surface both the persistence and rollback failure details.
        let mut rollback_fail_calls = Vec::new();
        let combined_err = update_launch_at_login_atomically_with(
            &mgr,
            true,
            true,
            |_| {},
            || Some(false),
            |enabled| {
                rollback_fail_calls.push(enabled);
                if enabled {
                    LaunchAtLoginSyncOutcome::applied(true)
                } else {
                    LaunchAtLoginSyncOutcome::failed(false, None, "rollback WinRT error")
                }
            },
        )
        .unwrap_err();
        assert_eq!(rollback_fail_calls, vec![true, false]);
        assert!(combined_err.to_string().contains(
            "also failed to roll back OS launch-at-login state to false: rollback WinRT error"
        ));
    }

    #[test]
    fn windows_microsoft_store_path_detection() {
        assert!(is_windows_microsoft_store_path(Path::new(
            r"C:\Program Files\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_1.0\CrossPaste.exe"
        )));
        assert!(is_windows_microsoft_store_path(Path::new(
            r"\\?\c:\program files\windowsapps\CrossPaste\CrossPaste.exe"
        )));
        // Secondary MSIX package volumes (non-system drives and custom package volumes).
        assert!(is_windows_microsoft_store_path(Path::new(
            r"D:\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe"
        )));
        assert!(is_windows_microsoft_store_path(Path::new(
            r"\\?\E:\StoreApps\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe"
        )));
        assert!(!is_windows_microsoft_store_path(Path::new(
            r"C:\Program Files\WindowsAppsOther\CrossPaste.exe"
        )));
        assert!(!is_windows_microsoft_store_path(Path::new(
            r"C:\Program Files\CrossPaste\CrossPaste.exe"
        )));
        assert!(!is_windows_microsoft_store_path(Path::new(
            r"D:\Apps\CrossPaste\CrossPaste.exe"
        )));
        // Byte offset 28 falls inside a multi-byte UTF-8 character; must not panic.
        assert!(!is_windows_microsoft_store_path(Path::new(
            r"C:\Users\张三\Desktop\跨平台工具\CrossPaste.Windows.exe"
        )));
    }

    #[test]
    fn windows_expected_reg_value_and_startup_task_for_standard_and_store_installs() {
        let standard =
            WindowsAppStartUpService::new(r"C:\Program Files\CrossPaste\CrossPaste.exe", false);
        assert_eq!(
            standard.expected_reg_value(),
            Some(r#""C:\Program Files\CrossPaste\CrossPaste.exe" --minimize"#.to_owned())
        );
        assert_eq!(standard.startup_task_id(), None);

        let store = WindowsAppStartUpService::new(
            r"C:\Program Files\WindowsApps\CrossPaste\CrossPaste.exe",
            true,
        );
        assert_eq!(store.expected_reg_value(), None);
        assert_eq!(store.startup_task_id(), Some(WINDOWS_STORE_STARTUP_TASK_ID));
    }

    #[test]
    fn windows_legacy_store_run_value_detection() {
        assert!(is_legacy_windows_store_run_value(
            r"explorer.exe shell:appsFolder\ShenzhenCompileFutureTech.CrossPaste_gphsk9mrjnczc!CrossPaste"
        ));
        assert!(is_legacy_windows_store_run_value(
            r"  EXPLORER.EXE SHELL:APPSFOLDER\SHENZHENCOMPILEFUTURETECH.CROSSPASTE_GPHSK9MRJNCZC!Crosspaste  "
        ));
        assert!(is_legacy_windows_store_run_value(
            r#""C:\Program Files\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe" --minimize"#
        ));
        assert!(is_legacy_windows_store_run_value(
            r"C:\Program Files\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_2.3.0.0_x64__gphsk9mrjnczc\CrossPaste.exe"
        ));
        // Secondary-volume Store installs written by 3.0.0 non-Store fallback path.
        assert!(is_legacy_windows_store_run_value(
            r#""D:\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe" --minimize"#
        ));
        assert!(is_legacy_windows_store_run_value(
            r#""E:\CustomStore\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe" --minimize"#
        ));
        assert!(!is_legacy_windows_store_run_value(
            r#""C:\Program Files\CrossPaste\CrossPaste.exe" --minimize"#
        ));
        assert!(!is_legacy_windows_store_run_value(
            r#""D:\Portable\CrossPaste\CrossPaste.exe" --minimize"#
        ));
        assert!(!is_legacy_windows_store_run_value(
            r#""C:\Users\alice\AppData\Local\Programs\CrossPaste\CrossPaste.exe" --minimize"#
        ));
        assert!(!is_legacy_windows_store_run_value(""));
    }

    #[cfg(windows)]
    #[test]
    fn windows_registry_round_trip_and_production_gating() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let test_subkey = format!(
            r"Software\CrossPaste\TestAutoStartup-{}-{nanos}",
            std::process::id()
        );
        struct CleanupKey(String);
        impl Drop for CleanupKey {
            fn drop(&mut self) {
                win_reg::delete_hkcu_key(&self.0);
            }
        }
        let _cleanup = CleanupKey(test_subkey.clone());

        let exe = r"C:\Program Files\CrossPaste\CrossPaste.exe";
        let service = WindowsAppStartUpService::with_registry_target(
            test_subkey.clone(),
            APP_NAME,
            exe,
            false,
        );

        assert!(!service.is_auto_start_up());
        service.follow_config(true);
        assert!(service.is_auto_start_up());
        assert_eq!(
            win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
            Some(format!(r#""{exe}" --minimize"#))
        );

        // Stale/legacy entry is updated by `make_auto_start_up` and cleaned up by `remove_auto_start_up`.
        win_reg::write_hkcu_string(&test_subkey, APP_NAME, r"C:\Old\CrossPaste.exe").unwrap();
        assert!(!service.is_auto_start_up());
        service.remove_auto_start_up();
        assert_eq!(
            win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
            None
        );

        // Non-production wrapper is a no-op; production wrapper delegates.
        let dev = DesktopAppStartUpService::with_windows(
            false,
            WindowsAppStartUpService::with_registry_target(
                test_subkey.clone(),
                APP_NAME,
                exe,
                false,
            ),
        );
        dev.follow_config(true);
        assert!(!dev.is_auto_start_up());
        assert_eq!(
            win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
            None
        );

        let prod = DesktopAppStartUpService::with_windows(
            true,
            WindowsAppStartUpService::with_registry_target(
                test_subkey.clone(),
                APP_NAME,
                exe,
                false,
            ),
        );
        prod.follow_config(true);
        assert!(prod.is_auto_start_up());
        prod.follow_config(false);
        assert!(!prod.is_auto_start_up());

        // Store cleanup deletes legacy Store Run entries while leaving standalone Run entries alone.
        let store = WindowsAppStartUpService::with_registry_target(
            test_subkey.clone(),
            APP_NAME,
            r"C:\Program Files\WindowsApps\CrossPaste\CrossPaste.exe",
            true,
        );
        win_reg::write_hkcu_string(
            &test_subkey,
            APP_NAME,
            r"explorer.exe shell:appsFolder\ShenzhenCompileFutureTech.CrossPaste_gphsk9mrjnczc!CrossPaste",
        )
        .unwrap();
        store.cleanup_legacy_store_run_entry();
        assert_eq!(
            win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
            None
        );

        let standalone_cmd = format!(r#""{exe}" --minimize"#);
        win_reg::write_hkcu_string(&test_subkey, APP_NAME, &standalone_cmd).unwrap();
        store.cleanup_legacy_store_run_entry();
        assert_eq!(
            win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
            Some(standalone_cmd)
        );
    }

    /// Matches Kotlin `LinuxAppStartUpService.makeAutoStartUp` (`DesktopAppStartUpService.kt:309-334`).
    #[test]
    fn linux_autostart_desktop_matches_kotlin_format() {
        let home = tempfile::tempdir().unwrap();
        let exe = Path::new("/opt/crosspaste/bin/crosspaste-linux");
        let service = LinuxAppStartUpService::new(home.path(), exe);

        assert!(!service.is_auto_start_up());
        service.make_auto_start_up();
        assert!(service.is_auto_start_up());

        let expected = "\
[Desktop Entry]
Type=Application
Name=CrossPaste
Exec=/opt/crosspaste/bin/crosspaste-linux --minimize
Categories=Utility;
Terminal=false
X-GNOME-Autostart-enabled=true
X-GNOME-Autostart-Delay=10
X-MATE-Autostart-Delay=10
X-KDE-autostart-after=panel";
        assert_eq!(
            service.desktop_file_path(),
            home.path().join(".config/autostart/crosspaste.desktop")
        );
        assert_eq!(
            fs::read_to_string(service.desktop_file_path()).unwrap(),
            expected
        );

        // Refreshes stale CrossPaste-managed entries (e.g. Kotlin upgrade or moved AppImage)
        // while preserving desktop-environment disable flags (`Hidden=true`,
        // `X-GNOME-Autostart-enabled=false`).
        fs::write(
            service.desktop_file_path(),
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=CrossPaste\n\
             Exec=/usr/lib/crosspaste/bin/CrossPaste --minimize\n\
             Categories=Utility\n\
             Hidden=true\n\
             X-GNOME-Autostart-enabled=false\n",
        )
        .unwrap();
        service.make_auto_start_up();
        assert_eq!(
            fs::read_to_string(service.desktop_file_path()).unwrap(),
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=CrossPaste\n\
             Exec=/opt/crosspaste/bin/crosspaste-linux --minimize\n\
             Categories=Utility;\n\
             Hidden=true\n\
             X-GNOME-Autostart-enabled=false\n"
        );

        // Does not overwrite unrelated custom files.
        fs::write(service.desktop_file_path(), "custom").unwrap();
        service.make_auto_start_up();
        assert_eq!(
            fs::read_to_string(service.desktop_file_path()).unwrap(),
            "custom"
        );

        service.follow_config(false);
        assert!(!service.is_auto_start_up());
        service.remove_auto_start_up();
        assert!(!service.is_auto_start_up());
    }

    /// Strict freedesktop Desktop Entry `string` value unescaper (matching GLib `GKeyFile`):
    /// only `\s`, `\n`, `\t`, `\r`, and `\\` are valid escape sequences.
    fn unescape_desktop_entry_string(raw: &str) -> Result<String, String> {
        let mut out = String::with_capacity(raw.len());
        let mut chars = raw.chars();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            match chars.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                other => return Err(format!("invalid Desktop Entry escape: \\{other:?}")),
            }
        }
        Ok(out)
    }

    /// Parses a decoded freedesktop `Exec` command string into argv tokens (with `%%` → `%`).
    fn parse_desktop_exec_args(exec_value: &str) -> Result<Vec<String>, String> {
        let mut args = Vec::new();
        let mut current = String::new();
        let mut in_token = false;
        let mut in_quotes = false;
        let mut chars = exec_value.chars().peekable();
        while let Some(ch) = chars.next() {
            if in_quotes {
                match ch {
                    '"' => in_quotes = false,
                    '\\' => match chars.next() {
                        Some(esc @ ('"' | '`' | '$' | '\\')) => current.push(esc),
                        other => return Err(format!("invalid Exec quote escape: \\{other:?}")),
                    },
                    '%' => {
                        if chars.next() != Some('%') {
                            return Err("unescaped % field code in Exec".into());
                        }
                        current.push('%');
                    }
                    _ => current.push(ch),
                }
            } else {
                match ch {
                    '"' => {
                        in_quotes = true;
                        in_token = true;
                    }
                    c if c.is_ascii_whitespace() => {
                        if in_token {
                            args.push(std::mem::take(&mut current));
                            in_token = false;
                        }
                    }
                    '%' => {
                        if chars.next() != Some('%') {
                            return Err("unescaped % field code in Exec".into());
                        }
                        in_token = true;
                        current.push('%');
                    }
                    _ => {
                        in_token = true;
                        current.push(ch);
                    }
                }
            }
        }
        if in_quotes {
            return Err("unterminated quote in Exec".into());
        }
        if in_token {
            args.push(current);
        }
        Ok(args)
    }

    #[test]
    fn linux_autostart_quotes_spaces_and_escapes_special_exec_chars() {
        let cases = [
            "/opt/crosspaste/bin/crosspaste-linux",
            "/home/user/My Apps/100%$CrossPaste/crosspaste-linux",
            r#"/home/user/a\b"c`d'e/crosspaste-linux"#,
            "/home/user/tab\there/100%/crosspaste-linux",
        ];

        for raw_exe in cases {
            let config_dir = tempfile::tempdir().unwrap();
            let service = LinuxAppStartUpService::with_config_dir(config_dir.path(), raw_exe);
            service.make_auto_start_up();
            let content = fs::read_to_string(service.desktop_file_path()).unwrap();
            let raw_exec = content
                .lines()
                .find_map(|line| line.strip_prefix("Exec="))
                .expect("Exec= line missing");

            // Layer 2 (GKeyFile string unescape) -> Layer 1 (Exec argument unquote)
            let decoded_string = unescape_desktop_entry_string(raw_exec)
                .unwrap_or_else(|e| panic!("GKeyFile rejected {raw_exec:?}: {e}"));
            let argv = parse_desktop_exec_args(&decoded_string)
                .unwrap_or_else(|e| panic!("Exec parser rejected {decoded_string:?}: {e}"));
            assert_eq!(argv, vec![raw_exe.to_owned(), "--minimize".to_owned()]);
        }

        // Verify the exact serialized form for `$` + `%` + spaces includes double-backslash `\\$`.
        let config_dir = tempfile::tempdir().unwrap();
        let exe = Path::new("/home/user/My Apps/100%$CrossPaste/crosspaste-linux");
        let service = LinuxAppStartUpService::with_config_dir(config_dir.path(), exe);
        service.make_auto_start_up();
        let content = fs::read_to_string(service.desktop_file_path()).unwrap();
        assert!(content.contains(
            "Exec=\"/home/user/My Apps/100%%\\\\$CrossPaste/crosspaste-linux\" --minimize"
        ));
    }

    #[test]
    fn linux_autostart_production_gating_delegates_and_dev_is_noop() {
        let home = tempfile::tempdir().unwrap();
        let dev = DesktopAppStartUpService::with_linux(
            false,
            LinuxAppStartUpService::new(home.path(), "/usr/bin/crosspaste-linux"),
        );
        dev.follow_config(true);
        assert!(!dev.is_auto_start_up());
        assert!(
            !home
                .path()
                .join(".config/autostart/crosspaste.desktop")
                .exists()
        );

        let prod = DesktopAppStartUpService::with_linux(
            true,
            LinuxAppStartUpService::new(home.path(), "/usr/bin/crosspaste-linux"),
        );
        prod.follow_config(true);
        assert!(prod.is_auto_start_up());
        assert!(
            home.path()
                .join(".config/autostart/crosspaste.desktop")
                .exists()
        );

        prod.follow_config(false);
        assert!(!prod.is_auto_start_up());
        assert!(
            !home
                .path()
                .join(".config/autostart/crosspaste.desktop")
                .exists()
        );
    }

    #[test]
    fn linux_persistent_executable_prefers_validated_appimage_path() {
        let dir = tempfile::tempdir().unwrap();
        let appdir = dir.path().join("appimage_extracted");
        let inner_bin = appdir.join("usr/bin/crosspaste-linux");
        fs::create_dir_all(inner_bin.parent().unwrap()).unwrap();
        fs::write(&inner_bin, b"inner").unwrap();

        let outer_appimage = dir.path().join("CrossPaste-3.0.0.AppImage");
        fs::write(&outer_appimage, b"appimage").unwrap();

        // Valid APPIMAGE + APPDIR containing current_exe -> returns outer APPIMAGE
        assert_eq!(
            resolve_linux_persistent_executable(
                &inner_bin,
                Some(outer_appimage.as_os_str()),
                Some(appdir.as_os_str()),
            ),
            outer_appimage
        );

        // Unrelated executable outside APPDIR -> ignores APPIMAGE
        let other_bin = dir.path().join("other/crosspaste-linux");
        fs::create_dir_all(other_bin.parent().unwrap()).unwrap();
        fs::write(&other_bin, b"other").unwrap();
        assert_eq!(
            resolve_linux_persistent_executable(
                &other_bin,
                Some(outer_appimage.as_os_str()),
                Some(appdir.as_os_str()),
            ),
            other_bin
        );

        // Missing or relative APPIMAGE -> falls back to current_exe
        assert_eq!(
            resolve_linux_persistent_executable(
                &inner_bin,
                Some(std::ffi::OsStr::new("relative.AppImage")),
                Some(appdir.as_os_str()),
            ),
            inner_bin
        );
        assert_eq!(
            resolve_linux_persistent_executable(&inner_bin, None, Some(appdir.as_os_str())),
            inner_bin
        );

        // Extract-and-run detection: `appimage_extracted_*` dir or truthy env preserves flag,
        // while FUSE `.mount_*` without env omits it.
        let extracted_dir = dir.path().join("appimage_extracted_abc123");
        let extracted_bin = extracted_dir.join("usr/bin/crosspaste-linux");
        fs::create_dir_all(extracted_bin.parent().unwrap()).unwrap();
        fs::write(&extracted_bin, b"inner").unwrap();
        let extracted_info = resolve_linux_persistent_executable_info(
            &extracted_bin,
            Some(outer_appimage.as_os_str()),
            Some(extracted_dir.as_os_str()),
            None,
        );
        assert!(extracted_info.is_appimage);
        assert!(extracted_info.appimage_extract_and_run);

        let mount_dir = dir.path().join(".mount_CrossP123");
        let mount_bin = mount_dir.join("usr/bin/crosspaste-linux");
        fs::create_dir_all(mount_bin.parent().unwrap()).unwrap();
        fs::write(&mount_bin, b"inner").unwrap();
        let mount_info = resolve_linux_persistent_executable_info(
            &mount_bin,
            Some(outer_appimage.as_os_str()),
            Some(mount_dir.as_os_str()),
            None,
        );
        assert!(mount_info.is_appimage);
        assert!(!mount_info.appimage_extract_and_run);

        let mount_with_env = resolve_linux_persistent_executable_info(
            &mount_bin,
            Some(outer_appimage.as_os_str()),
            Some(mount_dir.as_os_str()),
            Some(std::ffi::OsStr::new("1")),
        );
        assert!(mount_with_env.appimage_extract_and_run);

        // Autostart desktop entry includes `--appimage-extract-and-run` only when enabled.
        let cfg = tempfile::tempdir().unwrap();
        let svc = LinuxAppStartUpService::with_config_dir(cfg.path(), &outer_appimage)
            .with_appimage_extract_and_run(true);
        svc.make_auto_start_up();
        let content = fs::read_to_string(svc.desktop_file_path()).unwrap();
        assert!(content.contains("--appimage-extract-and-run --minimize"));
    }
}
