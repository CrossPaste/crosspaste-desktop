//! L3 GTK-free Linux application shell coordinator.
//!
//! Sole owner of [`AppLifecycleController<AppHost>`] across the Linux shell so L4 GTK views
//! (`crate::ui::*`) never import, hold, or invoke [`AppHost`] directly
//! (`docs/rewrite/ui-patterns.md` Hard Boundary Rule #1).
//!
//! Responsibilities:
//! - Host startup and synchronous shutdown orchestration
//! - Attaching L2 GTK-free stores (`AppStores`, `HistoryStore`, `PastePanelStore`) to the active host
//! - Network/wake monitor bridge, Wayland remote-desktop restore token persistence, and idle memory
//!   reclamation (`PRAGMA shrink_memory` + `malloc_trim(0)`)
//! - Implementing [`PasteHost`] for [`crate::controllers::paste_action::PasteActionController`]
//! - Exposing typed domain query and mutation facades for Search Window, Main Window, and Paste Panel

use std::path::Path;
use std::sync::Arc;

use crosspaste_ui_core::{
    AccountActionOutcome, AddDeviceOutcome, AppHost, ChangelogEntry, ConnectedDeviceViewModel,
    CrossMousePromoSnapshot, DroppedPastePayload, EmailCodeStartOutcome, ExportRequest,
    ExportResult, FullscreenState, ImportResult, LocaleInfo, NotificationCenterSnapshot,
    OfficialPluginInstallOutcome, OfficialPluginsSnapshot, PairingV3UiResult, PasteDetailViewModel,
    PasteEditOutcome, PasteEditSession, PasteTagViewModel, PasteWriteMode, PasteWriteOutcome,
    PluginEnableApproval, PluginRunResult, RelativeTime, RichTextDocument, SettingsPatch,
    SettingsSnapshot, ShortcutAction, ShortcutKeyViewModel, ShortcutPasteKind,
    ShortcutUpdateResult, ShortcutsSnapshot, StorageStatisticsViewModel, TextArg,
    TransferProgressListener, UiError, current_platform_key_catalog, format_relative_times_now,
    load_changelog_entries, supported_locales,
};
use tracing::warn;

use crate::controllers::lifecycle::{AppLifecycleController, HostLifecycleState};
use crate::controllers::paste_action::PasteHost;
use crate::platform::network_monitor::LinuxNetworkWakeMonitor;
use crate::platform::wayland_portal::RestoreTokenStore;
use crate::stores::AppStores;
use crate::stores::history::{HistoryStore, TailFetchRequest, TailFetchResult, execute_tail_fetch};
use crate::stores::paste_panel_store::PastePanelStore;

/// Main-thread wakeup callbacks passed by the GTK shell when attaching app-scoped L2 stores.
pub struct AppStoreWakeups {
    pub settings: Box<dyn Fn() + Send + Sync + 'static>,
    pub network_interfaces: Box<dyn Fn() + Send + Sync + 'static>,
    pub locale: Box<dyn Fn() + Send + Sync + 'static>,
    pub sync_progress: Box<dyn Fn() + Send + Sync + 'static>,
    pub live_notifications: Box<dyn Fn() + Send + Sync + 'static>,
    pub saved_notifications: Box<dyn Fn() + Send + Sync + 'static>,
    pub shortcuts: Box<dyn Fn() + Send + Sync + 'static>,
    pub plugins: Box<dyn Fn() + Send + Sync + 'static>,
    pub crossmouse_promo: Box<dyn Fn() + Send + Sync + 'static>,
    pub official_plugins: Box<dyn Fn() + Send + Sync + 'static>,
    pub account: Box<dyn Fn() + Send + Sync + 'static>,
    pub devices: Box<dyn Fn() + Send + Sync + 'static>,
}

fn trim_allocator_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: `malloc_trim(0)` is a thread-safe glibc hint with no pointer arguments.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

