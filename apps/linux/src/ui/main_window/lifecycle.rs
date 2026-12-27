//! Main Window route navigation, visibility lifecycle, storage/notification timers,
//! search-height live preview, and Pairing v3 acceptance session timers.

use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::{NotificationCenterSnapshot, SettingsPatch, SettingsSnapshot};
use gtk4::glib;
use gtk4::prelude::*;

use super::*;

impl MainWindowController {
    // ========================================================================
    // Lifecycle & External Coordination
    // ========================================================================

    pub fn detach_subscriptions(&self) {
        self.on_window_hidden();
    }

    /// Shows the Main Window at `route` (clearing stack if `clear_stack`).
    pub fn show_route(
        self: &Rc<Self>,
        route: MainWindowRoute,
        trigger: MainWindowTrigger,
        activation_token: Option<String>,
    ) {
        let usable_h = active_monitor_usable_height(self.display_server);
        let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);
        self.window.set_default_size(win_w, win_h);
        self.window.set_size_request(win_w, win_h);

        let prev_route = self.router.borrow().current_route();
        self.router
            .borrow_mut()
            .navigate_and_clear_stack(route, None);
        self.on_route_changed(prev_route, route, trigger);
        self.account_check_session_if_due();
        let show_removed = {
            let store = self.stores.account.borrow();
            let snap = store.snapshot();
            !snap.signed_in && snap.removed_from_account
        };
        if show_removed && self.active_app_modal.borrow().is_none() {
            self.open_app_modal(ActiveAppModal::AccountRemovedNotice);
        }

