//! Device list cards, sync-state badges, searching/empty cards, and device detail sections.

use super::*;

// ============================================================================
// Sync State Visual Resolution (`DeviceStateView.kt` 1:1)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct SyncStateTagStyle {
    label_key: &'static str,
    tag_css: &'static str,
    action_circle_css: &'static str,
    icon: CrossPasteIcon,
}

#[derive(Debug, Clone, Copy)]
struct SyncStateVisual {
    icon_argb: u32,
    tag: SyncStateTagStyle,
}

impl SyncStateVisual {
    fn resolve(device: &PairedDeviceViewModel, connecting: bool, palette: &ThemePalette) -> Self {
        if connecting {
            return Self {
                icon_argb: palette.scheme.primary,
                tag: SyncStateTagStyle {
                    label_key: "sync_status_connecting",
                    tag_css: "cp-sync-tag-connecting",
                    action_circle_css: "cp-circle-connecting",
                    icon: CrossPasteIcon::Autorenew,
                },
            };
        }

        match device.connect_state {
            DeviceConnectState::Connected => {
                if device.allow_send && device.allow_receive {
                    Self {
                        icon_argb: palette.success.color,
                        tag: SyncStateTagStyle {
                            label_key: "sync_status_synced",
                            tag_css: "cp-sync-tag-synced",
                            action_circle_css: "cp-circle-primary",
                            icon: CrossPasteIcon::SyncAlt,
                        },
                    }
                } else if device.allow_send {
                    Self {
                        icon_argb: palette.info.color,
                        tag: SyncStateTagStyle {
                            label_key: "sync_status_outgoing_only",
                            tag_css: "cp-sync-tag-info",
                            action_circle_css: "cp-circle-primary",
                            icon: CrossPasteIcon::ArrowForward,
                        },
                    }
                } else if device.allow_receive {
                    Self {
                        icon_argb: palette.info.color,
                        tag: SyncStateTagStyle {
                            label_key: "sync_status_incoming_only",
                            tag_css: "cp-sync-tag-info",
                            action_circle_css: "cp-circle-primary",
                            icon: CrossPasteIcon::ArrowBack,
                        },
                    }
                } else {
                    Self {
                        icon_argb: palette.neutral.color,
                        tag: SyncStateTagStyle {
                            label_key: "sync_status_paused",
                            tag_css: "cp-sync-tag-paused",
                            action_circle_css: "cp-circle-primary",
                            icon: CrossPasteIcon::Pause,
                        },
                    }
                }
            }
            DeviceConnectState::Disconnected => Self {
                icon_argb: palette.scheme.error,
                tag: SyncStateTagStyle {
                    label_key: "sync_status_disconnected",
                    tag_css: "cp-sync-tag-disconnected",
                    action_circle_css: "cp-circle-error",
                    icon: CrossPasteIcon::LinkOff,
                },
            },
            DeviceConnectState::Unmatched => Self {
                icon_argb: palette.warning.color,
                tag: SyncStateTagStyle {
                    label_key: "sync_status_unmatched",
                    tag_css: "cp-sync-tag-warning",
                    action_circle_css: "cp-circle-primary",
                    icon: CrossPasteIcon::Warning,
                },
            },
            DeviceConnectState::Unverified => Self {
                icon_argb: palette.info.color,
                tag: SyncStateTagStyle {
                    label_key: "sync_status_unverified",
                    tag_css: "cp-sync-tag-warning",
                    action_circle_css: "cp-circle-primary",
                    icon: CrossPasteIcon::Shield,
                },
            },
            DeviceConnectState::Incompatible => Self {
                icon_argb: palette.scheme.error,
                tag: SyncStateTagStyle {
                    label_key: "sync_status_incompatible",
                    tag_css: "cp-sync-tag-incompatible",
                    action_circle_css: "cp-circle-tertiary",
                    icon: CrossPasteIcon::Close,
                },
            },
            DeviceConnectState::Connecting => Self {
                icon_argb: palette.scheme.primary,
                tag: SyncStateTagStyle {
                    label_key: "sync_status_connecting",
                    tag_css: "cp-sync-tag-connecting",
                    action_circle_css: "cp-circle-connecting",
                    icon: CrossPasteIcon::Autorenew,
                },
            },
        }
    }
}

// ============================================================================
// Shared Device Card Builders
// ============================================================================

pub(super) fn device_section_header(
    title: &str,
    top_margin: i32,
    trailing: Option<&gtk4::Widget>,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_margin_top(top_margin);
    row.set_margin_bottom(4);
    row.set_margin_start(8);
    row.set_margin_end(8);
    row.set_valign(gtk4::Align::Center);

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    lbl.add_css_class("cp-section-header");
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    row.append(&lbl);

    if let Some(t) = trailing {
        t.set_valign(gtk4::Align::Center);
        row.append(t);
    }
    row
}

