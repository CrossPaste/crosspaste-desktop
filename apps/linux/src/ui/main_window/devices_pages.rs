//! Devices root page, Paired Device Detail, Nearby Device Detail, Blocked Device row,
//! Pairing Code (QR + v3 acceptance window), in-window Devices modal overlays
//! (`CurrentDeviceDialog`, `AddDeviceDialog`, `EditNoteDialog`, `RemoveDeviceDialog`,
//! `PairingV3TrustDeviceDialog`), and floating top-centered Acceptor `TokenPopupOverlay`.
//!
//! 1:1 port of Kotlin `com.crosspaste.ui.devices.*`, `TokenView.kt`, `PairingCodeContentView.kt`,
//! matching macOS (`DevicesPagesView.swift`, `TokenView.swift`) and Windows
//! (`DevicesPagesBuilder.cs`, `DevicesModalOverlay.cs`, `PairingCodePageView.cs`,
//! `TokenPopupOverlay.cs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crosspaste_ui_core::{
    DeviceConnectState, DevicePlatformKind, DeviceVersionRelation, DevicesSnapshot,
    LocalDeviceViewModel, NearbyDeviceViewModel, PairedDeviceViewModel, PairingSessionState,
    PairingSessionViewModel, PairingV3Recovery, PairingV3UiError, PairingV3UiResult, SettingsPatch,
    ThemePalette,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::{ArgbColor, format_css_u32};
use crate::icons::CrossPasteIcon;
use crate::main_window_model::{
    ActiveDevicesDialog, CrossPasteWebUrl, DevicesInputValidation, MainWindowRoute,
    PairingCodeMetrics, PairingTokenCardLogic, TokenViewMetrics, render_qr_code_rgba,
};
use crate::ui::icons::icon_image;
use crate::ui::main_window::widgets::{apply_inline_css, platform_icon};
use crate::ui::main_window::{MainWindowController, now_epoch_ms};
use crate::ui::search::paste_card::sanitize_for_gtk_label;

const RELEASES_URL: &str = "https://github.com/CrossPaste/crosspaste-desktop/releases";
const QR_DISPLAY_SIZE: i32 = 240;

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
// Devices Root Page (`DevicesContentView.kt` 1:1)
// ============================================================================

pub fn build_devices_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    // `content_container` already provides 16px bottom margin; add 64px to total 80px (`AppUISize.titanic`)
    // clearance so the last item never hides behind the bottom-right floating Add button.
    list.set_margin_bottom(64);
    list.set_hexpand(true);
    list.set_vexpand(false);
    list.set_valign(gtk4::Align::Start);

    let devices_opt = ctrl.stores.devices.borrow().snapshot().cloned();
    let Some(snapshot) = devices_opt else {
        list.append(&build_searching_nearby_card(ctrl));
        return list.upcast();
    };

    // My Devices section header + conditional offline toggle (`MyDevicesSection.kt`)
    let offline_trailing = if !snapshot.offline_devices.is_empty() {
        Some(build_offline_devices_toggle(ctrl, snapshot.offline_devices.len()).upcast())
    } else {
        None
    };
    list.append(&device_section_header(
        &ctrl.translate("my_devices"),
        0,
        offline_trailing.as_ref(),
    ));

    // Local device leading row (`LocalDeviceRow.kt`)
    list.append(&build_local_device_row_card(ctrl, &snapshot.local_device));

    // Online paired devices
    for dev in &snapshot.online_devices {
        let c = ctrl.clone();
        let id = dev.app_instance_id.clone();
        list.append(&build_paired_device_row_card(
            ctrl,
            dev,
            true,
            Some(Box::new(move || {
                c.navigate(MainWindowRoute::DeviceDetail, Some(id.clone()));
            })),
        ));
    }

    // Offline paired devices (when expanded)
    if ctrl.stores.devices.borrow().show_offline_devices() {
        for dev in &snapshot.offline_devices {
            let c = ctrl.clone();
            let id = dev.app_instance_id.clone();
            list.append(&build_paired_device_row_card(
                ctrl,
                dev,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::DeviceDetail, Some(id.clone()));
                })),
            ));
        }
    }

    // Nearby Devices section header + animated refresh button
    let nearby_refresh = build_nearby_refresh_button(ctrl, snapshot.searching_nearby);
    list.append(&device_section_header(
        &ctrl.translate("nearby_devices"),
        16,
        Some(nearby_refresh.upcast_ref()),
    ));

    // Manual refresh never blanks out devices already on screen (matches Kotlin `DevicesContentView.kt`).
    if !snapshot.nearby_devices.is_empty() {
        for dev in &snapshot.nearby_devices {
            let c = ctrl.clone();
            let id = dev.app_instance_id.clone();
            list.append(&build_nearby_device_row_card(
                ctrl,
                dev,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::NearbyDeviceDetail, Some(id.clone()));
                })),
            ));
        }
    } else if snapshot.searching_nearby {
        list.append(&build_searching_nearby_card(ctrl));
    } else {
        list.append(&build_not_found_nearby_card(ctrl));
    }

    list.upcast()
}

// ============================================================================
// Device Detail Page (`DeviceDetailContentView.kt` 1:1)
// ============================================================================

