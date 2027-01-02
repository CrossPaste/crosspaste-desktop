use std::sync::Arc;

use crosspaste_app::plugin::PluginEnableApproval;

use crate::changelog::{ChangelogEntry, load_changelog_entries};
use crate::crossmouse_promo::{
    CrossMousePromoListener, CrossMousePromoSnapshot, CrossMousePromoSubscriptionHandle,
};
use crate::error::UiError;
use crate::i18n::{LocaleInfo, LocaleListener, LocaleSnapshot, LocaleSubscriptionHandle, TextArg};
use crate::notification_center::{
    NotificationCenterListener, NotificationCenterSnapshot, NotificationCenterSubscriptionHandle,
};
use crate::notifications::{
    NotificationListener, NotificationMessageType, NotificationSubscriptionHandle,
};
use crate::official_plugins::{
    OfficialPluginInstallOutcome, OfficialPluginsListener, OfficialPluginsSnapshot,
    OfficialPluginsSubscriptionHandle,
};
use crate::plugins::{
    PluginListSnapshot, PluginRunResult, PluginsListener, PluginsSubscriptionHandle,
};
use crate::relative_time::RelativeTime;
use crate::settings::{SettingsPatch, SettingsSnapshot};

use super::AppHost;

impl AppHost {
    // MARK: - Notifications

