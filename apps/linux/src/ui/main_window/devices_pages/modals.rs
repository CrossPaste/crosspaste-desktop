//! In-window Devices modal overlays (CurrentDevice, AddDevice, EditNote, RemoveDevice, PairingV3Trust).

use super::cards::{build_device_info_card, format_platform_os};
use super::*;
use crate::ui::main_window::widgets::{
    wrap_centered_modal_card, wrap_centered_modal_card_with_classes,
};

// ============================================================================
// In-Window Devices Modal Overlay (`DevicesModalOverlay.cs` / `DevicesPagesView.swift` 1:1)
// ============================================================================

/// Live controller for an open `AddDeviceDialog` card so async results keep the form alive on error.
#[derive(Clone)]
pub struct ActiveAddDeviceModal {
    ip_entry: glib::WeakRef<gtk4::Entry>,
    port_entry: glib::WeakRef<gtk4::Entry>,
    cancel_btn: glib::WeakRef<gtk4::Button>,
    confirm_btn: glib::WeakRef<gtk4::Button>,
    is_loading: Rc<Cell<bool>>,
}

impl ActiveAddDeviceModal {
    pub fn set_loading(&self, loading: bool) {
        self.is_loading.set(loading);
        self.sync_controls();
    }

    fn sync_controls(&self) {
        let loading = self.is_loading.get();
        let (Some(ip_e), Some(port_e), Some(cancel), Some(confirm)) = (
            self.ip_entry.upgrade(),
            self.port_entry.upgrade(),
            self.cancel_btn.upgrade(),
            self.confirm_btn.upgrade(),
        ) else {
            return;
        };
        let valid = DevicesInputValidation::is_valid_add_device_input(
            ip_e.text().as_str(),
            port_e.text().as_str(),
        );
        ip_e.set_sensitive(!loading);
        port_e.set_sensitive(!loading);
        cancel.set_sensitive(!loading);
        confirm.set_sensitive(!loading && valid);
    }
}

/// Live in-place controller for `PairingV3TrustDeviceDialog` (6-digit PIN input boxes,
/// key fingerprint, error feedback, recovery buttons, and 1s `autoRefreshAfterIncorrectPin`).
pub struct ActivePairingV3Modal {
    pub peer_app_instance_id: String,
    device: RefCell<PairedDeviceViewModel>,
    pin_input: RefCell<String>,
    is_loading: Cell<bool>,
    ui_error: Cell<Option<PairingV3UiError>>,
    recovery: Cell<PairingV3Recovery>,
    auto_confirm_gate: Cell<crosspaste_ui_core::TokenAutoConfirmGate>,
    pin_focused: Cell<bool>,
    needs_auto_focus: Cell<bool>,
    focus_request_pending: Cell<bool>,
    last_token_generation: Cell<Option<i64>>,
    disposed: Cell<bool>,
    auto_refresh_seq: Cell<u64>,

    peer_name_lbl: glib::WeakRef<gtk4::Label>,
    peer_os_lbl: glib::WeakRef<gtk4::Label>,
    fingerprint_lbl: glib::WeakRef<gtk4::Label>,
    pin_row: glib::WeakRef<gtk4::Box>,
    digit_boxes: [glib::WeakRef<gtk4::Box>; DevicesInputValidation::PIN_LENGTH],
    digit_labels: [glib::WeakRef<gtk4::Label>; DevicesInputValidation::PIN_LENGTH],
    digit_carets: [glib::WeakRef<gtk4::Box>; DevicesInputValidation::PIN_LENGTH],
    error_lbl: glib::WeakRef<gtk4::Label>,
    terminal_lbl: glib::WeakRef<gtk4::Label>,
    cancel_btn: glib::WeakRef<gtk4::Button>,
    primary_btn: glib::WeakRef<gtk4::Button>,
    primary_label: glib::WeakRef<gtk4::Label>,
    primary_spinner: glib::WeakRef<gtk4::Spinner>,
}

impl ActivePairingV3Modal {
    fn current_session(&self, ctrl: &MainWindowController) -> Option<PairingSessionViewModel> {
        let store = ctrl.stores.devices.borrow();
        let s = store.snapshot()?;
        PairingTokenCardLogic::latest_initiator_session(
            &s.pairing_sessions,
            &self.peer_app_instance_id,
        )
    }

    fn is_input_locked(&self, ctrl: &MainWindowController) -> bool {
        let has_session = self.current_session(ctrl).is_some();
        self.is_loading.get()
            || !has_session
            || self.ui_error.get().is_some()
            || self.recovery.get() != PairingV3Recovery::None
    }

    fn can_auto_submit(&self, ctrl: &MainWindowController) -> bool {
        let Some(session) = self.current_session(ctrl) else {
            return false;
        };
        !session.state.is_terminal()
            && !self.is_loading.get()
            && self.ui_error.get().is_none()
            && self.recovery.get() == PairingV3Recovery::None
            && self.pin_input.borrow().len() == DevicesInputValidation::PIN_LENGTH
    }

    fn maybe_auto_submit(self: &Rc<Self>, ctrl: &Rc<MainWindowController>) {
        if self.disposed.get() {
            return;
        }
        let mut gate = self.auto_confirm_gate.get();
        if gate.try_consume(self.can_auto_submit(ctrl)) {
            self.auto_confirm_gate.set(gate);
            self.submit_pin(ctrl);
        }
    }

    pub fn update_from_snapshot(
        self: &Rc<Self>,
        ctrl: &Rc<MainWindowController>,
        updated_device: PairedDeviceViewModel,
    ) {
        if self.disposed.get() {
            return;
        }
        *self.device.borrow_mut() = updated_device;
        let session = self.current_session(ctrl);
        let next_gen = session.as_ref().map(|s| s.token_generation);
        if next_gen != self.last_token_generation.get() {
            self.last_token_generation.set(next_gen);
            self.pin_input.borrow_mut().clear();
            self.ui_error.set(None);
            self.recovery.set(PairingV3Recovery::None);
            self.needs_auto_focus.set(true);
            self.focus_pin_row(ctrl);
        }
        self.sync_visuals(ctrl);
        self.maybe_auto_submit(ctrl);
    }

