//! Shortcuts, Extensions (Proxy, MCP, OCR, CLI Tool, Plugins),
//! Notification Center, ChangeLog, About, and Share pages for the GTK4 Main Window.

use std::cell::RefCell;
use std::rc::Rc;

use crosspaste_ui_core::{
    CliSymlinkState, NotificationMessageType, PluginEnableApproval, PluginItemViewModel,
    SavedNotificationViewModel, SettingsPatch, SettingsSnapshot, ShortcutAction,
    ShortcutKeyViewModel, current_platform_key_catalog, normalize_proxy_type,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::format_css_u32;
use crate::controllers::launch::format_trigger_command;
use crate::controllers::session::DisplayServer;
use crate::icons::CrossPasteIcon;
use crate::main_window_model::{
    ChangelogInlineSegment, ChangelogLineKind, CliToolPresentation, CrossPasteWebUrl,
    MainWindowRoute, McpExtensionConfig, ProxySettingsHelper, SHORTCUT_PASTE_ACTIONS,
    SHORTCUT_QUICK_ACTIONS, SHORTCUT_WINDOW_ACTIONS, SharePlatform, add_ocr_language,
    capture_shortcut_keys, format_plugin_metadata_line, is_valid_shortcut_combination,
    move_ocr_language, parse_changelog_inline, parse_changelog_line, remove_ocr_language,
    select_changelog_entries,
};
use crate::platform::wayland_shortcuts::WaylandShortcutBackend;
use crate::ui::animated_logo::build_animated_crosspaste_logo;
use crate::ui::icons::icon_image;
use crate::ui::main_window::transfer_pages::build_inline_alert_card;
use crate::ui::main_window::widgets::{
    DIVIDER_INSET_NORMAL, SettingCounterHandle, SettingRowOptions, animated_segmented_control,
    apply_inline_css, icon_badge, keycap_row, keycap_row_with_error, row_divider, section_header,
    setting_counter_control, setting_list_item, setting_list_item_with_options,
    setting_section_card, wrap_centered_modal_card,
};
use crate::ui::main_window::{ActiveAppModal, MainWindowController};
use crate::ui::search::paste_card::sanitize_for_gtk_label;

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
    submitting: Rc<std::cell::Cell<bool>>,
}

impl ActiveSetShortcutModal {
    pub fn set_submitting(&self, submitting: bool) {
        self.submitting.set(submitting);
        if let Some(btn) = self.confirm_btn.upgrade() {
            btn.set_sensitive(!submitting);
        }
    }
}

