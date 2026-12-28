//! Shortcut Keys page, key-capture modal, Wayland CLI modal, and GTK GDK key catalog mapping.

use super::*;

// ============================================================================
// Shortcuts Page (`ShortcutKeysContentView.kt` / macOS `ShortcutKeysView`
// / Windows `ShortcutsPagesBuilder`)
// ============================================================================

pub fn build_shortcuts_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let snapshot = ctrl.stores.shortcuts.borrow().snapshot().clone();
    let conflicts = ctrl.stores.shortcuts.borrow().hotkey_conflicts().clone();
    let is_wayland = ctrl.display_server == DisplayServer::Wayland;
    let wayland_state = ctrl.stores.shortcuts.borrow().wayland_shortcuts().clone();
    let editable_in_app =
        !is_wayland || wayland_state.backend == WaylandShortcutBackend::KdeKGlobalAccel;
    let unassigned = ctrl.translate("unassigned");

    if !editable_in_app {
        let info_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        info_box.add_css_class("cp-alert-card-warn");
        let text = if wayland_state.portal_active {
            if wayland_state.supports_configure {
                "Global shortcuts on Wayland are managed by your desktop compositor (GlobalShortcuts portal). Click any shortcut below or use the button to configure them in system settings."
            } else {
                "Global shortcuts on Wayland are managed by your desktop compositor (GlobalShortcuts portal v1). Configure them in your desktop system settings, or click any shortcut below to copy a CLI trigger command."
            }
        } else {
            "This Wayland compositor does not expose a live global shortcuts backend. Click any shortcut below to copy a CLI command you can bind in your desktop system settings."
        };
        let lbl = gtk4::Label::new(Some(text));
        lbl.set_wrap(true);
        lbl.set_xalign(0.0);
        info_box.append(&lbl);

        if wayland_state.portal_active && wayland_state.supports_configure {
            let cfg_btn = gtk4::Button::with_label("Configure System Shortcuts");
            cfg_btn.add_css_class("cp-tonal-btn");
            cfg_btn.set_halign(gtk4::Align::Start);
            let on_cfg = ctrl.callbacks.on_configure_wayland_shortcuts.clone();
            cfg_btn.connect_clicked(move |_| {
                let _ = on_cfg();
            });
            info_box.append(&cfg_btn);
        }
        if let Some(ref err_msg) = wayland_state.configure_error {
            let err_lbl = gtk4::Label::new(Some(err_msg));
            err_lbl.add_css_class("cp-error-text");
            err_lbl.set_wrap(true);
            err_lbl.set_xalign(0.0);
            info_box.append(&err_lbl);
        }
        root.append(&info_box);
    } else if !conflicts.is_empty() {
        root.append(&build_inline_alert_card(
            "One or more global shortcuts could not be registered because your desktop environment or another application already uses them.",
            None,
            NotificationMessageType::Warning,
            None,
        ));
    }

    let err_css = format_css_u32(palette.scheme.error);
    let build_group = |actions: &[ShortcutAction]| -> gtk4::Box {
        let mut rows = Vec::with_capacity(actions.len());
        for &action in actions {
            if !editable_in_app {
                let trailing_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                trailing_box.set_valign(gtk4::Align::Center);
                let bound_text = if wayland_state.portal_active {
                    wayland_state
                        .bindings
                        .get(&action)
                        .map(String::as_str)
                        .filter(|s| !s.trim().is_empty())
                } else {
                    None
                };
                if let Some(trigger_desc) = bound_text {
                    let cap = gtk4::Label::new(Some(trigger_desc));
                    cap.add_css_class("cp-keycap");
                    trailing_box.append(&cap);
                } else {
                    let lbl = gtk4::Label::new(Some(&unassigned));
                    lbl.add_css_class("cp-shortcut-unassigned");
                    trailing_box.append(&lbl);
                }
                let on_click: Option<Box<dyn Fn()>> =
                    if wayland_state.portal_active && wayland_state.supports_configure {
                        let on_cfg = ctrl.callbacks.on_configure_wayland_shortcuts.clone();
                        Some(Box::new(move || {
                            let _ = on_cfg();
                        }))
                    } else {
                        let c = ctrl.clone();
                        let portal_active = wayland_state.portal_active;
                        Some(Box::new(move || {
                            c.open_app_modal(ActiveAppModal::WaylandCliShortcut {
                                action,
                                portal_active,
                            });
                        }))
                    };
                rows.push(setting_list_item(
                    None,
                    &ctrl.translate(action.as_key()),
                    None,
                    Some(trailing_box.upcast()),
                    false,
                    on_click,
                ));
                continue;
            }

            let keys = snapshot
                .bindings
                .iter()
                .find(|b| b.action == action)
                .map(|b| b.keys.clone())
                .unwrap_or_default();
            let has_conflict = !keys.is_empty() && conflicts.contains(&action);
            let trailing_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            trailing_box.set_valign(gtk4::Align::Center);
            if has_conflict {
                let warn_ic = icon_image(CrossPasteIcon::WarningFilled, 16);
                apply_inline_css(&warn_ic, &format!("image {{ color: {err_css}; }}"));
                trailing_box.append(&warn_ic);
            }
            if keys.is_empty() {
                let lbl = gtk4::Label::new(Some(&unassigned));
                lbl.add_css_class("cp-shortcut-unassigned");
                trailing_box.append(&lbl);
            } else {
                trailing_box.append(&keycap_row_with_error(&keys, &unassigned, has_conflict));
            }
            let c = ctrl.clone();
            let row = setting_list_item(
                None,
                &ctrl.translate(action.as_key()),
                None,
                Some(trailing_box.upcast()),
                false,
                Some(Box::new(move || {
                    c.open_app_modal(ActiveAppModal::SetShortcut { action });
                })),
            );
            if has_conflict {
                row.set_tooltip_text(Some(
                    "Shortcut registration conflict: already used by the desktop environment or another application.",
                ));
            }
            rows.push(row);
        }
        setting_section_card(rows, 16)
    };

    root.append(&section_header(&ctrl.translate("paste_action"), 0, None));
    root.append(&build_group(&SHORTCUT_PASTE_ACTIONS));

    root.append(&section_header(&ctrl.translate("toggle_window"), 16, None));
    root.append(&build_group(&SHORTCUT_WINDOW_ACTIONS));

    root.append(&section_header(&ctrl.translate("quick_action"), 16, None));
    root.append(&build_group(&SHORTCUT_QUICK_ACTIONS));

    root.upcast()
}