    pub fn handle_start_result(
        self: &Rc<Self>,
        ctrl: &Rc<MainWindowController>,
        result: Result<PairingV3UiResult, crosspaste_ui_core::UiError>,
    ) {
        if self.disposed.get() {
            return;
        }
        self.needs_auto_focus.set(true);
        self.apply_result(ctrl, result);
        self.focus_pin_row(ctrl);
        self.maybe_auto_submit(ctrl);
    }

    pub fn handle_step_result(
        self: &Rc<Self>,
        ctrl: &Rc<MainWindowController>,
        session_id: &str,
        result: Result<PairingV3UiResult, crosspaste_ui_core::UiError>,
        from_submit_pin: bool,
    ) {
        if self.disposed.get() {
            return;
        }
        if from_submit_pin
            && let Ok(PairingV3UiResult::Error {
                reason: PairingV3UiError::IncorrectPin,
                recovery: PairingV3Recovery::RefreshOffer,
            }) = result
        {
            // 1:1 Kotlin `autoRefreshAfterIncorrectPin`: show incorrect PIN for 1s,
            // then automatically refresh the offer, clear PIN, and restore focus.
            self.is_loading.set(true);
            self.ui_error.set(Some(PairingV3UiError::IncorrectPin));
            self.recovery.set(PairingV3Recovery::None);
            self.sync_visuals(ctrl);

            let seq = self.auto_refresh_seq.get().wrapping_add(1);
            self.auto_refresh_seq.set(seq);
            let modal_weak = Rc::downgrade(self);
            let ctrl_weak = Rc::downgrade(ctrl);
            let sid = session_id.to_owned();
            glib::timeout_add_local_once(Duration::from_secs(1), move || {
                let (Some(modal), Some(c)) = (modal_weak.upgrade(), ctrl_weak.upgrade()) else {
                    return;
                };
                if modal.disposed.get() || modal.auto_refresh_seq.get() != seq {
                    return;
                }
                modal.ui_error.set(None);
                modal.pin_input.borrow_mut().clear();
                modal.needs_auto_focus.set(true);
                modal.sync_visuals(&c);
                c.spawn_pairing_v3_recover(modal.peer_app_instance_id.clone(), sid);
            });
            return;
        }

        if matches!(result, Ok(PairingV3UiResult::SessionReady { .. })) {
            self.pin_input.borrow_mut().clear();
            self.needs_auto_focus.set(true);
        }
        self.apply_result(ctrl, result);
        self.focus_pin_row(ctrl);
    }

    fn apply_result(
        self: &Rc<Self>,
        ctrl: &Rc<MainWindowController>,
        result: Result<PairingV3UiResult, crosspaste_ui_core::UiError>,
    ) {
        self.is_loading.set(false);
        match result {
            Ok(PairingV3UiResult::SessionReady { .. }) | Ok(PairingV3UiResult::Paired) => {
                self.ui_error.set(None);
                self.recovery.set(PairingV3Recovery::None);
            }
            Ok(PairingV3UiResult::Error { reason, recovery }) => {
                self.ui_error.set(Some(reason));
                self.recovery.set(recovery);
            }
            Err(_) => {
                self.ui_error.set(Some(PairingV3UiError::Failed));
                self.recovery.set(PairingV3Recovery::None);
            }
        }
        self.sync_visuals(ctrl);
    }

    pub fn cancel_pairing(self: &Rc<Self>, ctrl: &Rc<MainWindowController>) {
        if self.disposed.get() || self.is_loading.get() || !ctrl.is_host_running() {
            return;
        }
        self.is_loading.set(true);
        self.sync_visuals(ctrl);
        let session = self
            .current_session(ctrl)
            .map(|s| (s.session_id, s.state.is_terminal()));
        ctrl.spawn_cancel_pairing_modal_session(session, self.peer_app_instance_id.clone());
    }

    pub fn dispose(&self, ctrl: &MainWindowController, cancel_active: bool) {
        if self.disposed.replace(true) {
            return;
        }
        if cancel_active
            && let Some(snap) = ctrl.stores.devices.borrow().snapshot()
            && let Some(active) = PairingTokenCardLogic::latest_active_initiator_session(
                &snap.pairing_sessions,
                &self.peer_app_instance_id,
            )
        {
            ctrl.spawn_pairing_v3_cancel(active.session_id);
        }
    }

    fn focus_pin_row(self: &Rc<Self>, ctrl: &Rc<MainWindowController>) {
        if self.disposed.get() || self.is_input_locked(ctrl) || self.focus_request_pending.get() {
            return;
        }
        self.focus_request_pending.set(true);
        let modal_weak = Rc::downgrade(self);
        let ctrl_weak = Rc::downgrade(ctrl);
        let row_weak = self.pin_row.clone();
        glib::idle_add_local_once(move || {
            let Some(modal) = modal_weak.upgrade() else {
                return;
            };
            modal.focus_request_pending.set(false);
            let (Some(ctrl), Some(row)) = (ctrl_weak.upgrade(), row_weak.upgrade()) else {
                return;
            };
            if modal.disposed.get()
                || modal.is_input_locked(&ctrl)
                || !row.is_visible()
                || !row.is_mapped()
            {
                return;
            }
            if row.grab_focus() {
                modal.needs_auto_focus.set(false);
                if row.has_focus() {
                    modal.pin_focused.set(true);
                }
                modal.sync_visuals(&ctrl);
            }
        });
    }

    fn start_pairing(self: &Rc<Self>, ctrl: &Rc<MainWindowController>) {
        if self.disposed.get() || self.is_loading.get() {
            return;
        }
        self.is_loading.set(true);
        self.ui_error.set(None);
        self.needs_auto_focus.set(true);
        self.sync_visuals(ctrl);
        ctrl.spawn_pairing_v3_start(self.peer_app_instance_id.clone());
    }