/// Builds the centered in-window `SetShortcutKeysDialog` (`SetShortcutKeysDialog.kt` 1:1,
/// macOS `SetShortcutKeysDialogView`, Windows `ShortcutsModalOverlay`: 360 px width, 24 px radius).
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

    let refresh_preview = {
        let pv = preview_slot.clone();
        let cap = captured.clone();
        let wait = waiting_txt.clone();
        Rc::new(move || {
            while let Some(child) = pv.first_child() {
                pv.remove(&child);
            }
            let keys = cap.borrow();
            if keys.is_empty() {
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
    let catalog = ctrl
        .lifecycle
        .active_host()
        .map(|h| h.shortcut_key_catalog())
        .unwrap_or_else(current_platform_key_catalog);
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

    // Actions (`Cancel` text button + `Confirm` tonal button, right-aligned)
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    cancel_btn.set_focus_on_click(false);
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let confirm_btn = gtk4::Button::with_label(&ctrl.translate("confirm"));
    confirm_btn.add_css_class("cp-dialog-tonal-btn");
    confirm_btn.set_focus_on_click(false);
    let submitting = Rc::new(std::cell::Cell::new(false));
    let modal_handle = ActiveSetShortcutModal {
        modal_seq,
        confirm_btn: confirm_btn.downgrade(),
        submitting: submitting.clone(),
    };
    {
        let c = ctrl.clone();
        let cap = captured.clone();
        let handle_c = modal_handle.clone();
        confirm_btn.connect_clicked(move |_| {
            if handle_c.submitting.get() {
                return;
            }
            let keys = cap.borrow().clone();
            if !is_valid_shortcut_combination(&keys) {
                c.show_toast(&invalid_txt, None, NotificationMessageType::Error, 3_000);
                return;
            }
            handle_c.set_submitting(true);
            c.spawn_update_shortcut(action, keys, modal_seq);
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

    let card = wrap_centered_modal_card(stack.upcast_ref(), 360);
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

// ============================================================================
// Extension Overview (Proxy + MCP / OCR / CLI / Plugins)
// ============================================================================

fn build_proxy_radio_row(label: &str, selected: bool) -> (gtk4::Button, gtk4::Box) {
    let ring = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    ring.add_css_class("cp-proxy-radio-ring");
    if selected {
        ring.add_css_class("cp-selected");
    }
    ring.set_hexpand(false);
    ring.set_vexpand(false);
    ring.set_halign(gtk4::Align::Center);
    ring.set_valign(gtk4::Align::Center);

    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class("cp-proxy-radio-dot");
    dot.set_hexpand(true);
    dot.set_vexpand(true);
    dot.set_halign(gtk4::Align::Center);
    dot.set_valign(gtk4::Align::Center);
    ring.append(&dot);

    let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    text.add_css_class("cp-proxy-radio-label");
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.set_valign(gtk4::Align::Center);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.set_hexpand(true);
    row.set_valign(gtk4::Align::Center);
    row.append(&ring);
    row.append(&text);

    let btn = gtk4::Button::new();
    btn.add_css_class("cp-proxy-radio-row");
    btn.set_hexpand(true);
    btn.set_child(Some(&row));

    (btn, ring)
}

fn build_proxy_labeled_entry(
    label: &str,
    placeholder: &str,
    initial_text: &str,
    width_chars: i32,
    fixed_width: Option<i32>,
) -> (gtk4::Box, gtk4::Entry) {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    if let Some(w) = fixed_width {
        col.set_size_request(w, -1);
        col.set_hexpand(false);
    } else {
        col.set_hexpand(true);
    }

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    lbl.add_css_class("cp-dialog-field-label");
    lbl.set_xalign(0.0);
    col.append(&lbl);

    let entry = gtk4::Entry::new();
    entry.add_css_class("cp-dialog-entry");
    entry.add_css_class("cp-mono");
    entry.set_placeholder_text(Some(placeholder));
    entry.set_text(initial_text);
    entry.set_width_chars(width_chars);
    if fixed_width.is_some() {
        entry.set_max_width_chars(width_chars);
        entry.set_hexpand(false);
    } else {
        entry.set_hexpand(true);
    }
    col.append(&entry);

    (col, entry)
}

pub fn build_extension_overview_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let settings = ctrl.stores.settings.borrow().snapshot().cloned();

    // Collapsible Proxy section card (`ProxySection.kt` / macOS `ProxySectionCard` / Windows `BuildProxySectionCard`)
    if let Some(s) = settings {
        let expanded = ctrl.proxy_expanded.get();

        let proxy_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        proxy_card.add_css_class("cp-setting-card");
        proxy_card.add_css_class("cp-proxy-card");
        proxy_card.set_overflow(gtk4::Overflow::Hidden);

        let chevron = icon_image(CrossPasteIcon::ExpandMore, 20);
        chevron.add_css_class("cp-muted");
        chevron.add_css_class("cp-proxy-chevron");
        if expanded {
            chevron.add_css_class("cp-expanded");
        }

        let revealer = gtk4::Revealer::new();
        revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(0);
        revealer.set_reveal_child(expanded);
        revealer.set_transition_duration(200);

        let header_row = {
            let c = ctrl.clone();
            let rev = revealer.clone();
            let chev = chevron.clone();
            setting_list_item(
                Some((CrossPasteIcon::DeviceHub, palette.icon_colors.cyan)),
                &ctrl.translate("proxy"),
                Some(&ctrl.translate("proxy_extension_network_requests")),
                Some(chevron.upcast()),
                false,
                Some(Box::new(move || {
                    let next = !c.proxy_expanded.get();
                    c.proxy_expanded.set(next);
                    rev.set_reveal_child(next);
                    if next {
                        chev.add_css_class("cp-expanded");
                    } else {
                        chev.remove_css_class("cp-expanded");
                    }
                })),
            )
        };
        proxy_card.append(&header_row);

        let expanded_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        expanded_box.set_margin_start(16);
        expanded_box.set_margin_end(16);
        expanded_box.set_margin_bottom(16);

        expanded_box.append(&row_divider(0));

        let manual_ref = Rc::new(std::cell::Cell::new(s.use_manual_proxy));
        let proto_ref = Rc::new(RefCell::new(normalize_proxy_type(&s.proxy_type).to_owned()));

        let manual_fields = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        manual_fields.set_margin_start(8);
        manual_fields.set_visible(s.use_manual_proxy);

        // Mode radio rows (`No proxy` / `Manual proxy`)
        let radio_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let (no_proxy_btn, no_proxy_ring) =
            build_proxy_radio_row(&ctrl.translate("no_proxy"), !s.use_manual_proxy);
        let (manual_btn, manual_ring) = build_proxy_radio_row(
            &ctrl.translate("manual_proxy_configuration"),
            s.use_manual_proxy,
        );

        {
            let mf = manual_fields.clone();
            let mref = manual_ref.clone();
            let n_ring = no_proxy_ring.clone();
            let m_ring = manual_ring.clone();
            let c = ctrl.clone();
            no_proxy_btn.connect_clicked(move |_| {
                mref.set(false);
                n_ring.add_css_class("cp-selected");
                m_ring.remove_css_class("cp-selected");
                mf.set_visible(false);
                c.update_settings_patch(SettingsPatch {
                    use_manual_proxy: Some(false),
                    ..Default::default()
                });
            });
        }
        {
            let mf = manual_fields.clone();
            let mref = manual_ref.clone();
            let n_ring = no_proxy_ring.clone();
            let m_ring = manual_ring.clone();
            manual_btn.connect_clicked(move |_| {
                if !mref.get() {
                    mref.set(true);
                    n_ring.remove_css_class("cp-selected");
                    m_ring.add_css_class("cp-selected");
                    mf.set_visible(true);
                }
            });
        }

        radio_stack.append(&no_proxy_btn);
        radio_stack.append(&manual_btn);
        expanded_box.append(&radio_stack);

        // Protocol AnimatedSegmentedControl (`HTTP` | `SOCKS`) with spring-animated sliding thumb
        let proto_labels = vec!["HTTP".to_owned(), "SOCKS".to_owned()];
        let proto_idx = usize::from(proto_ref.borrow().eq_ignore_ascii_case("SOCKS"));
        let proto_track = {
            let pref = proto_ref.clone();
            animated_segmented_control(
                &proto_labels,
                proto_idx,
                palette,
                Rc::new(move |idx| {
                    *pref.borrow_mut() = if idx == 1 { "SOCKS" } else { "HTTP" }.to_owned();
                }),
            )
        };
        manual_fields.append(&proto_track);

        // Host & Port labeled inputs (2:1 / Host flexible + Port 110px)
        let hp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let (host_col, host_entry) =
            build_proxy_labeled_entry("Host", "127.0.0.1", &s.proxy_host, 10, None);
        let (port_col, port_entry) =
            build_proxy_labeled_entry("Port", "7890", &s.proxy_port, 6, Some(110));
        hp_row.append(&host_col);
        hp_row.append(&port_col);
        manual_fields.append(&hp_row);

        // Full-width pill primary save button
        let save_action: Rc<dyn Fn()> = {
            let c = ctrl.clone();
            let he = host_entry.downgrade();
            let pe = port_entry.downgrade();
            let pref = proto_ref.clone();
            Rc::new(move || {
                let (Some(he), Some(pe)) = (he.upgrade(), pe.upgrade()) else {
                    return;
                };
                let Some((host, port)) =
                    ProxySettingsHelper::validate_manual_proxy(&he.text(), &pe.text())
                else {
                    c.show_toast(
                        &c.translate("add_device_check_address"),
                        None,
                        NotificationMessageType::Error,
                        3_000,
                    );
                    return;
                };
                let proto = normalize_proxy_type(&pref.borrow()).to_owned();
                c.update_settings_patch(SettingsPatch {
                    use_manual_proxy: Some(true),
                    proxy_type: Some(proto.clone()),
                    proxy_host: Some(host.clone()),
                    proxy_port: Some(port.clone()),
                    ..Default::default()
                });
                c.show_toast(
                    &c.translate("save_proxy_settings"),
                    Some(&format!("{proto} {host}:{port}")),
                    NotificationMessageType::Success,
                    2_500,
                );
            })
        };

        {
            let save = save_action.clone();
            host_entry.connect_activate(move |_| save());
        }
        {
            let save = save_action.clone();
            port_entry.connect_activate(move |_| save());
        }

        let save_btn = gtk4::Button::with_label(&ctrl.translate("save_proxy_settings"));
        save_btn.add_css_class("cp-proxy-save-btn");
        save_btn.set_hexpand(true);
        save_btn.set_halign(gtk4::Align::Fill);
        {
            let save = save_action.clone();
            save_btn.connect_clicked(move |_| save());
        }
        manual_fields.append(&save_btn);

        expanded_box.append(&manual_fields);
        revealer.set_child(Some(&expanded_box));
        proxy_card.append(&revealer);

        root.append(&proxy_card);
    }

    // Extension entries card (MCP, OCR, Command line, Plugins)
    root.append(&section_header(&ctrl.translate("extension"), 16, None));
    let c_mcp = ctrl.clone();
    let c_ocr = ctrl.clone();
    let c_cli = ctrl.clone();
    let c_plg = ctrl.clone();
    let ext_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Code, palette.icon_colors.indigo)),
            &ctrl.translate("mcp_settings"),
            Some(&ctrl.translate("mcp_settings_desc")),
            None,
            true,
            Some(Box::new(move || {
                c_mcp.navigate(MainWindowRoute::McpSettings, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::DocumentScanner, palette.icon_colors.violet)),
            &ctrl.translate("ocr_settings"),
            Some(&ctrl.translate("language_module_settings")),
            None,
            true,
            Some(Box::new(move || {
                c_ocr.navigate(MainWindowRoute::OcrSettings, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::Terminal, palette.icon_colors.green)),
            &ctrl.translate("command_line"),
            Some(&ctrl.translate("install_cli_tool_desc")),
            None,
            true,
            Some(Box::new(move || {
                c_cli.navigate(MainWindowRoute::CliTool, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::Extension, palette.icon_colors.purple)),
            &ctrl.translate("plugins"),
            Some(&ctrl.translate("plugins_desc")),
            None,
            true,
            Some(Box::new(move || {
                c_plg.navigate(MainWindowRoute::Plugins, None)
            })),
        ),
    ];
    root.append(&setting_section_card(ext_rows, DIVIDER_INSET_NORMAL));

    root.upcast()
}

// ============================================================================
// MCP Settings (`McpContentView.kt` / macOS `McpExtensionView` / Windows `McpExtensionPageView`)
// ============================================================================

/// Weak widget handles for the mounted `McpSettings` page so port focus-leave saves and async
/// snapshot echoes update controls in place without tearing down sibling buttons mid-click.
#[derive(Clone)]
pub struct ActiveMcpPageHandle {
    switch_widget: glib::WeakRef<gtk4::Switch>,
    switch_state: Rc<std::cell::Cell<bool>>,
    port_counter: SettingCounterHandle,
    command_label: glib::WeakRef<gtk4::Label>,
    current_port: Rc<std::cell::Cell<u16>>,
}

impl ActiveMcpPageHandle {
    pub fn sync(
        &self,
        settings: &SettingsSnapshot,
        effective_enabled: bool,
        updating: bool,
        force_port: bool,
    ) -> bool {
        let (Some(sw), Some(cmd_lbl)) =
            (self.switch_widget.upgrade(), self.command_label.upgrade())
        else {
            return false;
        };
        let port = McpExtensionConfig::resolve_port(settings.mcp_server_port);
        self.current_port.set(port);
        self.switch_state.set(effective_enabled);
        if sw.is_active() != effective_enabled {
            sw.set_active(effective_enabled);
        }
        let port_ok = if force_port {
            self.port_counter.force_sync_value(i64::from(port))
        } else {
            self.port_counter.sync_value(i64::from(port))
        };
        if !port_ok || !self.port_counter.set_enabled(!updating) {
            return false;
        }
        let cmd = McpExtensionConfig::claude_command(port);
        if cmd_lbl.text().as_str() != cmd {
            cmd_lbl.set_text(&cmd);
        }
        true
    }
}

pub fn build_mcp_settings_page(
    ctrl: &Rc<MainWindowController>,
) -> (gtk4::Widget, Option<ActiveMcpPageHandle>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() else {
        return (root.upcast(), None);
    };
    let port = McpExtensionConfig::resolve_port(settings.mcp_server_port);
    let current_port = Rc::new(std::cell::Cell::new(port));
    let updating = ctrl.stores.settings.borrow().is_mcp_updating();

    // Card 1: MCP server toggle + Server port counter (1024..65535)
    let (port_counter, port_handle) = {
        let c = ctrl.clone();
        let cur_port = current_port.clone();
        setting_counter_control(
            i64::from(port),
            i64::from(McpExtensionConfig::MIN_PORT),
            Some(i64::from(McpExtensionConfig::MAX_PORT)),
            1,
            "",
            !updating,
            Rc::new(move |val| {
                let next_port = val.clamp(
                    i64::from(McpExtensionConfig::MIN_PORT),
                    i64::from(McpExtensionConfig::MAX_PORT),
                ) as u16;
                if next_port != cur_port.get() {
                    c.spawn_update_mcp_settings(SettingsPatch {
                        mcp_server_port: Some(next_port),
                        ..Default::default()
                    });
                }
            }),
        )
    };

    // Keep the switch row interactive during port focus-leave saves so clicking the toggle right
    // after editing the port is never swallowed; `request_toggle_mcp_server` queues it cleanly.
    let effective_enabled = ctrl.effective_mcp_server_enabled(settings.enable_mcp_server);
    let sw = gtk4::Switch::new();
    sw.add_css_class("cp-setting-switch");
    sw.set_active(effective_enabled);
    sw.set_valign(gtk4::Align::Center);
    sw.set_can_target(false);
    sw.set_focusable(false);

    let switch_state = Rc::new(std::cell::Cell::new(effective_enabled));
    let switch_row = {
        let c = ctrl.clone();
        let st = switch_state.clone();
        let sw_weak = sw.downgrade();
        setting_list_item(
            Some((CrossPasteIcon::Code, palette.icon_colors.indigo)),
            &ctrl.translate("mcp_server"),
            None,
            Some(sw.clone().upcast()),
            false,
            Some(Box::new(move || {
                let next = !st.get();
                st.set(next);
                if let Some(s) = sw_weak.upgrade() {
                    s.set_active(next);
                }
                c.request_toggle_mcp_server(next);
            })),
        )
    };

    let rows = vec![
        switch_row,
        setting_list_item(
            Some((CrossPasteIcon::Code, palette.icon_colors.indigo)),
            &ctrl.translate("mcp_server_port"),
            None,
            Some(port_counter.upcast()),
            false,
            None,
        ),
    ];
    root.append(&setting_section_card(rows, DIVIDER_INSET_NORMAL));

    // Section 2: Claude Code CLI command
    root.append(&section_header(
        &ctrl.translate("mcp_claude_config_hint"),
        16,
        None,
    ));

    let cmd_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    cmd_card.add_css_class("cp-setting-card");
    cmd_card.set_overflow(gtk4::Overflow::Hidden);

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    inner.set_margin_top(16);
    inner.set_margin_bottom(16);
    inner.set_margin_start(16);
    inner.set_margin_end(16);

    let claude_cmd = McpExtensionConfig::claude_command(port);
    let cmd_lbl = gtk4::Label::new(Some(&claude_cmd));
    cmd_lbl.add_css_class("cp-code-text");
    cmd_lbl.set_xalign(0.0);
    cmd_lbl.set_wrap(true);
    cmd_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    cmd_lbl.set_selectable(true);
    inner.append(&cmd_lbl);

    let copy_btn = gtk4::Button::with_label(&ctrl.translate("mcp_copy_config"));
    copy_btn.add_css_class("cp-dialog-filled-btn");
    copy_btn.set_halign(gtk4::Align::Start);
    {
        let c = ctrl.clone();
        copy_btn.connect_clicked(move |_| {
            c.request_copy_mcp_config();
        });
    }
    inner.append(&copy_btn);
    cmd_card.append(&inner);
    root.append(&cmd_card);

    let handle = ActiveMcpPageHandle {
        switch_widget: sw.downgrade(),
        switch_state,
        port_counter: port_handle,
        command_label: cmd_lbl.downgrade(),
        current_port,
    };

    (root.upcast(), Some(handle))
}

// ============================================================================
// OCR Settings (Kotlin `OCRContentView.kt` + macOS `OCRSettingsView` parity,
// backed by system Tesseract on Linux)
// ============================================================================

pub fn build_ocr_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    use crate::platform::ocr::{KNOWN_OCR_LANGUAGES, split_ocr_languages};

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let current_lang = ctrl.effective_ocr_language();
    let active_langs = split_ocr_languages(&current_lang);
    let ocr_env = ctrl.ocr_env.borrow().clone();

    // 1. Engine availability card + refresh row (matches Windows system OCR refresh pattern)
    let (engine_sub, status_text, status_css) = match ocr_env.as_ref() {
        None => (
            Some("…".to_owned()),
            ctrl.translate("loading"),
            "cp-cli-status-muted",
        ),
        Some(env) if env.is_available() => {
            let ver = env
                .version_line
                .clone()
                .unwrap_or_else(|| "tesseract".to_owned());
            (
                Some(ver),
                ctrl.translate("available"),
                "cp-cli-status-available",
            )
        }
        Some(_) => (
            Some("tesseract-ocr".to_owned()),
            ctrl.translate("unavailable"),
            "cp-cli-status-unavailable",
        ),
    };

    let status_lbl = gtk4::Label::new(Some(&status_text));
    status_lbl.add_css_class(status_css);
    status_lbl.set_valign(gtk4::Align::Center);

    let c_ref = ctrl.clone();
    let engine_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::DocumentScanner, palette.icon_colors.violet)),
            "Tesseract OCR",
            engine_sub.as_deref(),
            Some(status_lbl.upcast()),
            false,
            None,
        ),
        setting_list_item(
            Some((CrossPasteIcon::Refresh, palette.icon_colors.blue)),
            &ctrl.translate("refresh"),
            None,
            None,
            false,
            Some(Box::new(move || c_ref.spawn_probe_ocr())),
        ),
    ];
    root.append(&setting_section_card(engine_rows, DIVIDER_INSET_NORMAL));

    // Inline alert banners matching Kotlin `OCRContentView.kt` & macOS `OCRSettingsView`
    if active_langs.is_empty() {
        root.append(&build_inline_alert_card(
            &ctrl.translate("ocr_no_language_loaded"),
            None,
            NotificationMessageType::Warning,
            None,
        ));
    } else {
        root.append(&build_inline_alert_card(
            &ctrl.translate("ocr_language_module_order_notice"),
            None,
            NotificationMessageType::Info,
            None,
        ));
    }

    // 2. Loaded / Preferred languages in priority order (index + reorder arrows + red Remove pill)
    if !active_langs.is_empty() {
        root.append(&section_header(
            &ctrl.translate("ocr_preferred_languages"),
            16,
            None,
        ));
        let total = active_langs.len();
        let mut preferred_rows = Vec::with_capacity(total);
        for (idx, code) in active_langs.iter().enumerate() {
            let display_name = KNOWN_OCR_LANGUAGES
                .iter()
                .find(|l| l.tess_code == code)
                .map(|l| l.display_name)
                .unwrap_or(code.as_str());
            let installed = ocr_env.as_ref().is_none_or(|env| env.has_language(code));

            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.add_css_class("cp-ocr-lang-row");
            row.set_valign(gtk4::Align::Center);

            let num = gtk4::Label::new(Some(&(idx + 1).to_string()));
            num.add_css_class("cp-ocr-index-lbl");
            num.set_xalign(0.0);
            num.set_size_request(18, -1);
            row.append(&num);

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            text_col.set_hexpand(true);
            text_col.set_valign(gtk4::Align::Center);

            let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(display_name)));
            name_lbl.add_css_class("cp-ocr-lang-name-selected");
            name_lbl.set_xalign(0.0);
            name_lbl.set_single_line_mode(true);
            name_lbl.set_ellipsize(pango::EllipsizeMode::End);
            text_col.append(&name_lbl);

            let code_text = if installed {
                code.clone()
            } else {
                format!("{code} · {}", ctrl.translate("unavailable"))
            };
            let code_lbl = gtk4::Label::new(Some(&code_text));
            code_lbl.add_css_class("cp-ocr-lang-code");
            if !installed {
                code_lbl.add_css_class("cp-error-text");
            }
            code_lbl.set_xalign(0.0);
            code_lbl.set_single_line_mode(true);
            text_col.append(&code_lbl);
            row.append(&text_col);

            if total > 1 {
                let arrows = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                arrows.set_valign(gtk4::Align::Center);

                let up_btn = gtk4::Button::new();
                up_btn.add_css_class("cp-ocr-move-btn");
                up_btn.set_child(Some(&icon_image(CrossPasteIcon::KeyboardArrowUp, 16)));
                up_btn.set_sensitive(idx > 0);
                if idx > 0 {
                    let c = ctrl.clone();
                    let code_c = code.clone();
                    up_btn.connect_clicked(move |_| {
                        c.mutate_ocr_languages(|langs| {
                            if let Some(pos) = langs.iter().position(|x| x == &code_c)
                                && pos > 0
                            {
                                move_ocr_language(langs, pos, pos - 1)
                            } else {
                                langs.to_vec()
                            }
                        });
                    });
                }
                arrows.append(&up_btn);

                let down_btn = gtk4::Button::new();
                down_btn.add_css_class("cp-ocr-move-btn");
                down_btn.set_child(Some(&icon_image(CrossPasteIcon::KeyboardArrowDown, 16)));
                down_btn.set_sensitive(idx + 1 < total);
                if idx + 1 < total {
                    let c = ctrl.clone();
                    let code_c = code.clone();
                    down_btn.connect_clicked(move |_| {
                        c.mutate_ocr_languages(|langs| {
                            if let Some(pos) = langs.iter().position(|x| x == &code_c)
                                && pos + 1 < langs.len()
                            {
                                move_ocr_language(langs, pos, pos + 1)
                            } else {
                                langs.to_vec()
                            }
                        });
                    });
                }
                arrows.append(&down_btn);
                row.append(&arrows);
            }

            let rm_btn = gtk4::Button::with_label(&ctrl.translate("remove"));
            rm_btn.add_css_class("cp-ocr-pill-remove");
            rm_btn.set_valign(gtk4::Align::Center);
            {
                let c = ctrl.clone();
                let code_c = code.clone();
                rm_btn.connect_clicked(move |_| {
                    c.mutate_ocr_languages(|langs| remove_ocr_language(langs, &code_c));
                });
            }
            row.append(&rm_btn);
            preferred_rows.push(row.upcast());
        }
        root.append(&setting_section_card(preferred_rows, 16));
    }

    // 3. Available languages (unselected packs from the 10 Kotlin-supported packs + any extra installed)
    let mut available_entries: Vec<(String, String, bool)> = Vec::new();
    for lang in KNOWN_OCR_LANGUAGES {
        if active_langs.iter().any(|c| c == lang.tess_code) {
            continue;
        }
        let installed = ocr_env
            .as_ref()
            .is_some_and(|env| env.has_language(lang.tess_code));
        available_entries.push((
            lang.tess_code.to_owned(),
            lang.display_name.to_owned(),
            installed,
        ));
    }
    if let Some(ref env) = ocr_env {
        for code in &env.installed_languages {
            if !active_langs.iter().any(|c| c == code)
                && !KNOWN_OCR_LANGUAGES.iter().any(|l| l.tess_code == code)
            {
                available_entries.push((code.clone(), code.clone(), true));
            }
        }
    }
    // Sort installed packs first while preserving canonical order within each group.
    available_entries.sort_by_key(|(_, _, installed)| !installed);

    if !available_entries.is_empty() {
        root.append(&section_header(
            &ctrl.translate("ocr_available_languages"),
            16,
            None,
        ));
        let mut avail_rows = Vec::with_capacity(available_entries.len());
        for (code, display_name, installed) in available_entries {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.add_css_class("cp-ocr-lang-row");
            if !installed {
                row.add_css_class("cp-row-disabled");
            }
            row.set_valign(gtk4::Align::Center);

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            text_col.set_hexpand(true);
            text_col.set_valign(gtk4::Align::Center);

            let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&display_name)));
            name_lbl.add_css_class("cp-row-title");
            name_lbl.set_xalign(0.0);
            name_lbl.set_single_line_mode(true);
            name_lbl.set_ellipsize(pango::EllipsizeMode::End);
            text_col.append(&name_lbl);

            let code_lbl = gtk4::Label::new(Some(&code));
            code_lbl.add_css_class("cp-ocr-lang-code");
            code_lbl.set_xalign(0.0);
            code_lbl.set_single_line_mode(true);
            text_col.append(&code_lbl);
            row.append(&text_col);

            if installed {
                let add_btn = gtk4::Button::with_label(&ctrl.translate("add"));
                add_btn.add_css_class("cp-ocr-pill-add");
                add_btn.set_valign(gtk4::Align::Center);
                let c = ctrl.clone();
                let code_c = code.clone();
                add_btn.connect_clicked(move |_| {
                    c.mutate_ocr_languages(|langs| add_ocr_language(langs, &code_c));
                });
                row.append(&add_btn);
            } else {
                let unavail = gtk4::Label::new(Some(&ctrl.translate("unavailable")));
                unavail.add_css_class("cp-cli-status-muted");
                unavail.set_valign(gtk4::Align::Center);
                row.append(&unavail);
            }

            avail_rows.push(row.upcast());
        }
        root.append(&setting_section_card(avail_rows, 16));
    }

    root.upcast()
}