/// Weak handle for an active `SetShortcut` in-window modal so async persistence replies only
/// close or re-enable the exact modal instance that submitted them.
#[derive(Clone)]
pub struct ActiveSetShortcutModal {
    pub modal_seq: u64,
    confirm_btn: glib::WeakRef<gtk4::Button>,
    clear_btn: Option<glib::WeakRef<gtk4::Button>>,
    has_captured: Rc<std::cell::Cell<bool>>,
    submitting: Rc<std::cell::Cell<bool>>,
}

impl ActiveSetShortcutModal {
    pub fn set_submitting(&self, submitting: bool) {
        self.submitting.set(submitting);
        if let Some(btn) = self.confirm_btn.upgrade() {
            btn.set_sensitive(!submitting && self.has_captured.get());
        }
        if let Some(btn) = self.clear_btn.as_ref().and_then(glib::WeakRef::upgrade) {
            btn.set_sensitive(!submitting);
        }
    }
}

/// Builds the centered in-window `SetShortcutKeysDialog` (`SetShortcutKeysDialog.kt` base,
/// macOS `SetShortcutKeysDialogView`, Windows `ShortcutsModalOverlay`: 380 px width, 24 px radius,
/// with an explicit leading `Clear` button for assigned shortcuts — issue #5490).
pub fn build_set_shortcut_modal(
    ctrl: &Rc<MainWindowController>,
    action: ShortcutAction,
    modal_seq: u64,
) -> (gtk4::Widget, Rc<dyn Fn()>, ActiveSetShortcutModal) {
    // Pause X11 / KDE global hotkey grabs while the capture modal is open so already-assigned
    // chords reach GTK and trigger our duplicate-binding check instead of firing globally.
    (ctrl.callbacks.on_set_hotkeys_paused)(true);
    let palette = ctrl.palette.get();
    let primary_css = format_css_u32(palette.scheme.primary);

    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 0);

    // Title row (`Keyboard` 24px primary icon + 16px spacing + `shortcut_setting_title`)
    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    title_row.set_valign(gtk4::Align::Center);
    title_row.set_margin_top(4);
    let kb_ic = icon_image(CrossPasteIcon::Keyboard, 24);
    apply_inline_css(&kb_ic, &format!("image {{ color: {primary_css}; }}"));
    title_row.append(&kb_ic);

    let title_lbl = gtk4::Label::new(Some(&ctrl.translate("shortcut_setting_title")));
    title_lbl.add_css_class("cp-dialog-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_single_line_mode(true);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    title_row.append(&title_lbl);
    stack.append(&title_row);

    // Body (`shortcut_setting_desc` + 20px gap + 44px bordered capture box with `Edit` icon)
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 20);
    body.set_margin_top(16);
    body.set_margin_bottom(22);

    let desc = gtk4::Label::new(Some(&ctrl.translate("shortcut_setting_desc")));
    desc.add_css_class("cp-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    body.append(&desc);

    let captured: Rc<RefCell<Vec<ShortcutKeyViewModel>>> = Rc::new(RefCell::new(Vec::new()));
    let capture_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    capture_box.add_css_class("cp-shortcut-capture-box");
    capture_box.set_size_request(-1, 44);
    capture_box.set_valign(gtk4::Align::Center);
    capture_box.set_focusable(true);

    let edit_ic = icon_image(CrossPasteIcon::Edit, 16);
    apply_inline_css(&edit_ic, &format!("image {{ color: {primary_css}; }}"));
    edit_ic.set_valign(gtk4::Align::Center);
    capture_box.append(&edit_ic);

    let preview_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    preview_slot.set_hexpand(true);
    preview_slot.set_halign(gtk4::Align::End);
    preview_slot.set_valign(gtk4::Align::Center);
    capture_box.append(&preview_slot);

    let waiting_txt = ctrl.translate("press_shortcut_keys");
    let invalid_txt = ctrl.translate("shortcut_invalid_combination");
    let has_captured = Rc::new(std::cell::Cell::new(false));
    let submitting = Rc::new(std::cell::Cell::new(false));

    let can_clear = action != ShortcutAction::Paste
        && ctrl
            .stores
            .shortcuts
            .borrow()
            .snapshot()
            .bindings
            .iter()
            .find(|b| b.action == action)
            .is_some_and(|b| !b.keys.is_empty());

    let clear_btn = can_clear.then(|| {
        let btn = gtk4::Button::with_label(&ctrl.translate("shortcut_clear"));
        btn.add_css_class("cp-dialog-error-text-btn");
        btn.set_focus_on_click(false);
        btn
    });

    let confirm_btn = gtk4::Button::with_label(&ctrl.translate("confirm"));
    confirm_btn.add_css_class("cp-dialog-tonal-btn");
    confirm_btn.set_focus_on_click(false);
    confirm_btn.set_sensitive(false);

    let modal_handle = ActiveSetShortcutModal {
        modal_seq,
        confirm_btn: confirm_btn.downgrade(),
        clear_btn: clear_btn.as_ref().map(gtk4::Button::downgrade),
        has_captured: has_captured.clone(),
        submitting: submitting.clone(),
    };

    let refresh_preview = {
        let pv = preview_slot.clone();
        let cap = captured.clone();
        let wait = waiting_txt.clone();
        let has_cap = has_captured.clone();
        let sub = submitting.clone();
        let confirm_weak = confirm_btn.downgrade();
        Rc::new(move || {
            while let Some(child) = pv.first_child() {
                pv.remove(&child);
            }
            let keys = cap.borrow();
            let non_empty = !keys.is_empty();
            has_cap.set(non_empty);
            if let Some(btn) = confirm_weak.upgrade() {
                btn.set_sensitive(!sub.get() && non_empty);
            }
            if !non_empty {
                let lbl = gtk4::Label::new(Some(&wait));
                lbl.add_css_class("cp-shortcut-waiting");
                pv.append(&lbl);
            } else {
                pv.append(&keycap_row(&keys, &wait));
            }
        })
    };
    refresh_preview();
    body.append(&capture_box);
    stack.append(&body);

    // Window-level Capture key controller so Space/Enter/Tab/arrows are recorded directly instead
    // of activating focused dialog buttons or cycling focus; removed deterministically by cleanup.
    let catalog = ctrl.shortcut_key_catalog();
    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    {
        let c = ctrl.clone();
        let cap = captured.clone();
        let refresh = refresh_preview.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if key == gdk::Key::Escape && mods.is_empty() {
                c.close_app_modal();
                return glib::Propagation::Stop;
            }
            let next = capture_shortcut_keys(key, mods, &catalog);
            if !next.is_empty() {
                *cap.borrow_mut() = next;
                refresh();
            }
            glib::Propagation::Stop
        });
    }
    ctrl.window.add_controller(key_ctrl.clone());

    let cleaned = Rc::new(std::cell::Cell::new(false));
    let on_pause = ctrl.callbacks.on_set_hotkeys_paused.clone();
    let window_weak = ctrl.window.downgrade();
    let cleanup: Rc<dyn Fn()> = {
        let cleaned = cleaned.clone();
        let key_ctrl_c = key_ctrl.clone();
        Rc::new(move || {
            if !cleaned.replace(true) {
                if let Some(win) = window_weak.upgrade() {
                    win.remove_controller(&key_ctrl_c);
                }
                on_pause(false);
            }
        })
    };

    // Actions (leading `Clear` when assigned + trailing `Cancel` text button & `Confirm` tonal button)
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_hexpand(true);

    if let Some(ref btn) = clear_btn {
        let c = ctrl.clone();
        let handle_c = modal_handle.clone();
        btn.connect_clicked(move |_| {
            if handle_c.submitting.get() {
                return;
            }
            if c.spawn_update_shortcut(action, Vec::new(), modal_seq) {
                handle_c.set_submitting(true);
            }
        });
        actions.append(btn);
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    actions.append(&spacer);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    cancel_btn.set_focus_on_click(false);
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    {
        let c = ctrl.clone();
        let cap = captured.clone();
        let handle_c = modal_handle.clone();
        confirm_btn.connect_clicked(move |_| {
            if handle_c.submitting.get() {
                return;
            }
            let keys = cap.borrow().clone();
            if keys.is_empty() {
                return;
            }
            if !is_valid_shortcut_combination(&keys) {
                c.show_toast(&invalid_txt, None, NotificationMessageType::Error, 3_000);
                return;
            }
            if c.spawn_update_shortcut(action, keys, modal_seq) {
                handle_c.set_submitting(true);
            }
        });
    }

    actions.append(&cancel_btn);
    actions.append(&confirm_btn);
    stack.append(&actions);

    let capture_weak = capture_box.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = capture_weak.upgrade() {
            b.grab_focus();
        }
    });

    let card = wrap_centered_modal_card(stack.upcast_ref(), 380);
    {
        let cleanup_destroy = cleanup.clone();
        card.connect_destroy(move |_| cleanup_destroy());
    }
    (card.upcast(), cleanup, modal_handle)
}

