//! Keyboard navigation, clipboard/paste actions, global hotkey dispatch, OCR/plugin execution,
//! Bubble Editor & Detail Dialog orchestration, and toast/translation helpers for [`ShellController`].

use super::*;

impl ShellController {
    // ========================================================================
    // Keyboard Navigation (SearchWindowKeys.kt + Ctrl+1..9 + Ctrl+Y + Esc)
    // ========================================================================

    pub(super) fn dismiss_search_window_overlay_only(&self) -> bool {
        if self.top_bar.is_type_menu_open() {
            self.top_bar.close_type_menu();
            return true;
        }
        if self.top_bar.is_tag_inline_editing() {
            self.top_bar.cancel_tag_editing();
            return true;
        }
        self.close_detail_dialog()
    }

    pub(super) fn dismiss_search_window_one_layer(&self) -> bool {
        if self.dismiss_search_window_overlay_only() {
            return true;
        }
        if self.window.is_visible() {
            self.close_or_hide_window_returning_focus(true);
            return true;
        }
        false
    }

    pub(super) fn handle_key_event(
        self: &Rc<Self>,
        phase: KeyPhase,
        key: gdk::Key,
        keycode: u32,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
        let meta = modifiers.contains(gdk::ModifierType::META_MASK)
            || modifiers.contains(gdk::ModifierType::SUPER_MASK);

        if phase == KeyPhase::Preview {
            if matches!(key, gdk::Key::Control_L | gdk::Key::Control_R) {
                self.set_ctrl_held(true);
                return glib::Propagation::Proceed;
            }
            if ctrl && matches!(key, gdk::Key::q | gdk::Key::Q) {
                self.quit_application();
                return glib::Propagation::Stop;
            }
            // Do not hijack keys (including Escape, Tab, Ctrl+Y, Ctrl+1..9) while an inline card
            // title editor or search-input IME composition is active.
            if self.is_card_title_editing()
                || (self.focused_zone.get() == FocusZone::SearchInput
                    && self.top_bar.is_composing())
            {
                return glib::Propagation::Proceed;
            }
            if ctrl && matches!(key, gdk::Key::y | gdk::Key::Y) {
                if let Some(paste_id) = self.store.borrow().selected_id() {
                    self.open_detail_dialog(paste_id);
                }
                return glib::Propagation::Stop;
            }
            // Ctrl+1..9 quick paste top-9 card (guarded by `is_display_current()` to avoid stale search results)
            if ctrl && let Some(digit) = gdk_key_to_digit_1_9(key) {
                let idx = (digit - 1) as usize;
                let target_id = self.store.borrow().paste_id_at_index_for_action(idx);
                if let Some(id) = target_id {
                    let mut wait_keys = ctrl_release_keycodes();
                    if let Ok(kc) = u8::try_from(keycode)
                        && kc != 0
                        && !wait_keys.contains(&kc)
                    {
                        wait_keys.push(kc);
                    }
                    self.trigger_paste_ids_with_modifiers(
                        vec![id],
                        PasteWriteMode::Default,
                        wait_keys,
                    );
                }
                return glib::Propagation::Stop;
            }
            // Esc layered dismiss
            if key == gdk::Key::Escape {
                let _ = self.dismiss_search_window_one_layer();
                return glib::Propagation::Stop;
            }
        }

        // Do not hijack keys while inline tag input, inline card title edit, or IME preedit is active.
        if self.is_card_title_editing()
            || self.top_bar.is_tag_inline_editing()
            || (self.focused_zone.get() == FocusZone::SearchInput && self.top_bar.is_composing())
        {
            return glib::Propagation::Proceed;
        }

        let logical = gdk_key_to_logical(key);
        let stroke = SearchKeyStroke {
            key: logical,
            ctrl,
            shift,
            alt,
            meta,
        };
        let state = SearchKeyState {
            zone: self.focused_zone.get(),
            is_search_caret_at_end: self.top_bar.is_search_caret_at_end(),
            is_search_empty: self.top_bar.is_search_empty(),
            is_type_menu_open: self.top_bar.is_type_menu_open(),
            is_right_to_left: gtk4::Widget::default_direction() == gtk4::TextDirection::Rtl,
        };

        let Some(action) = resolve_search_window_key(phase, state, stroke) else {
            return glib::Propagation::Proceed;
        };

        self.execute_key_action(action);
        glib::Propagation::Stop
    }