/// L3 GTK-free shell coordinator mediating all interactions between GTK views/stores and `AppHost`.
pub struct AppShellCoordinator {
    lifecycle: Arc<AppLifecycleController<AppHost>>,
}

impl Default for AppShellCoordinator {
    fn default() -> Self {
        Self {
            lifecycle: Arc::new(AppLifecycleController::<AppHost>::new()),
        }
    }
}

impl AppShellCoordinator {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn active_host(&self) -> Option<Arc<AppHost>> {
        self.lifecycle.active_host()
    }

    fn require_host(&self) -> Result<Arc<AppHost>, UiError> {
        self.active_host().ok_or(UiError::HostStopped)
    }

    // ========================================================================
    // Lifecycle, Store Subscriptions, Network Monitor & Memory Reclamation
    // ========================================================================

    pub fn start<C>(&self, on_state: C)
    where
        C: Fn(HostLifecycleState) + Send + Sync + 'static,
    {
        self.lifecycle.start(on_state);
    }

    pub fn restart<C>(&self, on_state: C)
    where
        C: Fn(HostLifecycleState) + Send + Sync + 'static,
    {
        self.lifecycle.restart(on_state);
    }

    pub fn shutdown_synchronously(&self) {
        self.lifecycle.shutdown_synchronously();
    }

    pub fn is_host_running(&self) -> bool {
        self.lifecycle.is_host_running()
    }

    pub fn is_first_launch(&self) -> bool {
        self.active_host().is_some_and(|h| h.is_first_launch())
    }

    /// Triggers non-blocking SQLite page-cache reclamation on the active host (when present) and
    /// asks glibc to return freed heap arenas back to the Linux kernel.
    pub fn reclaim_idle_memory(&self) {
        let dispatched = self
            .active_host()
            .map(|h| h.release_idle_memory_with_callback(trim_allocator_memory))
            .unwrap_or(false);
        if !dispatched {
            trim_allocator_memory();
        }
    }

    /// Attaches all app-scoped L2 stores (and the Search Window's sync progress stream) to the
    /// active host, seeds the changelog baseline, and kicks off the initial saved notifications
    /// load. Returns the current [`ShortcutsSnapshot`] when the host is running.
    pub fn attach_app_stores(
        &self,
        stores: &AppStores,
        history_store: &mut HistoryStore,
        wakeups: AppStoreWakeups,
    ) -> Option<ShortcutsSnapshot> {
        let host = self.active_host()?;

        let _ = host.seed_changelog_version_if_needed();
        let _ = host.load_saved_notifications();

        let _ = stores
            .settings
            .borrow_mut()
            .attach_settings(host.as_ref(), wakeups.settings);
        let _ = stores
            .settings
            .borrow_mut()
            .attach_network_interfaces(host.as_ref(), wakeups.network_interfaces);
        let _ = stores
            .locale
            .borrow_mut()
            .attach(host.as_ref(), wakeups.locale);
        let _ = history_store.attach_sync_progress(host.as_ref(), wakeups.sync_progress);
        let _ = stores
            .notifications
            .borrow_mut()
            .attach_live(host.as_ref(), wakeups.live_notifications);
        let _ = stores
            .notifications
            .borrow_mut()
            .attach_saved(host.as_ref(), wakeups.saved_notifications);
        let _ = stores
            .shortcuts
            .borrow_mut()
            .attach(host.as_ref(), wakeups.shortcuts);
        let _ = stores
            .plugins
            .borrow_mut()
            .attach(host.as_ref(), wakeups.plugins);
        let _ = stores
            .plugins
            .borrow_mut()
            .attach_crossmouse_promo(host.as_ref(), wakeups.crossmouse_promo);
        let _ = stores
            .plugins
            .borrow_mut()
            .attach_official_plugins(host.as_ref(), wakeups.official_plugins);
        let _ = stores
            .account
            .borrow_mut()
            .attach(host.as_ref(), wakeups.account);
        let _ = stores
            .devices
            .borrow_mut()
            .attach(host.as_ref(), wakeups.devices);

        let shortcuts = host
            .current_shortcuts()
            .unwrap_or_else(|_| stores.shortcuts.borrow().snapshot().clone());
        Some(shortcuts)
    }

