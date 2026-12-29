//! Store update handlers, storage transfer progress draining, toast/update dialogs,
//! and MainEvent queue dispatch on the GLib main thread.

use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::{
    AddDeviceOutcome, NotificationMessageType, SettingsSnapshot, ThemePalette,
    UpdateCheckEvaluation,
};
use gtk4::glib;
use gtk4::prelude::*;

use super::*;

impl MainWindowController {
    /// Refreshes the Shortcuts page if visible after X11/KDE conflict set updates in [`ShortcutsStore`].
    pub fn on_hotkey_conflicts_updated(self: &Rc<Self>) {
        if self.window.is_visible()
            && self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
        {
            self.render_content();
        }
    }

    /// Refreshes the Shortcuts page if visible after Wayland `GlobalShortcuts` state updates in [`ShortcutsStore`].
    pub fn on_wayland_shortcuts_updated(self: &Rc<Self>) {
        if self.window.is_visible()
            && self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
        {
            self.render_content();
        }
    }

    pub fn on_network_interfaces_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::NetworkSettings {
            self.render_content();
        }
    }

    pub fn on_shortcuts_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys {
            self.render_content();
        }
    }

    pub fn on_saved_notifications_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.render_decoration_bar();
        if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
            if !self.sync_notification_relative_times_in_place() {
                self.render_content();
            }
            self.reschedule_notification_time_refresh();
        }
    }

    pub fn on_plugins_updated(self: &Rc<Self>) {
        // Manifest drift guard: dismiss an open EnablePlugin consent modal if the
        // plugin manifest or eligibility changed since the dialog was opened.
        let should_dismiss_consent = matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::EnablePlugin(pending))
                if !self.stores.plugins.borrow().is_consent_still_valid(pending)
        );
        if should_dismiss_consent {
            self.close_app_modal();
        }
        if self.should_skip_background_render() {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::Plugins {
            self.render_content();
        }
    }

    pub fn on_crossmouse_promo_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.render_sidebar();
        self.render_crossmouse_notice();
        match self.router.borrow().current_route() {
            MainWindowRoute::Extension => {
                // Update the Plugins row badge in-place so unsaved proxy form edits are preserved.
                let show_badge = self
                    .stores
                    .plugins
                    .borrow()
                    .crossmouse_promo()
                    .show_extensions_badge;
                if let Some(dot) = self.extension_plugins_badge.borrow().as_ref() {
                    dot.set_visible(show_badge);
                }
            }
            MainWindowRoute::Devices | MainWindowRoute::Plugins => {
                self.render_content();
            }
            _ => {}
        }
    }

    pub fn on_official_plugins_updated(self: &Rc<Self>) {
        let should_dismiss_uninstall = matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::UninstallOfficialPlugin(pending))
                if !self
                    .stores
                    .plugins
                    .borrow()
                    .official_plugin(&pending.plugin_id)
                    .is_some_and(|item| {
                        item.can_uninstall
                            && item.installed_directory == pending.installed_directory
                    })
        );
        if should_dismiss_uninstall {
            self.close_app_modal();
        }
        if self.should_skip_background_render() {
            return;
        }
        if matches!(
            self.router.borrow().current_route(),
            MainWindowRoute::Devices | MainWindowRoute::Plugins
        ) {
            self.render_content();
        }
    }

    pub fn on_account_updated(self: &Rc<Self>) {
        let (signed_in, removed_from_account) = {
            let store = self.stores.account.borrow();
            let snap = store.snapshot();
            (snap.signed_in, snap.removed_from_account)
        };

        if signed_in
            && matches!(
                self.active_app_modal.borrow().as_ref(),
                Some(ActiveAppModal::AccountSignIn)
            )
        {
            self.stop_account_resend_countdown_timer();
            self.close_app_modal();
        }

        if !removed_from_account
            && matches!(
                self.active_app_modal.borrow().as_ref(),
                Some(ActiveAppModal::AccountRemovedNotice)
            )
        {
            self.close_app_modal();
        }

        if self.should_skip_background_render() {
            return;
        }

        if !signed_in && removed_from_account && self.active_app_modal.borrow().is_none() {
            self.open_app_modal(ActiveAppModal::AccountRemovedNotice);
        }

        self.render_decoration_bar();
        if self.router.borrow().current_route() == MainWindowRoute::Account {
            if signed_in {
                self.render_content();
            } else if self.router.borrow().can_navigate_back() {
                self.navigate_back();
            } else {
                self.navigate_and_clear_stack(MainWindowRoute::Devices, None);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn handle_devices_snapshot(
        self: &Rc<Self>,
        snapshot: crosspaste_ui_core::DevicesSnapshot,
    ) {
        let outcome = self.stores.devices.borrow_mut().apply_snapshot(snapshot);
        self.on_devices_updated(outcome);
    }

    pub fn on_devices_updated(self: &Rc<Self>, outcome: DevicesDrainOutcome) {
        // Auto-dismiss `TRUSTED` and `CANCELLED` acceptor sessions (Kotlin `PairingV3SelfDismissEffect`).
        if !outcome.self_dismiss_ids.is_empty() && self.shell.is_host_running() {
            for sid in outcome.self_dismiss_ids {
                let shell = self.shell.clone();
                std::thread::spawn(move || {
                    let _ = shell.pairing_v3_dismiss(&sid);
                });
            }
        }

        // Remote `/sync/showPairingCode` wakeup or incoming acceptor PIN token: bring Main Window
        // forward on its current route so `TokenPopupOverlay` displays over whichever page is open
        // without hijacking navigation to `PairingCode` (1:1 macOS/Windows).
        if outcome.should_wake_window {
            self.present_current_route_for_system_wake();
        }

        if self.should_skip_background_render() {
            return;
        }

        self.render_devices_modal();
        self.render_token_overlay();
        if self
            .active_token_popup
            .borrow()
            .as_ref()
            .is_some_and(devices_pages::ActiveTokenPopupStack::has_any_active_pin)
        {
            self.ensure_pairing_countdown_timer();
        }

        // Auto-return to Devices when the device shown in a detail page disappears (1:1 Kotlin/macOS/Windows).
        let route = self.router.borrow().current_route();
        let param = self
            .router
            .borrow()
            .current_parameter()
            .map(ToOwned::to_owned);
        if route == MainWindowRoute::DeviceDetail
            && param
                .as_deref()
                .is_none_or(|id| self.paired_device(id).is_none())
        {
            self.navigate_and_clear_stack(MainWindowRoute::Devices, None);
            return;
        }
        if route == MainWindowRoute::NearbyDeviceDetail
            && param
                .as_deref()
                .is_none_or(|id| self.nearby_device(id).is_none())
        {
            self.navigate_and_clear_stack(MainWindowRoute::Devices, None);
            return;
        }

        if route == MainWindowRoute::PairingCode {
            if devices_pages::refresh_pairing_code_countdown(self) {
                return;
            }
            self.render_content();
        } else if matches!(
            route,
            MainWindowRoute::Devices
                | MainWindowRoute::DeviceDetail
                | MainWindowRoute::NearbyDeviceDetail
                | MainWindowRoute::NetworkSettings
        ) {
            self.render_content();
        }
    }

    pub(super) fn drain_storage_progress_mailboxes(self: &Rc<Self>) {
        let export_view = self.stores.storage.borrow_mut().drain_export_progress();
        let import_view = self.stores.storage.borrow_mut().drain_import_progress();

        if self.should_skip_background_render() {
            return;
        }

        if let Some(view) = export_view
            && self.router.borrow().current_route() == MainWindowRoute::ExportData
        {
            let updated_in_place = self
                .active_transfer_bottom_bar
                .borrow()
                .as_ref()
                .filter(|h| h.mode() == transfer_pages::TransferBottomBarMode::Export)
                .is_some_and(|h| h.sync(self, view.running, view.progress, view.can_start));
            if !updated_in_place {
                self.render_content();
            }
        }

        if let Some(view) = import_view
            && self.router.borrow().current_route() == MainWindowRoute::ImportData
        {
            let updated_in_place = self
                .active_transfer_bottom_bar
                .borrow()
                .as_ref()
                .filter(|h| h.mode() == transfer_pages::TransferBottomBarMode::Import)
                .is_some_and(|h| h.sync(self, view.running, view.progress, view.can_start));
            if !updated_in_place {
                self.render_content();
            }
        }
    }

    /// Hides the Main Window when it is visible and has no active modal dialog (such as a file
    /// chooser, shortcut capture dialog, confirmation dialog, or pairing PIN overlay).
    pub fn on_settings_updated(self: &Rc<Self>, snapshot: &SettingsSnapshot) {
        let prev = self.last_rendered_settings.replace(Some(snapshot.clone()));
        let export_limit_synced = self
            .stores
            .storage
            .borrow_mut()
            .export_state_mut()
            .sync_default_limit_if_unset(snapshot.max_sync_file_size_mib);
        if self.should_skip_background_render() {
            return;
        }
        if prev.as_ref().is_none_or(|p| {
            p.show_changelog_badge != snapshot.show_changelog_badge
                || p.show_tutorial != snapshot.show_tutorial
        }) {
            self.render_sidebar();
        }
        let route = self.router.borrow().current_route();
        if route == MainWindowRoute::ExportData && export_limit_synced {
            self.render_content();
            return;
        }
        // Do not destroy the active Appearance height slider mid-preview when an echoed
        // height-only snapshot arrives.
        if route == MainWindowRoute::AppearanceSettings
            && self.previewing_search_height.get()
            && prev.as_ref().is_some_and(|p| {
                p.theme_mode == snapshot.theme_mode
                    && p.font == snapshot.font
                    && p.show_paste_panel_button == snapshot.show_paste_panel_button
                    && p.paste_panel_button_size == snapshot.paste_panel_button_size
            })
        {
            return;
        }
        // Sync numeric counters in place on Storage/Network pages so saving one counter on blur
        // never tears down a sibling counter's focus or uncommitted draft.
        if route == MainWindowRoute::StorageSettings
            && prev.as_ref().is_some_and(|p| {
                settings_pages::storage_settings_only_counters_changed(p, snapshot)
            })
            && self.sync_storage_counters_in_place(snapshot)
        {
            return;
        }
        if route == MainWindowRoute::NetworkSettings
            && prev.as_ref().is_some_and(|p| {
                settings_pages::network_settings_only_counters_changed(p, snapshot)
            })
            && self.sync_network_counters_in_place(snapshot)
        {
            return;
        }
        if route == MainWindowRoute::McpSettings && self.sync_mcp_page_in_place(snapshot, false) {
            return;
        }
        if route == MainWindowRoute::OcrSettings
            && self.stores.settings.borrow().ocr_save_queue().is_busy()
        {
            return;
        }
        if matches!(
            route,
            MainWindowRoute::PairingCode
                | MainWindowRoute::Settings
                | MainWindowRoute::AppearanceSettings
                | MainWindowRoute::PasteboardSettings
                | MainWindowRoute::SourceControl
                | MainWindowRoute::NetworkSettings
                | MainWindowRoute::StorageSettings
                | MainWindowRoute::Extension
                | MainWindowRoute::McpSettings
                | MainWindowRoute::OcrSettings
                | MainWindowRoute::About
        ) {
            self.render_content();
        }
    }

    pub fn on_theme_updated(self: &Rc<Self>, palette: ThemePalette) {
        self.palette.set(palette);
        if self.should_skip_background_render() {
            return;
        }
        self.render_all();
    }

    pub fn on_locale_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.render_all();
    }

    pub fn show_toast(
        &self,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: u64,
    ) {
        self.show_toast_with_duration(title, message, kind, Some(duration_ms));
    }

    pub fn show_toast_with_duration(
        &self,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: Option<u64>,
    ) {
        if !self.window.is_visible() {
            return;
        }
        let css_class = match kind {
            NotificationMessageType::Info => "cp-toast-info",
            NotificationMessageType::Success => "cp-toast-success",
            NotificationMessageType::Warning => "cp-toast-warn",
            NotificationMessageType::Error => "cp-toast-error",
        };
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        card.add_css_class(css_class);
        card.set_size_request(280, -1);

        let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
        title_lbl.set_xalign(0.0);
        title_lbl.set_wrap(true);
        title_lbl.set_max_width_chars(48);
        card.append(&title_lbl);

        if let Some(msg) = message
            && !msg.is_empty()
        {
            let msg_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(msg)));
            msg_lbl.set_xalign(0.0);
            msg_lbl.set_wrap(true);
            msg_lbl.set_max_width_chars(48);
            card.append(&msg_lbl);
        }

        self.toast_stack.append(&card);
        self.crossmouse_notice_host.set_visible(false);

        let stack_weak = self.toast_stack.downgrade();
        let card_weak = card.downgrade();
        if let Some(ms) = duration_ms {
            card.set_can_target(false);
            glib::timeout_add_local_once(Duration::from_millis(ms.max(1_500)), move || {
                if let (Some(stack), Some(c)) = (stack_weak.upgrade(), card_weak.upgrade()) {
                    stack.remove(&c);
                }
                refresh_crossmouse_notice_on_main_thread();
            });
        } else {
            // Persistent notification (`duration_ms == None`): enable pointer targeting on the
            // toast overlay while at least one persistent toast is visible so clicks dismiss it.
            card.set_can_target(true);
            self.toast_stack.set_can_target(true);
            self.persistent_toast_count
                .set(self.persistent_toast_count.get().saturating_add(1));
            let persistent_count = self.persistent_toast_count.clone();
            let dismissed = Cell::new(false);
            let click = gtk4::GestureClick::new();
            click.connect_released(move |_, _, _, _| {
                if dismissed.replace(true) {
                    return;
                }
                if let (Some(stack), Some(c)) = (stack_weak.upgrade(), card_weak.upgrade()) {
                    stack.remove(&c);
                    let remaining = persistent_count.get().saturating_sub(1);
                    persistent_count.set(remaining);
                    if remaining == 0 {
                        stack.set_can_target(false);
                    }
                }
                refresh_crossmouse_notice_on_main_thread();
            });
            card.add_controller(click);
        }
    }

    /// Refreshes the sidebar indicator and ChangeLog update banner when [`UpdateCheckStore`]
    /// records a changed release evaluation.
    pub fn on_latest_update_changed(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.render_sidebar();
        if self.router.borrow().current_route() == MainWindowRoute::ChangeLog {
            self.render_content();
        }
    }

    /// Shows the in-app Update Available dialog when a newer release is found.
    pub fn show_update_dialog(self: &Rc<Self>, eval: UpdateCheckEvaluation) {
        let dialog = gtk4::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .title(self.translate("update_available"))
            .default_width(380)
            .resizable(false)
            .build();
        dialog.add_css_class("cp-main-window");

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        root.set_margin_top(18);
        root.set_margin_bottom(18);
        root.set_margin_start(18);
        root.set_margin_end(18);

        let title = gtk4::Label::new(Some(&format!(
            "{} (v{})",
            self.translate("update_available"),
            eval.latest_version
        )));
        title.add_css_class("cp-row-title");
        title.set_xalign(0.0);
        root.append(&title);

        let desc = gtk4::Label::new(Some(&self.translate("update_available_dialog_desc")));
        desc.add_css_class("cp-row-subtitle");
        desc.set_xalign(0.0);
        desc.set_wrap(true);
        root.append(&desc);

        let version_info = gtk4::Label::new(Some(&format!(
            "v{} → v{}",
            eval.current_version, eval.latest_version
        )));
        version_info.add_css_class("cp-muted");
        version_info.set_xalign(0.0);
        root.append(&version_info);

        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions.set_halign(gtk4::Align::End);
        actions.set_margin_top(6);

        let later_btn = gtk4::Button::with_label(&self.translate("later"));
        later_btn.add_css_class("cp-tonal-btn");
        let dlg_later = dialog.clone();
        later_btn.connect_clicked(move |_| dlg_later.close());

        let dl_btn = gtk4::Button::with_label(&self.translate("update_download"));
        dl_btn.add_css_class("cp-primary-btn");
        let dlg_dl = dialog.clone();
        let open_ext = self.callbacks.on_open_external.clone();
        let url = eval.release_url;
        dl_btn.connect_clicked(move |_| {
            dlg_dl.close();
            open_ext(&url);
        });

        actions.append(&later_btn);
        actions.append(&dl_btn);
        root.append(&actions);

        dialog.set_child(Some(&root));
        dialog.present();
    }

    // ========================================================================
    // Event Drain
    // ========================================================================

    pub(super) fn drain_events(self: &Rc<Self>) {
        for event in self.events.drain() {
            match event {
                MainEvent::SavedNotificationsLoadResult(res) => {
                    let outcome = self
                        .stores
                        .notifications
                        .borrow_mut()
                        .apply_load_result(res);
                    if outcome.succeeded {
                        if outcome.applied {
                            self.render_decoration_bar();
                        }
                        if self.router.borrow().current_route()
                            == MainWindowRoute::NotificationCenter
                        {
                            let needs_render = !outcome.was_loaded
                                || outcome.had_load_failed
                                || (outcome.applied
                                    && !self.sync_notification_relative_times_in_place());
                            if needs_render {
                                self.render_content();
                            }
                            self.reschedule_notification_time_refresh();
                        }
                    } else if self.router.borrow().current_route()
                        == MainWindowRoute::NotificationCenter
                    {
                        self.render_content();
                    }
                }
                MainEvent::SavedNotificationsClearResult(res) => {
                    let outcome = self
                        .stores
                        .notifications
                        .borrow_mut()
                        .apply_clear_result(res);
                    if outcome.succeeded && outcome.applied {
                        self.render_decoration_bar();
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
                        self.render_content();
                        self.reschedule_notification_time_refresh();
                    }
                }
                MainEvent::PluginsReloadFinished(res) => {
                    self.stores.plugins.borrow_mut().set_reloading(false);
                    if let Err(err) = res {
                        self.show_toast(
                            &err.to_string(),
                            None,
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::Plugins {
                        self.render_content();
                    }
                }
                MainEvent::CrossMousePromoUpdated(snapshot) => {
                    if self
                        .stores
                        .plugins
                        .borrow_mut()
                        .apply_promo_snapshot(snapshot)
                    {
                        self.on_crossmouse_promo_updated();
                    }
                }
                MainEvent::OfficialPluginsUpdated(snapshot) => {
                    if self
                        .stores
                        .plugins
                        .borrow_mut()
                        .apply_official_snapshot(snapshot)
                    {
                        self.on_official_plugins_updated();
                    }
                }
                MainEvent::OfficialPluginInstallFinished(result) => {
                    if let Ok(outcome) = *result
                        && outcome.requires_enable_consent
                        && let Some(plugin) = outcome.plugin_for_consent
                    {
                        self.open_app_modal(ActiveAppModal::EnablePlugin(plugin));
                    }
                }
                MainEvent::McpSettingsUpdateFinished(res) => {
                    {
                        let mut store = self.stores.settings.borrow_mut();
                        store.set_mcp_updating(false);
                        store.set_in_flight_mcp_toggle(None);
                    }
                    let failed = res.is_err();
                    match res {
                        Err(err_msg) => {
                            self.stores
                                .settings
                                .borrow_mut()
                                .set_pending_mcp_copy(false);
                            self.show_toast(
                                &self.translate("mcp_server_update_failed"),
                                Some(&err_msg),
                                NotificationMessageType::Error,
                                3_500,
                            );
                        }
                        Ok(updated_snapshot) => {
                            let _ = self.apply_settings_snapshot(*updated_snapshot);
                            let should_copy = self
                                .stores
                                .settings
                                .borrow_mut()
                                .replace_pending_mcp_copy(false);
                            if should_copy
                                && self.window.is_visible()
                                && self.router.borrow().current_route()
                                    == MainWindowRoute::McpSettings
                            {
                                let port = self
                                    .stores
                                    .settings
                                    .borrow()
                                    .snapshot()
                                    .map(|s| McpExtensionConfig::resolve_port(s.mcp_server_port))
                                    .unwrap_or(McpExtensionConfig::DEFAULT_PORT);
                                let cmd = McpExtensionConfig::claude_command(port);
                                let copied_title = self.translate("mcp_config_copied");
                                self.copy_text_to_clipboard_with_toast(&cmd, &copied_title);
                            }
                        }
                    }
                    let next_toggle = {
                        let mut store = self.stores.settings.borrow_mut();
                        let current_enabled = store.snapshot().map(|s| s.enable_mcp_server);
                        store
                            .take_pending_mcp_toggle()
                            .filter(|&desired| current_enabled != Some(desired))
                    };
                    if let Some(next_enabled) = next_toggle {
                        self.spawn_update_mcp_settings(SettingsPatch {
                            enable_mcp_server: Some(next_enabled),
                            ..Default::default()
                        });
                    } else if self.router.borrow().current_route() == MainWindowRoute::McpSettings {
                        let synced = self
                            .stores
                            .settings
                            .borrow()
                            .snapshot()
                            .cloned()
                            .is_some_and(|s| self.sync_mcp_page_in_place(&s, failed));
                        if !synced {
                            self.render_content();
                        }
                    }
                }
                MainEvent::OcrLanguageSaveFinished(res) => {
                    let succeeded = match res {
                        Ok(updated_snapshot) => {
                            let _ = self.apply_settings_snapshot(*updated_snapshot);
                            true
                        }
                        Err(err_msg) => {
                            self.show_toast(
                                &self.translate("failed_to_save_config"),
                                Some(&err_msg),
                                NotificationMessageType::Error,
                                4_000,
                            );
                            false
                        }
                    };
                    let next_to_save = self
                        .stores
                        .settings
                        .borrow_mut()
                        .ocr_save_queue_mut()
                        .finish(succeeded);
                    if let Some(next_lang) = next_to_save {
                        self.dispatch_ocr_language_save(next_lang);
                    } else if self.router.borrow().current_route() == MainWindowRoute::OcrSettings {
                        self.render_content();
                    }
                }
                MainEvent::StorageStats { token, result } => {
                    if self
                        .stores
                        .storage
                        .borrow_mut()
                        .complete_stats_request(token, *result)
                        && self.router.borrow().current_route() == MainWindowRoute::StorageSettings
                    {
                        self.refresh_storage_stats_table();
                    }
                }
                MainEvent::ClearUntaggedFinished(res) => match res {
                    Ok(_) => {
                        self.show_toast(
                            &self.translate("save_successful"),
                            None,
                            NotificationMessageType::Success,
                            3_000,
                        );
                        self.spawn_load_storage_stats();
                    }
                    Err(err) => {
                        self.show_toast(
                            &self.translate("save_failed"),
                            Some(&err.to_string()),
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                },
                MainEvent::ExportFinished(res) => {
                    self.stores.storage.borrow_mut().finish_export();
                    // `StorageTransferCoordinator::run_export` already posts localized
                    // success/partial/empty/failed notifications for `Ok(...)`; only surface
                    // host-level transport/concurrency errors locally (matching macOS/Windows).
                    if let Err(err) = res {
                        self.show_toast(
                            &err.to_string(),
                            None,
                            NotificationMessageType::Error,
                            4_500,
                        );
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::ExportData
                        && !self.should_skip_background_render()
                    {
                        self.render_content();
                    }
                }
                MainEvent::ImportFinished { file_name, result } => {
                    match result {
                        Ok(outcome) => {
                            self.stores
                                .storage
                                .borrow_mut()
                                .finish_import(file_name, outcome);
                            self.spawn_load_storage_stats();
                        }
                        Err(err) => {
                            let message = err.to_string();
                            self.stores.storage.borrow_mut().finish_import(
                                file_name,
                                ImportResult::Failed {
                                    message: message.clone(),
                                },
                            );
                            self.show_toast(&message, None, NotificationMessageType::Error, 4_500);
                        }
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::ImportData
                        && !self.should_skip_background_render()
                    {
                        self.render_content();
                    }
                }
                MainEvent::CliStatus(status) => {
                    *self.cli_status.borrow_mut() = Some(status);
                    if self.router.borrow().current_route() == MainWindowRoute::CliTool {
                        self.render_content();
                    }
                }
                MainEvent::OcrEnv(env) => {
                    *self.ocr_env.borrow_mut() = Some(env);
                    if self.router.borrow().current_route() == MainWindowRoute::OcrSettings {
                        self.render_content();
                    }
                }
                MainEvent::CliInstallFinished(res) => {
                    self.cli_installing.set(false);
                    match res {
                        CliInstallResult::Success => {
                            self.show_toast(
                                &self.translate("cli_tool_installed"),
                                None,
                                NotificationMessageType::Success,
                                3_500,
                            );
                        }
                        CliInstallResult::Cancelled => {}
                        CliInstallResult::Failure => {
                            self.show_toast(
                                &self.translate("install_cli_tool_failed"),
                                None,
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                    self.spawn_inspect_cli_tool();
                }
                MainEvent::AddDeviceFinished {
                    dialog_seq,
                    ip,
                    port,
                    result,
                } => {
                    if self.in_flight_add_device_seq.get() == Some(dialog_seq) {
                        self.in_flight_add_device_seq.set(None);
                    }
                    let outcome_opt = result.as_ref().ok().copied();
                    match result {
                        Ok(AddDeviceOutcome::Added) => {
                            self.show_toast(
                                &self.translate("save_successful"),
                                Some(&format!("{ip}:{port}")),
                                NotificationMessageType::Success,
                                3_000,
                            );
                        }
                        Ok(AddDeviceOutcome::NotDiscoverable) => {
                            self.show_toast(
                                &self.translate("add_device_failed"),
                                Some(&self.translate("add_device_check_discoverable")),
                                NotificationMessageType::Warning,
                                4_500,
                            );
                        }
                        Ok(AddDeviceOutcome::Unreachable) => {
                            self.show_toast(
                                &self.translate("add_device_failed"),
                                Some(&self.translate("add_device_check_address")),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                        Err(err) => {
                            self.show_toast(
                                &self.translate("add_device_failed"),
                                Some(&err.to_string()),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                    }
                    let is_matching_add_dialog = self.add_device_dialog_seq.get() == dialog_seq
                        && self.active_devices_dialog.borrow().as_ref()
                            == Some(&ActiveDevicesDialog::AddDevice);
                    if is_matching_add_dialog {
                        if outcome_opt == Some(AddDeviceOutcome::Added) {
                            self.close_devices_dialog();
                        } else {
                            let modal = self.active_add_device_modal.borrow().clone();
                            if let Some(m) = modal {
                                m.set_loading(false);
                            }
                        }
                    }
                }
                MainEvent::DeviceRefreshFinished {
                    app_instance_id,
                    started_at,
                } => {
                    let remaining = Duration::from_secs(1).saturating_sub(started_at.elapsed());
                    if remaining.is_zero() {
                        self.finish_device_manual_refresh(&app_instance_id);
                    } else {
                        let ctrl_weak = Rc::downgrade(self);
                        glib::timeout_add_local_once(remaining, move || {
                            if let Some(ctrl) = ctrl_weak.upgrade() {
                                ctrl.finish_device_manual_refresh(&app_instance_id);
                            }
                        });
                    }
                }
                MainEvent::PairingStartFinished {
                    peer_app_instance_id,
                    result,
                } => {
                    let modal = self.active_pairing_modal.borrow().clone();
                    if let Some(m) = modal
                        && m.peer_app_instance_id == peer_app_instance_id
                    {
                        m.handle_start_result(self, result);
                    }
                }
                MainEvent::PairingStepFinished {
                    peer_app_instance_id,
                    session_id,
                    from_submit_pin,
                    result,
                } => {
                    let modal = self.active_pairing_modal.borrow().clone();
                    if let Some(m) = modal
                        && m.peer_app_instance_id == peer_app_instance_id
                    {
                        m.handle_step_result(self, &session_id, result, from_submit_pin);
                    }
                }
                MainEvent::SourcesLoaded(sources) => {
                    self.stores
                        .settings
                        .borrow_mut()
                        .set_distinct_sources(sources);
                    if self.router.borrow().current_route() == MainWindowRoute::SourceControl {
                        self.render_content();
                    }
                }
                MainEvent::MigrateFinished {
                    result,
                    host_stopped,
                } => {
                    self.stores.storage.borrow_mut().set_migrating(false);
                    match result {
                        Ok(()) => {
                            if let Err(err) =
                                crate::controllers::launch::relaunch_current_executable_after_exit()
                            {
                                tracing::warn!(
                                    "Storage migration succeeded but auto-relaunch failed: {err}"
                                );
                            }
                            (self.callbacks.on_quit)();
                        }
                        Err(err) => {
                            let message = match &err {
                                UiError::InvalidInput(key) => self.translate_or_raw(key),
                                _ => err.to_string(),
                            };
                            if !self.should_skip_background_render() {
                                self.render_sidebar();
                                self.render_content();
                            }
                            if host_stopped {
                                (self.callbacks.on_recover_after_migration_failure)(message);
                            } else {
                                self.show_toast_with_duration(
                                    &self.translate("save_failed"),
                                    Some(&message),
                                    NotificationMessageType::Error,
                                    None,
                                );
                            }
                        }
                    }
                }
                MainEvent::ShortcutUpdated {
                    modal_seq, result, ..
                } => {
                    let matches_current_modal = self.app_modal_seq.get() == modal_seq
                        && self
                            .active_set_shortcut_modal
                            .borrow()
                            .as_ref()
                            .is_some_and(|m| m.modal_seq == modal_seq);
                    match result {
                        Ok(ShortcutUpdateResult::Updated { snapshot }) => {
                            self.stores.shortcuts.borrow_mut().apply_snapshot(snapshot);
                            if matches_current_modal {
                                self.close_app_modal();
                            }
                            if self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
                            {
                                self.render_content();
                            }
                        }
                        Ok(ShortcutUpdateResult::ReservedForPaste) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            self.show_toast(
                                &self.translate("shortcut_reserved_for_paste"),
                                None,
                                NotificationMessageType::Error,
                                3_500,
                            );
                        }
                        Ok(ShortcutUpdateResult::AlreadyAssigned { conflicting_action }) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            let action_name = self.translate(conflicting_action.as_key());
                            let msg = self.translate_arg(
                                "shortcut_already_assigned",
                                "action",
                                &action_name,
                            );
                            self.show_toast(&msg, None, NotificationMessageType::Warning, 3_500);
                        }
                        Err(err) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&err.to_string()),
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                }
                MainEvent::ActionError(msg) => {
                    self.show_toast(&msg, None, NotificationMessageType::Error, 4_000);
                }
                MainEvent::ShareOpenFailed {
                    platform,
                    target_url,
                } => {
                    let (title_key, message) = platform.open_failure_notification(&target_url);
                    self.show_toast(
                        &self.translate(title_key),
                        message.as_deref(),
                        NotificationMessageType::Error,
                        4_000,
                    );
                }
                MainEvent::Toast {
                    title,
                    message,
                    kind,
                    duration_ms,
                } => {
                    self.show_toast(&title, message.as_deref(), kind, duration_ms);
                }
                MainEvent::AccountSendCodeFinished {
                    generation,
                    is_resend,
                    target_email,
                    result,
                } => {
                    let fallback = self.translate("account_email_send_failed");
                    let applied = self.stores.account.borrow_mut().finish_send_email_code(
                        generation,
                        is_resend,
                        target_email,
                        result.map_err(|e| e.to_string()),
                        &fallback,
                        std::time::Instant::now(),
                    );
                    if applied {
                        self.sync_account_sign_in_modal();
                        self.ensure_account_resend_countdown_timer();
                    }
                }
                MainEvent::AccountVerifyCodeFinished { generation, result } => {
                    let fallback = self.translate("account_sign_in_failed");
                    let (applied, ok) = self.stores.account.borrow_mut().finish_verify_email_code(
                        generation,
                        result.map_err(|e| e.to_string()),
                        &fallback,
                    );
                    if applied {
                        if ok {
                            self.stop_account_resend_countdown_timer();
                            if matches!(
                                self.active_app_modal.borrow().as_ref(),
                                Some(ActiveAppModal::AccountSignIn)
                            ) {
                                self.close_app_modal();
                            }
                        } else {
                            self.sync_account_sign_in_modal();
                        }
                    }
                }
                MainEvent::AccountRemoveDeviceFinished(result) => {
                    let fallback = self.translate("account_device_remove_failed");
                    self.stores
                        .account
                        .borrow_mut()
                        .finish_remove_device(result.map_err(|e| e.to_string()), &fallback);
                    if !self.should_skip_background_render()
                        && self.router.borrow().current_route() == MainWindowRoute::Account
                    {
                        self.render_content();
                    }
                }
                MainEvent::AccountDeleteFinished(result) => {
                    let fallback = self.translate("account_delete_failed");
                    self.stores
                        .account
                        .borrow_mut()
                        .finish_delete_account(result.map_err(|e| e.to_string()), &fallback);
                    if !self.should_skip_background_render()
                        && self.router.borrow().current_route() == MainWindowRoute::Account
                    {
                        self.render_content();
                    }
                }
            }
        }
    }
}
