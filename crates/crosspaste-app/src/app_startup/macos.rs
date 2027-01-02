//! macOS launch-at-login backend (`SMAppService.mainApp` + legacy LaunchAgent cleanup).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::paths;

#[cfg(target_os = "macos")]
use super::LaunchAtLoginBlockedReason;
use super::LaunchAtLoginSyncOutcome;

/// macOS bundle identifier used by Kotlin (`-Dmac.bundleID=com.crosspaste.mac`) and packaged macOS
/// app bundles (`CFBundleIdentifier`).
pub const MACOS_BUNDLE_ID: &str = "com.crosspaste.mac";
const LAUNCH_AGENTS_REL_DIR: &str = "Library/LaunchAgents";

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
pub(super) fn reconcile_macos_login_item_with(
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
pub(super) fn map_macos_enable_result(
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
pub(super) fn combine_macos_disable_results(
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