    /// Attaches the Search Window's [`HistoryStore`] to the active host.
    pub fn attach_history_store<W>(
        &self,
        store: &mut HistoryStore,
        on_wakeup: W,
    ) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        let host = self.require_host()?;
        store.attach(host.as_ref(), on_wakeup)
    }

    /// Attaches the Quick Paste Panel's [`PastePanelStore`] to the active host.
    pub fn attach_paste_panel_store<W>(
        &self,
        store: &mut PastePanelStore,
        on_wakeup: W,
    ) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        let host = self.require_host()?;
        store.attach(host.as_ref(), on_wakeup)
    }

    /// Starts the OS network/sleep-wake monitor forwarding notifications into the active host.
    pub fn start_network_monitor(&self) -> Option<LinuxNetworkWakeMonitor> {
        let _ = self.active_host()?;
        let lifecycle_net = self.lifecycle.clone();
        let lifecycle_wake = self.lifecycle.clone();
        Some(LinuxNetworkWakeMonitor::start(
            move || {
                if let Some(host) = lifecycle_net.active_host()
                    && host.is_running()
                    && let Err(err) = host.notify_network_changed()
                {
                    warn!("notify_network_changed failed: {err}");
                }
            },
            move || {
                if let Some(host) = lifecycle_wake.active_host()
                    && host.is_running()
                    && let Err(err) = host.notify_system_wake()
                {
                    warn!("notify_system_wake failed: {err}");
                }
            },
        ))
    }

    pub fn execute_tail_fetch(&self, req: &TailFetchRequest) -> Result<TailFetchResult, UiError> {
        let host = self.require_host()?;
        execute_tail_fetch(host.as_ref(), req)
    }

    // ========================================================================
    // Localization, Changelog & App Metadata
    // ========================================================================

    pub fn translate(&self, key: &str, fallback: impl FnOnce() -> String) -> String {
        if let Some(host) = self.active_host() {
            host.translate(key, &[])
        } else {
            fallback()
        }
    }

    pub fn translate_args(
        &self,
        key: &str,
        args: &[TextArg],
        fallback: impl FnOnce() -> String,
    ) -> String {
        if let Some(host) = self.active_host() {
            host.translate(key, args)
        } else {
            fallback()
        }
    }

    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        self.active_host()
            .map(|h| h.supported_locales())
            .unwrap_or_else(supported_locales)
    }

    pub fn set_locale(&self, locale: &str) -> Result<(), UiError> {
        self.require_host()?.set_locale(locale).map(|_| ())
    }

    pub fn app_version(&self) -> Option<String> {
        self.active_host().map(|h| h.app_version().to_owned())
    }

    pub fn load_changelog_entries(&self, fallback_locale: &str) -> Vec<ChangelogEntry> {
        self.active_host()
            .map(|h| h.load_changelog_entries())
            .unwrap_or_else(|| load_changelog_entries(fallback_locale))
    }

    pub fn format_relative_times(&self, timestamps_ms: &[i64]) -> Vec<RelativeTime> {
        if let Some(host) = self.active_host() {
            host.format_relative_times(timestamps_ms)
        } else {
            format_relative_times_now(timestamps_ms)
        }
    }

    // ========================================================================
    // Settings, Sources & Platform Queries
    // ========================================================================

    pub fn current_settings(&self) -> Result<SettingsSnapshot, UiError> {
        self.require_host()?.current_settings()
    }

    pub fn update_settings(&self, patch: SettingsPatch) -> Result<SettingsSnapshot, UiError> {
        self.require_host()?.update_settings(patch)
    }

    pub fn distinct_paste_sources(&self) -> Result<Vec<String>, UiError> {
        self.require_host()?.distinct_paste_sources()
    }

    pub fn resolve_source_icon_path(&self, source: &str) -> Option<String> {
        self.active_host()
            .and_then(|h| h.resolve_source_icon_path(source).ok().flatten())
    }

    pub fn list_running_app_names(&self) -> Vec<String> {
        self.active_host()
            .map(|h| h.list_running_app_names())
            .unwrap_or_default()
    }

    pub fn resolve_linux_desktop_source(&self, path: &Path) -> Option<String> {
        self.active_host()
            .and_then(|h| h.resolve_linux_desktop_source(path))
    }

    pub fn platform_fullscreen_state(&self) -> Option<FullscreenState> {
        self.active_host().map(|h| h.platform_fullscreen_state())
    }

    // ========================================================================
    // History, Cards, Tags & Bubble Editor
    // ========================================================================

    pub fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, UiError> {
        self.require_host()?
            .copy_paste(paste_id, mode, update_create_time)
    }

    pub fn cut_paste(&self, paste_id: i64, undo_delay_ms: i64) -> Result<(), UiError> {
        self.require_host()?
            .cut_paste(paste_id, undo_delay_ms)
            .map(|_| ())
    }

    pub fn cancel_cut(&self, paste_id: i64) -> Result<(), UiError> {
        self.require_host()?.cancel_cut(paste_id)
    }

    pub fn delete_paste(&self, paste_id: i64) -> Result<(), UiError> {
        self.require_host()?.delete_paste(paste_id)
    }

    pub fn update_paste_title(&self, paste_id: i64, title: String) -> Result<(), UiError> {
        self.require_host()?.update_paste_title(paste_id, title)
    }

    pub fn get_paste_detail(&self, paste_id: i64) -> Result<PasteDetailViewModel, UiError> {
        self.require_host()?.get_paste_detail(paste_id)
    }

    pub fn get_paste_tags(&self, paste_id: i64) -> Vec<i64> {
        self.active_host()
            .and_then(|h| h.get_paste_tags(paste_id).ok())
            .unwrap_or_default()
    }

    pub fn toggle_paste_tag(&self, paste_id: i64, tag_id: i64) -> Result<Vec<i64>, UiError> {
        self.require_host()?.toggle_paste_tag(paste_id, tag_id)
    }

    pub fn list_tags(&self) -> Result<Vec<PasteTagViewModel>, UiError> {
        self.require_host()?.list_tags()
    }

    pub fn create_tag(&self, name: String, color: i64) -> Result<PasteTagViewModel, UiError> {
        self.require_host()?.create_tag(name, color)
    }

    pub fn rename_tag(&self, tag_id: i64, name: String) -> Result<(), UiError> {
        self.require_host()?.rename_tag(tag_id, name)
    }

    pub fn update_tag_color(&self, tag_id: i64, color: i64) -> Result<(), UiError> {
        self.require_host()?.update_tag_color(tag_id, color)
    }

    pub fn delete_tag(&self, tag_id: i64) -> Result<(), UiError> {
        self.require_host()?.delete_tag(tag_id)
    }

    pub fn reorder_tags(&self, ordered_ids: Vec<i64>) -> Result<(), UiError> {
        self.require_host()?.reorder_tags(ordered_ids)
    }

    pub fn prepare_rtf_temp_file(&self, paste_id: i64) -> Result<String, UiError> {
        self.require_host()?.prepare_rtf_temp_file(paste_id)
    }

    pub fn load_paste_for_edit(&self, paste_id: i64) -> Result<PasteEditSession, UiError> {
        self.require_host()?.load_paste_for_edit(paste_id)
    }

    pub fn update_paste_text_content(
        &self,
        paste_id: i64,
        text: String,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, UiError> {
        self.require_host()?
            .update_paste_text_content(paste_id, text, original_content_hash)
    }

    pub fn update_paste_rich_text_content(
        &self,
        paste_id: i64,
        document: RichTextDocument,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, UiError> {
        self.require_host()?.update_paste_rich_text_content(
            paste_id,
            document,
            original_content_hash,
        )
    }

    pub fn update_paste_color(
        &self,
        paste_id: i64,
        new_color_argb: i32,
        original_color_argb: i32,
    ) -> Result<PasteEditOutcome, UiError> {
        self.require_host()?
            .update_paste_color(paste_id, new_color_argb, original_color_argb)
    }

    pub fn record_extracted_text(
        &self,
        text: String,
    ) -> Result<Option<PasteWriteOutcome>, UiError> {
        self.require_host()?.record_extracted_text(text)
    }

    pub fn consume_dropped_content(
        &self,
        payload: DroppedPastePayload,
    ) -> Result<Option<i64>, UiError> {
        self.require_host()?.consume_dropped_content(payload)
    }

    pub fn list_connected_devices(&self) -> Vec<ConnectedDeviceViewModel> {
        self.active_host()
            .and_then(|h| h.list_connected_devices().ok())
            .unwrap_or_default()
    }

    pub fn sync_paste_to_device(
        &self,
        paste_id: i64,
        target_app_instance_id: String,
    ) -> Result<(), UiError> {
        self.require_host()?
            .sync_paste_to_device(paste_id, target_app_instance_id)
    }

    // ========================================================================
    // Devices & Pairing v3 / QR
    // ========================================================================

    pub fn refresh_all_devices(&self) -> Result<(), UiError> {
        self.require_host()?.refresh_all_devices()
    }

    pub fn refresh_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.require_host()?.refresh_device(app_instance_id)
    }

    pub fn refresh_nearby_devices(&self) -> Result<(), UiError> {
        self.require_host()?.refresh_nearby_devices()
    }

    pub fn add_device_manually(&self, ip: &str, port: u16) -> Result<AddDeviceOutcome, UiError> {
        self.require_host()?.add_device_manually(ip, port)
    }

    pub fn pair_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.require_host()?.pair_nearby_device(app_instance_id)
    }

    pub fn block_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.require_host()?.block_nearby_device(app_instance_id)
    }

    pub fn unblock_device(&self, app_instance_id: &str) -> Result<bool, UiError> {
        self.require_host()?.unblock_device(app_instance_id)
    }

    pub fn remove_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.require_host()?.remove_device(app_instance_id)
    }

    pub fn to_verify_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.require_host()?.to_verify_device(app_instance_id)
    }

    pub fn ignore_verify_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.require_host()?.ignore_verify_device(app_instance_id)
    }

    pub fn update_device_allow_send(
        &self,
        app_instance_id: &str,
        allow_send: bool,
    ) -> Result<(), UiError> {
        self.require_host()?
            .update_device_allow_send(app_instance_id, allow_send)
    }

    pub fn update_device_allow_receive(
        &self,
        app_instance_id: &str,
        allow_receive: bool,
    ) -> Result<(), UiError> {
        self.require_host()?
            .update_device_allow_receive(app_instance_id, allow_receive)
    }

    pub fn update_device_note_name(
        &self,
        app_instance_id: &str,
        note_name: &str,
    ) -> Result<(), UiError> {
        self.require_host()?
            .update_device_note_name(app_instance_id, note_name)
    }

    pub fn pairing_v3_start(
        &self,
        peer_app_instance_id: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        self.require_host()?.pairing_v3_start(peer_app_instance_id)
    }

    pub fn pairing_v3_submit_pin(
        &self,
        session_id: &str,
        pin: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        self.require_host()?.pairing_v3_submit_pin(session_id, pin)
    }

    pub fn pairing_v3_recover(&self, session_id: &str) -> Result<PairingV3UiResult, UiError> {
        self.require_host()?.pairing_v3_recover(session_id)
    }

    pub fn pairing_v3_restart(
        &self,
        session_id: &str,
        peer_app_instance_id: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        self.require_host()?
            .pairing_v3_restart(session_id, peer_app_instance_id)
    }

    pub fn pairing_v3_cancel(&self, session_id: &str) -> Result<bool, UiError> {
        self.require_host()?.pairing_v3_cancel(session_id)
    }

    pub fn pairing_v3_reject(&self, session_id: &str) -> Result<bool, UiError> {
        self.require_host()?.pairing_v3_reject(session_id)
    }

    pub fn pairing_v3_dismiss(&self, session_id: &str) -> Result<bool, UiError> {
        self.require_host()?.pairing_v3_dismiss(session_id)
    }

    pub fn pairing_v3_open_acceptance_window(&self) -> Result<(), UiError> {
        self.require_host()?.pairing_v3_open_acceptance_window()
    }

    pub fn pairing_v3_renew_acceptance_window(&self) -> Result<(), UiError> {
        self.require_host()?.pairing_v3_renew_acceptance_window()
    }

    pub fn pairing_v3_close_acceptance_window(&self) -> Result<(), UiError> {
        self.require_host()?.pairing_v3_close_acceptance_window()
    }

    pub fn pairing_qr_start(&self) -> Result<(), UiError> {
        self.require_host()?.pairing_qr_start()
    }

    pub fn pairing_qr_stop(&self) -> Result<(), UiError> {
        self.require_host()?.pairing_qr_stop()
    }

    // ========================================================================
    // Shortcuts, Storage, Plugins & Notifications
    // ========================================================================

    pub fn shortcut_key_catalog(&self) -> Vec<ShortcutKeyViewModel> {
        self.active_host()
            .map(|h| h.shortcut_key_catalog())
            .unwrap_or_else(current_platform_key_catalog)
    }

    pub fn update_shortcut(
        &self,
        action: ShortcutAction,
        codes: Vec<i32>,
    ) -> Result<ShortcutUpdateResult, UiError> {
        self.require_host()?.update_shortcut(action, codes)
    }

    pub fn get_storage_statistics(
        &self,
        tagged_only: bool,
    ) -> Result<StorageStatisticsViewModel, UiError> {
        self.require_host()?.get_storage_statistics(tagged_only)
    }

    pub fn clear_untagged_pastes(&self) -> Result<u64, UiError> {
        self.require_host()?.clear_untagged_pastes()
    }

    pub fn check_storage_migration_path(
        &self,
        target_path: String,
    ) -> Result<Option<String>, UiError> {
        self.require_host()?
            .check_storage_migration_path(target_path)
    }

    pub fn validate_large_file_destination(&self, dir: String) -> Result<Option<String>, UiError> {
        self.require_host()?.validate_large_file_destination(dir)
    }

    pub fn migrate_storage_and_shutdown(&self, target_path: String) -> Result<(), UiError> {
        self.require_host()?
            .migrate_storage_and_shutdown(target_path)
    }

    pub fn export_pastes(
        &self,
        request: ExportRequest,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ExportResult, UiError> {
        self.require_host()?.export_pastes(request, listener)
    }

    pub fn import_pastes(
        &self,
        archive_path: String,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ImportResult, UiError> {
        self.require_host()?.import_pastes(archive_path, listener)
    }

    pub fn plugins_directory(&self) -> Option<String> {
        self.active_host().and_then(|h| h.plugins_directory().ok())
    }

    pub fn reload_plugins(&self) -> Result<(), UiError> {
        self.require_host()?.reload_plugins().map(|_| ())
    }

    pub fn set_plugin_enabled(
        &self,
        directory_path: String,
        enabled: bool,
        approval: Option<PluginEnableApproval>,
    ) -> Result<(), UiError> {
        self.require_host()?
            .set_plugin_enabled(directory_path, enabled, approval)
            .map(|_| ())
    }

    pub fn run_plugin_on_paste(
        &self,
        directory_path: String,
        paste_id: i64,
        action_id: Option<String>,
    ) -> Result<PluginRunResult, UiError> {
        self.require_host()?
            .run_plugin_on_paste(directory_path, paste_id, action_id)
    }

    pub fn open_service_plugin_settings(&self, directory_path: String) -> Result<(), UiError> {
        self.require_host()?
            .open_service_plugin_settings(directory_path)
    }

    pub fn restart_service_plugin(&self, directory_path: String) -> Result<(), UiError> {
        self.require_host()?
            .restart_service_plugin(directory_path)
            .map(|_| ())
    }

    pub fn mark_crossmouse_plugins_page_viewed(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        self.require_host()?.mark_crossmouse_plugins_page_viewed()
    }

    pub fn dismiss_crossmouse_notice(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        self.require_host()?.dismiss_crossmouse_notice()
    }

    pub fn complete_crossmouse_notice_action(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        self.require_host()?.complete_crossmouse_notice_action()
    }

    pub fn dismiss_crossmouse_owned_prompt(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        self.require_host()?.dismiss_crossmouse_owned_prompt()
    }

    pub fn refresh_official_plugins(
        &self,
        force: bool,
    ) -> Result<OfficialPluginsSnapshot, UiError> {
        self.require_host()?.refresh_official_plugins(force)
    }

    pub fn install_or_update_official_plugin(
        &self,
        plugin_id: String,
    ) -> Result<OfficialPluginInstallOutcome, UiError> {
        self.require_host()?
            .install_or_update_official_plugin(plugin_id)
    }

    pub fn cancel_official_plugin_install(&self, plugin_id: String) -> Result<(), UiError> {
        self.require_host()?
            .cancel_official_plugin_install(plugin_id)
    }

    pub fn uninstall_official_plugin(
        &self,
        plugin_id: String,
        expected_directory: Option<String>,
    ) -> Result<(), UiError> {
        self.require_host()?
            .uninstall_official_plugin(plugin_id, expected_directory)
            .map(|_| ())
    }

    pub fn load_saved_notifications(&self) -> Result<NotificationCenterSnapshot, UiError> {
        self.require_host()?.load_saved_notifications()
    }

    pub fn current_saved_notifications(&self) -> Option<NotificationCenterSnapshot> {
        self.active_host().map(|h| h.current_saved_notifications())
    }

    pub fn clear_saved_notifications(&self) -> Result<NotificationCenterSnapshot, UiError> {
        self.require_host()?.clear_saved_notifications()
    }

    // ========================================================================
    // Cloud Account
    // ========================================================================

    pub fn account_start_email_code(&self, email: &str) -> Result<EmailCodeStartOutcome, UiError> {
        self.require_host()?.account_start_email_code(email)
    }

    pub fn account_begin_sign_in_attempt(&self) -> Result<u64, UiError> {
        self.require_host()?.account_begin_sign_in_attempt()
    }

    pub fn account_verify_email_code(
        &self,
        email: &str,
        challenge_id: &str,
        code: &str,
        attempt: u64,
    ) -> Result<AccountActionOutcome, UiError> {
        self.require_host()?
            .account_verify_email_code(email, challenge_id, code, attempt)
    }

    pub fn account_cancel_pending_sign_in(&self) -> Result<(), UiError> {
        self.require_host()?.account_cancel_pending_sign_in()
    }

    pub fn account_refresh_page(&self) -> Result<(), UiError> {
        self.require_host()?.account_refresh_page()
    }

    pub fn account_reset_page_state(&self) -> Result<(), UiError> {
        self.require_host()?.account_reset_page_state()
    }

    pub fn account_remove_device(&self, device_id: &str) -> Result<AccountActionOutcome, UiError> {
        self.require_host()?.account_remove_device(device_id)
    }

    pub fn account_sign_out(&self) -> Result<(), UiError> {
        self.require_host()?.account_sign_out()
    }

    pub fn account_delete(&self) -> Result<AccountActionOutcome, UiError> {
        self.require_host()?.account_delete()
    }

    pub fn account_dismiss_removed_notice(&self) -> Result<(), UiError> {
        self.require_host()?.account_dismiss_removed_notice()
    }

    pub fn account_check_session_if_due(&self) -> Result<(), UiError> {
        self.require_host()?.account_check_session_if_due()
    }
}

impl PasteHost for AppShellCoordinator {
    fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, UiError> {
        self.require_host()?
            .copy_paste(paste_id, mode, update_create_time)
    }

    fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, UiError> {
        self.require_host()?.paste_selected(paste_id, mode)
    }

    fn prepare_shortcut_paste(
        &self,
        kind: ShortcutPasteKind,
    ) -> Result<Option<PasteWriteOutcome>, UiError> {
        self.require_host()?.prepare_shortcut_paste(kind)
    }
}

impl RestoreTokenStore for AppShellCoordinator {
    fn load(&self) -> String {
        self.active_host()
            .and_then(|host| host.current_settings().ok())
            .map(|s| s.linux_remote_desktop_restore_token)
            .unwrap_or_default()
    }

    fn save(&self, token: String) {
        if let Some(host) = self.active_host()
            && let Err(err) = host.update_settings(SettingsPatch {
                linux_remote_desktop_restore_token: Some(token),
                ..Default::default()
            })
        {
            warn!("Failed to persist linuxRemoteDesktopRestoreToken: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn coordinator_reports_stopped_before_start() {
        let coordinator = AppShellCoordinator::new();
        assert!(!coordinator.is_host_running());
        assert!(!coordinator.is_first_launch());
        assert_eq!(
            coordinator.current_settings().unwrap_err(),
            UiError::HostStopped
        );
        assert_eq!(coordinator.translate("x", || "fallback".into()), "fallback");
    }

    #[test]
    fn ui_layer_never_imports_app_host_or_lifecycle_controller() {
        let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("ui");
        let mut files = Vec::new();
        collect_rs_files(&ui_dir, &mut files);
        assert!(!files.is_empty(), "expected Linux UI source files");

        for file in files {
            if file.file_name().and_then(|n| n.to_str()) == Some("tests.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&file).expect("read ui source");
            for (idx, line) in source.lines().enumerate() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                assert!(
                    !line.contains("AppHost") && !line.contains("AppLifecycleController"),
                    "L4 UI boundary violation in {}:{}: {}",
                    file.display(),
                    idx + 1,
                    trimmed
                );
            }
        }
    }

    #[test]
    fn stores_and_mailbox_never_import_gtk_or_glib() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![src_dir.join("mailbox.rs")];
        collect_rs_files(&src_dir.join("stores"), &mut files);
        assert!(
            files.len() >= 10,
            "expected Linux L2 store and mailbox files"
        );

        let forbidden = [
            "gtk4::", "gdk4::", "gio::", "glib::", "use gtk4", "use gdk4", "use gio", "use glib",
        ];
        for file in files {
            let source = std::fs::read_to_string(&file).expect("read L2 source");
            for (idx, line) in source.lines().enumerate() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                for token in forbidden {
                    assert!(
                        !trimmed.contains(token),
                        "L2 store/mailbox GUI toolkit violation in {}:{}: {}",
                        file.display(),
                        idx + 1,
                        trimmed
                    );
                }
            }
        }
    }

    #[test]
    fn history_store_submodules_exist_and_monolith_is_removed() {
        let stores_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("stores");
        assert!(
            !stores_dir.join("history_store.rs").exists(),
            "Monolithic stores/history_store.rs must remain split under stores/history/"
        );

        for relative in [
            "history/mod.rs",
            "history/pagination.rs",
            "history/selection.rs",
            "history/tests.rs",
        ] {
            assert!(
                stores_dir.join(relative).exists(),
                "Expected module stores/{relative} to exist"
            );
        }
    }
}
