//! Host startup, store subscriptions, GLib event/mailbox draining, lifecycle transitions,
//! and settings/theme/locale synchronization for [`ShellController`].

use super::*;

impl ShellController {
    pub(super) fn start_host(&self) {
        let events = self.events.clone();
        self.shell_coordinator.start(move |state| {
            events.post(UiEvent::Lifecycle(state));
        });
    }

    /// Recovers from a failed storage migration that already stopped the previous `AppHost`:
    /// tears down stale store subscriptions (keeping the visible Main Window intact), restarts
    /// `AppHost` (whose `Running` event reattaches all subscriptions), and surfaces the failure as
    /// a persistent error notification.
    pub(super) fn recover_after_migration_failure(&self, error_message: String) {
        self.detach_history();
        self.store.borrow_mut().detach_sync_progress();
        self.stores.detach_all();
        // Keep the existing `network_monitor` running rather than joining its background thread
        // synchronously on the GTK main thread; its callbacks resolve `active_host()` dynamically
        // and skip stopped hosts until the restarted host becomes active.
        let events = self.events.clone();
        self.shell_coordinator.restart(move |state| {
            events.post(UiEvent::Lifecycle(state));
        });
        self.deliver_live_notification(UiNotification {
            id: 0,
            title: self.translate("save_failed"),
            message: Some(error_message),
            message_type: NotificationMessageType::Error,
            duration_ms: None,
        });
    }

    fn detach_history(&self) {
        self.store.borrow_mut().detach();
    }

    pub(super) fn detach_all_subscriptions(&self) {
        self.detach_history();
        self.store.borrow_mut().detach_sync_progress();
        if let Some(mw) = self.main_window.borrow().as_ref() {
            mw.detach_subscriptions();
        }
        self.stores.detach_all();
    }

    fn attach_host_subscriptions(&self) {
        // Use `glib::idle_add_once` rather than `MainContext::invoke` for every store wakeup so
        // subscriptions that emit an initial snapshot synchronously on the GTK main thread (such
        // as `PluginsService::subscribe`) defer draining until after `attach` installs its mailbox
        // and releases the outer `RefCell` mutable borrow.
        let Some(shortcuts_snapshot) = self.shell_coordinator.attach_app_stores(
            &self.stores,
            &mut self.store.borrow_mut(),
            AppStoreWakeups {
                settings: Box::new(|| {
                    glib::idle_add_once(drain_settings_mailbox_on_main_thread);
                }),
                network_interfaces: Box::new(|| {
                    glib::idle_add_once(drain_network_interfaces_mailbox_on_main_thread);
                }),
                locale: Box::new(|| {
                    glib::idle_add_once(drain_locale_mailbox_on_main_thread);
                }),
                sync_progress: Box::new(|| {
                    glib::idle_add_once(drain_sync_progress_mailbox_on_main_thread);
                }),
                live_notifications: Box::new(|| {
                    glib::idle_add_once(drain_live_notifications_on_main_thread);
                }),
                saved_notifications: Box::new(|| {
                    glib::idle_add_once(drain_saved_notifications_mailbox_on_main_thread);
                }),
                shortcuts: Box::new(|| {
                    glib::idle_add_once(drain_shortcuts_mailbox_on_main_thread);
                }),
                plugins: Box::new(|| {
                    glib::idle_add_once(drain_plugins_mailbox_on_main_thread);
                }),
                account: Box::new(|| {
                    glib::idle_add_once(drain_account_mailbox_on_main_thread);
                }),
                devices: Box::new(|| {
                    glib::idle_add_once(drain_devices_mailbox_on_main_thread);
                }),
            },
        ) else {
            return;
        };
        if self.capabilities.display_server == DisplayServer::Wayland
            && self.kde_shortcuts.borrow().is_none()
            && self.wayland_shortcuts.borrow().is_none()
            && let Some(sup) = self.wayland_suppression.clone()
        {
            if self.capabilities.desktop_environment == DesktopEnvironment::KdePlasma {
                let events_for_trigger = self.events.clone();
                let events_for_conflicts = self.events.clone();
                let events_for_ready = self.events.clone();
                let events_for_keymap = self.events.clone();
                let kde = KdeGlobalShortcutsService::start(
                    &shortcuts_snapshot,
                    sup,
                    move |trigger| {
                        events_for_trigger.post(UiEvent::GlobalHotkey(trigger));
                    },
                    move |conflicts| {
                        events_for_conflicts.post(UiEvent::HotkeyConflicts(conflicts));
                    },
                    move |ready| {
                        events_for_ready.post(UiEvent::KdeShortcutsBackendReady(ready));
                    },
                    move || {
                        events_for_keymap.post(UiEvent::KdeKeymapChanged);
                    },
                );
                *self.kde_shortcuts.borrow_mut() = Some(kde);
            } else {
                self.start_wayland_portal_shortcuts(shortcuts_snapshot, sup);
            }
        }
        if self.network_monitor.borrow().is_none()
            && let Some(mon) = self.shell_coordinator.start_network_monitor()
        {
            *self.network_monitor.borrow_mut() = Some(mon);
        }
        self.spawn_refresh_tags();
    }