pub(super) fn build_offline_devices_toggle(
    ctrl: &Rc<MainWindowController>,
    count: usize,
) -> gtk4::Box {
    let expanded = ctrl.stores.devices.borrow().show_offline_devices();
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.set_valign(gtk4::Align::Center);

    let sw = gtk4::Switch::new();
    sw.add_css_class("cp-setting-switch");
    sw.add_css_class("cp-setting-switch-small");
    sw.set_active(expanded);
    sw.set_valign(gtk4::Align::Center);
    {
        let c = ctrl.clone();
        sw.connect_state_set(move |_, state| {
            if c.stores.devices.borrow().show_offline_devices() != state {
                c.stores
                    .devices
                    .borrow_mut()
                    .set_show_offline_devices(state);
                c.render_content();
            }
            glib::Propagation::Proceed
        });
    }

    let key = if expanded {
        "hide_offline"
    } else {
        "show_offline"
    };
    let lbl = gtk4::Label::new(Some(&format!("{} ({count})", ctrl.translate(key))));
    lbl.add_css_class("cp-offline-toggle-lbl");
    lbl.set_valign(gtk4::Align::Center);

    row.append(&sw);
    row.append(&lbl);
    row
}

pub(super) fn build_nearby_refresh_button(
    ctrl: &Rc<MainWindowController>,
    searching: bool,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-nearby-refresh-btn");
    btn.set_size_request(32, 32);
    btn.set_valign(gtk4::Align::Center);
    btn.set_sensitive(!searching);
    btn.set_tooltip_text(Some(&ctrl.translate("refresh")));

    let ic = icon_image(CrossPasteIcon::Refresh, 20);
    if searching {
        ic.add_css_class("cp-spinning");
    }
    btn.set_child(Some(&ic));

    let host = ctrl.lifecycle.active_host();
    btn.connect_clicked(move |_| {
        if let Some(h) = host.clone() {
            std::thread::spawn(move || {
                let _ = h.refresh_nearby_devices();
            });
        }
    });
    btn
}

pub(super) fn device_platform_badge(kind: DevicePlatformKind, tint_argb: u32) -> gtk4::Box {
    let badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    badge.add_css_class("cp-device-platform-badge");
    badge.set_size_request(48, 48);
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    badge.set_halign(gtk4::Align::Start);
    badge.set_valign(gtk4::Align::Center);

    let tint_css = format_css_u32(tint_argb);
    apply_inline_css(&badge, &format!("box {{ color: {tint_css}; }}"));

    let ic = icon_image(platform_icon(kind), 24);
    ic.set_halign(gtk4::Align::Center);
    ic.set_valign(gtk4::Align::Center);
    ic.set_hexpand(true);
    ic.set_vexpand(true);
    badge.append(&ic);
    badge
}

pub(super) fn format_platform_os(display_name: &str, version: &str) -> String {
    let dn = display_name.trim();
    let ver = version.trim();
    if ver.is_empty() {
        dn.to_owned()
    } else if dn.is_empty() {
        ver.to_owned()
    } else {
        format!("{dn} {ver}")
    }
}

pub(super) fn device_name_and_os_column(
    name: &str,
    inline_marker: Option<&str>,
    os_line: &str,
) -> gtk4::Box {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    col.set_halign(gtk4::Align::Fill);
    col.set_valign(gtk4::Align::Center);

    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    title_row.set_hexpand(true);
    title_row.set_valign(gtk4::Align::Center);

    let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(name)));
    name_lbl.add_css_class("cp-device-name");
    name_lbl.set_xalign(0.0);
    name_lbl.set_single_line_mode(true);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    name_lbl.set_hexpand(inline_marker.is_none());
    title_row.append(&name_lbl);

    if let Some(marker) = inline_marker {
        let marker_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(marker)));
        marker_lbl.add_css_class("cp-device-this-marker");
        marker_lbl.set_xalign(0.0);
        marker_lbl.set_single_line_mode(true);
        marker_lbl.set_ellipsize(pango::EllipsizeMode::End);
        marker_lbl.set_max_width_chars(14);
        marker_lbl.set_valign(gtk4::Align::Center);
        title_row.append(&marker_lbl);
    }

    let os_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(os_line)));
    os_lbl.add_css_class("cp-device-os");
    os_lbl.set_xalign(0.0);
    os_lbl.set_single_line_mode(true);
    os_lbl.set_ellipsize(pango::EllipsizeMode::End);
    os_lbl.set_hexpand(true);

    col.append(&title_row);
    col.append(&os_lbl);
    col
}

