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
    DeviceConnectState, DevicePlatformKind, DeviceStatusIcon, DeviceStatusPresentation,
    DeviceStatusTone, DeviceUiModel, DeviceVersionRelation, DevicesSnapshot, LocalDeviceViewModel,
    NearbyDeviceViewModel, PairingSessionState, PairingSessionViewModel, PairingV3Recovery,
    PairingV3UiError, PairingV3UiResult, SettingsPatch, ThemePalette,
    resolve_device_preferred_channel_detail_i18n_key, resolve_local_cloud_status_presentation,
    resolve_peer_status_presentation,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::{ArgbColor, format_css_u32};
use crate::icons::CrossPasteIcon;
use crate::stores::devices_store::{
    DevicesInputValidation, PairingCodeMetrics, PairingTokenCardLogic, TokenViewMetrics,
    render_qr_code_rgba,
};
use crate::ui::icons::icon_image;
use crate::ui::main_window::router::{CrossPasteWebUrl, MainWindowRoute};
use crate::ui::main_window::widgets::{apply_inline_css, platform_icon};
use crate::ui::main_window::{MainWindowController, now_epoch_ms};
use crate::ui::search::paste_card::sanitize_for_gtk_label;

const RELEASES_URL: &str = "https://github.com/CrossPaste/crosspaste-desktop/releases";
const QR_DISPLAY_SIZE: i32 = 240;

/// Modal dialogs presented over the Main Window for device actions (1:1 with Kotlin/macOS/Windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveDevicesDialog {
    CurrentDevice,
    AddDevice,
    EditNote(DeviceUiModel),
    RemoveDevice(DeviceUiModel),
}

mod cards;
mod modals;
mod pairing_code;
mod token_overlay;

pub use cards::build_add_device_fab;
pub use modals::{
    ActiveAddDeviceModal, ActivePairingV3Modal, build_add_device_modal, build_current_device_modal,
    build_edit_note_modal, build_pairing_v3_trust_modal, build_remove_device_modal,
};
pub use pairing_code::{
    ActivePairingCodeView, build_pairing_code_page, refresh_pairing_code_countdown,
};
pub use token_overlay::{ActiveTokenPopupStack, build_token_popup_stack, token_popup_signature};

use cards::{
    build_device_info_section, build_incompatible_section, build_local_cloud_sync_control_section,
    build_local_device_row_card, build_nearby_device_row_card, build_nearby_refresh_button,
    build_not_found_nearby_card, build_offline_devices_toggle, build_paired_device_row_card,
    build_searching_nearby_card, build_sync_control_section, circle_icon_action_button,
    device_card_container, device_name_and_os_column, device_platform_badge, device_section_header,
    format_platform_os,
};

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
    {
        let c = ctrl.clone();
        list.append(&build_local_device_row_card(
            ctrl,
            &snapshot.local_device,
            true,
            Some(Box::new(move || {
                c.navigate(MainWindowRoute::LocalDeviceDetail, None);
            })),
        ));
    }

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
// Local Device Detail Page
// ============================================================================

pub fn build_local_device_detail_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 24);
    root.set_hexpand(true);
    root.set_vexpand(false);
    root.set_valign(gtk4::Align::Start);

    let local_opt = ctrl
        .stores
        .devices
        .borrow()
        .snapshot()
        .map(|snap| snap.local_device.clone());
    let Some(local) = local_opt else {
        return root.upcast();
    };

    root.append(&build_local_device_row_card(ctrl, &local, false, None));

    if local.cloud_entitled {
        root.append(&build_local_cloud_sync_control_section(ctrl, &local));
    }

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
    root.append(&build_device_info_section(ctrl, &rows));

    root.upcast()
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

    // 2. Conditional IncompatibleDeviceSection (LAN version compatibility)
    if let Some(lan) = &dev.lan
        && lan.version_relation != DeviceVersionRelation::EqualTo
    {
        root.append(&build_incompatible_section(ctrl, lan.version_relation));
    }

    // 3. SyncControlSection
    root.append(&build_sync_control_section(ctrl, &dev));

    // 4. DeviceInfoSection (preferred active sync channel + LAN-paired or pure-cloud peer rows)
    let unknown = ctrl.translate("unknown");
    let mut rows = vec![(
        ctrl.translate("device_sync_channel"),
        ctrl.translate(resolve_device_preferred_channel_detail_i18n_key(&dev)),
    )];
    if let Some(lan) = &dev.lan {
        rows.extend([
            (ctrl.translate("app_version"), lan.app_version.clone()),
            (ctrl.translate("user_name"), lan.user_name.clone()),
            (ctrl.translate("device_id"), dev.device_id.clone()),
            (ctrl.translate("arch"), dev.arch.clone()),
            (
                ctrl.translate("connect_host"),
                lan.connect_host_address
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| unknown.clone()),
            ),
            (
                ctrl.translate("port"),
                if lan.port == 0 {
                    unknown
                } else {
                    lan.port.to_string()
                },
            ),
        ]);
    } else {
        rows.push((ctrl.translate("device_id"), dev.device_id.clone()));
        if !dev.arch.trim().is_empty() {
            rows.push((ctrl.translate("arch"), dev.arch.clone()));
        }
    }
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

    let c = ctrl.clone();
    let id = dev.app_instance_id.clone();
    let unblock_btn = circle_icon_action_button(
        CrossPasteIcon::Remove,
        "cp-circle-error",
        &ctrl.translate("remove_blacklist"),
        false,
        Box::new(move || c.spawn_unblock_device(id.clone())),
    );

    device_card_container(primary.upcast(), Some(unblock_btn.upcast()), false, None).upcast()
}