/// Builds the centered in-window CLI trigger command helper modal for Wayland compositors without
/// live in-app global shortcut editing.
pub fn build_wayland_cli_shortcut_modal(
    ctrl: &Rc<MainWindowController>,
    action: ShortcutAction,
    portal_active: bool,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let primary_css = format_css_u32(palette.scheme.primary);
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    title_row.set_valign(gtk4::Align::Center);
    let term_ic = icon_image(CrossPasteIcon::Terminal, 22);
    apply_inline_css(&term_ic, &format!("image {{ color: {primary_css}; }}"));
    title_row.append(&term_ic);

    let title = gtk4::Label::new(Some(&ctrl.translate(action.as_key())));
    title.add_css_class("cp-dialog-title-sm");
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_wrap(true);
    title_row.append(&title);
    stack.append(&title_row);

    let desc_text = if portal_active {
        "Your Wayland desktop uses GlobalShortcuts portal v1, so shortcuts cannot be edited directly inside CrossPaste. You can either edit CrossPaste shortcuts in your desktop system settings, or bind the CLI command below as a custom system shortcut:"
    } else {
        "Bind the CLI command below to any key combination in your desktop system settings (Custom Shortcuts) to trigger this action globally:"
    };
    let desc = gtk4::Label::new(Some(desc_text));
    desc.add_css_class("cp-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    stack.append(&desc);

    let cmd = format_trigger_command(action);
    let cmd_lbl = gtk4::Label::new(Some(&cmd));
    cmd_lbl.add_css_class("cp-mono-box");
    cmd_lbl.set_xalign(0.0);
    cmd_lbl.set_wrap(true);
    cmd_lbl.set_wrap_mode(pango::WrapMode::Char);
    cmd_lbl.set_selectable(true);
    stack.append(&cmd_lbl);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let close_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    close_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        close_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let copy_btn = gtk4::Button::with_label(&ctrl.translate("copy"));
    copy_btn.add_css_class("cp-dialog-filled-btn");
    {
        let c = ctrl.clone();
        let cmd_c = cmd.clone();
        copy_btn.connect_clicked(move |_| {
            c.copy_text_to_clipboard(&cmd_c);
            c.close_app_modal();
        });
    }

    actions.append(&close_btn);
    actions.append(&copy_btn);
    stack.append(&actions);

    let copy_weak = copy_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = copy_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 400).upcast()
}