// ============================================================================
// CLI Tool Sub-Page (`CliToolContentView.kt` / macOS `CliToolView` / Windows `CliToolPageView`)
// ============================================================================

pub fn build_cli_tool_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let status = ctrl.cli_status.borrow().clone();
    let state = status
        .as_ref()
        .map(|s| s.state)
        .unwrap_or(CliSymlinkState::Probing);
    let is_installing = ctrl.cli_installing.get();
    let is_debug = cfg!(debug_assertions);

    // Card 1: Status / inline action row
    let trailing: Option<gtk4::Widget> = match state {
        CliSymlinkState::Installed => {
            let lbl = gtk4::Label::new(Some(&ctrl.translate("cli_tool_installed")));
            lbl.add_css_class("cp-cli-status-muted");
            lbl.set_valign(gtk4::Align::Center);
            Some(lbl.upcast())
        }
        s if CliToolPresentation::is_actionable(s) => {
            let action_key = if is_installing {
                "installing"
            } else {
                CliToolPresentation::action_key(s)
            };
            let btn = gtk4::Button::with_label(&ctrl.translate(action_key));
            btn.add_css_class("cp-cli-action-btn");
            btn.set_sensitive(!is_installing);
            btn.set_valign(gtk4::Align::Center);
            let c = ctrl.clone();
            btn.connect_clicked(move |_| c.spawn_install_cli_tool());
            Some(btn.upcast())
        }
        CliSymlinkState::BinaryMissing => {
            let lbl = gtk4::Label::new(Some(&ctrl.translate("cli_binary_missing")));
            lbl.add_css_class("cp-cli-status-unavailable");
            lbl.set_valign(gtk4::Align::Center);
            Some(lbl.upcast())
        }
        _ => None,
    };

    let status_opts = SettingRowOptions {
        is_small: false,
        title_max_lines: 1,
        title_ellipsize: pango::EllipsizeMode::End,
        subtitle_max_lines: 4,
        subtitle_ellipsize: pango::EllipsizeMode::None,
    };
    root.append(&setting_section_card(
        vec![setting_list_item_with_options(
            Some((CrossPasteIcon::Terminal, palette.icon_colors.green)),
            &ctrl.translate(CliToolPresentation::title_key(state)),
            Some(&ctrl.translate(CliToolPresentation::subtitle_key(state, is_debug))),
            trailing,
            false,
            status_opts,
            None,
        )],
        DIVIDER_INSET_NORMAL,
    ));

    // Card 2: Executable path
    root.append(&section_header(
        &ctrl.translate("executable_path"),
        16,
        None,
    ));
    let path_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    path_card.add_css_class("cp-setting-card");
    path_card.set_overflow(gtk4::Overflow::Hidden);
    let path_inner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    path_inner.set_margin_top(16);
    path_inner.set_margin_bottom(16);
    path_inner.set_margin_start(16);
    path_inner.set_margin_end(16);

    let bin_path = status
        .as_ref()
        .and_then(|s| s.binary_path.as_deref())
        .filter(|p| !p.is_empty());
    if let Some(path) = bin_path {
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(path)));
        lbl.add_css_class("cp-code-text");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_wrap_mode(pango::WrapMode::WordChar);
        lbl.set_selectable(true);
        path_inner.append(&lbl);
    } else if state == CliSymlinkState::Probing {
        let lbl = gtk4::Label::new(Some("…"));
        lbl.add_css_class("cp-code-text");
        lbl.set_xalign(0.0);
        path_inner.append(&lbl);
    } else {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("cli_binary_missing")));
        lbl.add_css_class("cp-cli-status-unavailable");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        path_inner.append(&lbl);
    }
    path_card.append(&path_inner);
    root.append(&path_card);

    // Card 3: Shell availability
    root.append(&section_header(
        &ctrl.translate("shell_availability"),
        16,
        None,
    ));
    let shells = status.map(|s| s.shells).unwrap_or_default();
    let mut sh_rows: Vec<gtk4::Widget> = Vec::new();
    if shells.is_empty() && state == CliSymlinkState::Probing {
        sh_rows.push(build_cli_shell_row("…", None, false, ""));
    } else {
        for sh in shells {
            let status_txt = ctrl.translate(if sh.available {
                "available"
            } else {
                "unavailable"
            });
            sh_rows.push(build_cli_shell_row(
                &sh.shell,
                sh.resolved_path.as_deref(),
                sh.available,
                &status_txt,
            ));
        }
    }
    if !sh_rows.is_empty() {
        root.append(&setting_section_card(sh_rows, 16));
    }

    root.upcast()
}