pub fn build_device_detail_page(
    ctrl: &Rc<MainWindowController>,
    app_instance_id: &str,
) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 24);
    root.set_hexpand(true);
    root.set_vexpand(false);
    root.set_valign(gtk4::Align::Start);
    let device = ctrl.paired_device(app_instance_id);

    let Some(dev) = device else {
        return root.upcast();
    };

    // 1. Header row card (non-clickable, same status tag + action button + overflow menu)
    root.append(&build_paired_device_row_card(ctrl, &dev, false, None));

    // 2. Conditional IncompatibleDeviceSection
    if dev.version_relation != DeviceVersionRelation::EqualTo {
        root.append(&build_incompatible_section(ctrl, dev.version_relation));
    }

    // 3. SyncControlSection
    root.append(&build_sync_control_section(ctrl, &dev));

    // 4. DeviceInfoSection (exact 6 rows matching Kotlin `DeviceInfoSection.kt`)
    let unknown = ctrl.translate("unknown");
    let rows = vec![
        (ctrl.translate("app_version"), dev.app_version.clone()),
        (ctrl.translate("user_name"), dev.user_name.clone()),
        (ctrl.translate("device_id"), dev.device_id.clone()),
        (ctrl.translate("arch"), dev.arch.clone()),
        (
            ctrl.translate("connect_host"),
            dev.connect_host_address
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| unknown.clone()),
        ),
        (
            ctrl.translate("port"),
            if dev.port == 0 {
                unknown
            } else {
                dev.port.to_string()
            },
        ),
    ];
    root.append(&build_device_info_section(ctrl, &rows));

    root.upcast()
}

// ============================================================================
// Nearby Device Detail Page (`NearbyDeviceDetailContentView.kt` 1:1)
// ============================================================================

pub fn build_nearby_device_detail_page(
    ctrl: &Rc<MainWindowController>,
    app_instance_id: &str,
) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 24);
    root.set_hexpand(true);
    root.set_vexpand(false);
    root.set_valign(gtk4::Align::Start);
    let device = ctrl.nearby_device(app_instance_id);

    let Some(dev) = device else {
        return root.upcast();
    };

    // 1. Header row card (non-clickable, with Block + Pair circular buttons)
    root.append(&build_nearby_device_row_card(ctrl, &dev, false, None));

    // 2. DeviceInfoSection (exact rows matching Kotlin `NearbyDeviceInfoSection.kt`)
    let mut rows = vec![
        (ctrl.translate("app_version"), dev.app_version.clone()),
        (ctrl.translate("user_name"), dev.user_name.clone()),
        (ctrl.translate("device_id"), dev.device_id.clone()),
        (ctrl.translate("arch"), dev.arch.clone()),
    ];
    if dev.host_addresses.len() == 1 {
        rows.push(("IP".to_owned(), dev.host_addresses[0].clone()));
    } else if dev.host_addresses.len() > 1 {
        for (index, addr) in dev.host_addresses.iter().enumerate() {
            rows.push((format!("IP {index}"), addr.clone()));
        }
    }
    rows.push((ctrl.translate("port"), dev.port.to_string()));

    root.append(&build_device_info_section(ctrl, &rows));

    root.upcast()
}

// ============================================================================
// Blocked Device Row Card (`BlackListDeviceView.kt` 1:1, used in Network Settings)
// ============================================================================

pub fn build_blocked_device_row_card(
    ctrl: &Rc<MainWindowController>,
    dev: &NearbyDeviceViewModel,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let primary = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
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

    let host = ctrl.lifecycle.active_host();
    let id = dev.app_instance_id.clone();
    let unblock_btn = circle_icon_action_button(
        CrossPasteIcon::Remove,
        "cp-circle-error",
        &ctrl.translate("remove_blacklist"),
        false,
        Box::new(move || {
            if let Some(h) = host.clone() {
                let id_c = id.clone();
                std::thread::spawn(move || {
                    let _ = h.unblock_device(&id_c);
                });
            }
        }),
    );

    device_card_container(primary.upcast(), Some(unblock_btn.upcast()), false, None).upcast()
}

// ============================================================================
// Shared Device Card Builders
// ============================================================================