    fn submit_pin(self: &Rc<Self>, ctrl: &Rc<MainWindowController>) {
        let Some(session) = self.current_session(ctrl) else {
            return;
        };
        if self.disposed.get() || self.is_loading.get() {
            return;
        }
        let mut gate = self.auto_confirm_gate.get();
        gate.mark_consumed();
        self.auto_confirm_gate.set(gate);
        let pin = self.pin_input.borrow().clone();
        if pin.len() != DevicesInputValidation::PIN_LENGTH {
            return;
        }
        self.is_loading.set(true);
        self.ui_error.set(None);
        self.sync_visuals(ctrl);
        ctrl.spawn_pairing_v3_submit_pin(
            self.peer_app_instance_id.clone(),
            session.session_id,
            pin,
        );
    }

    fn retry_pairing(self: &Rc<Self>, ctrl: &Rc<MainWindowController>) {
        if self.disposed.get() || self.is_loading.get() {
            return;
        }
        let session_id = self.current_session(ctrl).map(|s| s.session_id);
        match self.recovery.get() {
            PairingV3Recovery::RetryStart => self.start_pairing(ctrl),
            PairingV3Recovery::RefreshOffer | PairingV3Recovery::RetryCommit => {
                if let Some(sid) = session_id {
                    self.is_loading.set(true);
                    self.ui_error.set(None);
                    self.needs_auto_focus.set(true);
                    self.sync_visuals(ctrl);
                    ctrl.spawn_pairing_v3_recover(self.peer_app_instance_id.clone(), sid);
                }
            }
            PairingV3Recovery::Restart => {
                if let Some(sid) = session_id {
                    self.is_loading.set(true);
                    self.ui_error.set(None);
                    self.needs_auto_focus.set(true);
                    self.pin_input.borrow_mut().clear();
                    self.sync_visuals(ctrl);
                    ctrl.spawn_pairing_v3_restart(self.peer_app_instance_id.clone(), sid);
                }
            }
            PairingV3Recovery::None => {}
        }
    }

    fn sync_visuals(self: &Rc<Self>, ctrl: &Rc<MainWindowController>) {
        let dev = self.device.borrow();
        let session = self.current_session(ctrl);
        let has_session = session.is_some();
        let is_terminal = session.as_ref().is_some_and(|s| s.state.is_terminal());
        let pin = self.pin_input.borrow();
        let pin_complete = pin.len() == DevicesInputValidation::PIN_LENGTH;
        let ui_error = self.ui_error.get();
        let recovery = self.recovery.get();
        let loading = self.is_loading.get();
        let locked =
            loading || !has_session || ui_error.is_some() || recovery != PairingV3Recovery::None;
        let can_retry = recovery != PairingV3Recovery::None
            && (recovery == PairingV3Recovery::RetryStart || has_session);
        let show_confirm = !is_terminal && ui_error.is_none();
        let can_submit = has_session
            && !is_terminal
            && ui_error.is_none()
            && recovery == PairingV3Recovery::None
            && pin_complete;

        if let Some(lbl) = self.peer_name_lbl.upgrade() {
            lbl.set_text(&sanitize_for_gtk_label(&dev.display_name));
        }
        if let Some(lbl) = self.peer_os_lbl.upgrade() {
            lbl.set_text(&sanitize_for_gtk_label(&format_platform_os(
                &dev.platform_display_name,
                &dev.platform_version,
            )));
        }
        if let Some(fp_lbl) = self.fingerprint_lbl.upgrade() {
            let fp = session
                .as_ref()
                .map(|s| s.peer_key_fingerprint_display.as_str())
                .unwrap_or("");
            if fp.is_empty() {
                fp_lbl.set_visible(false);
            } else {
                fp_lbl.set_text(fp);
                fp_lbl.set_visible(true);
            }
        }

        if let Some(pin_row) = self.pin_row.upgrade() {
            pin_row.set_visible(!is_terminal);
            if locked {
                pin_row.add_css_class("cp-locked");
            } else {
                pin_row.remove_css_class("cp-locked");
            }
        }

        let focused =
            self.pin_focused.get() || self.pin_row.upgrade().is_some_and(|r| r.has_focus());
        let active_idx = pin.len().min(DevicesInputValidation::PIN_LENGTH - 1);
        let chars: Vec<char> = pin.chars().collect();
        for i in 0..DevicesInputValidation::PIN_LENGTH {
            let is_active = ui_error.is_none() && focused && !locked && i == active_idx;
            if let Some(b) = self.digit_boxes[i].upgrade() {
                if ui_error.is_some() {
                    b.add_css_class("cp-error");
                    b.remove_css_class("cp-active");
                } else {
                    b.remove_css_class("cp-error");
                    if is_active {
                        b.add_css_class("cp-active");
                    } else {
                        b.remove_css_class("cp-active");
                    }
                }
            }
            if let Some(lbl) = self.digit_labels[i].upgrade() {
                if let Some(ch) = chars.get(i) {
                    let mut buf = [0u8; 4];
                    lbl.set_text(ch.encode_utf8(&mut buf));
                } else {
                    lbl.set_text("");
                }
            }
            if let Some(caret) = self.digit_carets[i].upgrade() {
                caret.set_visible(is_active && chars.get(i).is_none());
            }
        }

        if let Some(err_lbl) = self.error_lbl.upgrade() {
            if let Some(err) = ui_error {
                err_lbl.set_text(&ctrl.pairing_error_text(err));
                err_lbl.set_visible(true);
            } else {
                err_lbl.set_visible(false);
            }
        }

        if let Some(term_lbl) = self.terminal_lbl.upgrade() {
            if let Some(s) = &session
                && s.state.is_terminal()
            {
                term_lbl.set_text(&ctrl.pairing_state_text(s.state));
                term_lbl.set_visible(true);
            } else {
                term_lbl.set_visible(false);
            }
        }

        if let Some(cancel) = self.cancel_btn.upgrade() {
            cancel.set_label(&ctrl.translate(if is_terminal {
                "pairing_v3_dismiss"
            } else {
                "cancel"
            }));
            cancel.set_sensitive(!loading);
        }

        let show_primary = can_retry || show_confirm;
        let show_spinner = loading && show_primary;
        if let Some(primary) = self.primary_btn.upgrade() {
            if can_retry {
                if let Some(lbl) = self.primary_label.upgrade() {
                    lbl.set_text(&ctrl.translate("retry"));
                }
                primary.set_visible(true);
                primary.set_sensitive(!loading);
            } else if show_confirm {
                if let Some(lbl) = self.primary_label.upgrade() {
                    lbl.set_text(&ctrl.translate("confirm"));
                }
                primary.set_visible(true);
                primary.set_sensitive(!loading && can_submit);
            } else {
                primary.set_visible(false);
            }
        }
        if let Some(lbl) = self.primary_label.upgrade() {
            lbl.set_opacity(if show_spinner { 0.0 } else { 1.0 });
        }
        if let Some(sp) = self.primary_spinner.upgrade() {
            sp.set_visible(show_spinner);
            if show_spinner {
                sp.start();
            } else {
                sp.stop();
            }
        }

        // Release borrow before scheduling focus request when the PIN input becomes unlocked.
        drop(pin);
        drop(dev);
        if !locked && !is_terminal && self.needs_auto_focus.get() {
            self.focus_pin_row(ctrl);
        }
    }
}