fn build_cli_shell_row(
    shell: &str,
    resolved_path: Option<&str>,
    available: bool,
    status_text: &str,
) -> gtk4::Widget {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.add_css_class("cp-cli-shell-row");
    row.set_valign(gtk4::Align::Center);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    col.set_valign(gtk4::Align::Center);

    let sh_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(shell)));
    sh_lbl.add_css_class("cp-cli-shell-name");
    sh_lbl.set_xalign(0.0);
    sh_lbl.set_single_line_mode(true);
    col.append(&sh_lbl);

    if let Some(path) = resolved_path
        && !path.is_empty()
    {
        let p_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(path)));
        p_lbl.add_css_class("cp-cli-shell-path");
        p_lbl.set_xalign(0.0);
        p_lbl.set_single_line_mode(true);
        p_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
        col.append(&p_lbl);
    }
    row.append(&col);

    if !status_text.is_empty() {
        let st_lbl = gtk4::Label::new(Some(status_text));
        st_lbl.add_css_class(if available {
            "cp-cli-status-available"
        } else {
            "cp-cli-status-unavailable"
        });
        st_lbl.set_valign(gtk4::Align::Center);
        row.append(&st_lbl);
    }

    row.upcast()
}

// ============================================================================
// Plugins Sub-Page (`PluginsContentView.kt` / macOS `PluginsExtensionView`
// / Windows `PluginsPageView`)
// ============================================================================