        if let Some(token) = activation_token {
            self.window.set_startup_id(&token);
        }
        self.window.set_visible(true);
        self.window.present();
        self.render_devices_modal();
        if self.always_on_top.get() {
            self.apply_x11_always_on_top();
        }
    }

    /// Brings the Main Window to the foreground on its current route without switching pages
    /// or re-arming local pairing acceptance (1:1 with macOS `show(route: nil, trigger: .system)`
    /// and Windows `OpenManagementWindow(route: null, trigger: MainWindowTrigger.System)`).
    pub fn present_current_route_for_system_wake(self: &Rc<Self>) {
        let was_visible = self.window.is_visible();
        if !was_visible {
            let usable_h = active_monitor_usable_height(self.display_server);
            let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);
            self.window.set_default_size(win_w, win_h);
            self.window.set_size_request(win_w, win_h);
        }

        if !was_visible && self.router.borrow().current_route() == MainWindowRoute::PairingCode {
            self.start_pairing_code_session(MainWindowTrigger::System);
        }

        if !self.has_rendered_ui.get() {
            self.render_all();
        }
        self.window.set_visible(true);
        self.window.present();
        self.render_devices_modal();
        if self.always_on_top.get() {
            self.apply_x11_always_on_top();
        }
    }

    pub fn navigate(self: &Rc<Self>, route: MainWindowRoute, parameter: Option<String>) {
        let prev = self.router.borrow().current_route();
        if self.router.borrow_mut().navigate(route, parameter) {
            self.on_route_changed(prev, route, MainWindowTrigger::User);
        }
    }

    pub fn navigate_and_clear_stack(
        self: &Rc<Self>,
        route: MainWindowRoute,
        parameter: Option<String>,
    ) {
        let prev = self.router.borrow().current_route();
        if self
            .router
            .borrow_mut()
            .navigate_and_clear_stack(route, parameter)
        {
            self.on_route_changed(prev, route, MainWindowTrigger::User);
        }
    }

    pub fn navigate_back(self: &Rc<Self>) {
        let prev = self.router.borrow().current_route();
        if self.router.borrow_mut().navigate_back() {
            let next = self.router.borrow().current_route();
            self.on_route_changed(prev, next, MainWindowTrigger::User);
        }
    }

    pub(super) fn on_route_changed(
        self: &Rc<Self>,
        prev: MainWindowRoute,
        next: MainWindowRoute,
        trigger: MainWindowTrigger,
    ) {
        // Leaving Appearance page cancels any active Search Window height preview.
        if prev == MainWindowRoute::AppearanceSettings
            && next != MainWindowRoute::AppearanceSettings
        {
            self.end_search_height_preview();
        }

        // Entering Devices refreshes all devices (1:1 Kotlin `DevicesContentView.kt`).
        if next == MainWindowRoute::Devices {
            self.spawn_refresh_all_devices();
        }

        // Entering/leaving PairingCode manages QR rotation & local Pairing v3 acceptance window.
        if prev == MainWindowRoute::PairingCode && next != MainWindowRoute::PairingCode {
            self.stop_pairing_code_session();
        }
        if next == MainWindowRoute::PairingCode {
            self.start_pairing_code_session(trigger);
        }

        // Entering/leaving StorageSettings manages 5s statistics refresh (matches Kotlin/macOS/Windows).
        if prev == MainWindowRoute::StorageSettings && next != MainWindowRoute::StorageSettings {
            self.stop_storage_stats_refresh();
        }
        if next == MainWindowRoute::StorageSettings {
            self.spawn_load_storage_stats();
            self.start_storage_stats_refresh();
        }

        // Entering SourceControl refreshes distinct paste sources.
        if next == MainWindowRoute::SourceControl {
            self.spawn_load_distinct_sources();
        }

        // Entering CliTool probes CLI availability off-thread.
        if next == MainWindowRoute::CliTool {
            self.spawn_inspect_cli_tool();
        }

        // Entering OcrSettings probes local Tesseract binary & language packs off-thread.
        if next == MainWindowRoute::OcrSettings {
            self.spawn_probe_ocr();
        }

        // Entering Plugins refreshes installed plugins off-thread (matches macOS/Windows parity).
        if next == MainWindowRoute::Plugins {
            self.spawn_reload_plugins();
        }

        // Entering ChangeLog clears the unread badge by recording current app version.
        if next == MainWindowRoute::ChangeLog {
            self.mark_changelog_seen();
        }

        // Entering ExportData seeds default max file size limit once from settings.
        if next == MainWindowRoute::ExportData
            && let Some(limit) = self
                .stores
                .settings
                .borrow()
                .snapshot()
                .map(|s| s.max_sync_file_size_mib)
        {
            self.stores
                .storage
                .borrow_mut()
                .export_state_mut()
                .sync_default_limit_if_unset(limit);
        }

        // Leaving McpSettings discards any queued copy-after-save action.
        if prev == MainWindowRoute::McpSettings && next != MainWindowRoute::McpSettings {
            self.stores
                .settings
                .borrow_mut()
                .set_pending_mcp_copy(false);
        }

        // Leaving Share cancels any pending delayed share action (1:1 macOS/Windows).
        if prev == MainWindowRoute::Share && next != MainWindowRoute::Share {
            self.cancel_pending_share_action();
        }

        // Entering/leaving NotificationCenter manages async load + relative-time timer.
        if prev == MainWindowRoute::NotificationCenter
            && next != MainWindowRoute::NotificationCenter
        {
            self.stop_notification_time_refresh();
        }
        if next == MainWindowRoute::NotificationCenter {
            self.spawn_load_saved_notifications();
            self.reschedule_notification_time_refresh();
        }

        // Entering/leaving Account resets and refreshes page-scoped account & device details.
        if prev == MainWindowRoute::Account && next != MainWindowRoute::Account {
            self.account_reset_page_state();
        }
        let is_signed_in = self.stores.account.borrow().snapshot().signed_in;
        if next == MainWindowRoute::Account && is_signed_in {
            self.account_reset_and_refresh_page();
        }

        self.render_all();
    }

    pub(super) fn on_window_hidden(&self) {
        self.stop_pairing_code_session();
        self.stop_storage_stats_refresh();
        self.stop_notification_time_refresh();
        self.stop_account_resend_countdown_timer();
        if self.router.borrow().current_route() == MainWindowRoute::Account {
            self.account_reset_page_state();
        }
        self.stores
            .settings
            .borrow_mut()
            .set_pending_mcp_copy(false);
        self.cancel_pending_share_action();
        self.end_search_height_preview();
        let taken_modal = self.active_app_modal.borrow_mut().take();
        if let Some(modal) = taken_modal {
            if matches!(modal, ActiveAppModal::AccountSignIn)
                && self.stores.account.borrow_mut().close_sign_in_modal()
            {
                self.account_cancel_pending_sign_in();
            }
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            self.active_account_sign_in_modal.borrow_mut().take();
            self.rendered_app_modal_seq.set(None);
            if self.active_pairing_modal.borrow().is_none()
                && self.active_devices_dialog.borrow().is_none()
            {
                clear_box(&self.devices_modal_host);
                self.devices_modal_open.set(false);
                self.devices_modal_host.set_visible(false);
                self.main_row.set_can_focus(true);
                self.main_row.set_can_target(true);
            }
        }
        if self.rendered_crossmouse_promo_modal.replace(false)
            && self.active_pairing_modal.borrow().is_none()
            && self.active_devices_dialog.borrow().is_none()
        {
            clear_box(&self.devices_modal_host);
            self.devices_modal_open.set(false);
            self.devices_modal_host.set_visible(false);
            self.main_row.set_can_focus(true);
            self.main_row.set_can_target(true);
        }
    }

    /// Returns true when the Main Window is hidden and has no mounted page UI, so background
    /// store events skip building GTK widget trees until the window is presented.
    pub(super) fn should_skip_background_render(&self) -> bool {
        !self.window.is_visible() && !self.has_rendered_ui.get()
    }

    /// Unmounts the rendered sidebar/content widget trees and reclaims freed allocator pages
    /// when the Main Window closes/hides so QR surfaces and settings pages do not stay resident.
    pub(super) fn teardown_hidden_ui(&self) {
        if let Some(src) = self.pairing_countdown_source.borrow_mut().take() {
            src.remove();
        }
        self.active_token_popup.borrow_mut().take();
        clear_box(&self.token_overlay_host);
        self.token_overlay_host.set_visible(false);
        self.active_storage_stats_table.borrow_mut().take();
        self.active_storage_counters.borrow_mut().take();
        self.active_network_counters.borrow_mut().take();
        self.active_mcp_page.borrow_mut().take();
        self.active_notification_center.borrow_mut().take();
        self.active_account_sign_in_modal.borrow_mut().take();
        self.active_pairing_code_view.borrow_mut().take();
        self.active_transfer_bottom_bar.borrow_mut().take();
        self.active_export_chips.borrow_mut().take();
        clear_box(&self.content_container);
        clear_box(&self.content_bottom_bar_host);
        self.content_bottom_bar_host.set_visible(false);
        clear_box(&self.sidebar_box);
        clear_box(&self.decoration_bar);
        self.has_rendered_ui.set(false);
        self.shell.reclaim_idle_memory();
    }

    pub fn hide_window(&self) {
        let was_showing_promo = self.rendered_crossmouse_promo_modal.get();
        self.on_window_hidden();
        if was_showing_promo {
            self.spawn_dismiss_crossmouse_promo(false);
        }
        self.teardown_hidden_ui();
        self.window.set_visible(false);
        (self.callbacks.on_hidden)();
    }

    pub(super) fn reschedule_notification_time_refresh(self: &Rc<Self>) {
        self.stop_notification_time_refresh();
        if self.should_skip_background_render()
            || self.router.borrow().current_route() != MainWindowRoute::NotificationCenter
        {
            return;
        }
        let newest_ms = self
            .stores
            .notifications
            .borrow()
            .saved_notifications()
            .and_then(|s| s.entries.first())
            .map(|e| e.created_at_ms);
        let Some(newest_ms) = newest_ms else {
            return;
        };
        let interval_ms = notification_relative_time_interval_ms(newest_ms, now_epoch_ms());
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local_once(Duration::from_millis(interval_ms), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return;
            };
            ctrl.notification_time_refresh_source.borrow_mut().take();
            if !ctrl.window.is_visible()
                || ctrl.router.borrow().current_route() != MainWindowRoute::NotificationCenter
            {
                return;
            }
            if let Some(refreshed) = ctrl.shell.current_saved_notifications()
                && ctrl.apply_saved_notifications_snapshot(refreshed)
            {
                // Update relative-time labels in place so keyboard focus on buttons (such as
                // "Clear all") is preserved across 1s/30s ticks.
                if !ctrl.sync_notification_relative_times_in_place() {
                    ctrl.render_content();
                }
            }
            ctrl.reschedule_notification_time_refresh();
        });
        *self.notification_time_refresh_source.borrow_mut() = Some(src);
    }

    /// Applies `snapshot` only if its revision does not regress behind the currently held snapshot.
    /// Returns `true` when `saved_notifications` was updated.
    pub fn apply_saved_notifications_snapshot(&self, snapshot: NotificationCenterSnapshot) -> bool {
        self.stores
            .notifications
            .borrow_mut()
            .apply_saved_snapshot(snapshot)
    }

    pub fn sync_notification_relative_times_in_place(&self) -> bool {
        let store = self.stores.notifications.borrow();
        let Some(entries) = store.saved_notifications().map(|s| s.entries.as_slice()) else {
            return false;
        };
        self.active_notification_center
            .borrow()
            .as_ref()
            .is_some_and(|handle| handle.update_relative_times(entries))
    }

    pub fn apply_settings_snapshot(&self, snapshot: SettingsSnapshot) -> bool {
        let applied = self
            .stores
            .settings
            .borrow_mut()
            .apply_settings_snapshot(snapshot.clone());
        if applied {
            *self.last_rendered_settings.borrow_mut() = Some(snapshot);
        }
        applied
    }

    pub fn effective_mcp_server_enabled(&self, persisted: bool) -> bool {
        let store = self.stores.settings.borrow();
        store
            .pending_mcp_toggle()
            .or_else(|| store.in_flight_mcp_toggle())
            .unwrap_or(persisted)
    }

    pub fn sync_mcp_page_in_place(&self, settings: &SettingsSnapshot, force_port: bool) -> bool {
        let updating = self.stores.settings.borrow().is_mcp_updating();
        let effective_enabled = self.effective_mcp_server_enabled(settings.enable_mcp_server);
        self.active_mcp_page
            .borrow()
            .as_ref()
            .is_some_and(|handle| handle.sync(settings, effective_enabled, updating, force_port))
    }

    pub(super) fn stop_notification_time_refresh(&self) {
        if let Some(src) = self.notification_time_refresh_source.borrow_mut().take() {
            src.remove();
        }
    }

    pub fn cancel_pending_share_action(&self) {
        if let Some(src) = self.share_pending_source.borrow_mut().take() {
            src.remove();
        }
    }

    pub(super) fn start_storage_stats_refresh(self: &Rc<Self>) {
        if self.storage_stats_refresh_source.borrow().is_some() {
            return;
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(Duration::from_secs(5), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !ctrl.window.is_visible()
                || ctrl.router.borrow().current_route() != MainWindowRoute::StorageSettings
            {
                ctrl.storage_stats_refresh_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            ctrl.spawn_load_storage_stats_periodic();
            glib::ControlFlow::Continue
        });
        *self.storage_stats_refresh_source.borrow_mut() = Some(src);
    }

    pub(super) fn stop_storage_stats_refresh(&self) {
        if let Some(src) = self.storage_stats_refresh_source.borrow_mut().take() {
            src.remove();
        }
        self.stores
            .storage
            .borrow_mut()
            .stats_tracker_mut()
            .reset_generation();
    }

    pub fn register_storage_stats_table(&self, table: settings_pages::ActiveStorageStatsTable) {
        *self.active_storage_stats_table.borrow_mut() = Some(table);
    }

    pub fn register_storage_counters(&self, counters: settings_pages::ActiveStorageCounters) {
        *self.active_storage_counters.borrow_mut() = Some(counters);
    }

    pub fn register_network_counters(&self, counters: settings_pages::ActiveNetworkCounters) {
        *self.active_network_counters.borrow_mut() = Some(counters);
    }

    pub fn register_pairing_code_view(&self, view: devices_pages::ActivePairingCodeView) {
        *self.active_pairing_code_view.borrow_mut() = Some(view);
    }

    pub(super) fn sync_storage_counters_in_place(&self, settings: &SettingsSnapshot) -> bool {
        let counters = self.active_storage_counters.borrow().clone();
        if let Some(counters) = counters {
            if counters.sync_from_settings(settings) {
                return true;
            }
            self.active_storage_counters.borrow_mut().take();
        }
        false
    }

    pub(super) fn sync_network_counters_in_place(&self, settings: &SettingsSnapshot) -> bool {
        let counters = self.active_network_counters.borrow().clone();
        if let Some(counters) = counters {
            if counters.sync_from_settings(settings) {
                return true;
            }
            self.active_network_counters.borrow_mut().take();
        }
        false
    }

    pub(super) fn refresh_storage_stats_table(&self) -> bool {
        let table = self.active_storage_stats_table.borrow().clone();
        if let Some(table) = table {
            let store = self.stores.storage.borrow();
            let updated = table.update_stats(store.storage_stats());
            drop(store);
            if updated {
                return true;
            }
            self.active_storage_stats_table.borrow_mut().take();
        }
        false
    }

    pub fn set_storage_stats_tagged_only(self: &Rc<Self>, tagged_only: bool) {
        let changed = {
            let mut store = self.stores.storage.borrow_mut();
            if store.storage_stats_tagged_only() != tagged_only {
                store.set_storage_stats_tagged_only(tagged_only);
                store.stats_tracker_mut().reset_generation();
                store.set_storage_stats(None);
                true
            } else {
                false
            }
        };
        if changed {
            let updated_in_place = {
                let table = self.active_storage_stats_table.borrow().clone();
                table.is_some_and(|t| t.set_tagged_only(tagged_only) && t.update_stats(None))
            };
            if !updated_in_place {
                self.active_storage_stats_table.borrow_mut().take();
                self.render_content();
            }
            self.spawn_load_storage_stats();
        }
    }

    /// Matches Kotlin `DesktopShortKeysAction.hideWindow()`.
    pub fn hide_if_visible_without_modal(&self) -> bool {
        if !self.window.is_visible() {
            return false;
        }
        if self.devices_modal_host.is_visible()
            || self.token_overlay_host.is_visible()
            || widgets::has_active_native_file_chooser()
        {
            return false;
        }
        // Check all GTK toplevel windows (not just `app.windows()`), because modal child dialogs
        // built with `transient_for` + `modal(true)` without `.application(...)` are not listed
        // in `GtkApplication::windows()`.
        let toplevels = gtk4::Window::toplevels();
        for idx in 0..toplevels.n_items() {
            if let Some(win) = toplevels
                .item(idx)
                .and_then(|obj| obj.downcast::<gtk4::Window>().ok())
                && win != self.window
                && win.is_visible()
                && win.transient_for().as_ref() == Some(&self.window)
            {
                return false;
            }
        }
        self.window.set_visible(false);
        self.on_window_hidden();
        self.teardown_hidden_ui();
        (self.callbacks.on_hidden)();
        true
    }

    pub fn set_first_launch_completed(self: &Rc<Self>, completed: bool) {
        if self.first_launch_completed.replace(completed) != completed
            && !self.should_skip_background_render()
        {
            self.render_sidebar();
        }
    }

    // ========================================================================
    // Search Window Live Height Preview (Appearance Settings)
    // ========================================================================

    pub fn preview_search_height(self: &Rc<Self>, height: u32) {
        self.previewing_search_height.set(true);
        self.pending_search_height.set(Some(height));
        (self.callbacks.on_preview_search_height)(height);

        if let Some(src) = self.height_preview_hide_source.borrow_mut().take() {
            src.remove();
        }
        let ctrl_weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_secs(3), move || {
            if let Some(ctrl) = ctrl_weak.upgrade() {
                ctrl.height_preview_hide_source.borrow_mut().take();
                ctrl.end_search_height_preview();
            }
        });
        *self.height_preview_hide_source.borrow_mut() = Some(id);

        // Schedule a debounced persist so keyboard adjustments or drags without a matching
        // release event still persist reliably.
        if let Some(src) = self.height_commit_debounce.borrow_mut().take() {
            src.remove();
        }
        let ctrl_save = Rc::downgrade(self);
        let save_id = glib::timeout_add_local_once(Duration::from_millis(350), move || {
            if let Some(ctrl) = ctrl_save.upgrade() {
                ctrl.height_commit_debounce.borrow_mut().take();
                if let Some(pending) = ctrl.pending_search_height.get() {
                    ctrl.commit_search_height(pending);
                }
            }
        });
        *self.height_commit_debounce.borrow_mut() = Some(save_id);
    }

    pub fn commit_search_height(&self, height: u32) {
        self.pending_search_height.set(None);
        if let Some(src) = self.height_commit_debounce.borrow_mut().take() {
            src.remove();
        }
        if self
            .stores
            .settings
            .borrow()
            .snapshot()
            .is_some_and(|s| s.search_window_height == height)
        {
            return;
        }
        self.update_settings_patch(SettingsPatch {
            search_window_height: Some(height),
            ..Default::default()
        });
    }

    pub(super) fn end_search_height_preview(&self) {
        if let Some(pending) = self.pending_search_height.take() {
            self.commit_search_height(pending);
        }
        if let Some(src) = self.height_preview_hide_source.borrow_mut().take() {
            src.remove();
        }
        if self.previewing_search_height.replace(false) {
            (self.callbacks.on_end_preview_search_height)();
        }
    }

    // ========================================================================
    // Pairing Code Session & Countdown Timer
    // ========================================================================

    pub(super) fn start_pairing_code_session(self: &Rc<Self>, trigger: MainWindowTrigger) {
        if !self.shell.is_host_running() {
            return;
        }
        self.pairing_code_active.set(true);
        let _ = self.shell.pairing_qr_start();
        if trigger == MainWindowTrigger::User {
            let _ = self.shell.pairing_v3_open_acceptance_window();
            self.start_acceptance_renew_timer();
        }
        self.ensure_pairing_countdown_timer();
    }

    pub(super) fn start_acceptance_renew_timer(self: &Rc<Self>) {
        if let Some(src) = self.acceptance_renew_source.borrow_mut().take() {
            src.remove();
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(
            Duration::from_secs(PairingTokenCardLogic::ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS),
            move || {
                let Some(ctrl) = ctrl_weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if !ctrl.pairing_code_active.get()
                    || !ctrl.window.is_visible()
                    || ctrl.router.borrow().current_route() != MainWindowRoute::PairingCode
                {
                    ctrl.acceptance_renew_source.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                if ctrl.shell.is_host_running() {
                    let shell = ctrl.shell.clone();
                    std::thread::spawn(move || {
                        let _ = shell.pairing_v3_renew_acceptance_window();
                    });
                }
                glib::ControlFlow::Continue
            },
        );
        *self.acceptance_renew_source.borrow_mut() = Some(src);
    }

    pub(super) fn stop_pairing_code_session(&self) {
        if let Some(src) = self.acceptance_renew_source.borrow_mut().take() {
            src.remove();
        }
        if !self.pairing_code_active.replace(false) {
            return;
        }
        if self.shell.is_host_running() {
            let _ = self.shell.pairing_qr_stop();
            let _ = self.shell.pairing_v3_close_acceptance_window();
        }
    }

    pub(super) fn ensure_pairing_countdown_timer(self: &Rc<Self>) {
        if self.pairing_countdown_source.borrow().is_some() {
            return;
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(Duration::from_millis(250), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let on_pairing = ctrl.router.borrow().current_route() == MainWindowRoute::PairingCode;
            let has_token_pin = ctrl
                .active_token_popup
                .borrow()
                .as_ref()
                .is_some_and(devices_pages::ActiveTokenPopupStack::has_any_active_pin);
            if !on_pairing && !has_token_pin {
                ctrl.pairing_countdown_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            if on_pairing {
                devices_pages::refresh_pairing_code_countdown(&ctrl);
            }
            if has_token_pin {
                ctrl.refresh_token_overlay_countdown();
            }
            glib::ControlFlow::Continue
        });
        *self.pairing_countdown_source.borrow_mut() = Some(src);
    }
}