/// Maps a GTK `gdk::Key` name/symbol into its corresponding catalog label in `linux_key_catalog`.
pub fn gdk_key_to_catalog_label(key: gtk4::gdk::Key) -> Option<&'static str> {
    use gtk4::gdk::Key;
    match key {
        Key::Return | Key::KP_Enter => Some("Enter"),
        Key::Escape => Some("Esc"),
        Key::Delete | Key::KP_Delete => Some("Delete"),
        Key::BackSpace => Some("⌫"),
        Key::Tab | Key::ISO_Left_Tab => Some("Tab"),
        Key::space | Key::KP_Space => Some("Space"),
        Key::grave | Key::asciitilde => Some("`"),
        Key::Up | Key::KP_Up => Some("↑"),
        Key::Down | Key::KP_Down => Some("↓"),
        Key::Left | Key::KP_Left => Some("←"),
        Key::Right | Key::KP_Right => Some("→"),
        Key::Control_L | Key::Control_R => Some("Ctrl"),
        Key::Alt_L | Key::Alt_R => Some("Alt"),
        Key::Shift_L | Key::Shift_R => Some("Shift"),
        Key::Super_L | Key::Super_R | Key::Meta_L | Key::Meta_R => Some("Super"),
        Key::comma | Key::less => Some(","),
        Key::period | Key::greater => Some("."),
        Key::slash | Key::question => Some("/"),
        Key::semicolon | Key::colon => Some(";"),
        Key::apostrophe | Key::quotedbl => Some("'"),
        Key::bracketleft | Key::braceleft => Some("["),
        Key::bracketright | Key::braceright => Some("]"),
        Key::backslash | Key::bar => Some("\\"),
        Key::equal | Key::plus => Some("="),
        Key::minus | Key::underscore => Some("-"),
        Key::F1 => Some("F1"),
        Key::F2 => Some("F2"),
        Key::F3 => Some("F3"),
        Key::F4 => Some("F4"),
        Key::F5 => Some("F5"),
        Key::F6 => Some("F6"),
        Key::F7 => Some("F7"),
        Key::F8 => Some("F8"),
        Key::F9 => Some("F9"),
        Key::F10 => Some("F10"),
        Key::F11 => Some("F11"),
        Key::F12 => Some("F12"),
        Key::F13 => Some("F13"),
        Key::F14 => Some("F14"),
        Key::F15 => Some("F15"),
        Key::F16 => Some("F16"),
        Key::F17 => Some("F17"),
        Key::F18 => Some("F18"),
        Key::F19 => Some("F19"),
        Key::F20 => Some("F20"),
        Key::a | Key::A => Some("A"),
        Key::b | Key::B => Some("B"),
        Key::c | Key::C => Some("C"),
        Key::d | Key::D => Some("D"),
        Key::e | Key::E => Some("E"),
        Key::f | Key::F => Some("F"),
        Key::g | Key::G => Some("G"),
        Key::h | Key::H => Some("H"),
        Key::i | Key::I => Some("I"),
        Key::j | Key::J => Some("J"),
        Key::k | Key::K => Some("K"),
        Key::l | Key::L => Some("L"),
        Key::m | Key::M => Some("M"),
        Key::n | Key::N => Some("N"),
        Key::o | Key::O => Some("O"),
        Key::p | Key::P => Some("P"),
        Key::q | Key::Q => Some("Q"),
        Key::r | Key::R => Some("R"),
        Key::s | Key::S => Some("S"),
        Key::t | Key::T => Some("T"),
        Key::u | Key::U => Some("U"),
        Key::v | Key::V => Some("V"),
        Key::w | Key::W => Some("W"),
        Key::x | Key::X => Some("X"),
        Key::y | Key::Y => Some("Y"),
        Key::z | Key::Z => Some("Z"),
        Key::_0 | Key::parenright => Some("0"),
        Key::_1 | Key::exclam => Some("1"),
        Key::_2 | Key::at => Some("2"),
        Key::_3 | Key::numbersign => Some("3"),
        Key::_4 | Key::dollar => Some("4"),
        Key::_5 | Key::percent => Some("5"),
        Key::_6 | Key::asciicircum => Some("6"),
        Key::_7 | Key::ampersand => Some("7"),
        Key::_8 | Key::asterisk => Some("8"),
        Key::_9 | Key::parenleft => Some("9"),
        _ => None,
    }
}