fn wrap_modal_card(content: &gtk4::Widget) -> gtk4::Box {
    wrap_centered_modal_card(content, 360)
}

fn dialog_header_row(
    icon: CrossPasteIcon,
    icon_color_argb: u32,
    title: &str,
    close_cb: Option<Box<dyn Fn()>>,
) -> (gtk4::Box, Option<gtk4::Button>) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.set_valign(gtk4::Align::Center);

    let ic = icon_image(icon, 24);
    apply_inline_css(
        &ic,
        &format!("image {{ color: {}; }}", format_css_u32(icon_color_argb)),
    );
    row.append(&ic);

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    lbl.add_css_class("cp-dialog-title");
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    row.append(&lbl);

    let close_btn = close_cb.map(|cb| {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-dialog-close-btn");
        btn.set_size_request(32, 32);
        btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 18)));
        btn.connect_clicked(move |_| cb());
        row.append(&btn);
        btn
    });

    (row, close_btn)
}

fn dialog_labeled_entry(
    label: &str,
    placeholder: &str,
    initial_text: &str,
    monospace: bool,
) -> (gtk4::Box, gtk4::Entry) {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    lbl.add_css_class("cp-dialog-field-label");
    lbl.set_xalign(0.0);
    col.append(&lbl);

    let entry = gtk4::Entry::new();
    entry.add_css_class("cp-dialog-entry");
    if monospace {
        entry.add_css_class("cp-mono");
    }
    entry.set_placeholder_text(Some(placeholder));
    entry.set_text(initial_text);
    col.append(&entry);

    (col, entry)
}

/// Builds the centered in-window `CurrentDeviceDialog` (`CurrentDeviceDialog.kt` 1:1).
pub fn build_current_device_modal(
    ctrl: &Rc<MainWindowController>,
    local: &LocalDeviceViewModel,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let unknown = ctrl.translate("unknown");
    let rows = vec![
        (ctrl.translate("device_name"), local.device_name.clone()),
        (ctrl.translate("user_name"), local.user_name.clone()),
        (ctrl.translate("app_version"), local.app_version.clone()),
        (ctrl.translate("device_id"), local.device_id.clone()),
        (
            ctrl.translate("os"),
            format_platform_os(&local.platform_display_name, &local.platform_version),
        ),
        (ctrl.translate("arch"), local.arch.clone()),
        (
            ctrl.translate("port"),
            if local.port == 0 {
                unknown
            } else {
                local.port.to_string()
            },
        ),
    ];

    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    let close_btn = {
        let c = ctrl.clone();
        let (header_row, close_btn) = dialog_header_row(
            CrossPasteIcon::Devices,
            palette.scheme.primary,
            &ctrl.translate("current_device"),
            Some(Box::new(move || c.close_devices_dialog())),
        );
        stack.append(&header_row);
        close_btn
    };

    let desc = gtk4::Label::new(Some(&ctrl.translate("current_device_desc")));
    desc.add_css_class("cp-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    stack.append(&desc);

    stack.append(&build_device_info_card(&rows, true));

    if let Some(btn) = close_btn {
        let btn_weak = btn.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(b) = btn_weak.upgrade() {
                b.grab_focus();
            }
        });
    }

    wrap_modal_card(stack.upcast_ref()).upcast()
}