    pub(super) fn execute_key_action(self: &Rc<Self>, action: SearchWindowKeyAction) {
        match action {
            SearchWindowKeyAction::Paste => {
                self.trigger_paste_selected(PasteWriteMode::Default);
            }
            SearchWindowKeyAction::SelectPrev => {
                if self.store.borrow_mut().move_selection(-1) {
                    let selected = self.store.borrow().selected_ids().to_vec();
                    let target = selected.last().copied();
                    self.card_strip.sync_selection(&selected, target);
                }
            }
            SearchWindowKeyAction::SelectNext => {
                if self.store.borrow_mut().move_selection(1) {
                    let selected = self.store.borrow().selected_ids().to_vec();
                    let target = selected.last().copied();
                    self.card_strip.sync_selection(&selected, target);
                }
            }
            SearchWindowKeyAction::OpenTypeMenu => self.top_bar.open_type_menu(),
            SearchWindowKeyAction::HighlightPrevType => self.top_bar.move_type_highlight(-1),
            SearchWindowKeyAction::HighlightNextType => self.top_bar.move_type_highlight(1),
            SearchWindowKeyAction::ConfirmType => self.top_bar.confirm_type_highlight(),
            SearchWindowKeyAction::HighlightPrevTag => {
                if let Some(next_zone) = self.top_bar.move_tag_highlight(-1) {
                    self.set_focus_zone(next_zone, false);
                }
            }
            SearchWindowKeyAction::HighlightNextTag => {
                if let Some(next_zone) = self.top_bar.move_tag_highlight(1) {
                    self.set_focus_zone(next_zone, false);
                }
            }
            SearchWindowKeyAction::ActivateTag => self.top_bar.activate_highlighted_tag(),
            SearchWindowKeyAction::OpenSettings => {
                self.open_main_window_from_search(MainWindowRoute::Settings);
            }
            SearchWindowKeyAction::FocusSearchInput => {
                self.set_focus_zone(FocusZone::SearchInput, false);
            }
            SearchWindowKeyAction::FocusTypeFilter => {
                self.set_focus_zone(FocusZone::TypeFilter, false);
            }
            SearchWindowKeyAction::FocusTagBar => {
                self.set_focus_zone(FocusZone::TagBar, false);
            }
            SearchWindowKeyAction::FocusTagBarEnd => {
                self.set_focus_zone(FocusZone::TagBar, true);
            }
            SearchWindowKeyAction::FocusSettings => {
                self.set_focus_zone(FocusZone::Settings, false);
            }
            SearchWindowKeyAction::FocusPasteList => {
                self.set_focus_zone(FocusZone::PasteList, false);
            }
            SearchWindowKeyAction::Consume => {}
        }
    }

    pub(super) fn set_focus_zone(&self, zone: FocusZone, tag_at_end: bool) {
        self.focused_zone.set(zone);
        self.top_bar.set_focused_zone(zone, tag_at_end);
        if zone == FocusZone::PasteList {
            self.card_strip.scrolled.grab_focus();
        }
    }

    pub(super) fn set_ctrl_held(&self, held: bool) {
        if self.ctrl_held.replace(held) != held {
            self.card_strip.set_top9_visible(held);
        }
    }

    // ========================================================================
    // Host Actions (Pagination, Paste, Cut/Undo, Open/Detail, Tags, Sync)
    // ========================================================================