pub fn build_plugins_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let snapshot = ctrl.stores.plugins.borrow().snapshot().cloned();
    let is_reloading = ctrl.stores.plugins.borrow().is_reloading();

    let dir_path = snapshot
        .as_ref()
        .map(|s| s.plugins_directory.clone())
        .filter(|p| !p.is_empty())
        .or_else(|| {
            ctrl.lifecycle
                .active_host()
                .and_then(|h| h.plugins_directory().ok())
        })
        .unwrap_or_default();
    let dir_display = if dir_path.is_empty() {
        "—".to_owned()
    } else {
        dir_path.clone()
    };

    // Card 1: Plugin directory (full-row click with chevron) + Reload plugins (full-row click with spinner)
    let folder_row = {
        let open_ext = ctrl.callbacks.on_open_external.clone();
        let dir_c = dir_path.clone();
        setting_list_item_with_options(
            Some((CrossPasteIcon::Folder, palette.icon_colors.amber)),
            &ctrl.translate("plugin_directory"),
            Some(&dir_display),
            None,
            true,
            SettingRowOptions::path_subtitle(),
            Some(Box::new(move || {
                if !dir_c.is_empty() {
                    open_ext(&dir_c);
                }
            })),
        )
    };

    let reload_trailing: Option<gtk4::Widget> = if is_reloading {
        let sp = gtk4::Spinner::new();
        sp.set_size_request(16, 16);
        sp.set_valign(gtk4::Align::Center);
        sp.start();
        Some(sp.upcast())
    } else {
        None
    };
    let reload_row = {
        let c = ctrl.clone();
        setting_list_item(
            Some((CrossPasteIcon::Refresh, palette.icon_colors.blue)),
            &ctrl.translate("plugin_reload"),
            Some(&ctrl.translate("plugin_reload_desc")),
            reload_trailing,
            false,
            Some(Box::new(move || c.spawn_reload_plugins())),
        )
    };

    root.append(&setting_section_card(
        vec![folder_row, reload_row],
        DIVIDER_INSET_NORMAL,
    ));

    // Card 2: Installed plugins list
    root.append(&section_header(
        &ctrl.translate("installed_plugins"),
        16,
        None,
    ));
    let plugins = snapshot.map(|s| s.plugins).unwrap_or_default();
    if plugins.is_empty() {
        let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        empty_card.add_css_class("cp-setting-card");
        let lbl = gtk4::Label::new(Some(&ctrl.translate("no_plugins_found")));
        lbl.add_css_class("cp-plugins-empty-lbl");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_margin_top(16);
        lbl.set_margin_bottom(16);
        lbl.set_margin_start(16);
        lbl.set_margin_end(16);
        empty_card.append(&lbl);
        root.append(&empty_card);
    } else {
        let mut rows = Vec::with_capacity(plugins.len());
        for plugin in plugins {
            rows.push(build_plugin_row(ctrl, plugin));
        }
        root.append(&setting_section_card(rows, DIVIDER_INSET_NORMAL));
    }

    root.upcast()
}

fn build_plugin_row(ctrl: &Rc<MainWindowController>, plugin: PluginItemViewModel) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let toggleable = plugin.toggleable && plugin.id.is_some();

    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    inner.set_hexpand(true);
    inner.set_valign(gtk4::Align::Center);

    inner.append(&icon_badge(
        CrossPasteIcon::Extension,
        palette.icon_colors.purple,
    ));

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    col.set_hexpand(true);
    col.set_valign(gtk4::Align::Center);

    let title = gtk4::Label::new(Some(&sanitize_for_gtk_label(&plugin.display_name)));
    title.add_css_class("cp-row-title");
    if !toggleable {
        title.add_css_class("cp-plugin-disabled-text");
    }
    title.set_xalign(0.0);
    title.set_single_line_mode(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&title);

    let sub = gtk4::Label::new(Some(&sanitize_for_gtk_label(&plugin.status_text)));
    sub.add_css_class("cp-row-subtitle");
    if plugin.has_error_status {
        sub.add_css_class("cp-error-text");
    } else if !toggleable {
        sub.add_css_class("cp-plugin-disabled-text");
    }
    sub.set_xalign(0.0);
    sub.set_wrap(true);
    sub.set_wrap_mode(pango::WrapMode::WordChar);
    sub.set_lines(2);
    sub.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&sub);
    inner.append(&col);

    let sw = gtk4::Switch::new();
    sw.add_css_class("cp-setting-switch");
    sw.add_css_class("cp-setting-switch-small");
    sw.set_active(plugin.enabled);
    sw.set_sensitive(toggleable);
    sw.set_valign(gtk4::Align::Center);
    sw.set_can_target(false);
    sw.set_focusable(false);
    inner.append(&sw);

    if toggleable {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-setting-row");
        btn.add_css_class("cp-plugin-row");
        btn.set_hexpand(true);
        btn.set_child(Some(&inner));
        let c = ctrl.clone();
        let plg = plugin.clone();
        btn.connect_clicked(move |_| {
            if plg.enabled {
                c.spawn_set_plugin_enabled(plg.directory_path.clone(), false, None);
            } else {
                // Enabling a plugin requires explicit user consent matching Kotlin `PluginsContentView.kt`.
                c.open_app_modal(ActiveAppModal::EnablePlugin(plg.clone()));
            }
        });
        btn.upcast()
    } else {
        inner.add_css_class("cp-setting-row");
        inner.add_css_class("cp-plugin-row");
        inner.upcast()
    }
}

/// Builds the centered in-window `EnablePluginDialog` matching Kotlin `PluginsContentView.kt`,
/// macOS `PluginsExtensionView.enablePluginDialog`, and Windows `PluginsModalOverlay` (360 px).
pub fn build_enable_plugin_consent_modal(
    ctrl: &Rc<MainWindowController>,
    plugin: &PluginItemViewModel,
) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title = gtk4::Label::new(Some(&ctrl.translate_arg(
        "enable_plugin_title",
        "name",
        &plugin.display_name,
    )));
    title.add_css_class("cp-dialog-title-sm");
    title.set_xalign(0.0);
    title.set_wrap(true);
    stack.append(&title);

    let body_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    let warn_lbl = gtk4::Label::new(Some(&ctrl.translate("enable_plugin_warning")));
    warn_lbl.add_css_class("cp-dialog-desc");
    warn_lbl.set_xalign(0.0);
    warn_lbl.set_wrap(true);
    body_box.append(&warn_lbl);

    let meta_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&format_plugin_metadata_line(
        plugin,
    ))));
    meta_lbl.add_css_class("cp-plugin-consent-detail");
    meta_lbl.set_xalign(0.0);
    meta_lbl.set_wrap(true);
    body_box.append(&meta_lbl);

    let hosts_text = if plugin.hosts.is_empty() {
        ctrl.translate("plugin_no_declared_hosts")
    } else {
        ctrl.translate_arg("plugin_declared_hosts", "hosts", &plugin.hosts.join(", "))
    };
    let hosts_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&hosts_text)));
    hosts_lbl.add_css_class("cp-plugin-consent-detail");
    hosts_lbl.set_xalign(0.0);
    hosts_lbl.set_wrap(true);
    body_box.append(&hosts_lbl);

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(220)
        .propagate_natural_height(true)
        .build();
    scroll.set_child(Some(&body_box));
    stack.append(&scroll);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let enable_btn = gtk4::Button::with_label(&ctrl.translate("enable"));
    enable_btn.add_css_class("cp-dialog-filled-btn");
    {
        let c = ctrl.clone();
        let directory_path = plugin.directory_path.clone();
        let approval = plugin
            .id
            .clone()
            .zip(plugin.version.clone())
            .map(|(id, version)| PluginEnableApproval {
                id,
                version,
                paste_types: plugin.paste_types.clone(),
                hosts: plugin.hosts.clone(),
            });
        enable_btn.connect_clicked(move |_| {
            c.close_app_modal();
            c.spawn_set_plugin_enabled(directory_path.clone(), true, approval.clone());
        });
    }

    actions.append(&cancel_btn);
    actions.append(&enable_btn);
    stack.append(&actions);

    let cancel_weak = cancel_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = cancel_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 360).upcast()
}

// ============================================================================
// Notification Center Page (`NotificationCenterContentView.kt` / macOS
// `NotificationCenterView` / Windows `NotificationCenterPageView`)
// ============================================================================

#[derive(Clone)]
struct RenderedNotificationEntry {
    id: String,
    title: String,
    message: Option<String>,
    message_type: NotificationMessageType,
    time_label: glib::WeakRef<gtk4::Label>,
}

/// Weak handles to mounted Notification Center relative-time labels so 1s / 30s timer ticks
/// update timestamps in place without rebuilding the page or dropping keyboard focus, while
/// content/locale changes fall back to a full rebuild.
#[derive(Clone)]
pub struct ActiveNotificationCenterHandle {
    entries: Vec<RenderedNotificationEntry>,
}