    fn start_wayland_portal_shortcuts(
        &self,
        snapshot: ShortcutsSnapshot,
        sup: Arc<HotkeySuppression>,
    ) {
        let events_for_wayland = self.events.clone();
        let events_for_state = self.events.clone();
        let listener = WaylandGlobalShortcutsListener::start(
            snapshot,
            sup,
            move |trigger| {
                events_for_wayland.post(UiEvent::GlobalHotkey(trigger));
            },
            move |state| {
                events_for_state.post(UiEvent::WaylandShortcutsState(state));
            },
        );
        *self.wayland_shortcuts.borrow_mut() = Some(listener);
    }

    pub(super) fn attach_history(&self) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let attach_result =
            self.shell_coordinator
                .attach_history_store(&mut self.store.borrow_mut(), || {
                    glib::idle_add_once(drain_history_mailbox_on_main_thread);
                });
        if let Err(err) = attach_result {
            self.show_toast(
                &format!("History subscription error: {err}"),
                None,
                NotificationMessageType::Error,
                4_000,
            );
        }
        self.refresh_empty_state();
    }

    // ========================================================================
    // Event Drain & Lifecycle Handling
    // ========================================================================

    pub(super) fn drain_events(self: &Rc<Self>) {
        for event in self.events.drain() {
            match event {
                UiEvent::Lifecycle(state) => self.handle_lifecycle_state(state),
                UiEvent::TailFetched {
                    request_id,
                    generation,
                    result,
                } => {
                    let (changed, follow_up) = {
                        let mut store = self.store.borrow_mut();
                        let changed = store.apply_tail_fetch(request_id, result, generation);
                        let follow_up = store.take_tail_fetch_request();
                        (changed, follow_up)
                    };
                    if let Some(req) = follow_up
                        && self.shell_coordinator.is_host_running()
                    {
                        self.spawn_tail_fetch(req);
                    }
                    if changed {
                        self.render_history();
                    }
                }
                UiEvent::PasteFinished(result) => self.handle_paste_result(result),
                UiEvent::Media(media) => self.handle_media_result(media),
                UiEvent::LargeRtfPreviewLoaded {
                    generation,
                    paste_id,
                    size_bytes,
                    doc,
                } => {
                    if generation != self.large_rtf_generation.get() {
                        continue;
                    }
                    self.large_rtf_in_flight
                        .borrow_mut()
                        .remove(&(paste_id, size_bytes));
                    insert_large_rtf_doc(paste_id, size_bytes, doc.clone());
                    if self.window_visible.get()
                        && let Some(parsed) = doc.as_ref()
                    {
                        self.card_strip
                            .apply_large_rtf_preview(paste_id, size_bytes, parsed);
                    }
                }
                UiEvent::LocalNotification(notif) => self.deliver_live_notification(notif),
                UiEvent::TagsLoaded(tags) => {
                    let active = self.store.borrow().tag_filter();
                    *self.tags.borrow_mut() = tags.clone();
                    self.top_bar.set_tags(tags, active);
                }
                UiEvent::CutScheduled { paste_id, result } => match result {
                    Ok(()) => {
                        self.activate_pending_cut(paste_id);
                        self.deliver_live_notification(UiNotification {
                            id: 0,
                            title: self.translate("copy_successful"),
                            message: None,
                            message_type: NotificationMessageType::Success,
                            duration_ms: Some(3_000),
                        });
                    }
                    Err(err) => self.deliver_live_notification(UiNotification {
                        id: 0,
                        title: self.translate("copy_failed"),
                        message: Some(err.to_string()),
                        message_type: NotificationMessageType::Error,
                        duration_ms: Some(3_500),
                    }),
                },
                UiEvent::CutCancelled { result } => {
                    self.clear_pending_cut();
                    if let Err(err) = result {
                        self.show_toast(
                            &format!("Cancel cut failed: {err}"),
                            None,
                            NotificationMessageType::Warning,
                            3_000,
                        );
                    }
                }
                UiEvent::EditSaved { dialog_id, result } => {
                    let is_active_bubble =
                        self.bubble_editor_store.borrow().active_dialog_id() == Some(dialog_id);
                    let completion = if is_active_bubble {
                        self.bubble_editor_store
                            .borrow_mut()
                            .complete_save(dialog_id, result)
                    } else {
                        BubbleEditorStore::classify_outcome(result)
                    };
                    match completion {
                        BubbleSaveCompletion::Stale => {}
                        BubbleSaveCompletion::Updated => {
                            self.close_detail_dialog_if_id(dialog_id);
                            self.show_toast(
                                &self.translate("save_successful"),
                                None,
                                NotificationMessageType::Success,
                                2_500,
                            );
                        }
                        BubbleSaveCompletion::Conflict => {
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some("The clipboard item changed concurrently."),
                                NotificationMessageType::Warning,
                                3_500,
                            );
                        }
                        BubbleSaveCompletion::NotEditable => {
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some("This item cannot be edited."),
                                NotificationMessageType::Warning,
                                3_000,
                            );
                        }
                        BubbleSaveCompletion::InvalidContent(reason) => {
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&reason),
                                NotificationMessageType::Warning,
                                3_500,
                            );
                        }
                        BubbleSaveCompletion::Error(err) => {
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&err),
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                }
                UiEvent::SimpleError(msg) => {
                    self.show_toast(&msg, None, NotificationMessageType::Error, 4_000);
                }
                UiEvent::FileNotFound => {
                    self.show_toast(
                        &self.translate("file_not_found"),
                        None,
                        NotificationMessageType::Warning,
                        3_000,
                    );
                }
                UiEvent::OpenExternal(target) => {
                    self.open_local_path(&target);
                }
                UiEvent::Tray(action) => match action {
                    tray::TrayAction::ToggleWindow { activation_token } => {
                        if !self.window.is_visible()
                            && should_suppress_tray_toggle_after_focus_loss(
                                self.last_focus_loss_hide_at.get(),
                                Instant::now(),
                            )
                        {
                            self.last_focus_loss_hide_at.set(None);
                        } else {
                            self.last_focus_loss_hide_at.set(None);
                            self.toggle_window(activation_token);
                        }
                    }
                    tray::TrayAction::OpenWindow { activation_token } => {
                        if let Some(token) = activation_token {
                            self.window.set_startup_id(&token);
                        }
                        self.reopen_window();
                    }
                    tray::TrayAction::OpenMainRoute {
                        route,
                        activation_token,
                    } => {
                        self.open_main_window(route, MainWindowTrigger::User, activation_token);
                    }
                    tray::TrayAction::CheckForUpdates => {
                        self.trigger_check_for_updates(UpdateCheckMode::Manual);
                    }
                    tray::TrayAction::OpenFaq => {
                        let url =
                            CrossPasteWebUrl::faq_url(self.stores.locale.borrow().locale_code());
                        self.open_external_url(&url);
                    }
                    tray::TrayAction::Quit => {
                        self.quit_application();
                    }
                },
                UiEvent::UpdateCheckFinished(result) => {
                    let done = self.stores.update_check.borrow_mut().complete_check(result);
                    match done.result {
                        Ok(Some(eval)) => {
                            if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                                mw.on_latest_update_changed();
                                if done.mode == UpdateCheckMode::Manual {
                                    if !mw.window.is_visible() {
                                        mw.show_route(
                                            MainWindowRoute::About,
                                            MainWindowTrigger::User,
                                            None,
                                        );
                                    }
                                    mw.show_update_dialog(eval);
                                }
                            }
                        }
                        Ok(None) => {
                            if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                                mw.on_latest_update_changed();
                            }
                            if done.mode == UpdateCheckMode::Manual {
                                let msg = self.translate("no_new_version_available");
                                self.notify_visible_or_desktop(
                                    "update-check",
                                    &msg,
                                    None,
                                    NotificationMessageType::Info,
                                    3_000,
                                );
                            }
                        }
                        Err(err) => {
                            if done.mode == UpdateCheckMode::Manual {
                                let title = self.translate("update_check_failed");
                                self.notify_visible_or_desktop(
                                    "update-check",
                                    &title,
                                    Some(&err),
                                    NotificationMessageType::Error,
                                    4_000,
                                );
                            } else {
                                warn!("Periodic background update check failed: {err}");
                            }
                        }
                    }
                }
                UiEvent::GlobalHotkey(trigger) => {
                    self.handle_global_hotkey(trigger);
                }
                UiEvent::HotkeyConflicts(conflicts) => {
                    self.stores
                        .shortcuts
                        .borrow_mut()
                        .set_hotkey_conflicts(conflicts.clone());
                    if !conflicts.is_empty() {
                        let names: Vec<String> = conflicts
                            .iter()
                            .map(|a| self.translate(a.as_key()))
                            .collect();
                        let title = self.translate("shortcut_keys");
                        let detail = format!(
                            "Could not register global shortcut(s) (already in use): {}",
                            names.join(", ")
                        );
                        self.notify_visible_or_desktop(
                            "hotkey-conflict",
                            &title,
                            Some(&detail),
                            NotificationMessageType::Warning,
                            4_500,
                        );
                    }
                    if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                        mw.on_hotkey_conflicts_updated();
                    }
                }
                UiEvent::KdeShortcutsBackendReady(ready) => {
                    if ready {
                        let state = WaylandShortcutsSnapshot {
                            backend: WaylandShortcutBackend::KdeKGlobalAccel,
                            ..Default::default()
                        };
                        self.stores
                            .shortcuts
                            .borrow_mut()
                            .set_wayland_shortcuts(state);
                        if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                            mw.on_wayland_shortcuts_updated();
                        }
                    } else {
                        if let Some(mut kde) = self.kde_shortcuts.borrow_mut().take() {
                            kde.stop();
                        }
                        if self.wayland_shortcuts.borrow().is_none()
                            && let Some(sup) = self.wayland_suppression.clone()
                        {
                            let snapshot = self.stores.shortcuts.borrow().snapshot().clone();
                            self.start_wayland_portal_shortcuts(snapshot, sup);
                        }
                    }
                }
                UiEvent::KdeKeymapChanged => {
                    if let Some(kde) = self.kde_shortcuts.borrow().as_ref() {
                        let snapshot = self.stores.shortcuts.borrow().snapshot().clone();
                        kde.update_shortcuts(&snapshot);
                    }
                }
                UiEvent::SettingToggleFinished { toggle, result } => {
                    self.setting_toggle_in_flight.set(false);
                    match result {
                        Ok((snapshot, next_enabled)) => {
                            if self
                                .stores
                                .settings
                                .borrow_mut()
                                .apply_settings_snapshot((*snapshot).clone())
                            {
                                self.apply_settings_to_shell(*snapshot);
                            }
                            match toggle {
                                ShortcutSettingToggle::PastePanelButton => {}
                                ShortcutSettingToggle::PasteboardMonitoring => {
                                    self.play_sound(if next_enabled {
                                        SoundEffect::EnablePasteboardListening
                                    } else {
                                        SoundEffect::DisablePasteboardListening
                                    });
                                    let title = self.translate("clipboard_monitoring");
                                    let status_label = if next_enabled {
                                        self.translate("available")
                                    } else {
                                        self.translate("unavailable")
                                    };
                                    self.notify_visible_or_desktop(
                                        "toggle-monitoring",
                                        &title,
                                        Some(&status_label),
                                        NotificationMessageType::Info,
                                        2_500,
                                    );
                                }
                                ShortcutSettingToggle::EncryptSync => {
                                    let title = self.translate("encrypted_sync");
                                    let status_label = if next_enabled {
                                        self.translate("available")
                                    } else {
                                        self.translate("unavailable")
                                    };
                                    self.notify_visible_or_desktop(
                                        "toggle-encrypt",
                                        &title,
                                        Some(&status_label),
                                        NotificationMessageType::Info,
                                        2_500,
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            let prefix = match toggle {
                                ShortcutSettingToggle::PastePanelButton => {
                                    "Failed to toggle floating paste panel button"
                                }
                                ShortcutSettingToggle::PasteboardMonitoring => {
                                    "Failed to toggle clipboard monitoring"
                                }
                                ShortcutSettingToggle::EncryptSync => "Failed to toggle encryption",
                            };
                            self.show_toast(
                                &format!("{prefix}: {err}"),
                                None,
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                    self.pump_next_setting_toggle();
                }
                UiEvent::WaylandShortcutsState(state) => {
                    self.stores
                        .shortcuts
                        .borrow_mut()
                        .set_wayland_shortcuts(state);
                    if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                        mw.on_wayland_shortcuts_updated();
                    }
                }
                UiEvent::HideSearchForAutoPaste => {
                    self.close_or_hide_window_returning_focus(false);
                }
                UiEvent::OcrFinished(result) => match result {
                    Ok(Some(outcome)) if outcome.written_to_clipboard => {
                        self.play_sound(SoundEffect::Success);
                        let title = self.translate("copy_successful");
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &title,
                            None,
                            NotificationMessageType::Success,
                            2_500,
                        );
                    }
                    Ok(Some(_)) => {
                        let title = self.translate("save_successful");
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &title,
                            Some("Extracted text was saved to history, but could not be written to the system clipboard."),
                            NotificationMessageType::Warning,
                            4_000,
                        );
                    }
                    Ok(None) => {
                        let title = self.translate("extract_text");
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &title,
                            Some("No text recognized in the image."),
                            NotificationMessageType::Info,
                            3_000,
                        );
                    }
                    Err(OcrFailure::TesseractMissing) => {
                        self.play_sound(SoundEffect::Error);
                        self.open_main_window_from_search(MainWindowRoute::OcrSettings);
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            "Tesseract OCR is not installed",
                            Some("Install `tesseract-ocr` and language packs, then refresh OCR settings."),
                            NotificationMessageType::Warning,
                            5_000,
                        );
                    }
                    Err(OcrFailure::LanguagesNotReady) => {
                        self.play_sound(SoundEffect::Error);
                        let msg = self.translate("ocr_no_language_loaded");
                        self.open_main_window_from_search(MainWindowRoute::OcrSettings);
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &msg,
                            None,
                            NotificationMessageType::Warning,
                            4_000,
                        );
                    }
                    Err(OcrFailure::ExecutionFailed(err)) => {
                        self.play_sound(SoundEffect::Error);
                        let title = self.translate("extract_text");
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &title,
                            Some(&err),
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                },
                UiEvent::PluginFinished(result) => match result {
                    Ok(run_res) => {
                        if let Some(url) = run_res.opened_url {
                            self.open_external_url(&url);
                        }
                    }
                    Err(err) => {
                        self.play_sound(SoundEffect::Error);
                        self.notify_visible_or_desktop(
                            "plugin-run",
                            &self.translate("plugins"),
                            Some(&err.to_string()),
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                },
                UiEvent::CloudOriginalImageFinished { paste_id, loaded } => {
                    self.store.borrow_mut().finish_download_original(paste_id);
                    let _ = self.sync_cloud_original_visuals();
                    if loaded {
                        let should_reload_detail =
                            self.detail_dialog.borrow().as_ref().is_some_and(|active| {
                                active.paste_id == Some(paste_id) && active.cloud_original_pending
                            });
                        if should_reload_detail {
                            self.open_detail_dialog(paste_id);
                        }
                    } else {
                        self.play_sound(SoundEffect::Error);
                        let msg = self.translate("cloud_original_download_failed");
                        self.show_toast(&msg, None, NotificationMessageType::Warning, 3_500);
                    }
                }
                UiEvent::SystemDarkChanged(pref) => {
                    self.portal_dark_override.set(pref);
                    self.refresh_system_dark_preference();
                }
            }
        }
    }

    pub(super) fn drain_history_mailbox(self: &Rc<Self>) {
        let (changed, tail_fetch) = {
            let mut store = self.store.borrow_mut();
            let changed = store.drain_mailbox();
            let tail_fetch = store.take_tail_fetch_request();
            (changed, tail_fetch)
        };
        if let Some(req) = tail_fetch
            && self.shell_coordinator.is_host_running()
        {
            self.spawn_tail_fetch(req);
        }
        if changed {
            self.render_history();
            let reload_paste_id = {
                let pending_pid = self
                    .detail_dialog
                    .borrow()
                    .as_ref()
                    .filter(|active| active.cloud_original_pending)
                    .and_then(|active| active.paste_id);
                pending_pid.filter(|&pid| {
                    self.store
                        .borrow()
                        .items()
                        .iter()
                        .any(|item| item.id == pid && !item.cloud_original_pending)
                })
            };
            if let Some(pid) = reload_paste_id {
                self.open_detail_dialog(pid);
            }
        }
    }

    pub(super) fn drain_sync_progress_mailbox(self: &Rc<Self>) {
        let updated = self.store.borrow_mut().drain_sync_progress_mailbox();
        if updated
            && let Some(pid) = self.sync_cloud_original_visuals()
            && let Ok(refreshed) = self.shell_coordinator.get_paste_detail(pid)
            && !refreshed.cloud_original_pending
        {
            self.open_detail_dialog(pid);
        }
    }

    pub(super) fn sync_cloud_original_visuals(&self) -> Option<i64> {
        let store = self.store.borrow();
        let progress_map = store.sync_progress_map();
        let downloading_ids = store.downloading_original_paste_ids();
        self.card_strip
            .update_sync_progress(progress_map, downloading_ids);
        let mut check_upgraded_pid = None;
        if let Some(active) = self.detail_dialog.borrow_mut().as_mut()
            && active.cloud_original_pending
            && let Some(pid) = active.paste_id
        {
            let is_downloading = downloading_ids.contains(&pid);
            let progress = progress_map.get(&pid).copied();
            if let Some(banner) = active.cloud_banner.as_ref() {
                banner.sync(is_downloading, progress);
            }
            if is_downloading || progress.is_some() {
                active.saw_active_download = true;
            } else if active.saw_active_download {
                active.saw_active_download = false;
                check_upgraded_pid = Some(pid);
            }
        }
        check_upgraded_pid
    }

    pub(super) fn drain_settings_mailbox(self: &Rc<Self>) {
        let maybe_snapshot = self.stores.settings.borrow_mut().drain_settings_mailbox();
        if let Some(snapshot) = maybe_snapshot {
            self.apply_settings_to_shell(snapshot);
        }
    }

    pub(super) fn drain_network_interfaces_mailbox(self: &Rc<Self>) {
        if self
            .stores
            .settings
            .borrow_mut()
            .drain_network_interfaces_mailbox()
            && let Some(mw) = self.main_window.borrow().as_ref().cloned()
        {
            mw.on_network_interfaces_updated();
        }
    }

    pub(super) fn drain_locale_mailbox(self: &Rc<Self>) {
        let maybe_snapshot = self.stores.locale.borrow_mut().drain_mailbox();
        if let Some(snapshot) = maybe_snapshot {
            self.apply_locale_to_shell(snapshot);
        }
    }

    pub(super) fn drain_shortcuts_mailbox(self: &Rc<Self>) {
        let maybe_snapshot = self.stores.shortcuts.borrow_mut().drain_mailbox();
        if let Some(snapshot) = maybe_snapshot {
            if let Some(svc) = self.hotkey_service.borrow().as_ref() {
                svc.update_shortcuts(&snapshot);
            }
            if let Some(kde) = self.kde_shortcuts.borrow().as_ref() {
                kde.update_shortcuts(&snapshot);
            }
            if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                mw.on_shortcuts_updated();
            }
            self.flush_pending_cli_trigger_if_ready();
        }
    }

    pub(super) fn drain_plugins_mailbox(self: &Rc<Self>) {
        if self.stores.plugins.borrow_mut().drain_mailbox()
            && let Some(mw) = self.main_window.borrow().as_ref().cloned()
        {
            mw.on_plugins_updated();
        }
    }

    pub(super) fn drain_account_mailbox(self: &Rc<Self>) {
        let changed = self.stores.account.borrow_mut().drain_mailbox();
        if changed {
            let main_window = self.main_window.borrow().as_ref().cloned();
            if let Some(mw) = main_window {
                mw.on_account_updated();
            }
        }
    }

    pub(super) fn drain_live_notifications(&self) {
        loop {
            let next = self
                .stores
                .notifications
                .borrow()
                .pop_next_live_notification();
            let Some(notif) = next else {
                break;
            };
            self.deliver_live_notification(notif);
        }
    }

    fn deliver_live_notification(&self, notif: UiNotification) {
        if let Some(effect) = SoundEffect::from_notification(notif.message_type) {
            self.play_sound(effect);
        }
        self.notify_visible_or_desktop_with_duration(
            "crosspaste-core-notification",
            &notif.title,
            notif.message.as_deref(),
            notif.message_type,
            notif.duration_ms,
        );
    }

    pub(super) fn drain_saved_notifications_mailbox(self: &Rc<Self>) {
        if self.stores.notifications.borrow_mut().drain_saved_mailbox()
            && let Some(mw) = self.main_window.borrow().as_ref().cloned()
        {
            mw.on_saved_notifications_updated();
        }
    }

    pub(super) fn drain_devices_mailbox(self: &Rc<Self>) {
        let maybe_outcome = self.stores.devices.borrow_mut().drain_mailbox();
        if let Some(outcome) = maybe_outcome
            && let Some(mw) = self.main_window.borrow().as_ref().cloned()
        {
            mw.on_devices_updated(outcome);
        }
    }

    fn handle_lifecycle_state(self: &Rc<Self>, state: HostLifecycleState) {
        match state {
            HostLifecycleState::Idle | HostLifecycleState::Starting => {}
            HostLifecycleState::Running {
                ref app_instance_id,
                sync_status,
            } => {
                let is_first_launch = self.shell_coordinator.is_first_launch();
                info!(
                    app_instance_id = %app_instance_id,
                    first_launch = is_first_launch,
                    sync_status = ?sync_status,
                    "Host running"
                );
                self.attach_host_subscriptions();
                if let Some(handle) = self.tray_handle.borrow().as_ref() {
                    handle.update_labels(self.build_tray_labels());
                }
                // First-launch onboarding: record completion unconditionally on brand-new
                // installs so tutorial entry points stay available even for `--trigger` starts,
                // while only auto-opening the Main Window on direct non-minimized launches.
                if is_first_launch
                    && !self.first_launch_completed.replace(true)
                    && let Some(mw) = self.main_window.borrow().as_ref().cloned()
                {
                    mw.set_first_launch_completed(true);
                    if self.allow_first_launch_main_window {
                        mw.show_route(MainWindowRoute::Devices, MainWindowTrigger::System, None);
                    }
                }
                if self.window.is_visible() {
                    self.attach_history();
                }
                self.start_periodic_update_checks();
                self.flush_pending_cli_trigger_if_ready();
                perf_scenario::on_host_ready(self, is_first_launch);
            }
            HostLifecycleState::AlreadyRunning { running_pid } => {
                let message = match running_pid {
                    Some(pid) => format!(
                        "Another CrossPaste instance is already running (pid {pid}). Exiting."
                    ),
                    None => "Another CrossPaste instance is already running. Exiting.".into(),
                };
                warn!("{message}");
                eprintln!("{message}");
                self.quit_application();
            }
            HostLifecycleState::Failed(message) => {
                warn!(error = %message, "CrossPaste host failed to start");
                eprintln!("CrossPaste failed to start: {message}");
                self.notify_visible_or_desktop_with_duration(
                    "crosspaste-startup-failed",
                    &format!("Startup failed: {message}"),
                    None,
                    NotificationMessageType::Error,
                    None,
                );
                let main_visible = self
                    .main_window
                    .borrow()
                    .as_ref()
                    .is_some_and(|mw| mw.window.is_visible());
                if !self.window.is_visible() && !main_visible {
                    self.quit_application();
                }
            }
            HostLifecycleState::Stopped => {}
        }
    }

    fn apply_settings_to_shell(self: &Rc<Self>, snapshot: SettingsSnapshot) {
        let effective_height = self
            .height_preview_override
            .get()
            .unwrap_or(snapshot.search_window_height);
        let height_changed =
            SearchWindowMetrics::from_height(effective_height) != self.metrics.get();
        let theme_changed = snapshot.theme_mode != self.theme_mode.get();
        let font_changed = *self.font_family.borrow() != snapshot.font;

        self.theme_mode.set(snapshot.theme_mode);
        *self.font_family.borrow_mut() = snapshot.font.clone();
        self.metrics
            .set(SearchWindowMetrics::from_height(effective_height));

        let show_tutorial = snapshot.show_tutorial && self.first_launch_completed.get();
        self.top_bar.set_tutorial_visible(show_tutorial);

        let show_panel_button = snapshot.show_paste_panel_button;
        let panel_button_size = snapshot.paste_panel_button_size;
        if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
            mw.on_settings_updated(&snapshot);
        }
        if let Some(pp) = self.paste_panel.borrow().as_ref().cloned() {
            pp.apply_settings(show_panel_button, panel_button_size);
        }

        if height_changed || theme_changed || font_changed {
            self.reapply_theme_and_metrics_inner(theme_changed);
        }
        self.flush_pending_cli_trigger_if_ready();
    }

    pub(super) fn dispatch_or_queue_cli_trigger(self: &Rc<Self>, trigger: GlobalHotkeyTrigger) {
        if action_requires_host_ready(trigger.action)
            && (!self.shell_coordinator.is_host_running()
                || !self.stores.settings.borrow().has_initial_settings()
                || !self.stores.shortcuts.borrow().has_initial_shortcuts())
        {
            self.pending_cli_triggers.borrow_mut().push_back(trigger);
            return;
        }
        self.handle_global_hotkey(trigger);
    }

    fn flush_pending_cli_trigger_if_ready(self: &Rc<Self>) {
        if !self.shell_coordinator.is_host_running()
            || !self.stores.settings.borrow().has_initial_settings()
            || !self.stores.shortcuts.borrow().has_initial_shortcuts()
        {
            return;
        }
        let queued: Vec<GlobalHotkeyTrigger> =
            self.pending_cli_triggers.borrow_mut().drain(..).collect();
        for trigger in queued {
            self.handle_global_hotkey(trigger);
        }
    }

    pub(super) fn reapply_theme_and_metrics(self: &Rc<Self>) {
        self.reapply_theme_and_metrics_inner(true);
    }

    pub(super) fn reapply_theme_and_metrics_inner(self: &Rc<Self>, notify_main_window: bool) {
        let palette = resolve_theme_palette(self.theme_mode.get(), self.is_system_dark.get());
        let metrics = self.metrics.get();
        let font = self.font_family.borrow().clone();
        self.palette.set(palette);
        self.css_provider
            .load_from_data(&build_search_window_css(&palette, metrics, &font));
        self.top_bar.update_palette(palette);
        self.card_strip.update_metrics(metrics);
        if let Some(bubble) = self.bubble_editor.borrow().as_ref() {
            bubble.update_palette(palette);
        }
        if let Some(pp) = self.paste_panel.borrow().as_ref().cloned() {
            pp.update_theme(palette);
        }
        if notify_main_window && let Some(mw) = self.main_window.borrow().as_ref().cloned() {
            mw.on_theme_updated(palette);
        }
        self.apply_window_size();
        self.reposition_bubble_editor();
        self.render_epoch
            .set(self.render_epoch.get().wrapping_add(1));
        if !self.store.borrow().items().is_empty() {
            self.render_history();
        }
    }

    fn apply_locale_to_shell(self: &Rc<Self>, snapshot: LocaleSnapshot) {
        self.render_epoch
            .set(self.render_epoch.get().wrapping_add(1));
        let is_rtl = snapshot.layout_direction == LayoutDirection::RightToLeft;
        let dir = if is_rtl {
            gtk4::TextDirection::Rtl
        } else {
            gtk4::TextDirection::Ltr
        };
        gtk4::Widget::set_default_direction(dir);
        self.top_bar.refresh_translations();
        self.card_strip.refresh_translations();
        self.refresh_empty_state();
        if let Some(handle) = self.tray_handle.borrow().as_ref() {
            handle.update_labels(self.build_tray_labels());
        }
        if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
            mw.on_locale_updated();
        }
        if let Some(pp) = self.paste_panel.borrow().as_ref().cloned() {
            pp.update_locale(is_rtl);
        }
        if !self.store.borrow().items().is_empty() {
            self.render_history();
        }
    }
}