/// Captures a normalized list of `ShortcutKeyViewModel` from a GTK key press + modifier mask.
pub fn capture_shortcut_keys(
    key: gtk4::gdk::Key,
    modifiers: gtk4::gdk::ModifierType,
    catalog: &[ShortcutKeyViewModel],
) -> Vec<ShortcutKeyViewModel> {
    let find_label = |label: &str| catalog.iter().find(|k| k.label == label).cloned();
    let mut keys = Vec::new();
    let mut push_unique = |spec: ShortcutKeyViewModel| {
        if !keys
            .iter()
            .any(|k: &ShortcutKeyViewModel| k.code == spec.code)
        {
            keys.push(spec);
        }
    };

    if modifiers.contains(gtk4::gdk::ModifierType::CONTROL_MASK)
        && let Some(k) = find_label("Ctrl")
    {
        push_unique(k);
    }
    if modifiers.contains(gtk4::gdk::ModifierType::ALT_MASK)
        && let Some(k) = find_label("Alt")
    {
        push_unique(k);
    }
    if modifiers.contains(gtk4::gdk::ModifierType::SHIFT_MASK)
        && let Some(k) = find_label("Shift")
    {
        push_unique(k);
    }
    if (modifiers.contains(gtk4::gdk::ModifierType::SUPER_MASK)
        || modifiers.contains(gtk4::gdk::ModifierType::META_MASK))
        && let Some(k) = find_label("Super")
    {
        push_unique(k);
    }

    if let Some(label) = gdk_key_to_catalog_label(key)
        && let Some(k) = find_label(label)
    {
        push_unique(k);
    }

    keys
}