pub(super) fn device_card_container(
    primary: gtk4::Widget,
    trailing: Option<gtk4::Widget>,
    is_clickable: bool,
    on_click: Option<Box<dyn Fn()>>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    card.add_css_class("cp-device-card");
    card.set_hexpand(true);
    card.set_vexpand(false);
    card.set_valign(gtk4::Align::Start);

    primary.set_hexpand(true);
    primary.set_halign(gtk4::Align::Fill);

    if is_clickable && let Some(cb) = on_click {
        card.add_css_class("cp-clickable");

        let main_btn = gtk4::Button::new();
        main_btn.add_css_class("cp-device-card-main");
        if trailing.is_some() {
            main_btn.add_css_class("cp-has-trailing");
        }
        main_btn.set_hexpand(true);
        main_btn.set_vexpand(false);
        main_btn.set_halign(gtk4::Align::Fill);
        main_btn.set_valign(gtk4::Align::Fill);
        main_btn.set_cursor_from_name(Some("pointer"));
        main_btn.set_child(Some(&primary));
        main_btn.connect_clicked(move |_| cb());
        card.append(&main_btn);

        if let Some(t) = trailing {
            t.add_css_class("cp-device-card-trailing");
            card.append(&t);
        }
    } else {
        card.set_spacing(12);
        card.append(&primary);
        if let Some(t) = trailing {
            card.append(&t);
        }
    }

    card
}

pub(super) fn build_local_device_row_card(
    ctrl: &Rc<MainWindowController>,
    local: &LocalDeviceViewModel,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    row.set_hexpand(true);
    row.set_valign(gtk4::Align::Center);

    row.append(&device_platform_badge(
        local.platform_kind,
        palette.scheme.primary,
    ));
    row.append(&device_name_and_os_column(
        &local.device_name,
        Some(&ctrl.translate("this_device")),
        &format_platform_os(&local.platform_display_name, &local.platform_version),
    ));

    let c = ctrl.clone();
    device_card_container(
        row.upcast(),
        None,
        true,
        Some(Box::new(move || {
            c.open_devices_dialog(ActiveDevicesDialog::CurrentDevice);
        })),
    )
    .upcast()
}

pub(super) fn build_paired_device_row_card(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
    is_clickable: bool,
    on_click: Option<Box<dyn Fn()>>,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let connecting = ctrl.is_device_connecting_visual(dev);
    let visual = SyncStateVisual::resolve(dev, connecting, &palette);

    let primary = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    primary.set_hexpand(true);
    primary.set_valign(gtk4::Align::Center);

    primary.append(&device_platform_badge(dev.platform_kind, visual.icon_argb));
    let info_col = device_name_and_os_column(
        &dev.display_name,
        None,
        &format_platform_os(&dev.platform_display_name, &dev.platform_version),
    );
    if dev.is_legacy_transport {
        let hint_text = ctrl.translate("legacy_transport_upgrade_hint");
        let hint_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        hint_row.add_css_class("cp-device-legacy-hint");
        hint_row.set_valign(gtk4::Align::Center);
        hint_row.set_tooltip_text(Some(&hint_text));

        let warn_ic = icon_image(CrossPasteIcon::Warning, 12);
        hint_row.append(&warn_ic);

        let hint_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&hint_text)));
        hint_lbl.set_xalign(0.0);
        hint_lbl.set_single_line_mode(true);
        hint_lbl.set_ellipsize(pango::EllipsizeMode::End);
        hint_lbl.set_hexpand(true);
        hint_row.append(&hint_lbl);

        info_col.append(&hint_row);
    }
    primary.append(&info_col);

    // 1. Sync state tag (`SYNCED`, `DISCONNECTED`, etc.) is non-interactive and activates card details.
    primary.append(&build_sync_state_tag(ctrl, visual.tag, connecting));

    let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    trailing.set_valign(gtk4::Align::Center);
    trailing.set_hexpand(false);

    // 2. Conditional action button (Refresh / Pair / Upgrade)
    if let Some(action_btn) = build_device_action_button(ctrl, dev, connecting, visual.tag) {
        trailing.append(&action_btn);
    }

    // 3. Overflow menu button (`MoreVert` 32x32 circular)
    trailing.append(&build_paired_device_overflow_button(ctrl, dev));

    let card = device_card_container(
        primary.upcast(),
        Some(trailing.upcast()),
        is_clickable,
        on_click,
    );

    // Right-click context menu anywhere on the paired device card (1:1 macOS/Windows parity)
    let ctx_popover = build_paired_device_menu_popover(ctrl, dev, card.upcast_ref());
    let right_click = gtk4::GestureClick::new();
    right_click.set_button(3);
    let pop_weak = ctx_popover.downgrade();
    right_click.connect_pressed(move |_, _, x, y| {
        if let Some(pop) = pop_weak.upgrade() {
            pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            pop.popup();
        }
    });
    card.add_controller(right_click);

    card.upcast()
}