/// Builds the centered in-window `AddDeviceDialog` (`AddDeviceDialog.kt` 1:1).
pub fn build_add_device_modal(
    ctrl: &Rc<MainWindowController>,
) -> (gtk4::Widget, ActiveAddDeviceModal) {
    let palette = ctrl.palette.get();
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 20);

    let (header_row, _) = dialog_header_row(
        CrossPasteIcon::Add,
        palette.scheme.primary,
        &ctrl.translate("add_device_manually"),
        None,
    );
    stack.append(&header_row);

    let desc = gtk4::Label::new(Some(&ctrl.translate("add_device_manually_desc")));
    desc.add_css_class("cp-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    stack.append(&desc);

    let fields = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    let (ip_box, ip_entry) = dialog_labeled_entry(
        &ctrl.translate("ip_or_host"),
        "192.168.0.10 / myhost.local",
        "",
        true,
    );
    let (port_box, port_entry) = dialog_labeled_entry(
        &ctrl.translate("port"),
        DevicesInputValidation::DEFAULT_PORT,
        DevicesInputValidation::DEFAULT_PORT,
        true,
    );
    fields.append(&ip_box);
    fields.append(&port_box);
    stack.append(&fields);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    let confirm_btn = gtk4::Button::with_label(&ctrl.translate("confirm"));
    confirm_btn.add_css_class("cp-dialog-filled-btn");
    confirm_btn.set_sensitive(false);

    actions.append(&cancel_btn);
    actions.append(&confirm_btn);
    stack.append(&actions);

    let handle = ActiveAddDeviceModal {
        ip_entry: ip_entry.downgrade(),
        port_entry: port_entry.downgrade(),
        cancel_btn: cancel_btn.downgrade(),
        confirm_btn: confirm_btn.downgrade(),
        is_loading: Rc::new(Cell::new(ctrl.is_add_device_busy())),
    };
    handle.sync_controls();

    // Real-time input sanitization + button sensitivity
    {
        let h = handle.clone();
        let suppressing = Rc::new(Cell::new(false));
        ip_entry.connect_changed(move |e| {
            if suppressing.get() {
                return;
            }
            let raw = e.text();
            let formatted = DevicesInputValidation::sanitize_host_input(raw.as_str());
            if formatted != raw.as_str() {
                suppressing.set(true);
                e.set_text(&formatted);
                e.set_position(formatted.chars().count() as i32);
                suppressing.set(false);
            }
            h.sync_controls();
        });
    }
    {
        let h = handle.clone();
        let suppressing = Rc::new(Cell::new(false));
        port_entry.connect_changed(move |e| {
            if suppressing.get() {
                return;
            }
            let raw = e.text();
            let formatted = DevicesInputValidation::format_port_input(raw.as_str());
            if formatted != raw.as_str() {
                suppressing.set(true);
                e.set_text(&formatted);
                e.set_position(formatted.chars().count() as i32);
                suppressing.set(false);
            }
            h.sync_controls();
        });
    }

    let submit: Rc<dyn Fn()> = {
        let c = ctrl.clone();
        let h = handle.clone();
        Rc::new(move || {
            if h.is_loading.get() {
                return;
            }
            let (Some(ip_e), Some(port_e)) = (h.ip_entry.upgrade(), h.port_entry.upgrade()) else {
                return;
            };
            let ip = ip_e.text().trim().to_owned();
            let port_str = port_e.text().trim().to_owned();
            let Some(port) = DevicesInputValidation::parse_valid_port(&port_str) else {
                return;
            };
            if !DevicesInputValidation::is_valid_add_device_input(&ip, &port_str) {
                return;
            }
            h.is_loading.set(true);
            h.sync_controls();
            c.spawn_add_device_manually(ip, port);
        })
    };

    {
        let s = submit.clone();
        ip_entry.connect_activate(move |_| s());
    }
    {
        let s = submit.clone();
        port_entry.connect_activate(move |_| s());
    }
    {
        let s = submit;
        confirm_btn.connect_clicked(move |_| s());
    }
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| {
            if !c.is_add_device_busy() {
                c.close_devices_dialog();
            }
        });
    }

    let ip_weak = ip_entry.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(e) = ip_weak.upgrade() {
            e.grab_focus();
        }
    });

    (wrap_modal_card(stack.upcast_ref()).upcast(), handle)
}

/// Builds the centered in-window `EditNoteDialog` (`EditNoteDialog.kt` 1:1).
pub fn build_edit_note_modal(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 20);

    let (header_row, _) = dialog_header_row(
        CrossPasteIcon::Edit,
        palette.scheme.primary,
        &ctrl.translate("nickname_hint"),
        None,
    );
    stack.append(&header_row);

    let desc = gtk4::Label::new(Some(&ctrl.translate("nickname_desc")));
    desc.add_css_class("cp-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    stack.append(&desc);

    let placeholder = dev.note_name.as_deref().unwrap_or(&dev.device_name);
    let (field_box, entry) = dialog_labeled_entry(
        &ctrl.translate("nickname"),
        placeholder,
        &dev.display_name,
        false,
    );
    stack.append(&field_box);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_devices_dialog());
    }

    let confirm_btn = gtk4::Button::with_label(&ctrl.translate("confirm"));
    confirm_btn.add_css_class("cp-dialog-filled-btn");
    confirm_btn.set_sensitive(!dev.display_name.trim().is_empty());

    {
        let confirm_weak = confirm_btn.downgrade();
        entry.connect_changed(move |e| {
            if let Some(btn) = confirm_weak.upgrade() {
                btn.set_sensitive(!e.text().trim().is_empty());
            }
        });
    }

    let submit: Rc<dyn Fn()> = {
        let c = ctrl.clone();
        let id = dev.app_instance_id.clone();
        let entry_weak = entry.downgrade();
        Rc::new(move || {
            let Some(e) = entry_weak.upgrade() else {
                return;
            };
            let trimmed = e.text().trim().to_owned();
            if trimmed.is_empty() {
                return;
            }
            c.spawn_update_device_note_name(id.clone(), trimmed);
            c.close_devices_dialog();
        })
    };

    {
        let s = submit.clone();
        entry.connect_activate(move |_| s());
    }
    {
        let s = submit;
        confirm_btn.connect_clicked(move |_| s());
    }

    actions.append(&cancel_btn);
    actions.append(&confirm_btn);
    stack.append(&actions);

    let entry_weak = entry.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(e) = entry_weak.upgrade() {
            e.grab_focus();
            e.select_region(0, -1);
        }
    });

    wrap_modal_card(stack.upcast_ref()).upcast()
}