    pub(super) fn trigger_load_more(&self) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let action = self.store.borrow_mut().request_load_more();
        match action {
            LoadMoreAction::None
            | LoadMoreAction::SubscriptionExpanded
            | LoadMoreAction::QueuedForNextTailFetch => {}
            LoadMoreAction::FetchTail(req) => {
                self.spawn_tail_fetch(req);
            }
        }
    }

    pub(super) fn spawn_tail_fetch(&self, req: TailFetchRequest) {
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::Builder::new()
            .name("crosspaste-tail-fetch".into())
            .spawn(move || {
                let result = coordinator.execute_tail_fetch(&req);
                events.post(UiEvent::TailFetched {
                    request_id: req.request_id,
                    generation: req.generation,
                    result,
                });
            })
            .expect("failed to spawn CrossPaste tail-fetch thread");
    }

    pub(super) fn trigger_paste_selected(&self, mode: PasteWriteMode) {
        let ids = self.store.borrow().selected_paste_ids_for_action();
        if ids.is_empty() {
            return;
        }
        self.trigger_paste_ids(ids, mode);
    }

    pub(super) fn trigger_paste_ids(&self, paste_ids: Vec<i64>, mode: PasteWriteMode) {
        self.trigger_paste_ids_with_modifiers(paste_ids, mode, Vec::new());
    }

    pub(super) fn trigger_paste_ids_with_modifiers(
        &self,
        paste_ids: Vec<i64>,
        mode: PasteWriteMode,
        wait_release_keycodes: Vec<u8>,
    ) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let (paste_keycodes, paste_shortcut_label) =
            extract_paste_shortcut(self.stores.shortcuts.borrow().snapshot());
        let plan = PasteExecutionPlan {
            is_search_window: true,
            target_window: self.prev_target_window.borrow().clone(),
            is_wayland_session: self.capabilities.display_server == DisplayServer::Wayland,
            paste_keycodes,
            paste_shortcut_label,
            wait_release_keycodes,
        };
        let events_hide = self.events.clone();
        let events_done = self.events.clone();
        self.paste_controller.perform_paste_with_plan(
            self.shell_coordinator.clone(),
            paste_ids,
            mode,
            plan,
            move || {
                events_hide.post(UiEvent::HideSearchForAutoPaste);
            },
            move |result| {
                events_done.post(UiEvent::PasteFinished(result));
            },
        );
    }

    /// Context-menu `Copy`: copies to clipboard without synthesizing paste or dismissing focus.
    pub(super) fn spawn_copy_only(&self, paste_id: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        let title_ok = self.translate("copy_successful");
        let title_fail = self.translate("copy_failed");
        std::thread::spawn(move || {
            match coordinator.copy_paste(paste_id, PasteWriteMode::Default, true) {
                Ok(_) => {
                    events.post(UiEvent::LocalNotification(UiNotification {
                        id: 0,
                        title: title_ok,
                        message: None,
                        message_type: NotificationMessageType::Success,
                        duration_ms: Some(2_000),
                    }));
                }
                Err(err) => {
                    events.post(UiEvent::LocalNotification(UiNotification {
                        id: 0,
                        title: title_fail,
                        message: Some(err.to_string()),
                        message_type: NotificationMessageType::Error,
                        duration_ms: Some(3_500),
                    }));
                }
            }
        });
    }

    pub(super) fn handle_paste_result(&self, result: PasteDispatchResult) {
        match result {
            PasteDispatchResult::AutoPasted { .. } => {
                self.close_or_hide_window_returning_focus(false);
            }
            PasteDispatchResult::PartialAutoPastedFocusChanged {
                pasted_count,
                remaining_count,
            } => {
                if self.window.is_visible() {
                    self.close_or_hide_window_returning_focus(false);
                }
                let msg = format!(
                    "Window focus changed after pasting {pasted_count} item(s); skipped {remaining_count} remaining item(s)."
                );
                self.notify_visible_or_desktop(
                    "multi-paste-focus-changed",
                    &self.translate("paste"),
                    Some(&msg),
                    NotificationMessageType::Warning,
                    4_000,
                );
            }
            PasteDispatchResult::NoTargetPaste => {}
            PasteDispatchResult::CopiedManualPasteRequired {
                skipped_multi_count,
                shortcut_label,
                ..
            } => {
                if self.window.is_visible() {
                    self.close_or_hide_window_returning_focus(true);
                }
                let title = self.translate("copy_successful");
                let hint =
                    self.translate_with_arg("paste_manually_required", "shortcut", &shortcut_label);
                let (msg, kind) = if skipped_multi_count > 0 {
                    (
                        format!(
                            "{hint} (copied first item; manual paste sessions cannot auto-paste {skipped_multi_count} additional item(s))"
                        ),
                        NotificationMessageType::Warning,
                    )
                } else {
                    (hint, NotificationMessageType::Info)
                };
                self.notify_visible_or_desktop("manual-paste", &title, Some(&msg), kind, 3_000);
            }
            PasteDispatchResult::PasteboardUnavailable { message } => {
                self.play_sound(SoundEffect::Error);
                self.notify_visible_or_desktop(
                    "paste-error",
                    &message,
                    None,
                    NotificationMessageType::Warning,
                    4_000,
                );
            }
            PasteDispatchResult::Failed { message } => {
                self.play_sound(SoundEffect::Error);
                let title = self.translate("copy_failed");
                self.notify_visible_or_desktop(
                    "paste-error",
                    &title,
                    Some(&message),
                    NotificationMessageType::Error,
                    4_000,
                );
            }
        }
    }

    pub(super) fn handle_global_hotkey(self: &Rc<Self>, trigger: GlobalHotkeyTrigger) {
        match trigger.action {
            ShortcutAction::Paste => {}
            ShortcutAction::ShowSearch => {
                self.toggle_window(trigger.activation_token);
            }
            ShortcutAction::ShowMain => {
                self.open_main_window(
                    MainWindowRoute::Devices,
                    MainWindowTrigger::User,
                    trigger.activation_token,
                );
                if self.capabilities.display_server == DisplayServer::X11 {
                    let pid = std::process::id();
                    glib::idle_add_local_once(move || {
                        x11_window::raise_x11_window("CrossPaste", pid, true);
                    });
                }
            }
            ShortcutAction::ShowPastePanel => {
                // Match Kotlin `DesktopShortKeysAction.switchPastePanelButton`: if the floating
                // button is currently hidden due to a fullscreen app, reveal it first rather than
                // toggling the setting off unseen; otherwise toggle `show_paste_panel_button`.
                if self
                    .paste_panel
                    .borrow()
                    .as_ref()
                    .is_some_and(|pp| pp.reveal_if_fullscreen_suppressed())
                {
                    return;
                }
                self.enqueue_setting_toggle(ShortcutSettingToggle::PastePanelButton);
            }
            ShortcutAction::HideWindow => {
                // Never hide the Search Window mid-IME composition.
                if self.window.is_visible()
                    && self.focused_zone.get() == FocusZone::SearchInput
                    && self.top_bar.is_composing()
                {
                    return;
                }
                // Match Kotlin `DesktopShortKeysAction.hideWindow`: one trigger closes one layer
                // when Search Window has an open popup/inline editor/dialog; otherwise hide open
                // CrossPaste windows (Search Window, Main Window when no modal is active, Paste Panel).
                if self.window.is_visible() && self.dismiss_search_window_overlay_only() {
                    return;
                }
                if self.window.is_visible() {
                    self.close_or_hide_window_returning_focus(true);
                }
                if let Some(mw) = self.main_window.borrow().as_ref() {
                    let _ = mw.hide_if_visible_without_modal();
                }
                if let Some(pp) = self.paste_panel.borrow().as_ref() {
                    let _ = pp.hide_panel_if_open();
                }
            }
            ShortcutAction::PastePlainText
            | ShortcutAction::PastePrimaryType
            | ShortcutAction::PasteLocalLast
            | ShortcutAction::PasteRemoteLast => {
                let kind = match trigger.action {
                    ShortcutAction::PastePlainText => ShortcutPasteKind::PlainText,
                    ShortcutAction::PastePrimaryType => ShortcutPasteKind::PrimaryType,
                    ShortcutAction::PasteLocalLast => ShortcutPasteKind::LocalLast,
                    ShortcutAction::PasteRemoteLast => ShortcutPasteKind::RemoteLast,
                    _ => return,
                };
                if !self.shell_coordinator.is_host_running() {
                    return;
                }
                let (paste_keycodes, paste_shortcut_label) =
                    extract_paste_shortcut(self.stores.shortcuts.borrow().snapshot());
                let events = self.events.clone();
                self.paste_controller.perform_shortcut_paste(
                    self.shell_coordinator.clone(),
                    ShortcutPastePlan {
                        kind,
                        is_wayland_session: self.capabilities.display_server
                            == DisplayServer::Wayland,
                        paste_keycodes,
                        paste_shortcut_label,
                        wait_release_keycodes: trigger.watched_release_keycodes,
                    },
                    move |result| {
                        events.post(UiEvent::PasteFinished(result));
                    },
                );
            }
            ShortcutAction::TogglePasteboardMonitoring => {
                self.enqueue_setting_toggle(ShortcutSettingToggle::PasteboardMonitoring);
            }
            ShortcutAction::ToggleEncrypt => {
                self.enqueue_setting_toggle(ShortcutSettingToggle::EncryptSync);
            }
        }
    }

    pub(super) fn enqueue_setting_toggle(&self, toggle: ShortcutSettingToggle) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        self.pending_setting_toggles.borrow_mut().push_back(toggle);
        self.pump_next_setting_toggle();
    }

    pub(super) fn pump_next_setting_toggle(&self) {
        if self.setting_toggle_in_flight.get() {
            return;
        }
        let Some(toggle) = self.pending_setting_toggles.borrow_mut().pop_front() else {
            return;
        };
        if !self.shell_coordinator.is_host_running() {
            self.pending_setting_toggles.borrow_mut().clear();
            return;
        }
        self.setting_toggle_in_flight.set(true);
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = coordinator.current_settings().and_then(|current| {
                let (next_val, patch) = match toggle {
                    ShortcutSettingToggle::PastePanelButton => {
                        let next = !current.show_paste_panel_button;
                        (
                            next,
                            SettingsPatch {
                                show_paste_panel_button: Some(next),
                                ..Default::default()
                            },
                        )
                    }
                    ShortcutSettingToggle::PasteboardMonitoring => {
                        let next = !current.enable_pasteboard_listening;
                        (
                            next,
                            SettingsPatch {
                                enable_pasteboard_listening: Some(next),
                                ..Default::default()
                            },
                        )
                    }
                    ShortcutSettingToggle::EncryptSync => {
                        let next = !current.enable_encrypt_sync;
                        (
                            next,
                            SettingsPatch {
                                enable_encrypt_sync: Some(next),
                                ..Default::default()
                            },
                        )
                    }
                };
                let updated = coordinator.update_settings(patch)?;
                Ok((Box::new(updated), next_val))
            });
            events.post(UiEvent::SettingToggleFinished { toggle, result });
        });
    }

    pub(super) fn runnable_plugins_for_kind(&self, kind: PasteKind) -> Vec<PluginItemViewModel> {
        self.stores
            .plugins
            .borrow()
            .snapshot()
            .map(|snap| {
                snap.plugins
                    .iter()
                    .filter(|p| p.runnable && p.supported_kinds.contains(&kind))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn spawn_extract_text(&self, paste_id: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let configured_langs = self
            .stores
            .settings
            .borrow()
            .snapshot()
            .map(|s| s.ocr_language.clone())
            .unwrap_or_default();
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::Builder::new()
            .name("crosspaste-linux-ocr".into())
            .spawn(move || {
                let detail = match coordinator.get_paste_detail(paste_id) {
                    Ok(d) => d,
                    Err(err) => {
                        events.post(UiEvent::OcrFinished(Err(OcrFailure::ExecutionFailed(
                            err.to_string(),
                        ))));
                        return;
                    }
                };
                let extracted =
                    match extract_text_from_images(&detail.file_paths, &configured_langs) {
                        Ok(text) => text,
                        Err(failure) => {
                            events.post(UiEvent::OcrFinished(Err(failure)));
                            return;
                        }
                    };
                if extracted.trim().is_empty() {
                    events.post(UiEvent::OcrFinished(Ok(None)));
                    return;
                }
                match coordinator.record_extracted_text(extracted) {
                    Ok(Some(outcome)) => events.post(UiEvent::OcrFinished(Ok(Some(OcrOutcome {
                        written_to_clipboard: outcome.written_to_clipboard,
                    })))),
                    Ok(None) => events.post(UiEvent::OcrFinished(Ok(None))),
                    Err(err) => events.post(UiEvent::OcrFinished(Err(
                        OcrFailure::ExecutionFailed(err.to_string()),
                    ))),
                }
            })
            .ok();
    }

    pub(super) fn spawn_run_plugin(
        &self,
        directory_path: String,
        paste_id: i64,
        action_id: Option<String>,
    ) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::Builder::new()
            .name("crosspaste-plugin-run".into())
            .spawn(move || {
                let res = coordinator.run_plugin_on_paste(directory_path, paste_id, action_id);
                events.post(UiEvent::PluginFinished(res));
            })
            .ok();
    }

    pub(super) fn spawn_cut_paste(&self, paste_id: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = coordinator.cut_paste(paste_id, CUT_UNDO_DELAY_MS);
            events.post(UiEvent::CutScheduled {
                paste_id,
                result: res,
            });
        });
    }

    pub(super) fn activate_pending_cut(self: &Rc<Self>, paste_id: i64) {
        self.pending_cut_paste_id.set(Some(paste_id));
        self.top_bar.set_cancel_cut_visible(true);
        if let Some(old) = self.cut_expire_source.borrow_mut().take() {
            old.remove();
        }
        let shell = self.clone();
        let src = glib::timeout_add_local_once(
            Duration::from_millis(CUT_UNDO_DELAY_MS as u64),
            move || {
                shell.cut_expire_source.borrow_mut().take();
                if shell.pending_cut_paste_id.get() == Some(paste_id) {
                    shell.clear_pending_cut();
                }
            },
        );
        *self.cut_expire_source.borrow_mut() = Some(src);
    }

    pub(super) fn clear_pending_cut(&self) {
        self.pending_cut_paste_id.set(None);
        self.top_bar.set_cancel_cut_visible(false);
        if let Some(old) = self.cut_expire_source.borrow_mut().take() {
            old.remove();
        }
    }

    pub(super) fn trigger_cancel_cut(&self) {
        let Some(paste_id) = self.pending_cut_paste_id.get() else {
            return;
        };
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = coordinator.cancel_cut(paste_id);
            events.post(UiEvent::CutCancelled { result: res });
        });
    }

    pub(super) fn spawn_delete_paste(&self, paste_id: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = coordinator.delete_paste(paste_id) {
                events.post(UiEvent::SimpleError(format!("Delete failed: {err}")));
            }
        });
    }

    pub(super) fn spawn_update_paste_title(&self, paste_id: i64, title: String) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        let fail_msg = self.translate("save_failed");
        std::thread::spawn(move || {
            if let Err(err) = coordinator.update_paste_title(paste_id, title) {
                events.post(UiEvent::SimpleError(format!("{fail_msg}: {err}")));
            }
        });
    }

    pub(super) fn spawn_toggle_paste_tag(&self, paste_id: i64, tag_id: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = coordinator.toggle_paste_tag(paste_id, tag_id) {
                events.post(UiEvent::SimpleError(format!("Tag update failed: {err}")));
            }
        });
    }

    pub(super) fn spawn_sync_paste_to_device(&self, paste_id: i64, device_id: String) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = coordinator.sync_paste_to_device(paste_id, device_id) {
                events.post(UiEvent::SimpleError(format!("Sync failed: {err}")));
            }
        });
    }

    pub(super) fn spawn_download_cloud_original_image(&self, paste_id: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        if !self.store.borrow_mut().begin_download_original(paste_id) {
            return;
        }
        let _ = self.sync_cloud_original_visuals();
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let loaded = coordinator
                .ensure_cloud_original_image_loaded(paste_id)
                .unwrap_or(false);
            events.post(UiEvent::CloudOriginalImageFinished { paste_id, loaded });
        });
    }

    pub(super) fn spawn_refresh_tags(&self) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Ok(tags) = coordinator.list_tags() {
                events.post(UiEvent::TagsLoaded(tags));
            }
        });
    }

    pub(super) fn spawn_create_tag(&self, name: String, color: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || match coordinator.create_tag(name, color) {
            Ok(_) => {
                if let Ok(tags) = coordinator.list_tags() {
                    events.post(UiEvent::TagsLoaded(tags));
                }
            }
            Err(err) => events.post(UiEvent::SimpleError(format!("Create tag failed: {err}"))),
        });
    }

    pub(super) fn spawn_rename_tag(&self, tag_id: i64, name: String) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || match coordinator.rename_tag(tag_id, name) {
            Ok(()) => {
                if let Ok(tags) = coordinator.list_tags() {
                    events.post(UiEvent::TagsLoaded(tags));
                }
            }
            Err(err) => events.post(UiEvent::SimpleError(format!("Rename tag failed: {err}"))),
        });
    }

    pub(super) fn spawn_update_tag_color(&self, tag_id: i64, color: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || match coordinator.update_tag_color(tag_id, color) {
            Ok(()) => {
                if let Ok(tags) = coordinator.list_tags() {
                    events.post(UiEvent::TagsLoaded(tags));
                }
            }
            Err(err) => events.post(UiEvent::SimpleError(format!(
                "Update tag color failed: {err}"
            ))),
        });
    }

    pub(super) fn spawn_delete_tag(&self, tag_id: i64) {
        if self.store.borrow().tag_filter() == Some(tag_id) {
            self.store.borrow_mut().set_tag_filter(None);
        }
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || match coordinator.delete_tag(tag_id) {
            Ok(()) => {
                if let Ok(tags) = coordinator.list_tags() {
                    events.post(UiEvent::TagsLoaded(tags));
                }
            }
            Err(err) => events.post(UiEvent::SimpleError(format!("Delete tag failed: {err}"))),
        });
    }

    pub(super) fn spawn_reorder_tags(&self, ordered_ids: Vec<i64>) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let coordinator = self.shell_coordinator.clone();
        let events = self.events.clone();
        std::thread::spawn(move || match coordinator.reorder_tags(ordered_ids) {
            Ok(()) => {
                if let Ok(tags) = coordinator.list_tags() {
                    events.post(UiEvent::TagsLoaded(tags));
                }
            }
            Err(err) => events.post(UiEvent::SimpleError(format!("Reorder tags failed: {err}"))),
        });
    }

    pub(super) fn handle_edit_or_open(self: &Rc<Self>, paste_id: i64, is_edit: bool) {
        let card: Option<PasteCardViewModel> = self
            .store
            .borrow()
            .items()
            .iter()
            .find(|c| c.id == paste_id)
            .cloned();
        let Some(card) = card else {
            return;
        };

        match card.kind {
            PasteKind::Url => {
                let raw = card
                    .url_raw
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(card.preview.as_str());
                self.open_external_url(raw);
            }
            PasteKind::Image => {
                if let Some(path) = card
                    .primary_file_path
                    .as_deref()
                    .or(card.thumbnail_path.as_deref())
                {
                    self.open_file_or_image_card(path, card.file_count.unwrap_or(1), true);
                } else {
                    self.show_toast(
                        &self.translate("file_not_found"),
                        None,
                        NotificationMessageType::Warning,
                        3_000,
                    );
                }
            }
            PasteKind::File => {
                if let Some(path) = card.primary_file_path.as_deref() {
                    self.open_file_or_image_card(path, card.file_count.unwrap_or(1), false);
                } else {
                    self.show_toast(
                        &self.translate("file_not_found"),
                        None,
                        NotificationMessageType::Warning,
                        3_000,
                    );
                }
            }
            PasteKind::Rtf => {
                if self.shell_coordinator.is_host_running() {
                    let coordinator = self.shell_coordinator.clone();
                    let events = self.events.clone();
                    std::thread::spawn(move || match coordinator.prepare_rtf_temp_file(paste_id) {
                        Ok(path) => events.post(UiEvent::OpenExternal(path)),
                        Err(err) => {
                            events.post(UiEvent::SimpleError(format!("Open RTF failed: {err}")))
                        }
                    });
                }
            }
            PasteKind::Text | PasteKind::Html => {
                if is_edit {
                    self.open_bubble_editor(paste_id);
                } else {
                    self.open_detail_dialog(paste_id);
                }
            }
            PasteKind::Color => {
                let argb = card.color_argb.unwrap_or(0xFF00_0000u32 as i32);
                self.open_color_picker(paste_id, argb);
            }
            PasteKind::Unknown => {
                self.open_detail_dialog(paste_id);
            }
        }
    }

    pub(super) fn open_external_url(&self, raw_url: &str) {
        let Ok(normalized) = portal_settings::normalize_external_url(raw_url) else {
            self.show_toast(
                &self.translate("failed_to_open_link"),
                None,
                NotificationMessageType::Error,
                4_000,
            );
            return;
        };
        let events = self.events.clone();
        let failed_msg = self.translate("failed_to_open_link");
        std::thread::spawn(move || {
            if let Err(err) = portal_settings::open_external_url(&normalized) {
                tracing::warn!(%err, "failed to open external URL");
                events.post(UiEvent::SimpleError(failed_msg));
            }
        });
    }

    pub(super) fn open_local_path(&self, path: &str) {
        let path_owned = path.to_owned();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = portal_settings::open_local_path(&path_owned) {
                events.post(UiEvent::SimpleError(format!("Failed to open: {err}")));
            }
        });
    }

    /// Probes filesystem metadata off the GTK main thread (avoiding UI stalls on unresponsive
    /// network/FUSE mounts) using `symlink_metadata` so symlinks are never opened directly by
    /// their link extension, then either opens regular previewable media or reveals in the file
    /// manager.
    fn open_file_or_image_card(&self, path: &str, file_count: u32, is_image_card: bool) {
        let path_owned = path.to_owned();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let p = std::path::Path::new(&path_owned);
            let Ok(meta) = std::fs::symlink_metadata(p) else {
                events.post(UiEvent::FileNotFound);
                return;
            };
            // `symlink_metadata` does not follow symlinks, so `file_type().is_file()` is true
            // strictly for regular files (false for symlinks, directories, FIFOs, sockets, etc.).
            let is_regular_file = meta.file_type().is_file();
            let open_directly = if is_image_card {
                crate::card_helpers::should_open_image_card_directly(p, file_count, is_regular_file)
            } else {
                crate::card_helpers::should_open_file_card_directly(p, file_count, is_regular_file)
            };
            let result = if open_directly {
                portal_settings::open_local_path(&path_owned)
            } else {
                portal_settings::reveal_in_file_manager(&path_owned)
            };
            if let Err(err) = result {
                events.post(UiEvent::SimpleError(format!("Failed to open: {err}")));
            }
        });
    }

    pub(super) fn open_color_picker(self: &Rc<Self>, paste_id: i64, initial_argb: i32) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        self.close_detail_dialog();
        let dialog_id = self.next_dialog_id();

        let shell_tr = Rc::downgrade(self);
        let translate: Rc<dyn Fn(&str) -> String> = Rc::new(move |key| {
            shell_tr
                .upgrade()
                .map(|s| s.translate(key))
                .unwrap_or_else(|| translate_for_locale("en", key, &[]))
        });

        let events = self.events.clone();
        let coordinator_save = self.shell_coordinator.clone();
        let on_save: Rc<dyn Fn(u64, i64, i32, i32)> =
            Rc::new(move |dlg_id, pid, argb, orig_argb| {
                let events = events.clone();
                let coordinator = coordinator_save.clone();
                std::thread::spawn(move || {
                    let outcome = coordinator.update_paste_color(pid, argb, orig_argb);
                    events.post(UiEvent::EditSaved {
                        dialog_id: dlg_id,
                        result: outcome,
                    });
                });
            });

        let shell_closed = Rc::downgrade(self);
        let on_closed: Rc<dyn Fn(u64)> = Rc::new(move |dlg_id| {
            if let Some(shell) = shell_closed.upgrade() {
                if let Ok(mut slot) = shell.detail_dialog.try_borrow_mut()
                    && slot.as_ref().is_some_and(|cur| cur.dialog_id == dlg_id)
                {
                    slot.take();
                }
                shell.restore_focus_after_child_dialog_closed();
            }
        });

        let dlg = open_color_picker_dialog(
            &self.window,
            dialog_id,
            paste_id,
            initial_argb,
            translate,
            on_save,
            on_closed,
        );
        *self.detail_dialog.borrow_mut() = Some(ActiveDetailDialog {
            dialog_id,
            paste_id: None,
            window: dlg,
            cloud_banner: None,
            cloud_original_pending: false,
            saw_active_download: false,
        });
    }

    pub(super) fn open_bubble_editor(self: &Rc<Self>, paste_id: i64) {
        if !self.shell_coordinator.is_host_running() {
            return;
        }
        let session = match self.shell_coordinator.load_paste_for_edit(paste_id) {
            Ok(s) => s,
            Err(err) => {
                self.show_toast(
                    &self.translate("edit"),
                    Some(&err.to_string()),
                    NotificationMessageType::Warning,
                    3_000,
                );
                return;
            }
        };

        self.close_detail_dialog();
        let dialog_id = self
            .bubble_editor_store
            .borrow_mut()
            .open_session(session.clone());
        let (search_bounds, usable_top, scale_factor) = self.current_search_window_geometry();
        let item_center_x = self.card_strip.card_center_x_in_viewport(paste_id);

        let events_text = self.events.clone();
        let coordinator_text = self.shell_coordinator.clone();
        let shell_save_text = Rc::downgrade(self);
        let events_rich = self.events.clone();
        let coordinator_rich = self.shell_coordinator.clone();
        let shell_save_rich = Rc::downgrade(self);
        let shell_closed = Rc::downgrade(self);
        let shell_external = Rc::downgrade(self);
        let shell_tr = Rc::downgrade(self);

        let callbacks = BubbleEditorCallbacks {
            on_save_text: Rc::new(move |dlg_id, pid, text, orig_hash| {
                if let Some(shell) = shell_save_text.upgrade()
                    && !shell.bubble_editor_store.borrow_mut().begin_save(dlg_id)
                {
                    return;
                }
                let events = events_text.clone();
                let coordinator = coordinator_text.clone();
                std::thread::spawn(move || {
                    let outcome = coordinator.update_paste_text_content(pid, text, orig_hash);
                    events.post(UiEvent::EditSaved {
                        dialog_id: dlg_id,
                        result: outcome,
                    });
                });
            }),
            on_save_rich_text: Rc::new(move |dlg_id, pid, doc, orig_hash| {
                if let Some(shell) = shell_save_rich.upgrade()
                    && !shell.bubble_editor_store.borrow_mut().begin_save(dlg_id)
                {
                    return;
                }
                let events = events_rich.clone();
                let coordinator = coordinator_rich.clone();
                std::thread::spawn(move || {
                    let outcome = coordinator.update_paste_rich_text_content(pid, doc, orig_hash);
                    events.post(UiEvent::EditSaved {
                        dialog_id: dlg_id,
                        result: outcome,
                    });
                });
            }),
            on_closed: Rc::new(move |dlg_id| {
                if let Some(shell) = shell_closed.upgrade() {
                    if let Ok(mut slot) = shell.bubble_editor.try_borrow_mut()
                        && slot.as_ref().is_some_and(|b| b.dialog_id == dlg_id)
                    {
                        slot.take();
                    }
                    if let Ok(mut store) = shell.bubble_editor_store.try_borrow_mut() {
                        store.close_if_matches(dlg_id);
                    }
                    shell.modal_barrier.set_visible(false);
                    shell.restore_focus_after_child_dialog_closed();
                }
            }),
            on_focus_lost_to_external: Rc::new(move |dlg_id| {
                let Some(shell) = shell_external.upgrade() else {
                    return;
                };
                let matches_active_bubble = shell
                    .bubble_editor
                    .borrow()
                    .as_ref()
                    .is_some_and(|b| b.dialog_id == dlg_id);
                let main_window_active = shell
                    .main_window
                    .borrow()
                    .as_ref()
                    .is_some_and(|mw| mw.window.is_active());
                if matches_active_bubble
                    && shell.window_visible.get()
                    && !shell.window.is_active()
                    && !main_window_active
                    && shell.should_keep_alive_when_search_hides()
                {
                    shell.close_or_hide_window();
                    shell.last_focus_loss_hide_at.set(Some(Instant::now()));
                }
            }),
            translate: Rc::new(move |key| {
                shell_tr
                    .upgrade()
                    .map(|s| s.translate(key))
                    .unwrap_or_else(|| translate_for_locale("en", key, &[]))
            }),
        };

        let bubble = BubbleEditorWindow::open(
            &self.window,
            dialog_id,
            session,
            self.palette.get(),
            self.capabilities.display_server,
            BubbleEditorAnchor {
                search_bounds,
                scale_factor,
                item_center_x,
                usable_top,
            },
            callbacks,
        );
        self.modal_barrier.set_visible(true);
        *self.bubble_editor.borrow_mut() = Some(bubble);
    }

    pub(super) fn open_detail_dialog(self: &Rc<Self>, paste_id: i64) {
        let Ok(detail) = self.shell_coordinator.get_paste_detail(paste_id) else {
            return;
        };

        self.close_detail_dialog();
        let dialog_id = self.next_dialog_id();

        let relative_time = self
            .shell_coordinator
            .format_relative_times(&[detail.created_at_ms])
            .into_iter()
            .next()
            .map(|rt| rt.label);
        let all_tags = self.tags.borrow().clone();
        let palette = self.palette.get();
        let scale_factor = self.window.scale_factor().max(1) as u32;
        let icon_req_px = side_card_request_size(
            (self.metrics.get().card_title_height.max(1) as u32).saturating_mul(scale_factor),
        );

        let (cached_source_icon, cached_image) = {
            let cache = self.media_cache.borrow();
            let src_icon = detail
                .source_icon_path
                .as_deref()
                .and_then(|p| cache.get_source_icon(p, icon_req_px));
            let img = detail
                .image_path
                .as_deref()
                .or_else(|| detail.file_paths.first().map(String::as_str))
                .and_then(|p| cache.get_best_image_for_path(p).cloned());
            (src_icon, img)
        };

        let shell_copy = Rc::downgrade(self);
        let shell_paste = Rc::downgrade(self);
        let shell_primary = Rc::downgrade(self);
        let shell_del = Rc::downgrade(self);
        let shell_dl = Rc::downgrade(self);
        let shell_tag = Rc::downgrade(self);
        let shell_url = Rc::downgrade(self);
        let shell_closed = Rc::downgrade(self);
        let shell_tr = Rc::downgrade(self);
        let shell_tra = Rc::downgrade(self);

        let (is_downloading_original, download_progress) = {
            let store = self.store.borrow();
            (
                store.is_downloading_original(paste_id),
                store.sync_progress_map().get(&paste_id).copied(),
            )
        };

        let callbacks = PasteDetailCallbacks {
            on_copy: Rc::new(move |id| {
                if let Some(shell) = shell_copy.upgrade() {
                    shell.spawn_copy_only(id);
                }
            }),
            on_paste: Rc::new(move |id| {
                if let Some(shell) = shell_paste.upgrade() {
                    shell.trigger_paste_ids(vec![id], PasteWriteMode::Default);
                }
            }),
            on_paste_primary: Rc::new(move |id| {
                if let Some(shell) = shell_primary.upgrade() {
                    shell.trigger_paste_ids(vec![id], PasteWriteMode::PrimaryOnly);
                }
            }),
            on_delete: Rc::new(move |id| {
                if let Some(shell) = shell_del.upgrade() {
                    shell.spawn_delete_paste(id);
                }
            }),
            on_download_original: Rc::new(move |id| {
                if let Some(shell) = shell_dl.upgrade() {
                    shell.spawn_download_cloud_original_image(id);
                }
            }),
            on_toggle_tag: Rc::new(move |pid, tid| {
                if let Some(shell) = shell_tag.upgrade() {
                    shell.spawn_toggle_paste_tag(pid, tid);
                }
            }),
            on_open_url: Rc::new(move |url| {
                if let Some(shell) = shell_url.upgrade() {
                    shell.open_external_url(&url);
                }
            }),
            on_closed: Rc::new(move || {
                if let Some(shell) = shell_closed.upgrade() {
                    if let Ok(mut slot) = shell.detail_dialog.try_borrow_mut()
                        && slot.as_ref().is_some_and(|cur| cur.dialog_id == dialog_id)
                    {
                        slot.take();
                    }
                    shell.restore_focus_after_child_dialog_closed();
                }
            }),
            translate: Rc::new(move |key| {
                shell_tr
                    .upgrade()
                    .map(|s| s.translate(key))
                    .unwrap_or_else(|| key.to_owned())
            }),
            translate_arg: Rc::new(move |key, arg_name, arg_val| {
                shell_tra
                    .upgrade()
                    .map(|s| s.translate_with_arg(key, arg_name, arg_val))
                    .unwrap_or_else(|| key.to_owned())
            }),
        };

        let (dlg, cloud_banner) = open_paste_detail_dialog(
            &self.window,
            PasteDetailInput {
                detail: &detail,
                palette,
                relative_time: relative_time.as_deref(),
                all_tags: &all_tags,
                is_downloading_original,
                download_progress,
                cached_source_icon: cached_source_icon.as_ref(),
                cached_image: cached_image.as_ref(),
            },
            callbacks,
        );
        *self.detail_dialog.borrow_mut() = Some(ActiveDetailDialog {
            dialog_id,
            paste_id: Some(paste_id),
            window: dlg,
            cloud_banner,
            cloud_original_pending: detail.cloud_original_pending,
            saw_active_download: is_downloading_original || download_progress.is_some(),
        });
    }

    // ========================================================================
    // Notifications & Translation Helpers
    // ========================================================================

    pub(super) fn show_toast(
        &self,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: u64,
    ) {
        self.show_toast_with_duration(title, message, kind, Some(duration_ms));
    }

    pub(super) fn show_toast_with_duration(
        &self,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: Option<u64>,
    ) {
        let toast = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let css_class = match kind {
            NotificationMessageType::Info => "cp-toast-info",
            NotificationMessageType::Success => "cp-toast-success",
            NotificationMessageType::Warning => "cp-toast-warn",
            NotificationMessageType::Error => "cp-toast-error",
        };
        toast.add_css_class(css_class);
        toast.set_halign(gtk4::Align::End);

        let title_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(title).as_ref()));
        title_lbl.set_xalign(0.0);
        title_lbl.set_wrap(true);
        title_lbl.set_max_width_chars(44);
        toast.append(&title_lbl);

        if let Some(msg) = message.filter(|m| !m.trim().is_empty()) {
            let msg_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(msg).as_ref()));
            msg_lbl.set_xalign(0.0);
            msg_lbl.set_wrap(true);
            msg_lbl.set_max_width_chars(44);
            msg_lbl.set_opacity(0.85);
            toast.append(&msg_lbl);
        }

        self.toast_stack.append(&toast);

        let stack_weak = self.toast_stack.downgrade();
        let toast_weak = toast.downgrade();
        if let Some(ms) = duration_ms {
            toast.set_can_target(false);
            glib::timeout_add_local_once(Duration::from_millis(ms.max(800)), move || {
                if let (Some(stack), Some(node)) = (stack_weak.upgrade(), toast_weak.upgrade()) {
                    stack.remove(&node);
                }
            });
        } else {
            // Persistent notification (`duration_ms == None`): enable pointer targeting on the
            // toast overlay while at least one persistent toast is visible so clicks dismiss it.
            toast.set_can_target(true);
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
                if let (Some(stack), Some(node)) = (stack_weak.upgrade(), toast_weak.upgrade()) {
                    stack.remove(&node);
                    let remaining = persistent_count.get().saturating_sub(1);
                    persistent_count.set(remaining);
                    if remaining == 0 {
                        stack.set_can_target(false);
                    }
                }
            });
            toast.add_controller(click);
        }
    }

    pub(super) fn translate(&self, key: &str) -> String {
        self.shell_coordinator
            .translate(key, || self.stores.locale.borrow().translate(key))
    }

    pub(super) fn translate_with_arg(&self, key: &str, arg_name: &str, arg_val: &str) -> String {
        let args = [TextArg::new(arg_name, arg_val)];
        self.shell_coordinator.translate_args(key, &args, || {
            self.stores.locale.borrow().translate_args(key, &args)
        })
    }
}