fn build_sync_state_tag(
    ctrl: &MainWindowController,
    style: SyncStateTagStyle,
    spinning: bool,
) -> gtk4::Box {
    let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    pill.add_css_class("cp-sync-tag");
    pill.add_css_class(style.tag_css);
    pill.set_valign(gtk4::Align::Center);

    let ic = icon_image(style.icon, 14);
    if spinning && style.icon == CrossPasteIcon::Autorenew {
        ic.add_css_class("cp-spinning");
    }
    pill.append(&ic);

    let text = ctrl.translate(style.label_key).to_uppercase();
    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&text)));
    lbl.set_single_line_mode(true);
    pill.append(&lbl);

    pill
}

fn build_device_action_button(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
    connecting: bool,
    tag_style: SyncStateTagStyle,
) -> Option<gtk4::Button> {
    match dev.connect_state {
        DeviceConnectState::Connecting | DeviceConnectState::Disconnected => {
            let c = ctrl.clone();
            let id = dev.app_instance_id.clone();
            Some(circle_icon_action_button(
                CrossPasteIcon::Refresh,
                tag_style.action_circle_css,
                &ctrl.translate("refresh"),
                connecting,
                Box::new(move || c.spawn_refresh_device(id.clone())),
            ))
        }
        DeviceConnectState::Unverified => {
            let host = ctrl.lifecycle.active_host();
            let id = dev.app_instance_id.clone();
            Some(circle_icon_action_button(
                CrossPasteIcon::Link,
                "cp-circle-primary",
                &ctrl.translate("pair"),
                false,
                Box::new(move || {
                    if let Some(h) = host.clone() {
                        let id_c = id.clone();
                        std::thread::spawn(move || {
                            let _ = h.to_verify_device(&id_c);
                        });
                    }
                }),
            ))
        }
        DeviceConnectState::Incompatible
            if dev.version_relation == DeviceVersionRelation::LowerThan =>
        {
            let open_ext = ctrl.callbacks.on_open_external.clone();
            Some(circle_icon_action_button(
                CrossPasteIcon::Upgrade,
                "cp-circle-tertiary",
                &ctrl.translate("upgrade"),
                false,
                Box::new(move || open_ext(RELEASES_URL)),
            ))
        }
        _ => None,
    }
}

fn build_paired_device_menu_popover(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
    parent: &gtk4::Widget,
) -> gtk4::Popover {
    let popover = gtk4::Popover::new();
    popover.add_css_class("cp-context-popover");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_position(gtk4::PositionType::Bottom);
    popover.set_parent(parent);

    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    list.set_size_request(156, -1);

    // Edit nickname
    let edit_btn = gtk4::Button::new();
    edit_btn.add_css_class("cp-context-item");
    let edit_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    edit_row.set_valign(gtk4::Align::Center);
    let edit_ic = icon_image(CrossPasteIcon::Edit, 15);
    edit_ic.add_css_class("cp-context-item-icon");
    edit_row.append(&edit_ic);
    let edit_lbl = gtk4::Label::new(Some(&ctrl.translate("add_nickname")));
    edit_lbl.set_xalign(0.0);
    edit_lbl.set_hexpand(true);
    edit_row.append(&edit_lbl);
    edit_btn.set_child(Some(&edit_row));
    {
        let c = ctrl.clone();
        let dev_c = dev.clone();
        let pop_weak = popover.downgrade();
        edit_btn.connect_clicked(move |_| {
            if let Some(p) = pop_weak.upgrade() {
                p.popdown();
            }
            c.open_devices_dialog(ActiveDevicesDialog::EditNote(dev_c.clone()));
        });
    }
    list.append(&edit_btn);

    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.add_css_class("cp-context-separator");
    list.append(&sep);

    // Remove device (destructive)
    let rem_btn = gtk4::Button::new();
    rem_btn.add_css_class("cp-context-item");
    rem_btn.add_css_class("cp-destructive");
    let rem_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    rem_row.set_valign(gtk4::Align::Center);
    let rem_ic = icon_image(CrossPasteIcon::Backspace, 15);
    rem_ic.add_css_class("cp-context-item-icon");
    rem_row.append(&rem_ic);
    let rem_lbl = gtk4::Label::new(Some(&ctrl.translate("remove_device")));
    rem_lbl.set_xalign(0.0);
    rem_lbl.set_hexpand(true);
    rem_row.append(&rem_lbl);
    rem_btn.set_child(Some(&rem_row));
    {
        let c = ctrl.clone();
        let dev_c = dev.clone();
        let pop_weak = popover.downgrade();
        rem_btn.connect_clicked(move |_| {
            if let Some(p) = pop_weak.upgrade() {
                p.popdown();
            }
            c.open_devices_dialog(ActiveDevicesDialog::RemoveDevice(dev_c.clone()));
        });
    }
    list.append(&rem_btn);

    popover.set_child(Some(&list));

    let pop_cleanup = popover.downgrade();
    parent.connect_destroy(move |_| {
        if let Some(p) = pop_cleanup.upgrade() {
            p.unparent();
        }
    });

    popover
}