    /// Subscribes to live UI notifications (toasts / status notices).
    pub fn subscribe_notifications(
        &self,
        listener: Arc<dyn NotificationListener>,
    ) -> Result<NotificationSubscriptionHandle, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.notifications.subscribe(listener))
    }

    /// Emits a localized notification through the shared notification bus.
    pub fn send_notification(
        &self,
        title: String,
        message: Option<String>,
        message_type: NotificationMessageType,
        duration_ms: Option<u64>,
    ) -> Result<(), UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.notifications
            .send(title, message, message_type, duration_ms);
        Ok(())
    }

    /// Returns the active locale and layout direction snapshot.
    pub fn current_locale(&self) -> LocaleSnapshot {
        self.localization.current_locale()
    }

    /// Lists all 10 supported desktop locales in Kotlin's `SupportedLanguages.LANGUAGE_LIST` order.
    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        self.localization.supported_locales()
    }

    /// Switches the active UI language, persists Kotlin's legacy language code to `appConfig.json`,
    /// and notifies all locale subscribers.
    pub fn set_locale(&self, locale: &str) -> Result<LocaleSnapshot, UiError> {
        let info = crate::i18n::I18nCatalog::global()
            .locale_info(locale)
            .ok_or_else(|| UiError::InvalidInput(format!("unsupported locale: {locale}")))?;
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            app.save_language(&info.legacy_code).map_err(|e| {
                UiError::InvalidInput(format!("failed to persist language setting: {e}"))
            })?;
        }
        let snapshot = self.localization.set_locale(&info.code)?;
        let guide = self
            .guide
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(guide) = guide
            && let Err(error) = guide.update_data()
        {
            tracing::warn!(%error, locale = %info.code, "Failed to update guide cards for new locale");
        }
        Ok(snapshot)
    }

    /// Subscribes to active-locale and layout-direction changes.
    pub fn subscribe_locale(
        &self,
        listener: Arc<dyn LocaleListener>,
    ) -> Result<LocaleSubscriptionHandle, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.localization.subscribe(listener))
    }

    /// Formats a Fluent message key in the active locale with English fallback.
    pub fn translate(&self, key: &str, args: &[TextArg]) -> String {
        self.localization.translate(key, args)
    }

    /// Computes relative time labels for visible rows in the active locale without republishing
    /// history snapshots.
    pub fn format_relative_times(&self, timestamps_ms: &[i64]) -> Vec<RelativeTime> {
        self.localization.format_relative_times_now(timestamps_ms)
    }

    /// Loads saved notifications from `notifications.json` (quarantining corrupt files).
    pub fn load_saved_notifications(&self) -> Result<NotificationCenterSnapshot, UiError> {
        self.notification_center.load()
    }

    /// Returns the latest in-memory Notification Center snapshot localized in the current locale.
    pub fn current_saved_notifications(&self) -> NotificationCenterSnapshot {
        self.notification_center.current_snapshot()
    }

    /// Saves a persistent notice to the Notification Center. Returns `false` if `once_key` was
    /// already delivered previously.
    pub fn save_notification(
        &self,
        title_key: String,
        message_key: Option<String>,
        message_type: NotificationMessageType,
        once_key: Option<String>,
        message_args: Vec<String>,
    ) -> Result<bool, UiError> {
        self.notification_center
            .save(title_key, message_key, message_type, once_key, message_args)
    }

    /// Clears all saved notifications while retaining `deliveredOnceKeys`.
    pub fn clear_saved_notifications(&self) -> Result<NotificationCenterSnapshot, UiError> {
        self.notification_center.clear_all()
    }

    /// Subscribes `listener` to Notification Center updates.
    pub fn subscribe_saved_notifications(
        &self,
        listener: Arc<dyn NotificationCenterListener>,
    ) -> Result<NotificationCenterSubscriptionHandle, UiError> {
        Ok(self.notification_center.subscribe(listener))
    }

    /// Seeds `lastSeenChangelogVersion` once when blank, matching Kotlin `MainMenuView.kt`:
    /// fresh installs seed `currentVersion` (no badge), while upgrades from older builds seed
    /// `"0.0.0"` so the unread changelog badge is shown.
    pub fn seed_changelog_version_if_needed(&self) -> Result<SettingsSnapshot, UiError> {
        let current = self.settings.current_snapshot();
        if !current.last_seen_changelog_version.trim().is_empty() {
            return Ok(current);
        }
        let seed = if self.first_launch {
            self.settings.app_version().to_owned()
        } else {
            "0.0.0".to_owned()
        };
        self.settings.update(SettingsPatch {
            last_seen_changelog_version: Some(seed),
            ..Default::default()
        })
    }

    /// Loads bundled product changelog entries localized for the active UI language.
    pub fn load_changelog_entries(&self) -> Vec<ChangelogEntry> {
        load_changelog_entries(&self.localization.current_locale().locale)
    }

    /// Returns the user plugins folder path (`<storage_root>/plugins`), creating it if needed.
    pub fn plugins_directory(&self) -> Result<String, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(plugins.plugins_directory())
    }

    /// Returns the latest cached plugin list snapshot localized in the active UI language.
    pub fn current_plugins(&self) -> Result<PluginListSnapshot, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(plugins.current_snapshot())
    }

    /// Rescans the plugins directory and rechecks executable dependencies.
    pub fn reload_plugins(&self) -> Result<PluginListSnapshot, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        plugins.reload()
    }

    /// Persists the user's enable/disable decision for the plugin at `directory_path`.
    /// Enabling requires `approval` matching the manifest currently loaded for `directory_path`.
    pub fn set_plugin_enabled(
        &self,
        directory_path: String,
        enabled: bool,
        approval: Option<PluginEnableApproval>,
    ) -> Result<PluginListSnapshot, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        let snapshot = plugins.set_enabled(&directory_path, enabled, approval.as_ref())?;
        if enabled && crate::crossmouse_promo::is_crossmouse_enabled(&snapshot) {
            let promo = self
                .crossmouse_promo
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            if let Some(promo) = promo {
                promo.record_crossmouse_enabled();
            }
        }
        Ok(snapshot)
    }

    /// Subscribes `listener` to plugin list and localization updates.
    pub fn subscribe_plugins(
        &self,
        listener: Arc<dyn PluginsListener>,
    ) -> Result<PluginsSubscriptionHandle, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(plugins.subscribe(listener))
    }

    /// Executes a runnable plugin on `paste_id` (optionally with submenu `action_id`).
    pub fn run_plugin_on_paste(
        &self,
        directory_path: String,
        paste_id: i64,
        action_id: Option<String>,
    ) -> Result<PluginRunResult, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        plugins.run_on_paste(&directory_path, paste_id, action_id.as_deref())
    }

    /// Asks a running service plugin exposing a settings UI to open its settings window.
    pub fn open_service_plugin_settings(&self, directory_path: String) -> Result<(), UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        plugins.open_service_plugin_settings(&directory_path)
    }

    /// Restarts an enabled service plugin and returns the refreshed plugin list snapshot.
    pub fn restart_service_plugin(
        &self,
        directory_path: String,
    ) -> Result<PluginListSnapshot, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        plugins.restart_service_plugin(&directory_path)
    }

    /// Returns the latest cached CrossMouse discovery / owned-install prompt snapshot.
    pub fn current_crossmouse_promo(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let promo = self
            .crossmouse_promo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(promo.current_snapshot())
    }

    /// Subscribes `listener` to CrossMouse prompt eligibility and localization updates.
    pub fn subscribe_crossmouse_promo(
        &self,
        listener: Arc<dyn CrossMousePromoListener>,
    ) -> Result<CrossMousePromoSubscriptionHandle, UiError> {
        let promo = self
            .crossmouse_promo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(promo.subscribe(listener))
    }

    /// Marks the Plugins page as viewed once, permanently clearing the Extensions / Plugins
    /// navigation red-dot badge, and returns the refreshed snapshot.
    pub fn mark_crossmouse_plugins_page_viewed(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let promo = self
            .crossmouse_promo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        promo.mark_plugins_page_viewed()
    }

    /// Permanently dismisses the once-in-a-lifetime Main Window top notice and simultaneously
    /// hides the Devices banner (leaving only the silent Plugins page card).
    pub fn dismiss_crossmouse_notice(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let promo = self
            .crossmouse_promo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        promo.dismiss_notice()
    }

    /// Marks the once-in-a-lifetime Main Window top notice as completed after the user clicks its
    /// primary CTA button (and clears the Plugins red dot as it navigates to Plugins).
    pub fn complete_crossmouse_notice_action(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let promo = self
            .crossmouse_promo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        promo.complete_notice_action()
    }

    /// Dismisses the "You already own CrossMouse" utility prompt in Devices / top notice and
    /// returns the refreshed snapshot.
    pub fn dismiss_crossmouse_owned_prompt(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let promo = self
            .crossmouse_promo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        promo.dismiss_owned_prompt()
    }

    /// Returns the latest cached official plugins catalog & install-progress snapshot.
    pub fn current_official_plugins(&self) -> Result<OfficialPluginsSnapshot, UiError> {
        let svc = self
            .official_plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(svc.current_snapshot())
    }

    /// Subscribes `listener` to official plugin catalog, update-availability, and download
    /// progress snapshots.
    pub fn subscribe_official_plugins(
        &self,
        listener: Arc<dyn OfficialPluginsListener>,
    ) -> Result<OfficialPluginsSubscriptionHandle, UiError> {
        let svc = self
            .official_plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(svc.subscribe(listener))
    }

    /// Refreshes remote official plugin release metadata (respecting a 15-minute cache unless
    /// `force` is `true`).
    pub fn refresh_official_plugins(
        &self,
        force: bool,
    ) -> Result<OfficialPluginsSnapshot, UiError> {
        let svc = self
            .official_plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        svc.refresh(force)
    }

    /// Downloads, verifies (SHA-256 + optional `SHA256SUMS.txt`), safely extracts, and
    /// atomically installs or updates the official plugin identified by `plugin_id`.
    pub fn install_or_update_official_plugin(
        &self,
        plugin_id: String,
    ) -> Result<OfficialPluginInstallOutcome, UiError> {
        let svc = self
            .official_plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        svc.install_or_update(&plugin_id)
    }

    /// Cancels an active download/check for `plugin_id`.
    pub fn cancel_official_plugin_install(&self, plugin_id: String) -> Result<(), UiError> {
        let svc = self
            .official_plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        svc.cancel_install(&plugin_id)
    }

    /// Stops and removes an installed official plugin by `plugin_id`, optionally checking that
    /// the active directory still matches `expected_directory`.
    pub fn uninstall_official_plugin(
        &self,
        plugin_id: String,
        expected_directory: Option<String>,
    ) -> Result<PluginListSnapshot, UiError> {
        let svc = self
            .official_plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        svc.uninstall(&plugin_id, expected_directory.as_deref())
    }
}