/// Builds the centered in-window `RemoveDeviceDialog` (`RemoveDeviceDialog.kt` 1:1).
pub fn build_remove_device_modal(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 20);

    let (header_row, _) = dialog_header_row(
        CrossPasteIcon::Backspace,
        palette.scheme.error,
        &ctrl.translate("remove_device"),
        None,
    );
    stack.append(&header_row);

    let body = gtk4::Label::new(Some(&format!(
        "{}\n\n{}",
        sanitize_for_gtk_label(&dev.display_name),
        ctrl.translate("remove_device_confirm_desc")
    )));
    body.add_css_class("cp-dialog-desc");
    body.set_xalign(0.0);
    body.set_wrap(true);
    stack.append(&body);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_devices_dialog());
    }

    let remove_btn = gtk4::Button::with_label(&ctrl.translate("remove_device"));
    remove_btn.add_css_class("cp-dialog-error-btn");
    {
        let c = ctrl.clone();
        let id = dev.app_instance_id.clone();
        remove_btn.connect_clicked(move |_| {
            c.spawn_remove_device(id.clone());
            c.close_devices_dialog();
        });
    }

    actions.append(&cancel_btn);
    actions.append(&remove_btn);
    stack.append(&actions);

    let cancel_weak = cancel_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = cancel_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_modal_card(stack.upcast_ref()).upcast()
}