fn device_section_header(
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

fn build_offline_devices_toggle(ctrl: &Rc<MainWindowController>, count: usize) -> gtk4::Box {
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

fn build_nearby_refresh_button(ctrl: &Rc<MainWindowController>, searching: bool) -> gtk4::Button {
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

fn device_platform_badge(kind: DevicePlatformKind, tint_argb: u32) -> gtk4::Box {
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

fn format_platform_os(display_name: &str, version: &str) -> String {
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

fn device_name_and_os_column(name: &str, inline_marker: Option<&str>, os_line: &str) -> gtk4::Box {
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

fn device_card_container(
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

fn build_local_device_row_card(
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

fn build_paired_device_row_card(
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

fn build_nearby_device_row_card(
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

fn circle_icon_action_button(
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

fn build_searching_nearby_card(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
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

fn build_not_found_nearby_card(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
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

fn build_incompatible_section(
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

fn build_sync_control_section(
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

fn build_device_info_section(ctrl: &MainWindowController, rows: &[(String, String)]) -> gtk4::Box {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    section.append(&device_section_header(
        &ctrl.translate("device_info"),
        0,
        None,
    ));
    section.append(&build_device_info_card(rows, false));
    section
}

fn build_device_info_card(rows: &[(String, String)], dialog_surface: bool) -> gtk4::Box {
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

// ============================================================================
// Pairing Code Page (`PairingCodeContentView.kt` 1:1)
// ============================================================================

/// Weak widget handles for the mounted `PairingCode` page so the countdown timer and QR payload
/// rotations update in place without rebuilding the page or losing switch focus.
#[derive(Clone)]
pub struct ActivePairingCodeView {
    locked_banner: glib::WeakRef<gtk4::Box>,
    qr_container: glib::WeakRef<gtk4::Box>,
    qr_expiry_label: glib::WeakRef<gtk4::Label>,
    rendered_payload: Rc<RefCell<Option<String>>>,
}

impl ActivePairingCodeView {
    fn sync_from_snapshot(
        &self,
        ctrl: &MainWindowController,
        snapshot: Option<&DevicesSnapshot>,
        now_ms: i64,
    ) -> bool {
        let (Some(locked_banner), Some(qr_container), Some(qr_lbl)) = (
            self.locked_banner.upgrade(),
            self.qr_container.upgrade(),
            self.qr_expiry_label.upgrade(),
        ) else {
            return false;
        };

        let is_locked = snapshot.is_some_and(|s| s.acceptance_locked);
        locked_banner.set_visible(is_locked);

        let next_payload = snapshot
            .and_then(|s| s.qr_code_payload.as_deref())
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned);
        if *self.rendered_payload.borrow() != next_payload {
            *self.rendered_payload.borrow_mut() = next_payload.clone();
            populate_qr_box(&qr_container, next_payload.as_deref());
        }

        let expires_at = snapshot.map_or(0, |s| s.qr_code_expires_at);
        let secs = PairingCodeMetrics::qr_seconds_remaining(expires_at, now_ms);
        qr_lbl.set_text(&ctrl.translate_arg("qr_expiry_info", "seconds", &secs.to_string()));
        true
    }
}

/// Refreshes the mounted `PairingCode` countdown, lock banner, and QR bitmap in place.
pub fn refresh_pairing_code_countdown(ctrl: &MainWindowController) -> bool {
    let view = ctrl.active_pairing_code_view.borrow().clone();
    if let Some(view) = view {
        let store = ctrl.stores.devices.borrow();
        if view.sync_from_snapshot(ctrl, store.snapshot(), now_epoch_ms()) {
            return true;
        }
        drop(store);
        ctrl.active_pairing_code_view.borrow_mut().take();
    }
    false
}

fn populate_qr_box(qr_box: &gtk4::Box, payload: Option<&str>) {
    while let Some(child) = qr_box.first_child() {
        qr_box.remove(&child);
    }
    if let Some(text) = payload
        && let Some(qr_rgba) = render_qr_code_rgba(
            text,
            PairingCodeMetrics::QR_BITMAP_SIZE,
            PairingCodeMetrics::QR_QUIET_ZONE_MODULES,
        )
    {
        let mut argb = Vec::with_capacity(qr_rgba.rgba.len());
        for &[r, g, b, a] in qr_rgba.rgba.as_chunks::<4>().0 {
            let pixel =
                (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
            argb.extend_from_slice(&pixel.to_ne_bytes());
        }
        let src_w = qr_rgba.width;
        let src_h = qr_rgba.height;
        if let Ok(stride) = gtk4::cairo::Format::ARgb32.stride_for_width(src_w as u32)
            && let Ok(surface) = gtk4::cairo::ImageSurface::create_for_data(
                argb,
                gtk4::cairo::Format::ARgb32,
                src_w,
                src_h,
                stride,
            )
        {
            // Use a fixed-size DrawingArea rather than GtkPicture: GtkPicture reports the
            // 512x512 texture's intrinsic width as its natural width, stretching the white
            // rounded card wider than tall and creating oversized left/right padding.
            let area = gtk4::DrawingArea::new();
            area.set_content_width(QR_DISPLAY_SIZE);
            area.set_content_height(QR_DISPLAY_SIZE);
            area.set_hexpand(false);
            area.set_vexpand(false);
            area.set_halign(gtk4::Align::Center);
            area.set_valign(gtk4::Align::Center);
            area.set_draw_func(move |_, cr, width, height| {
                if width <= 0 || height <= 0 {
                    return;
                }
                cr.set_source_rgb(1.0, 1.0, 1.0);
                let _ = cr.paint();

                let side = f64::from(width.min(height));
                let ox = (f64::from(width) - side) * 0.5;
                let oy = (f64::from(height) - side) * 0.5;
                cr.translate(ox, oy);
                cr.scale(side / f64::from(src_w), side / f64::from(src_h));
                let _ = cr.set_source_surface(&surface, 0.0, 0.0);
                cr.source().set_filter(gtk4::cairo::Filter::Good);
                let _ = cr.paint();
            });
            qr_box.append(&area);
            return;
        }
    }

    let spinner_ic = icon_image(CrossPasteIcon::Autorenew, 40);
    spinner_ic.add_css_class("cp-spinning");
    spinner_ic.set_halign(gtk4::Align::Center);
    spinner_ic.set_valign(gtk4::Align::Center);
    spinner_ic.set_hexpand(true);
    spinner_ic.set_vexpand(true);
    qr_box.append(&spinner_ic);
}

pub fn build_pairing_code_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let snapshot = ctrl.stores.devices.borrow().snapshot().cloned();
    let now_ms = now_epoch_ms();

    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    outer.add_css_class("cp-pairing-page-card");
    outer.set_hexpand(true);
    outer.set_vexpand(true);
    outer.set_overflow(gtk4::Overflow::Hidden);

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    inner.set_margin_start(32);
    inner.set_margin_end(32);
    inner.set_margin_top(16);
    inner.set_margin_bottom(16);
    inner.set_valign(gtk4::Align::Center);
    inner.set_vexpand(true);
    inner.set_hexpand(true);

    // 1. Top QR scanner icon badge (48x48, 16px radius)
    let badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    badge.add_css_class("cp-pairing-scanner-badge");
    badge.set_size_request(48, 48);
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    badge.set_halign(gtk4::Align::Center);
    let badge_ic = icon_image(CrossPasteIcon::QrCodeScanner, 32);
    badge_ic.set_halign(gtk4::Align::Center);
    badge_ic.set_valign(gtk4::Align::Center);
    badge_ic.set_hexpand(true);
    badge_ic.set_vexpand(true);
    badge.append(&badge_ic);
    inner.append(&badge);

    // 2. Conditional acceptance-window locked banner
    let locked_banner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    locked_banner.add_css_class("cp-pairing-locked-banner");
    locked_banner.set_margin_top(16);
    let locked_lbl = gtk4::Label::new(Some(&ctrl.translate("pairing_v3_window_locked")));
    locked_lbl.set_wrap(true);
    locked_lbl.set_justify(gtk4::Justification::Center);
    locked_lbl.set_halign(gtk4::Align::Center);
    locked_banner.append(&locked_lbl);
    inner.append(&locked_banner);

    // 3. Title (`headlineSmall` 24px Bold) + Subtitle (`bodySmall` 12px)
    let title = gtk4::Label::new(Some(&ctrl.translate("qr_scan_title")));
    title.add_css_class("cp-pairing-title");
    title.set_margin_top(16);
    title.set_halign(gtk4::Align::Center);
    title.set_justify(gtk4::Justification::Center);
    title.set_wrap(true);
    inner.append(&title);

    let subtitle = gtk4::Label::new(Some(&ctrl.translate("qr_scan_instruction")));
    subtitle.add_css_class("cp-pairing-subtitle");
    subtitle.set_margin_top(8);
    subtitle.set_halign(gtk4::Align::Center);
    subtitle.set_justify(gtk4::Justification::Center);
    subtitle.set_wrap(true);
    inner.append(&subtitle);

    // 4. Elevated white QR card (240x240, 24px radius, clipped)
    let qr_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    qr_box.add_css_class("cp-pairing-qr-box");
    qr_box.set_size_request(QR_DISPLAY_SIZE, QR_DISPLAY_SIZE);
    qr_box.set_hexpand(false);
    qr_box.set_vexpand(false);
    qr_box.set_halign(gtk4::Align::Center);
    qr_box.set_valign(gtk4::Align::Center);
    qr_box.set_margin_top(16);
    qr_box.set_overflow(gtk4::Overflow::Hidden);
    let initial_payload = snapshot
        .as_ref()
        .and_then(|s| s.qr_code_payload.as_deref())
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned);
    populate_qr_box(&qr_box, initial_payload.as_deref());
    inner.append(&qr_box);

    // 5. Security protection row (`VerifiedUser` 16px + 11px label)
    let sec_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    sec_row.set_halign(gtk4::Align::Center);
    sec_row.set_margin_top(16);
    let sec_ic = icon_image(CrossPasteIcon::VerifiedUser, 16);
    sec_ic.add_css_class("cp-pairing-security-icon");
    let sec_lbl = gtk4::Label::new(Some(&ctrl.translate("qr_security_protection")));
    sec_lbl.add_css_class("cp-pairing-security-text");
    sec_row.append(&sec_ic);
    sec_row.append(&sec_lbl);
    inner.append(&sec_row);

    // 6. Live 30s expiry countdown
    let qr_expiry_label = gtk4::Label::new(None);
    qr_expiry_label.add_css_class("cp-pairing-expiry-text");
    qr_expiry_label.set_halign(gtk4::Align::Center);
    qr_expiry_label.set_margin_top(8);
    inner.append(&qr_expiry_label);

    // 7. Inline transparent `allow_remote_show_pairing_code` switch row
    if let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() {
        let toggle_row_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        toggle_row_inner.set_hexpand(true);
        toggle_row_inner.set_valign(gtk4::Align::Center);

        let toggle_lbl = gtk4::Label::new(Some(&ctrl.translate("allow_remote_show_pairing_code")));
        toggle_lbl.set_xalign(0.0);
        toggle_lbl.set_hexpand(true);
        toggle_lbl.set_single_line_mode(true);
        toggle_lbl.set_ellipsize(pango::EllipsizeMode::End);
        toggle_row_inner.append(&toggle_lbl);

        let sw = gtk4::Switch::new();
        sw.add_css_class("cp-setting-switch");
        sw.set_active(settings.enable_remote_show_pairing_code);
        sw.set_valign(gtk4::Align::Center);
        sw.set_can_target(false);
        sw.set_focusable(false);
        toggle_row_inner.append(&sw);

        let toggle_btn = gtk4::Button::new();
        toggle_btn.add_css_class("cp-pairing-remote-row");
        toggle_btn.set_margin_top(16);
        toggle_btn.set_margin_bottom(8);
        toggle_btn.set_hexpand(true);
        toggle_btn.set_child(Some(&toggle_row_inner));

        let state = Rc::new(Cell::new(settings.enable_remote_show_pairing_code));
        let sw_c = sw.clone();
        let c = ctrl.clone();
        toggle_btn.connect_clicked(move |_| {
            let next = !state.get();
            state.set(next);
            sw_c.set_active(next);
            c.update_settings_patch(SettingsPatch {
                enable_remote_show_pairing_code: Some(next),
                ..Default::default()
            });
        });
        inner.append(&toggle_btn);
    }

    let active_view = ActivePairingCodeView {
        locked_banner: locked_banner.downgrade(),
        qr_container: qr_box.downgrade(),
        qr_expiry_label: qr_expiry_label.downgrade(),
        rendered_payload: Rc::new(RefCell::new(initial_payload)),
    };
    active_view.sync_from_snapshot(ctrl, snapshot.as_ref(), now_ms);
    ctrl.register_pairing_code_view(active_view);

    outer.append(&inner);
    outer.upcast()
}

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
    last_token_generation: Cell<Option<i64>>,
    disposed: Cell<bool>,
    auto_refresh_seq: Cell<u64>,

    peer_name_lbl: glib::WeakRef<gtk4::Label>,
    peer_os_lbl: glib::WeakRef<gtk4::Label>,
    fingerprint_lbl: glib::WeakRef<gtk4::Label>,
    pin_row: glib::WeakRef<gtk4::Box>,
    digit_boxes: [glib::WeakRef<gtk4::Box>; DevicesInputValidation::PIN_LENGTH],
    digit_labels: [glib::WeakRef<gtk4::Label>; DevicesInputValidation::PIN_LENGTH],
    error_lbl: glib::WeakRef<gtk4::Label>,
    terminal_lbl: glib::WeakRef<gtk4::Label>,
    cancel_btn: glib::WeakRef<gtk4::Button>,
    primary_btn: glib::WeakRef<gtk4::Button>,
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
                modal.sync_visuals(&c);
                c.spawn_pairing_v3_recover(modal.peer_app_instance_id.clone(), sid);
            });
            return;
        }

        if matches!(result, Ok(PairingV3UiResult::SessionReady { .. })) {
            self.pin_input.borrow_mut().clear();
        }
        self.apply_result(ctrl, result);
        self.focus_pin_row(ctrl);
    }

    fn apply_result(
        &self,
        ctrl: &MainWindowController,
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
        if self.disposed.get() || self.is_loading.get() {
            return;
        }
        let Some(host) = ctrl.lifecycle.active_host() else {
            return;
        };
        self.is_loading.set(true);
        self.sync_visuals(ctrl);
        let session = self.current_session(ctrl);
        let peer_id = self.peer_app_instance_id.clone();
        std::thread::spawn(move || {
            if let Some(s) = session {
                if s.state.is_terminal() {
                    let _ = host.pairing_v3_dismiss(&s.session_id);
                } else {
                    let _ = host.pairing_v3_cancel(&s.session_id);
                }
            }
            let _ = host.ignore_verify_device(&peer_id);
        });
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
            && let Some(host) = ctrl.lifecycle.active_host()
        {
            let sid = active.session_id;
            std::thread::spawn(move || {
                let _ = host.pairing_v3_cancel(&sid);
            });
        }
    }

    fn focus_pin_row(&self, ctrl: &MainWindowController) {
        if self.disposed.get() || self.is_input_locked(ctrl) {
            return;
        }
        let row_weak = self.pin_row.clone();
        glib::idle_add_local_once(move || {
            if let Some(row) = row_weak.upgrade()
                && row.is_visible()
            {
                row.grab_focus();
            }
        });
    }

    fn start_pairing(self: &Rc<Self>, ctrl: &Rc<MainWindowController>) {
        if self.disposed.get() || self.is_loading.get() {
            return;
        }
        self.is_loading.set(true);
        self.ui_error.set(None);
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
                    self.sync_visuals(ctrl);
                    ctrl.spawn_pairing_v3_recover(self.peer_app_instance_id.clone(), sid);
                }
            }
            PairingV3Recovery::Restart => {
                if let Some(sid) = session_id {
                    self.is_loading.set(true);
                    self.ui_error.set(None);
                    self.pin_input.borrow_mut().clear();
                    self.sync_visuals(ctrl);
                    ctrl.spawn_pairing_v3_restart(self.peer_app_instance_id.clone(), sid);
                }
            }
            PairingV3Recovery::None => {}
        }
    }

    fn sync_visuals(&self, ctrl: &MainWindowController) {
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

        let focused = self.pin_focused.get();
        let active_idx = pin.len().min(DevicesInputValidation::PIN_LENGTH - 1);
        let chars: Vec<char> = pin.chars().collect();
        for i in 0..DevicesInputValidation::PIN_LENGTH {
            if let Some(b) = self.digit_boxes[i].upgrade() {
                if ui_error.is_some() {
                    b.add_css_class("cp-error");
                    b.remove_css_class("cp-active");
                } else {
                    b.remove_css_class("cp-error");
                    if focused && !locked && i == active_idx {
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

        if let Some(primary) = self.primary_btn.upgrade() {
            if can_retry {
                primary.set_label(&ctrl.translate("retry"));
                primary.set_visible(true);
                primary.set_sensitive(!loading);
            } else if show_confirm {
                primary.set_label(&ctrl.translate("confirm"));
                primary.set_visible(true);
                primary.set_sensitive(!loading && can_submit);
            } else {
                primary.set_visible(false);
            }
        }
    }
}

fn wrap_modal_card(content: &gtk4::Widget) -> gtk4::Box {
    let center = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    center.set_halign(gtk4::Align::Center);
    center.set_valign(gtk4::Align::Center);
    center.set_hexpand(true);
    center.set_vexpand(true);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-devices-modal-card");
    card.set_size_request(380, -1);
    card.append(content);

    center.append(&card);
    center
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
            if let Some(h) = c.lifecycle.active_host() {
                let id_c = id.clone();
                std::thread::spawn(move || {
                    let _ = h.update_device_note_name(&id_c, &trimmed);
                });
            }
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
            if let Some(h) = c.lifecycle.active_host() {
                let id_c = id.clone();
                std::thread::spawn(move || {
                    let _ = h.remove_device(&id_c);
                });
            }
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
/// with peer identity card, 6-digit `36×48` OTP input boxes, key fingerprint, and recovery actions.
pub fn build_pairing_v3_trust_modal(
    ctrl: &Rc<MainWindowController>,
    dev: &PairedDeviceViewModel,
) -> (gtk4::Widget, Rc<ActivePairingV3Modal>) {
    let palette = ctrl.palette.get();
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 20);

    // 1. Header
    let (header_row, _) = dialog_header_row(
        CrossPasteIcon::Key,
        palette.scheme.primary,
        &ctrl.translate("pairing_v3_enter_pin_title"),
        None,
    );
    stack.append(&header_row);

    // 2. Description
    let desc = gtk4::Label::new(Some(&ctrl.translate_arg(
        "pairing_v3_enter_pin_desc",
        "device",
        &dev.display_name,
    )));
    desc.add_css_class("cp-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    stack.append(&desc);

    // 3. Peer identity card with platform badge + name/OS + key fingerprint
    let peer_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    peer_card.add_css_class("cp-pairing-peer-card");
    peer_card.set_valign(gtk4::Align::Center);
    peer_card.append(&device_platform_badge(
        dev.platform_kind,
        palette.info.color,
    ));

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
    peer_card.append(&peer_col);

    let fingerprint_lbl = gtk4::Label::new(None);
    fingerprint_lbl.add_css_class("cp-pairing-fingerprint");
    fingerprint_lbl.set_direction(gtk4::TextDirection::Ltr);
    fingerprint_lbl.set_valign(gtk4::Align::Center);
    fingerprint_lbl.set_visible(false);
    peer_card.append(&fingerprint_lbl);
    stack.append(&peer_card);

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

        let digit_lbl = gtk4::Label::new(None);
        digit_lbl.add_css_class("cp-pin-digit-lbl");
        digit_lbl.set_halign(gtk4::Align::Center);
        digit_lbl.set_valign(gtk4::Align::Center);
        digit_lbl.set_hexpand(true);
        digit_lbl.set_vexpand(true);
        digit_box.append(&digit_lbl);

        pin_row.append(&digit_box);
        boxes_vec.push(digit_box.downgrade());
        labels_vec.push(digit_lbl.downgrade());
    }
    stack.append(&pin_row);

    // 5. Error & terminal state feedback
    let error_lbl = gtk4::Label::new(None);
    error_lbl.add_css_class("cp-pairing-error-lbl");
    error_lbl.set_xalign(0.0);
    error_lbl.set_wrap(true);
    error_lbl.set_visible(false);
    stack.append(&error_lbl);

    let terminal_lbl = gtk4::Label::new(None);
    terminal_lbl.add_css_class("cp-dialog-desc");
    terminal_lbl.set_xalign(0.0);
    terminal_lbl.set_wrap(true);
    terminal_lbl.set_visible(false);
    stack.append(&terminal_lbl);

    // 6. Action buttons
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    let primary_btn = gtk4::Button::with_label(&ctrl.translate("confirm"));
    primary_btn.add_css_class("cp-dialog-filled-btn");
    primary_btn.set_sensitive(false);

    actions.append(&cancel_btn);
    actions.append(&primary_btn);
    stack.append(&actions);

    let digit_boxes: [glib::WeakRef<gtk4::Box>; DevicesInputValidation::PIN_LENGTH] =
        boxes_vec.try_into().expect("exact 6 digit boxes");
    let digit_labels: [glib::WeakRef<gtk4::Label>; DevicesInputValidation::PIN_LENGTH] =
        labels_vec.try_into().expect("exact 6 digit labels");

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
        last_token_generation: Cell::new(initial_gen),
        disposed: Cell::new(false),
        auto_refresh_seq: Cell::new(0),
        peer_name_lbl: peer_name_lbl.downgrade(),
        peer_os_lbl: peer_os_lbl.downgrade(),
        fingerprint_lbl: fingerprint_lbl.downgrade(),
        pin_row: pin_row.downgrade(),
        digit_boxes,
        digit_labels,
        error_lbl: error_lbl.downgrade(),
        terminal_lbl: terminal_lbl.downgrade(),
        cancel_btn: cancel_btn.downgrade(),
        primary_btn: primary_btn.downgrade(),
    });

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
        let cancel_weak = cancel_btn.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(b) = cancel_weak.upgrade() {
                b.grab_focus();
            }
        });
    } else {
        modal.focus_pin_row(ctrl);
    }

    (wrap_modal_card(stack.upcast_ref()).upcast(), modal)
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

// ============================================================================
// Floating Top-Centered Acceptor Token Card Stack (`TokenPopupOverlay` / `TokenView.kt` 1:1)
// ============================================================================

struct TokenCardBinding {
    session: PairingSessionViewModel,
    state_label: glib::WeakRef<gtk4::Label>,
    progress_fill: Option<glib::WeakRef<gtk4::Box>>,
    track_width: f64,
}

/// Active floating token popup stack so 250ms countdown & progress bar updates happen in place.
pub struct ActiveTokenPopupStack {
    pub signature: String,
    bindings: Vec<TokenCardBinding>,
}

impl ActiveTokenPopupStack {
    pub fn has_any_active_pin(&self) -> bool {
        self.bindings.iter().any(|b| {
            b.session.state == PairingSessionState::PinAvailable
                && b.session.pin.as_deref().is_some_and(|p| !p.is_empty())
        })
    }

    pub fn update_countdowns(&self, ctrl: &MainWindowController) {
        let now_ms = now_epoch_ms();
        for binding in &self.bindings {
            if binding.session.state != PairingSessionState::PinAvailable
                || binding.session.pin.as_deref().is_none_or(str::is_empty)
            {
                continue;
            }
            let secs = PairingTokenCardLogic::seconds_until(binding.session.pin_expires_at, now_ms);
            let progress = PairingTokenCardLogic::pin_progress(secs);
            if let Some(lbl) = binding.state_label.upgrade() {
                lbl.set_text(&ctrl.translate_arg(
                    "pairing_v3_expires_in",
                    "seconds",
                    &secs.to_string(),
                ));
            }
            if let Some(fill) = binding
                .progress_fill
                .as_ref()
                .and_then(glib::WeakRef::upgrade)
            {
                let w = (binding.track_width * progress).round().max(0.0) as i32;
                fill.set_size_request(w, TokenViewMetrics::PROGRESS_BAR_HEIGHT);
            }
        }
    }
}

pub fn token_popup_signature(sessions: &[PairingSessionViewModel], locale: &str) -> String {
    let mut out = String::from(locale);
    for s in sessions {
        use std::fmt::Write;
        let _ = write!(
            &mut out,
            "|{}:{:?}:{}:{:?}:{}:{}:{}",
            s.session_id,
            s.state,
            s.token_generation,
            s.pin,
            s.pin_expires_at,
            s.peer_display_name,
            s.peer_key_fingerprint_display
        );
    }
    out
}

/// Builds the top-centered floating stack of incoming Pairing v3 Acceptor PIN cards.
pub fn build_token_popup_stack(
    ctrl: &Rc<MainWindowController>,
    sessions: &[PairingSessionViewModel],
    signature: String,
) -> (gtk4::Widget, ActiveTokenPopupStack) {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    stack.set_halign(gtk4::Align::Center);
    stack.set_valign(gtk4::Align::Start);

    let mut bindings = Vec::with_capacity(sessions.len());
    for session in sessions {
        let (card, binding) = build_acceptor_token_card(ctrl, session);
        stack.append(&card);
        bindings.push(binding);
    }

    let root: gtk4::Widget = if sessions.len() == 1 {
        stack.upcast()
    } else {
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(520)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .build();
        scroll.add_css_class("cp-main-content-scroll");
        scroll.set_child(Some(&stack));
        scroll.upcast()
    };

    let active = ActiveTokenPopupStack {
        signature,
        bindings,
    };
    active.update_countdowns(ctrl);
    (root, active)
}

fn build_acceptor_token_card(
    ctrl: &Rc<MainWindowController>,
    session: &PairingSessionViewModel,
) -> (gtk4::Box, TokenCardBinding) {
    let has_visible_pin = session.state == PairingSessionState::PinAvailable
        && session.pin.as_deref().is_some_and(|p| !p.is_empty());

    let display_name = {
        let trimmed = session.peer_display_name.trim();
        if trimmed.is_empty() {
            session.peer_app_instance_id.as_str()
        } else {
            trimmed
        }
    };
    let close_tooltip = ctrl.translate(if session.state.is_terminal() {
        "pairing_v3_dismiss"
    } else {
        "pairing_v3_reject"
    });
    let state_css = match session.state {
        PairingSessionState::Trusted => "cp-token-popup-state-primary",
        PairingSessionState::Rejected
        | PairingSessionState::Cancelled
        | PairingSessionState::Expired
        | PairingSessionState::Failed => "cp-token-popup-state-error",
        _ => "cp-token-popup-meta",
    };

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-token-popup-card");
    card.set_size_request(TokenViewMetrics::CARD_WIDTH, -1);
    card.set_halign(gtk4::Align::Center);

    // Header row: centered `pairing_code` title + top-right close button (`TokenView.kt`)
    let header = gtk4::Overlay::new();
    header.set_margin_top(14);
    header.set_margin_start(12);
    header.set_margin_end(8);

    let title_lbl = gtk4::Label::new(Some(&ctrl.translate("pairing_code")));
    title_lbl.add_css_class("cp-token-popup-title");
    title_lbl.set_halign(gtk4::Align::Center);
    title_lbl.set_valign(gtk4::Align::Center);
    title_lbl.set_margin_start(36);
    title_lbl.set_margin_end(36);
    title_lbl.set_single_line_mode(true);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    header.set_child(Some(&title_lbl));

    let close_btn = gtk4::Button::new();
    close_btn.add_css_class("cp-dialog-close-btn");
    close_btn.set_size_request(32, 32);
    close_btn.set_halign(gtk4::Align::End);
    close_btn.set_valign(gtk4::Align::Center);
    close_btn.set_tooltip_text(Some(&close_tooltip));
    close_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 16)));
    {
        let host = ctrl.lifecycle.active_host();
        let sid = session.session_id.clone();
        let is_terminal = session.state.is_terminal();
        close_btn.connect_clicked(move |_| {
            if let Some(h) = host.clone() {
                let sid_c = sid.clone();
                std::thread::spawn(move || {
                    if is_terminal {
                        let _ = h.pairing_v3_dismiss(&sid_c);
                    } else {
                        let _ = h.pairing_v3_reject(&sid_c);
                    }
                });
            }
        });
    }
    header.add_overlay(&close_btn);
    card.append(&header);

    // Peer display name
    if !display_name.is_empty() {
        let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(display_name)));
        name_lbl.add_css_class("cp-token-popup-device");
        name_lbl.set_halign(gtk4::Align::Center);
        name_lbl.set_margin_top(2);
        name_lbl.set_margin_start(12);
        name_lbl.set_margin_end(12);
        name_lbl.set_single_line_mode(true);
        name_lbl.set_ellipsize(pango::EllipsizeMode::End);
        card.append(&name_lbl);
    }

    // Key fingerprint
    if !session.peer_key_fingerprint_display.is_empty() {
        let fp_lbl = gtk4::Label::new(Some(&ctrl.translate_arg(
            "pairing_v3_key_fingerprint",
            "fingerprint",
            &session.peer_key_fingerprint_display,
        )));
        fp_lbl.add_css_class("cp-token-popup-meta");
        fp_lbl.set_halign(gtk4::Align::Center);
        fp_lbl.set_justify(gtk4::Justification::Center);
        fp_lbl.set_wrap(true);
        fp_lbl.set_margin_top(2);
        fp_lbl.set_margin_start(12);
        fp_lbl.set_margin_end(12);
        card.append(&fp_lbl);
    }

    // State / countdown line
    let state_label = gtk4::Label::new(None);
    if !has_visible_pin {
        state_label.set_text(&ctrl.pairing_state_text(session.state));
    }
    state_label.add_css_class(state_css);
    state_label.set_halign(gtk4::Align::Center);
    state_label.set_justify(gtk4::Justification::Center);
    state_label.set_wrap(true);
    state_label.set_margin_top(2);
    state_label.set_margin_start(12);
    state_label.set_margin_end(12);
    if !has_visible_pin {
        state_label.set_margin_bottom(12);
    }
    card.append(&state_label);

    let mut progress_fill_weak = None;
    let mut track_width = 0.0;

    if has_visible_pin && let Some(pin) = &session.pin {
        // 6-digit OTPCodeBox (`36×48`, `12px` radius, `14px` spacing, always LTR)
        let digits_row = gtk4::Box::new(
            gtk4::Orientation::Horizontal,
            TokenViewMetrics::DIGIT_BOX_SPACING,
        );
        digits_row.set_direction(gtk4::TextDirection::Ltr);
        digits_row.set_halign(gtk4::Align::Center);
        digits_row.set_margin_top(12);
        digits_row.set_margin_bottom(14);
        digits_row.set_margin_start(12);
        digits_row.set_margin_end(12);

        for ch in pin.chars() {
            let box_w = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            box_w.add_css_class("cp-pin-digit-box");
            box_w.add_css_class("cp-token-display");
            box_w.set_size_request(
                TokenViewMetrics::DIGIT_BOX_WIDTH,
                TokenViewMetrics::DIGIT_BOX_HEIGHT,
            );
            box_w.set_hexpand(false);
            box_w.set_vexpand(false);
            let mut buf = [0u8; 4];
            let lbl = gtk4::Label::new(Some(ch.encode_utf8(&mut buf)));
            lbl.add_css_class("cp-pin-digit-lbl");
            lbl.set_halign(gtk4::Align::Center);
            lbl.set_valign(gtk4::Align::Center);
            lbl.set_hexpand(true);
            lbl.set_vexpand(true);
            box_w.append(&lbl);
            digits_row.append(&box_w);
        }
        card.append(&digits_row);

        // Draining progress bar (`90%` of inner width, `6px` height, capsule)
        track_width = f64::from(TokenViewMetrics::CARD_WIDTH - 24)
            * TokenViewMetrics::PROGRESS_BAR_WIDTH_RATIO;
        let track_px = track_width.round() as i32;

        let track = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        track.add_css_class("cp-token-progress-track");
        track.set_size_request(track_px, TokenViewMetrics::PROGRESS_BAR_HEIGHT);
        track.set_halign(gtk4::Align::Center);
        track.set_margin_bottom(12);
        track.set_overflow(gtk4::Overflow::Hidden);

        let fill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        fill.add_css_class("cp-token-progress-fill");
        fill.set_size_request(track_px, TokenViewMetrics::PROGRESS_BAR_HEIGHT);
        fill.set_halign(gtk4::Align::Start);
        track.append(&fill);
        card.append(&track);

        progress_fill_weak = Some(fill.downgrade());
    }

    let binding = TokenCardBinding {
        session: session.clone(),
        state_label: state_label.downgrade(),
        progress_fill: progress_fill_weak,
        track_width,
    };

    (card, binding)
}