impl ActiveNotificationCenterHandle {
    pub fn update_relative_times(&self, entries: &[SavedNotificationViewModel]) -> bool {
        if entries.len() != self.entries.len() {
            return false;
        }
        for (rendered, entry) in self.entries.iter().zip(entries.iter()) {
            if rendered.id != entry.id
                || rendered.title != entry.title
                || rendered.message != entry.message
                || rendered.message_type != entry.message_type
            {
                return false;
            }
            let Some(lbl) = rendered.time_label.upgrade() else {
                return false;
            };
            let next_text = sanitize_for_gtk_label(&entry.relative_time);
            if lbl.text().as_str() != next_text {
                lbl.set_text(&next_text);
            }
        }
        true
    }
}

pub fn build_notification_center_page(
    ctrl: &Rc<MainWindowController>,
) -> (gtk4::Widget, Option<ActiveNotificationCenterHandle>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let (snap, loaded, load_failed, clear_failed, is_clearing) = {
        let store = ctrl.stores.notifications.borrow();
        let snap = store.saved_notifications().cloned();
        let loaded = store.is_loaded() || snap.as_ref().is_some_and(|s| s.loaded);
        (
            snap,
            loaded,
            store.has_load_failed(),
            store.has_clear_failed(),
            store.is_clearing(),
        )
    };
    let entries = snap.as_ref().map(|s| s.entries.clone()).unwrap_or_default();
    let has_entries = !entries.is_empty();

    let clear_btn = gtk4::Button::with_label(&ctrl.translate("notification_center_clear_all"));
    clear_btn.add_css_class("cp-notif-header-btn");
    clear_btn.set_sensitive(has_entries && !is_clearing);
    {
        let c = ctrl.clone();
        clear_btn.connect_clicked(move |_| {
            c.open_app_modal(ActiveAppModal::ClearSavedNotifications);
        });
    }
    root.append(&section_header(
        &ctrl.translate("notification_center"),
        4,
        Some(clear_btn.upcast_ref()),
    ));

    if !loaded && load_failed {
        root.append(&build_inline_alert_card(
            &ctrl.translate("notification_center_load_failed"),
            None,
            NotificationMessageType::Error,
            None,
        ));
        let retry_btn = gtk4::Button::with_label(&ctrl.translate("retry"));
        retry_btn.add_css_class("cp-notif-header-btn");
        retry_btn.set_halign(gtk4::Align::Start);
        let c = ctrl.clone();
        retry_btn.connect_clicked(move |_| c.spawn_load_saved_notifications());
        root.append(&retry_btn);
    }

    if clear_failed {
        root.append(&build_inline_alert_card(
            &ctrl.translate("notification_center_clear_failed"),
            None,
            NotificationMessageType::Error,
            None,
        ));
    }

    let mut handle = None;
    if !loaded && !load_failed {
        let bar = gtk4::ProgressBar::new();
        bar.add_css_class("cp-transfer-progress");
        bar.set_margin_top(12);
        bar.set_margin_bottom(12);
        bar.set_fraction(0.35);
        let bar_weak = bar.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
            let Some(b) = bar_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            b.pulse();
            glib::ControlFlow::Continue
        });
        root.append(&bar);
    } else if entries.is_empty() {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("notification_center_empty")));
        lbl.add_css_class("cp-notif-empty-lbl");
        lbl.set_xalign(0.0);
        lbl.set_margin_top(8);
        lbl.set_margin_start(8);
        root.append(&lbl);
    } else {
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let mut rendered_entries = Vec::with_capacity(entries.len());
        for entry in entries {
            let item_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);

            let rel = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.relative_time)));
            rel.add_css_class("cp-notif-time-lbl");
            rel.set_xalign(0.0);
            rel.set_margin_start(8);
            rel.set_margin_end(8);
            rendered_entries.push(RenderedNotificationEntry {
                id: entry.id.clone(),
                title: entry.title.clone(),
                message: entry.message.clone(),
                message_type: entry.message_type,
                time_label: rel.downgrade(),
            });
            item_box.append(&rel);

            let (icon, icon_argb) = match entry.message_type {
                NotificationMessageType::Info => (CrossPasteIcon::InfoFilled, palette.info.color),
                NotificationMessageType::Success => {
                    (CrossPasteIcon::CheckCircleFilled, palette.success.color)
                }
                NotificationMessageType::Warning => {
                    (CrossPasteIcon::WarningFilled, palette.warning.color)
                }
                NotificationMessageType::Error => {
                    (CrossPasteIcon::ErrorFilled, palette.scheme.error)
                }
            };
            let has_message = entry.message.as_deref().is_some_and(|m| !m.is_empty());

            let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            card.add_css_class("cp-setting-card");
            card.add_css_class("cp-notif-entry-card");

            let ic = icon_image(icon, 18);
            let ic_css = format_css_u32(icon_argb);
            apply_inline_css(&ic, &format!("image {{ color: {ic_css}; }}"));
            ic.set_valign(if has_message {
                gtk4::Align::Start
            } else {
                gtk4::Align::Center
            });
            if has_message {
                ic.set_margin_top(2);
            }
            card.append(&ic);

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            text_col.set_hexpand(true);

            let t = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.title)));
            t.add_css_class("cp-notif-entry-title");
            t.set_xalign(0.0);
            t.set_wrap(true);
            t.set_wrap_mode(pango::WrapMode::WordChar);
            text_col.append(&t);

            if let Some(msg) = &entry.message
                && !msg.is_empty()
            {
                let m = gtk4::Label::new(Some(&sanitize_for_gtk_label(msg)));
                m.add_css_class("cp-notif-entry-msg");
                m.set_xalign(0.0);
                m.set_wrap(true);
                m.set_wrap_mode(pango::WrapMode::WordChar);
                text_col.append(&m);
            }

            card.append(&text_col);
            item_box.append(&card);
            list.append(&item_box);
        }
        root.append(&list);
        handle = Some(ActiveNotificationCenterHandle {
            entries: rendered_entries,
        });
    }

    (root.upcast(), handle)
}

/// Builds the centered in-window confirmation modal for clearing all saved notifications
/// (matching macOS `NotificationCenterView.clearConfirmOverlay` & Windows `UpdateAndNotificationModalOverlay`).
pub fn build_clear_notifications_modal(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title = gtk4::Label::new(Some(&ctrl.translate("notification_center_clear_all")));
    title.add_css_class("cp-dialog-title-sm");
    title.set_xalign(0.0);
    stack.append(&title);

    let body = gtk4::Label::new(Some(&ctrl.translate("notification_center_clear_confirm")));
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
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let clear_btn = gtk4::Button::with_label(&ctrl.translate("notification_center_clear_all"));
    clear_btn.add_css_class("cp-dialog-error-btn");
    {
        let c = ctrl.clone();
        clear_btn.connect_clicked(move |_| {
            c.close_app_modal();
            c.spawn_clear_saved_notifications();
        });
    }

    actions.append(&cancel_btn);
    actions.append(&clear_btn);
    stack.append(&actions);

    let cancel_weak = cancel_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = cancel_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 340).upcast()
}

// ============================================================================
// Change Log Page (`ChangeLogContentView.kt` / macOS `ChangeLogView`
// / Windows `ChangeLogPageView`)
// ============================================================================

pub fn build_changelog_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    root.set_margin_bottom(8);

    if let Some(eval) = ctrl.stores.update_check.borrow().latest_update().cloned()
        && eval.has_update
    {
        let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        banner.add_css_class("cp-changelog-update-banner");

        let title = gtk4::Label::new(Some(&format!(
            "{} v{}",
            ctrl.translate("update_available"),
            sanitize_for_gtk_label(&eval.latest_version)
        )));
        title.add_css_class("cp-changelog-update-title");
        title.set_xalign(0.0);
        title.set_wrap(true);
        banner.append(&title);

        let dl_btn = gtk4::Button::with_label(&ctrl.translate("update_download"));
        dl_btn.add_css_class("cp-dialog-filled-btn");
        dl_btn.set_halign(gtk4::Align::Start);
        let open_ext = ctrl.callbacks.on_open_external.clone();
        let url = eval.release_url;
        dl_btn.connect_clicked(move |_| open_ext(&url));
        banner.append(&dl_btn);

        root.append(&banner);
    }

    let entries = ctrl
        .lifecycle
        .active_host()
        .map(|h| h.load_changelog_entries())
        .unwrap_or_else(|| {
            crosspaste_ui_core::load_changelog_entries(ctrl.stores.locale.borrow().locale_code())
        });
    let current_ver = ctrl
        .stores
        .settings
        .borrow()
        .snapshot()
        .map(|s| s.app_version.clone())
        .unwrap_or_default();

    let selection = select_changelog_entries(&entries, &current_ver);
    let primary = selection.primary;
    let remaining = selection.remaining;
    if let Some(entry) = primary {
        root.append(&build_changelog_entry_section(ctrl, &entry));

        let expanded = ctrl.changelog_expanded.get();
        if expanded {
            for entry in &remaining {
                root.append(&row_divider(0));
                root.append(&build_changelog_entry_section(ctrl, entry));
            }
        }

        if !remaining.is_empty() {
            let toggle_key = if expanded {
                "changelog_show_less"
            } else {
                "changelog_view_full"
            };
            let toggle_btn = gtk4::Button::with_label(&ctrl.translate(toggle_key));
            toggle_btn.add_css_class("cp-changelog-toggle-btn");
            toggle_btn.set_halign(gtk4::Align::Start);
            {
                let c = ctrl.clone();
                toggle_btn.connect_clicked(move |_| {
                    c.changelog_expanded.set(!c.changelog_expanded.get());
                    c.render_content();
                });
            }
            root.append(&toggle_btn);
        }
    } else {
        let empty = gtk4::Label::new(Some(&ctrl.translate("change_log_desc")));
        empty.add_css_class("cp-muted");
        empty.set_halign(gtk4::Align::Center);
        empty.set_margin_top(48);
        empty.set_margin_bottom(48);
        root.append(&empty);
    }

    root.upcast()
}