/// Builds the centered in-window `PairingV3TrustDeviceDialog` (`PairingV3TrustDeviceDialog.kt` 1:1)
/// with flat `tokenDeviceStyle` peer identity row, 6-digit `36×48` OTP input boxes with active
/// blinking caret, key fingerprint, and recovery actions.
pub fn build_pairing_v3_trust_modal(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
) -> (gtk4::Widget, Rc<ActivePairingV3Modal>) {
    let palette = ctrl.palette.get();
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 0);

    // 1. Header (`PairingV3DialogTitle`: top 4px, 24px key icon + 16px gap + headlineSmall 24px Regular)
    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    header_row.set_valign(gtk4::Align::Center);
    header_row.set_margin_top(4);
    let key_ic = icon_image(CrossPasteIcon::Key, 24);
    key_ic.set_valign(gtk4::Align::Center);
    apply_inline_css(
        &key_ic,
        &format!(
            "image {{ color: {}; }}",
            format_css_u32(palette.scheme.primary)
        ),
    );
    header_row.append(&key_ic);
    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(
        &ctrl.translate("pairing_v3_enter_pin_title"),
    )));
    title_lbl.add_css_class("cp-pairing-dialog-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_valign(gtk4::Align::Center);
    title_lbl.set_wrap(true);
    title_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    header_row.append(&title_lbl);
    stack.append(&header_row);

    // Body container matching M3 AlertDialog body (`20px` below title, `24px` item spacing)
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 24);
    body.set_margin_top(20);

    // 2. Description (`bodyMedium`: 14px Regular, wrapped inside 312px content width)
    let desc = gtk4::Label::new(Some(&ctrl.translate_arg(
        "pairing_v3_enter_pin_desc",
        "device",
        &dev.display_name,
    )));
    desc.add_css_class("cp-pairing-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    desc.set_wrap_mode(pango::WrapMode::WordChar);
    body.append(&desc);

    // 3. Peer identity row (`DeviceRowContent(style = tokenDeviceStyle)`: flat on dialog bg,
    // `background`-filled 48×48 platform badge, 16px spacing, trailing monospace fingerprint)
    let peer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    peer_row.add_css_class("cp-pairing-peer-row");
    peer_row.set_valign(gtk4::Align::Center);
    let badge = device_platform_badge(dev.platform_kind, palette.info.color);
    badge.add_css_class("cp-token-device-badge");
    peer_row.append(&badge);

    let peer_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    peer_col.set_hexpand(true);
    peer_col.set_valign(gtk4::Align::Center);
    let peer_name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&dev.display_name)));
    peer_name_lbl.add_css_class("cp-device-name");
    peer_name_lbl.set_xalign(0.0);
    peer_name_lbl.set_single_line_mode(true);
    peer_name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    let peer_os_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&format_platform_os(
        &dev.platform_display_name,
        &dev.platform_version,
    ))));
    peer_os_lbl.add_css_class("cp-device-os");
    peer_os_lbl.set_xalign(0.0);
    peer_os_lbl.set_single_line_mode(true);
    peer_os_lbl.set_ellipsize(pango::EllipsizeMode::End);
    peer_col.append(&peer_name_lbl);
    peer_col.append(&peer_os_lbl);
    peer_row.append(&peer_col);

    let fingerprint_lbl = gtk4::Label::new(None);
    fingerprint_lbl.add_css_class("cp-pairing-fingerprint");
    fingerprint_lbl.set_direction(gtk4::TextDirection::Ltr);
    fingerprint_lbl.set_valign(gtk4::Align::Center);
    fingerprint_lbl.set_visible(false);
    peer_row.append(&fingerprint_lbl);
    body.append(&peer_row);

    // 4. 6-digit PIN input boxes (`36×48`, `12px` radius, evenly distributed, always LTR)
    let pin_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    pin_row.add_css_class("cp-pin-row");
    pin_row.set_direction(gtk4::TextDirection::Ltr);
    pin_row.set_hexpand(true);
    pin_row.set_focusable(true);
    pin_row.set_can_focus(true);
    pin_row.set_cursor_from_name(Some("text"));

    let mut boxes_vec = Vec::with_capacity(DevicesInputValidation::PIN_LENGTH);
    let mut labels_vec = Vec::with_capacity(DevicesInputValidation::PIN_LENGTH);
    let mut carets_vec = Vec::with_capacity(DevicesInputValidation::PIN_LENGTH);
    for idx in 0..DevicesInputValidation::PIN_LENGTH {
        if idx > 0 {
            let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            spacer.set_hexpand(true);
            pin_row.append(&spacer);
        }
        let digit_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        digit_box.add_css_class("cp-pin-digit-box");
        digit_box.set_size_request(
            TokenViewMetrics::DIGIT_BOX_WIDTH,
            TokenViewMetrics::DIGIT_BOX_HEIGHT,
        );
        digit_box.set_hexpand(false);
        digit_box.set_vexpand(false);
        digit_box.set_valign(gtk4::Align::Center);

        let digit_overlay = gtk4::Overlay::new();
        digit_overlay.set_hexpand(true);
        digit_overlay.set_vexpand(true);

        let digit_lbl = gtk4::Label::new(None);
        digit_lbl.add_css_class("cp-pin-digit-lbl");
        digit_lbl.set_halign(gtk4::Align::Center);
        digit_lbl.set_valign(gtk4::Align::Center);
        digit_lbl.set_hexpand(true);
        digit_lbl.set_vexpand(true);
        digit_overlay.set_child(Some(&digit_lbl));

        let caret = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        caret.add_css_class("cp-pin-caret");
        caret.set_size_request(2, 28);
        caret.set_halign(gtk4::Align::Center);
        caret.set_valign(gtk4::Align::Center);
        caret.set_can_target(false);
        caret.set_visible(false);
        digit_overlay.add_overlay(&caret);

        digit_box.append(&digit_overlay);

        pin_row.append(&digit_box);
        boxes_vec.push(digit_box.downgrade());
        labels_vec.push(digit_lbl.downgrade());
        carets_vec.push(caret.downgrade());
    }
    body.append(&pin_row);

    // 5. Error & terminal state feedback
    let error_lbl = gtk4::Label::new(None);
    error_lbl.add_css_class("cp-pairing-error-lbl");
    error_lbl.set_xalign(0.0);
    error_lbl.set_wrap(true);
    error_lbl.set_visible(false);
    body.append(&error_lbl);

    let terminal_lbl = gtk4::Label::new(None);
    terminal_lbl.add_css_class("cp-pairing-dialog-desc");
    terminal_lbl.set_xalign(0.0);
    terminal_lbl.set_wrap(true);
    terminal_lbl.set_visible(false);
    body.append(&terminal_lbl);

    stack.append(&body);

    // 6. Action buttons (M3 AlertDialog `28px` below body, `8px` gap)
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);
    actions.set_margin_top(28);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");

    let primary_btn = gtk4::Button::new();
    primary_btn.add_css_class("cp-dialog-filled-btn");
    primary_btn.set_sensitive(false);
    let primary_overlay = gtk4::Overlay::new();
    let primary_label = gtk4::Label::new(Some(&ctrl.translate("confirm")));
    primary_label.set_halign(gtk4::Align::Center);
    primary_label.set_valign(gtk4::Align::Center);
    primary_overlay.set_child(Some(&primary_label));
    let primary_spinner = gtk4::Spinner::new();
    primary_spinner.add_css_class("cp-dialog-btn-spinner");
    primary_spinner.set_halign(gtk4::Align::Center);
    primary_spinner.set_valign(gtk4::Align::Center);
    primary_spinner.set_visible(false);
    primary_overlay.add_overlay(&primary_spinner);
    primary_btn.set_child(Some(&primary_overlay));

    actions.append(&cancel_btn);
    actions.append(&primary_btn);
    stack.append(&actions);

    let digit_boxes: [glib::WeakRef<gtk4::Box>; DevicesInputValidation::PIN_LENGTH] =
        boxes_vec.try_into().expect("exact 6 digit boxes");
    let digit_labels: [glib::WeakRef<gtk4::Label>; DevicesInputValidation::PIN_LENGTH] =
        labels_vec.try_into().expect("exact 6 digit labels");
    let digit_carets: [glib::WeakRef<gtk4::Box>; DevicesInputValidation::PIN_LENGTH] =
        carets_vec.try_into().expect("exact 6 digit carets");

    let initial_gen = ctrl
        .stores
        .devices
        .borrow()
        .snapshot()
        .and_then(|s| {
            PairingTokenCardLogic::latest_initiator_session(
                &s.pairing_sessions,
                &dev.app_instance_id,
            )
        })
        .map(|s| s.token_generation);

    let modal = Rc::new(ActivePairingV3Modal {
        peer_app_instance_id: dev.app_instance_id.clone(),
        device: RefCell::new(dev.clone()),
        pin_input: RefCell::new(String::new()),
        is_loading: Cell::new(false),
        ui_error: Cell::new(None),
        recovery: Cell::new(PairingV3Recovery::None),
        auto_confirm_gate: Cell::new(crosspaste_ui_core::TokenAutoConfirmGate::new()),
        pin_focused: Cell::new(false),
        needs_auto_focus: Cell::new(true),
        focus_request_pending: Cell::new(false),
        last_token_generation: Cell::new(initial_gen),
        disposed: Cell::new(false),
        auto_refresh_seq: Cell::new(0),
        peer_name_lbl: peer_name_lbl.downgrade(),
        peer_os_lbl: peer_os_lbl.downgrade(),
        fingerprint_lbl: fingerprint_lbl.downgrade(),
        pin_row: pin_row.downgrade(),
        digit_boxes,
        digit_labels,
        digit_carets,
        error_lbl: error_lbl.downgrade(),
        terminal_lbl: terminal_lbl.downgrade(),
        cancel_btn: cancel_btn.downgrade(),
        primary_btn: primary_btn.downgrade(),
        primary_label: primary_label.downgrade(),
        primary_spinner: primary_spinner.downgrade(),
    });

    // Focus PIN row automatically as soon as it is mapped and unlocked (1:1 Kotlin `TokenInputRow.kt`).
    {
        let m = Rc::downgrade(&modal);
        let c = Rc::downgrade(ctrl);
        pin_row.connect_map(move |_| {
            if let (Some(modal), Some(ctrl)) = (m.upgrade(), c.upgrade())
                && !modal.disposed.get()
                && !modal.is_input_locked(&ctrl)
                && modal.needs_auto_focus.get()
            {
                modal.focus_pin_row(&ctrl);
            }
        });
    }

    // Click on PIN row focuses it
    {
        let m = Rc::downgrade(&modal);
        let c = Rc::downgrade(ctrl);
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_pressed(move |g, _, _, _| {
            g.set_state(gtk4::EventSequenceState::Claimed);
            if let (Some(modal), Some(ctrl)) = (m.upgrade(), c.upgrade()) {
                modal.focus_pin_row(&ctrl);
            }
        });
        pin_row.add_controller(click);
    }

    // Focus tracking for active-box highlight ring
    {
        let focus = gtk4::EventControllerFocus::new();
        let m_in = Rc::downgrade(&modal);
        let c_in = Rc::downgrade(ctrl);
        focus.connect_enter(move |_| {
            if let (Some(modal), Some(ctrl)) = (m_in.upgrade(), c_in.upgrade()) {
                modal.pin_focused.set(true);
                modal.sync_visuals(&ctrl);
            }
        });
        let m_out = Rc::downgrade(&modal);
        let c_out = Rc::downgrade(ctrl);
        focus.connect_leave(move |_| {
            if let (Some(modal), Some(ctrl)) = (m_out.upgrade(), c_out.upgrade()) {
                modal.pin_focused.set(false);
                modal.sync_visuals(&ctrl);
            }
        });
        pin_row.add_controller(focus);
    }

    // Keyboard input on 6-digit PIN row (digits, BackSpace, Ctrl+V paste, Enter, Escape)
    {
        let key_ctrl = gtk4::EventControllerKey::new();
        let m = Rc::downgrade(&modal);
        let c = Rc::downgrade(ctrl);
        key_ctrl.connect_key_pressed(move |_, key, _, modifiers| {
            let (Some(modal), Some(ctrl)) = (m.upgrade(), c.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            if key == gdk::Key::Escape {
                modal.cancel_pairing(&ctrl);
                return glib::Propagation::Stop;
            }
            if modal.is_input_locked(&ctrl) {
                return glib::Propagation::Proceed;
            }
            if let Some(digit) = gdk_key_to_ascii_digit(key) {
                let mut pin = modal.pin_input.borrow_mut();
                if pin.len() < DevicesInputValidation::PIN_LENGTH {
                    pin.push(digit);
                    drop(pin);
                    modal.sync_visuals(&ctrl);
                    modal.maybe_auto_submit(&ctrl);
                }
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::BackSpace {
                let mut pin = modal.pin_input.borrow_mut();
                if pin.pop().is_some() {
                    drop(pin);
                    modal.sync_visuals(&ctrl);
                }
                return glib::Propagation::Stop;
            }
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                if modal.pin_input.borrow().len() == DevicesInputValidation::PIN_LENGTH {
                    modal.submit_pin(&ctrl);
                }
                return glib::Propagation::Stop;
            }
            // Paste 6-digit PIN from clipboard (`Ctrl+V` or `Shift+Insert`)
            let is_paste = (modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                && matches!(key, gdk::Key::v | gdk::Key::V))
                || (modifiers.contains(gdk::ModifierType::SHIFT_MASK) && key == gdk::Key::Insert);
            if is_paste && let Some(display) = gdk::Display::default() {
                let m_p = Rc::downgrade(&modal);
                let c_p = Rc::downgrade(&ctrl);
                display
                    .clipboard()
                    .read_text_async(gtk4::gio::Cancellable::NONE, move |res| {
                        if let Ok(Some(text)) = res
                            && let (Some(modal), Some(ctrl)) = (m_p.upgrade(), c_p.upgrade())
                            && !modal.disposed.get()
                            && !modal.is_input_locked(&ctrl)
                        {
                            let digits = DevicesInputValidation::sanitize_pin_input(text.as_str());
                            if !digits.is_empty() {
                                *modal.pin_input.borrow_mut() = digits;
                                modal.sync_visuals(&ctrl);
                                modal.maybe_auto_submit(&ctrl);
                            }
                        }
                    });
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        pin_row.add_controller(key_ctrl);
    }

    // Button actions
    {
        let m = Rc::downgrade(&modal);
        let c = Rc::downgrade(ctrl);
        cancel_btn.connect_clicked(move |_| {
            if let (Some(modal), Some(ctrl)) = (m.upgrade(), c.upgrade()) {
                modal.cancel_pairing(&ctrl);
            }
        });
    }
    {
        let m = Rc::downgrade(&modal);
        let c = Rc::downgrade(ctrl);
        primary_btn.connect_clicked(move |_| {
            let (Some(modal), Some(ctrl)) = (m.upgrade(), c.upgrade()) else {
                return;
            };
            if modal.recovery.get() != PairingV3Recovery::None {
                modal.retry_pairing(&ctrl);
            } else {
                modal.submit_pin(&ctrl);
            }
        });
    }

    modal.sync_visuals(ctrl);

    // Auto-start Pairing v3 session if none active or existing is terminal (1:1 Kotlin/macOS/Windows)
    let needs_start = modal
        .current_session(ctrl)
        .is_none_or(|s| s.state.is_terminal());
    if needs_start {
        modal.start_pairing(ctrl);
    } else {
        modal.focus_pin_row(ctrl);
    }

    (
        wrap_centered_modal_card_with_classes(stack.upcast_ref(), 360, &["cp-pairing-modal-card"])
            .upcast(),
        modal,
    )
}

fn gdk_key_to_ascii_digit(key: gdk::Key) -> Option<char> {
    match key {
        gdk::Key::_0 | gdk::Key::KP_0 => Some('0'),
        gdk::Key::_1 | gdk::Key::KP_1 => Some('1'),
        gdk::Key::_2 | gdk::Key::KP_2 => Some('2'),
        gdk::Key::_3 | gdk::Key::KP_3 => Some('3'),
        gdk::Key::_4 | gdk::Key::KP_4 => Some('4'),
        gdk::Key::_5 | gdk::Key::KP_5 => Some('5'),
        gdk::Key::_6 | gdk::Key::KP_6 => Some('6'),
        gdk::Key::_7 | gdk::Key::KP_7 => Some('7'),
        gdk::Key::_8 | gdk::Key::KP_8 => Some('8'),
        gdk::Key::_9 | gdk::Key::KP_9 => Some('9'),
        _ => None,
    }
}