fn build_paired_device_overflow_button(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
) -> gtk4::Box {
    let host = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    host.set_valign(gtk4::Align::Center);

    let popover = build_paired_device_menu_popover(ctrl, dev, host.upcast_ref());
    popover.set_halign(gtk4::Align::End);

    let btn = gtk4::Button::new();
    btn.add_css_class("cp-device-circle-btn");
    btn.add_css_class("cp-circle-overflow");
    btn.set_size_request(32, 32);
    btn.set_valign(gtk4::Align::Center);
    btn.set_child(Some(&icon_image(CrossPasteIcon::MoreVert, 18)));
    let pop_weak = popover.downgrade();
    btn.connect_clicked(move |_| {
        if let Some(p) = pop_weak.upgrade() {
            p.popup();
        }
    });

    host.append(&btn);
    host
}

pub(super) fn build_nearby_device_row_card(
    ctrl: &Rc<MainWindowController>,
    dev: &NearbyDeviceViewModel,
    is_clickable: bool,
    on_click: Option<Box<dyn Fn()>>,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let primary = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    primary.set_hexpand(true);
    primary.set_valign(gtk4::Align::Center);

    primary.append(&device_platform_badge(
        dev.platform_kind,
        palette.info.color,
    ));
    primary.append(&device_name_and_os_column(
        &dev.device_name,
        None,
        &format_platform_os(&dev.platform_display_name, &dev.platform_version),
    ));

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_valign(gtk4::Align::Center);
    actions.set_hexpand(false);

    // Block circular button
    {
        let host = ctrl.lifecycle.active_host();
        let id = dev.app_instance_id.clone();
        actions.append(&circle_icon_action_button(
            CrossPasteIcon::Block,
            "cp-circle-error",
            &ctrl.translate("block"),
            false,
            Box::new(move || {
                if let Some(h) = host.clone() {
                    let id_c = id.clone();
                    std::thread::spawn(move || {
                        let _ = h.block_nearby_device(&id_c);
                    });
                }
            }),
        ));
    }

    // Pair circular button (triggers `pair_nearby_device` -> `unverified_device` -> PairingV3 modal)
    {
        let host = ctrl.lifecycle.active_host();
        let id = dev.app_instance_id.clone();
        actions.append(&circle_icon_action_button(
            CrossPasteIcon::Link,
            "cp-circle-primary",
            &ctrl.translate("pair"),
            false,
            Box::new(move || {
                if let Some(h) = host.clone() {
                    let id_c = id.clone();
                    std::thread::spawn(move || {
                        let _ = h.pair_nearby_device(&id_c);
                    });
                }
            }),
        ));
    }

    device_card_container(
        primary.upcast(),
        Some(actions.upcast()),
        is_clickable,
        on_click,
    )
    .upcast()
}

pub(super) fn circle_icon_action_button(
    icon: CrossPasteIcon,
    style_css: &str,
    tooltip: &str,
    spinning: bool,
    on_click: Box<dyn Fn()>,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-device-circle-btn");
    btn.add_css_class(style_css);
    btn.set_size_request(32, 32);
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(tooltip));

    let ic = icon_image(icon, 18);
    if spinning {
        ic.add_css_class("cp-spinning");
    }
    btn.set_child(Some(&ic));
    btn.connect_clicked(move |_| on_click());
    btn
}

// ============================================================================
// Searching / Not Found Nearby Cards & Add Device FAB
// ============================================================================