fn build_changelog_entry_section(
    ctrl: &Rc<MainWindowController>,
    entry: &crosspaste_ui_core::ChangelogEntry,
) -> gtk4::Box {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ver = gtk4::Label::new(Some(&format!(
        "v{}",
        sanitize_for_gtk_label(&entry.version)
    )));
    ver.add_css_class("cp-changelog-version");
    ver.set_xalign(0.0);
    ver.set_valign(gtk4::Align::Baseline);
    header.append(&ver);

    let date = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.date)));
    date.add_css_class("cp-changelog-date");
    date.set_valign(gtk4::Align::Baseline);
    header.append(&date);
    section.append(&header);

    for line in &entry.body {
        match parse_changelog_line(line) {
            ChangelogLineKind::Blank => {
                let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                spacer.set_size_request(-1, 6);
                section.append(&spacer);
            }
            ChangelogLineKind::Heading { text: heading } => {
                let lbl = build_changelog_inline_label(ctrl, &heading, "cp-changelog-heading");
                section.append(&lbl);
            }
            ChangelogLineKind::Bullet { text: content } => {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let dot = gtk4::Label::new(Some("•"));
                dot.add_css_class("cp-changelog-body");
                dot.set_valign(gtk4::Align::Start);
                row.append(&dot);

                let lbl = build_changelog_inline_label(ctrl, &content, "cp-changelog-body");
                lbl.set_hexpand(true);
                row.append(&lbl);
                section.append(&row);
            }
            ChangelogLineKind::Body { text } => {
                let lbl = build_changelog_inline_label(ctrl, &text, "cp-changelog-body");
                lbl.set_margin_start(10);
                section.append(&lbl);
            }
        }
    }

    section
}

fn build_changelog_inline_label(
    ctrl: &Rc<MainWindowController>,
    text: &str,
    css_class: &str,
) -> gtk4::Label {
    let markup = build_changelog_pango_markup(text);
    let lbl = gtk4::Label::new(None);
    lbl.add_css_class(css_class);
    lbl.set_markup(&markup);
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    lbl.set_wrap_mode(pango::WrapMode::WordChar);
    let open_ext = ctrl.callbacks.on_open_external.clone();
    lbl.connect_activate_link(move |_, uri| {
        open_ext(uri);
        glib::Propagation::Stop
    });
    lbl
}

fn build_changelog_pango_markup(line: &str) -> String {
    let mut out = String::new();
    for seg in parse_changelog_inline(line) {
        match seg {
            ChangelogInlineSegment::Text { value: t } => {
                out.push_str(&glib::markup_escape_text(&sanitize_for_gtk_label(&t)));
            }
            ChangelogInlineSegment::Bold { value: b } => {
                out.push_str("<b>");
                out.push_str(&glib::markup_escape_text(&sanitize_for_gtk_label(&b)));
                out.push_str("</b>");
            }
            ChangelogInlineSegment::Link { url, display } => {
                let u = glib::markup_escape_text(&url);
                let d = glib::markup_escape_text(&sanitize_for_gtk_label(&display));
                out.push_str(&format!("<a href=\"{u}\">{d}</a>"));
            }
        }
    }
    out
}

// ============================================================================
// About Page (1:1 Kotlin AboutContentView.kt / macOS / Windows parity)
// ============================================================================