pub(super) fn build_searching_nearby_card(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-device-large-card");
    card.set_hexpand(true);

    // 80x80 Radar pulse + rotating progress arc + centered WifiFind icon
    let radar = gtk4::Overlay::new();
    radar.set_size_request(80, 80);
    radar.set_halign(gtk4::Align::Center);
    radar.set_valign(gtk4::Align::Center);

    let area = gtk4::DrawingArea::new();
    area.set_content_width(80);
    area.set_content_height(80);

    let started = Instant::now();
    let primary = ArgbColor::from_u32(palette.scheme.primary);
    let track = ArgbColor::from_u32(palette.scheme.surface_variant);
    let icon_widget = icon_image(CrossPasteIcon::WifiFind, 30);
    icon_widget.set_halign(gtk4::Align::Center);
    icon_widget.set_valign(gtk4::Align::Center);
    apply_inline_css(
        &icon_widget,
        &format!(
            "image {{ color: {}; }}",
            format_css_u32(palette.scheme.primary)
        ),
    );

    area.set_draw_func(move |_, cr, width, height| {
        let elapsed = started.elapsed().as_secs_f64();
        let cx = f64::from(width) / 2.0;
        let cy = f64::from(height) / 2.0;

        // Soft radar pulse halo (1.2s half-cycle -> 2.4s full sine wave)
        let pulse = 0.5 - 0.5 * (elapsed * std::f64::consts::TAU / 2.4).cos();
        let halo_r = 28.0 * (0.84 + 0.34 * pulse);
        let halo_alpha = 0.18 - 0.14 * pulse;
        cr.set_source_rgba(
            f64::from(primary.r) / 255.0,
            f64::from(primary.g) / 255.0,
            f64::from(primary.b) / 255.0,
            halo_alpha,
        );
        cr.arc(cx, cy, halo_r, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        // Outer circular track (72px diameter -> 34.5px radius, 3px stroke)
        let ring_r = 34.5;
        cr.set_line_width(3.0);
        cr.set_source_rgba(
            f64::from(track.r) / 255.0,
            f64::from(track.g) / 255.0,
            f64::from(track.b) / 255.0,
            f64::from(track.a) / 255.0,
        );
        cr.arc(cx, cy, ring_r, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();

        // Rotating primary arc (28% of circle, 1.1s per revolution)
        let start_angle = (elapsed / 1.1) * std::f64::consts::TAU;
        let arc_len = 0.28 * std::f64::consts::TAU;
        cr.set_line_cap(gtk4::cairo::LineCap::Round);
        cr.set_source_rgba(
            f64::from(primary.r) / 255.0,
            f64::from(primary.g) / 255.0,
            f64::from(primary.b) / 255.0,
            1.0,
        );
        cr.arc(cx, cy, ring_r, start_angle, start_angle + arc_len);
        let _ = cr.stroke();
    });

    let ic_weak = icon_widget.downgrade();
    area.add_tick_callback(move |widget, _| {
        widget.queue_draw();
        if let Some(ic) = ic_weak.upgrade() {
            let elapsed = started.elapsed().as_secs_f64();
            let pulse = 0.5 - 0.5 * (elapsed * std::f64::consts::TAU / 2.4).cos();
            ic.set_opacity(0.65 + 0.35 * pulse);
        }
        glib::ControlFlow::Continue
    });

    radar.set_child(Some(&area));
    radar.add_overlay(&icon_widget);
    card.append(&radar);

    let title = gtk4::Label::new(Some(&ctrl.translate("searching_for_nearby_devices")));
    title.add_css_class("cp-device-empty-title");
    title.set_margin_top(24);
    title.set_halign(gtk4::Align::Center);
    title.set_justify(gtk4::Justification::Center);
    title.set_wrap(true);
    card.append(&title);

    let desc = gtk4::Label::new(Some(&ctrl.translate("searching_for_nearby_devices_desc")));
    desc.add_css_class("cp-device-empty-desc");
    desc.set_margin_top(8);
    desc.set_halign(gtk4::Align::Center);
    desc.set_justify(gtk4::Justification::Center);
    desc.set_wrap(true);
    card.append(&desc);

    card.upcast()
}

pub(super) fn build_not_found_nearby_card(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-device-large-card");
    card.set_hexpand(true);

    let ic = icon_image(CrossPasteIcon::WifiFind, 64);
    ic.set_halign(gtk4::Align::Center);
    apply_inline_css(
        &ic,
        &format!("image {{ color: {}; }}", format_css_u32(palette.info.color)),
    );
    card.append(&ic);

    let title = gtk4::Label::new(Some(&ctrl.translate("nearby_devices_not_found")));
    title.add_css_class("cp-device-empty-title");
    title.set_margin_top(16);
    title.set_halign(gtk4::Align::Center);
    title.set_justify(gtk4::Justification::Center);
    title.set_wrap(true);
    card.append(&title);

    let desc = gtk4::Label::new(Some(&ctrl.translate("nearby_devices_not_found_desc")));
    desc.add_css_class("cp-device-empty-desc");
    desc.set_margin_top(8);
    desc.set_halign(gtk4::Align::Center);
    desc.set_justify(gtk4::Justification::Center);
    desc.set_wrap(true);
    card.append(&desc);

    // DesktopPromoteGuide divider + StoreBadge download CTA inside the card
    let sep = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    sep.add_css_class("cp-row-divider");
    sep.set_margin_top(16);
    sep.set_margin_bottom(16);
    card.append(&sep);

    let promo_lbl = gtk4::Label::new(Some(&ctrl.translate("get_other_platform_crosspaste")));
    promo_lbl.add_css_class("cp-promote-title");
    promo_lbl.set_halign(gtk4::Align::Center);
    promo_lbl.set_justify(gtk4::Justification::Center);
    promo_lbl.set_wrap(true);
    card.append(&promo_lbl);

    let dl_btn = gtk4::Button::new();
    dl_btn.add_css_class("cp-store-badge-btn");
    dl_btn.set_halign(gtk4::Align::Center);
    dl_btn.set_margin_top(12);

    let dl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    dl_row.set_valign(gtk4::Align::Center);
    dl_row.append(&icon_image(CrossPasteIcon::Download, 16));

    let dl_text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    dl_text_col.set_valign(gtk4::Align::Center);
    let top_lbl = gtk4::Label::new(Some(&ctrl.translate("download")));
    top_lbl.add_css_class("cp-store-badge-top");
    top_lbl.set_xalign(0.0);
    let bottom_lbl = gtk4::Label::new(Some("CrossPaste"));
    bottom_lbl.add_css_class("cp-store-badge-bottom");
    bottom_lbl.set_xalign(0.0);
    dl_text_col.append(&top_lbl);
    dl_text_col.append(&bottom_lbl);
    dl_row.append(&dl_text_col);

    dl_btn.set_child(Some(&dl_row));
    {
        let c = ctrl.clone();
        dl_btn.connect_clicked(move |_| {
            let url = CrossPasteWebUrl::download_url(c.stores.locale.borrow().locale_code());
            (c.callbacks.on_open_external)(&url);
        });
    }
    card.append(&dl_btn);

    card.upcast()
}

pub fn build_add_device_fab(ctrl: &Rc<MainWindowController>) -> gtk4::Button {
    let fab = gtk4::Button::new();
    fab.add_css_class("cp-add-device-fab");
    fab.set_halign(gtk4::Align::End);
    fab.set_valign(gtk4::Align::End);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.set_valign(gtk4::Align::Center);
    row.append(&icon_image(CrossPasteIcon::Add, 16));
    let lbl = gtk4::Label::new(Some(&ctrl.translate("add_device_manually")));
    lbl.set_single_line_mode(true);
    row.append(&lbl);
    fab.set_child(Some(&row));

    let c = ctrl.clone();
    fab.connect_clicked(move |_| {
        c.open_devices_dialog(ActiveDevicesDialog::AddDevice);
    });
    fab
}

// ============================================================================
// Detail Sections (`IncompatibleSection.kt`, `SyncControlSection.kt`, `DeviceInfoSection.kt`)
// ============================================================================

pub(super) fn build_incompatible_section(
    ctrl: &MainWindowController,
    relation: DeviceVersionRelation,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-incompatible-card");
    card.set_hexpand(true);

    let ic = icon_image(CrossPasteIcon::Warning, 64);
    ic.add_css_class("cp-incompatible-icon");
    ic.set_halign(gtk4::Align::Center);
    card.append(&ic);

    let title = gtk4::Label::new(Some(&ctrl.translate("incompatible_with_device")));
    title.add_css_class("cp-incompatible-title");
    title.set_margin_top(16);
    title.set_halign(gtk4::Align::Center);
    title.set_justify(gtk4::Justification::Center);
    title.set_wrap(true);
    card.append(&title);

    let detail_key = if relation == DeviceVersionRelation::LowerThan {
        "local_version_low_desc"
    } else {
        "remote_version_low_desc"
    };
    let desc = gtk4::Label::new(Some(&ctrl.translate(detail_key)));
    desc.add_css_class("cp-incompatible-desc");
    desc.set_margin_top(8);
    desc.set_halign(gtk4::Align::Center);
    desc.set_justify(gtk4::Justification::Center);
    desc.set_wrap(true);
    card.append(&desc);

    card
}

pub(super) fn build_sync_control_section(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
) -> gtk4::Box {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    section.append(&device_section_header(
        &ctrl.translate("sync_control"),
        0,
        None,
    ));

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    card.add_css_class("cp-sync-control-card");

    {
        let host = ctrl.lifecycle.active_host();
        let id = dev.app_instance_id.clone();
        card.append(&build_sync_control_row(
            &ctrl.translate("allow_send_to"),
            &dev.display_name,
            CrossPasteIcon::ArrowForward,
            dev.allow_send,
            Box::new(move |val| {
                if let Some(h) = host.clone() {
                    let id_c = id.clone();
                    std::thread::spawn(move || {
                        let _ = h.update_device_allow_send(&id_c, val);
                    });
                }
            }),
        ));
    }

    {
        let host = ctrl.lifecycle.active_host();
        let id = dev.app_instance_id.clone();
        card.append(&build_sync_control_row(
            &ctrl.translate("allow_receive_from"),
            &dev.display_name,
            CrossPasteIcon::ArrowBack,
            dev.allow_receive,
            Box::new(move |val| {
                if let Some(h) = host.clone() {
                    let id_c = id.clone();
                    std::thread::spawn(move || {
                        let _ = h.update_device_allow_receive(&id_c, val);
                    });
                }
            }),
        ));
    }

    section.append(&card);
    section
}

fn build_sync_control_row(
    title: &str,
    subtitle: &str,
    icon: CrossPasteIcon,
    checked: bool,
    on_toggle: Box<dyn Fn(bool)>,
) -> gtk4::Button {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    row.set_hexpand(true);
    row.set_valign(gtk4::Align::Center);

    let tile = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    tile.add_css_class("cp-sync-icon-tile");
    tile.set_size_request(48, 48);
    tile.set_hexpand(false);
    tile.set_vexpand(false);
    tile.set_halign(gtk4::Align::Start);
    tile.set_valign(gtk4::Align::Center);
    let ic = icon_image(icon, 22);
    ic.set_halign(gtk4::Align::Center);
    ic.set_valign(gtk4::Align::Center);
    ic.set_hexpand(true);
    ic.set_vexpand(true);
    tile.append(&ic);
    row.append(&tile);

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    text_col.set_hexpand(true);
    text_col.set_valign(gtk4::Align::Center);
    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    title_lbl.add_css_class("cp-sync-row-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_single_line_mode(true);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    let sub_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(subtitle)));
    sub_lbl.add_css_class("cp-device-os");
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_single_line_mode(true);
    sub_lbl.set_ellipsize(pango::EllipsizeMode::End);
    text_col.append(&title_lbl);
    text_col.append(&sub_lbl);
    row.append(&text_col);

    let sw = gtk4::Switch::new();
    sw.add_css_class("cp-setting-switch");
    sw.set_active(checked);
    sw.set_valign(gtk4::Align::Center);
    sw.set_can_target(false);
    sw.set_focusable(false);
    row.append(&sw);

    let btn = gtk4::Button::new();
    btn.add_css_class("cp-sync-control-row");
    btn.set_hexpand(true);
    btn.set_child(Some(&row));

    let state = Rc::new(Cell::new(checked));
    let sw_c = sw.clone();
    btn.connect_clicked(move |_| {
        let next = !state.get();
        state.set(next);
        sw_c.set_active(next);
        on_toggle(next);
    });
    btn
}

pub(super) fn build_device_info_section(
    ctrl: &MainWindowController,
    rows: &[(String, String)],
) -> gtk4::Box {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    section.append(&device_section_header(
        &ctrl.translate("device_info"),
        0,
        None,
    ));
    section.append(&build_device_info_card(rows, false));
    section
}

pub(super) fn build_device_info_card(rows: &[(String, String)], dialog_surface: bool) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-device-info-card");
    if dialog_surface {
        card.add_css_class("cp-dialog-surface");
    }

    for (idx, (key, val)) in rows.iter().enumerate() {
        if idx > 0 {
            let sep = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            sep.add_css_class("cp-device-info-sep");
            card.append(&sep);
        }

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
        row.add_css_class("cp-device-info-row");
        row.set_hexpand(true);

        let key_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(key)));
        key_lbl.add_css_class("cp-device-info-key");
        key_lbl.set_xalign(0.0);
        key_lbl.set_valign(gtk4::Align::Center);

        let val_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(val)));
        val_lbl.add_css_class("cp-device-info-val");
        val_lbl.set_xalign(1.0);
        val_lbl.set_halign(gtk4::Align::End);
        val_lbl.set_hexpand(true);
        val_lbl.set_selectable(true);
        val_lbl.set_wrap(true);
        val_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        val_lbl.set_justify(gtk4::Justification::Right);
        val_lbl.set_valign(gtk4::Align::Center);

        row.append(&key_lbl);
        row.append(&val_lbl);
        card.append(&row);
    }

    card
}