pub fn build_about_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    // Mirror macOS `AboutSettingsView` (`VStack(spacing: 0)`) and Windows `BuildAboutView`
    // compact spacing so all sections (brand, resources, support, footer) fit cleanly inside
    // the default 636 px content pane without vertical scrolling, while retaining the outer
    // `PolicyType::Automatic` ScrolledWindow fallback for clamped short screens.
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let palette = ctrl.palette.get();
    let settings = ctrl.stores.settings.borrow().snapshot().cloned();
    let debug_mode = settings.as_ref().is_some_and(|s| s.enable_debug_mode);
    let version = settings
        .as_ref()
        .map(|s| s.app_version.clone())
        .or_else(|| {
            ctrl.lifecycle
                .active_host()
                .map(|h| h.app_version().to_owned())
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

    // Brand section
    let brand = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    brand.set_halign(gtk4::Align::Center);
    brand.set_margin_top(6);
    brand.set_margin_bottom(12);

    let on_debug_toggle: Rc<dyn Fn()> = {
        let c = ctrl.clone();
        Rc::new(move || {
            let next_debug = !c
                .stores
                .settings
                .borrow()
                .snapshot()
                .is_some_and(|s| s.enable_debug_mode);
            c.update_settings_patch(SettingsPatch {
                enable_debug_mode: Some(next_debug),
                ..Default::default()
            });
        })
    };
    let logo = build_animated_crosspaste_logo(palette.brand_gradient, 64, Some(on_debug_toggle));
    brand.append(&logo);

    let name_lbl = gtk4::Label::new(Some(if debug_mode {
        "CrossPaste [Debug]"
    } else {
        "CrossPaste"
    }));
    name_lbl.add_css_class("cp-about-title");
    name_lbl.set_margin_top(8);
    brand.append(&name_lbl);

    let ver_lbl = gtk4::Label::new(Some(&format!("Version {version}")));
    ver_lbl.add_css_class("cp-about-version");
    ver_lbl.set_margin_top(2);
    brand.append(&ver_lbl);

    // Social circles (GitHub, X, Website) — sized & styled to match macOS/Windows.
    let social_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    social_row.set_halign(gtk4::Align::Center);
    social_row.set_margin_top(10);

    let web_url = CrossPasteWebUrl::web_url(ctrl.stores.locale.borrow().locale_code(), "");
    let official_website_label = ctrl.translate("official_website");
    let socials = [
        (
            CrossPasteIcon::BrandGithub,
            18,
            "GitHub".to_owned(),
            CrossPasteWebUrl::GITHUB_URL.to_owned(),
        ),
        (
            CrossPasteIcon::BrandX,
            14,
            "X".to_owned(),
            CrossPasteWebUrl::TWITTER_URL.to_owned(),
        ),
        (
            CrossPasteIcon::Language,
            18,
            official_website_label.clone(),
            web_url.clone(),
        ),
    ];
    for (ic, icon_px, label, url) in socials {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-social-circle");
        btn.set_size_request(36, 36);
        btn.set_halign(gtk4::Align::Center);
        btn.set_valign(gtk4::Align::Center);
        btn.set_tooltip_text(Some(&label));
        btn.update_property(&[gtk4::accessible::Property::Label(&label)]);
        let img = icon_image(ic, icon_px);
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        btn.set_child(Some(&img));
        let open_ext = ctrl.callbacks.on_open_external.clone();
        btn.connect_clicked(move |_| open_ext(&url));
        social_row.append(&btn);
    }
    brand.append(&social_row);
    root.append(&brand);

    // Resources section
    let res_header = section_header(&ctrl.translate("resources"), 0, None);
    res_header.set_margin_bottom(6);
    root.append(&res_header);

    let open_web = ctrl.callbacks.on_open_external.clone();
    let web_url_c = web_url;
    let open_tut = ctrl.callbacks.on_open_external.clone();
    let tut_url = CrossPasteWebUrl::tutorial_url(ctrl.stores.locale.borrow().locale_code());
    let c_cl = ctrl.clone();
    let res_rows = vec![
        about_nav_row(
            CrossPasteIcon::Language,
            palette.icon_colors.blue,
            &official_website_label,
            &ctrl.translate("official_website_desc"),
            Box::new(move || open_web(&web_url_c)),
        ),
        about_nav_row(
            CrossPasteIcon::School,
            palette.icon_colors.green,
            &ctrl.translate("getting_started"),
            &ctrl.translate("getting_started_desc"),
            Box::new(move || open_tut(&tut_url)),
        ),
        about_nav_row(
            CrossPasteIcon::AutoAwesome,
            palette.icon_colors.purple,
            &ctrl.translate("change_log"),
            &ctrl.translate("change_log_desc"),
            Box::new(move || c_cl.navigate_and_clear_stack(MainWindowRoute::ChangeLog, None)),
        ),
    ];
    root.append(&setting_section_card(res_rows, DIVIDER_INSET_NORMAL));

    // Support section
    let sup_header = section_header(&ctrl.translate("support"), 12, None);
    sup_header.set_margin_bottom(6);
    root.append(&sup_header);

    let open_issue = ctrl.callbacks.on_open_external.clone();
    let open_mail = ctrl.callbacks.on_open_external.clone();
    let sup_rows = vec![
        about_nav_row(
            CrossPasteIcon::Feedback,
            palette.icon_colors.amber,
            &ctrl.translate("feedback"),
            &ctrl.translate("feedback_desc"),
            Box::new(move || open_issue(CrossPasteWebUrl::ISSUE_TRACKER_URL)),
        ),
        about_nav_row(
            CrossPasteIcon::Mail,
            palette.icon_colors.cyan,
            &ctrl.translate("contact_us"),
            &ctrl.translate("contact_us_desc"),
            Box::new(move || open_mail(&CrossPasteWebUrl::support_mailto_url())),
        ),
    ];
    root.append(&setting_section_card(sup_rows, DIVIDER_INSET_NORMAL));

    // Footer
    let footer = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    footer.set_halign(gtk4::Align::Center);
    footer.set_margin_top(12);
    footer.set_margin_bottom(0);

    let made_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    made_row.set_halign(gtk4::Align::Center);
    made_row.set_valign(gtk4::Align::Center);

    let made_prefix = gtk4::Label::new(Some("Made with"));
    made_prefix.add_css_class("cp-about-footer-text");
    let heart_icon = icon_image(CrossPasteIcon::Favorite, 12);
    heart_icon.add_css_class("cp-about-heart");
    heart_icon.set_valign(gtk4::Align::Center);
    let made_suffix = gtk4::Label::new(Some("by CrossPaste Team"));
    made_suffix.add_css_class("cp-about-footer-text");

    made_row.append(&made_prefix);
    made_row.append(&heart_icon);
    made_row.append(&made_suffix);
    footer.append(&made_row);

    let copy = gtk4::Label::new(Some("© 2024 Compile Future"));
    copy.add_css_class("cp-about-footer-text");
    footer.append(&copy);
    root.append(&footer);

    root.upcast()
}

fn about_nav_row(
    icon: CrossPasteIcon,
    icon_color: crosspaste_ui_core::IconColorPair,
    title: &str,
    subtitle: &str,
    on_click: Box<dyn Fn()>,
) -> gtk4::Widget {
    let row = setting_list_item_with_options(
        Some((icon, icon_color)),
        title,
        Some(subtitle),
        None,
        true,
        SettingRowOptions::single_line_subtitle(),
        Some(on_click),
    );
    row.add_css_class("cp-about-row");
    row
}

// ============================================================================
// Share Page (1:1 Kotlin `ShareContentView.kt` / macOS `ShareRouteView`
// / Windows `BuildShareView`)
// ============================================================================

pub fn build_share_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 32);
    root.set_valign(gtk4::Align::Start);
    root.set_vexpand(false);
    // Outer `content_container` already provides 16px horizontal and 16px bottom margins
    // (0px top). Add 16px horizontal, 32px top, and 16px bottom to reach exact 32px
    // (`xxLarge`) outer padding on all sides matching Kotlin `ShareScreen`, macOS
    // `ShareRouteView`, and Windows `BuildShareView`.
    root.set_margin_start(16);
    root.set_margin_end(16);
    root.set_margin_top(32);
    root.set_margin_bottom(16);

    let palette = ctrl.palette.get();
    let locale = ctrl.stores.locale.borrow().locale_code().to_owned();
    let download_url = CrossPasteWebUrl::download_url(&locale);
    let share_title = ctrl.translate("share_title");
    let share_content = ctrl.translate("share_content");
    let share_text = format!("{share_content}\n{download_url}");

    // 1. Share text preview card (`SettingSectionCard` + `padding(16)` + top-trailing 24px primary Share icon)
    let text_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    text_card.add_css_class("cp-setting-card");
    text_card.set_overflow(gtk4::Overflow::Hidden);
    text_card.set_valign(gtk4::Align::Start);
    text_card.set_vexpand(false);

    let preview_overlay = gtk4::Overlay::new();
    preview_overlay.set_margin_top(16);
    preview_overlay.set_margin_bottom(16);
    preview_overlay.set_margin_start(16);
    preview_overlay.set_margin_end(16);

    let sanitized_share_text = sanitize_for_gtk_label(&share_text);
    let text_lbl = gtk4::Label::new(Some(&sanitized_share_text));
    text_lbl.add_css_class("cp-share-preview-text");
    text_lbl.set_xalign(0.0);
    text_lbl.set_yalign(0.0);
    text_lbl.set_wrap(true);
    text_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    text_lbl.set_selectable(true);
    // Clear any initial selection while keeping the label focusable so dragging to select text
    // focuses the label and allows Ctrl+C copying (initial route focus is placed on the sidebar).
    text_lbl.select_region(0, 0);
    text_lbl.set_hexpand(true);
    text_lbl.set_margin_end(32);
    preview_overlay.set_child(Some(&text_lbl));

    let share_ic = icon_image(CrossPasteIcon::Share, 24);
    let primary_css = format_css_u32(palette.scheme.primary);
    apply_inline_css(&share_ic, &format!("image {{ color: {primary_css}; }}"));
    share_ic.set_halign(gtk4::Align::End);
    share_ic.set_valign(gtk4::Align::Start);
    share_ic.set_can_target(false);
    preview_overlay.add_overlay(&share_ic);

    text_card.append(&preview_overlay);
    root.append(&text_card);

    // 2. 4x2 Share platforms grid card (`60×60` 16px rounded pastel tiles, 32px icons,
    //    24px row spacing, 16px column spacing matching Kotlin/macOS/Windows 1:1)
    let grid_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    grid_card.add_css_class("cp-setting-card");
    grid_card.set_overflow(gtk4::Overflow::Hidden);
    grid_card.set_valign(gtk4::Align::Start);
    grid_card.set_vexpand(false);

    let grid = gtk4::Grid::new();
    grid.set_row_spacing(24);
    grid.set_column_spacing(16);
    grid.set_column_homogeneous(true);
    grid.set_valign(gtk4::Align::Start);
    grid.set_vexpand(false);
    grid.set_margin_top(16);
    grid.set_margin_bottom(16);
    grid.set_margin_start(16);
    grid.set_margin_end(16);

    for (idx, platform) in SharePlatform::ALL.iter().enumerate() {
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;
        let bg_argb = platform.badge_background_argb();
        let tint_argb = platform.icon_tint_argb();

        let btn = gtk4::Button::new();
        btn.add_css_class("cp-share-tile-btn");
        btn.set_hexpand(true);
        btn.set_vexpand(false);
        btn.set_valign(gtk4::Align::Start);
        btn.set_cursor_from_name(Some("pointer"));
        btn.update_property(&[gtk4::accessible::Property::Label(platform.name())]);

        let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        tile.set_halign(gtk4::Align::Center);
        tile.set_valign(gtk4::Align::Center);
        tile.set_vexpand(false);

        let icon_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        icon_box.add_css_class("cp-share-tile-badge");
        icon_box.set_size_request(60, 60);
        icon_box.set_halign(gtk4::Align::Center);
        icon_box.set_valign(gtk4::Align::Center);
        icon_box.set_hexpand(false);
        icon_box.set_vexpand(false);
        let bg_css = format_css_u32(bg_argb);
        let tile_css = if let Some(fg_argb) = tint_argb {
            let fg_css = format_css_u32(fg_argb);
            format!(
                "box {{ background-color: {bg_css}; color: {fg_css}; min-width: 60px; min-height: 60px; border-radius: 16px; }}"
            )
        } else {
            format!(
                "box {{ background-color: {bg_css}; min-width: 60px; min-height: 60px; border-radius: 16px; }}"
            )
        };
        apply_inline_css(&icon_box, &tile_css);

        let img = icon_image(platform.icon(), 32);
        if let Some(fg_argb) = tint_argb {
            let fg_css = format_css_u32(fg_argb);
            apply_inline_css(&img, &format!("image {{ color: {fg_css}; }}"));
        }
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        img.set_hexpand(true);
        img.set_vexpand(false);
        icon_box.append(&img);
        tile.append(&icon_box);

        let lbl = gtk4::Label::new(Some(platform.name()));
        lbl.add_css_class("cp-share-tile-label");
        lbl.set_halign(gtk4::Align::Center);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        tile.append(&lbl);

        btn.set_child(Some(&tile));
        {
            let c = ctrl.clone();
            let plat = *platform;
            let title_c = share_title.clone();
            let content_c = share_content.clone();
            let url_c = download_url.clone();
            btn.connect_clicked(move |_| {
                c.trigger_share_platform(plat, title_c.clone(), content_c.clone(), url_c.clone());
            });
        }
        grid.attach(&btn, col, row, 1, 1);
    }

    grid_card.append(&grid);
    root.append(&grid_card);

    root.upcast()
}
