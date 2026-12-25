//! Network / Sync settings page and live counter reconciliation.

use super::*;
use crate::stores::settings_store::{
    compute_discovery_toggle, compute_network_interface_toggle, format_sync_port,
};

// ============================================================================
// Network / Sync Settings (`NetworkSettingsContentView.kt`
// + `DesktopNetworkSettingsContentView.kt`)
// ============================================================================

pub fn build_network_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() else {
        return root.upcast();
    };
    let small_opts = SettingRowOptions::small();

    // Section 1: Local Devices (Discovery toggle + Network interfaces + read-only Port)
    root.append(&section_header(&ctrl.translate("local_devices"), 0, None));

    let ifaces_snapshot = ctrl.stores.settings.borrow().network_interfaces().cloned();
    let available_iface_names: Vec<String> = ifaces_snapshot
        .as_ref()
        .map(|s| s.interfaces.iter().map(|i| i.name.clone()).collect())
        .unwrap_or_default();

    let local_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    local_card.add_css_class("cp-setting-card");
    local_card.set_overflow(gtk4::Overflow::Hidden);

    {
        let c_disc = ctrl.clone();
        local_card.append(&setting_switch_item_with_options(
            Some((CrossPasteIcon::Visibility, palette.icon_colors.blue)),
            &ctrl.translate("allow_discovery_by_new_devices"),
            None,
            settings.enable_discovery,
            true,
            small_opts,
            Box::new(move |v| {
                let (next_ifaces, next_disc) = compute_discovery_toggle(&available_iface_names, v);
                c_disc.update_settings_patch(SettingsPatch {
                    enable_discovery: Some(next_disc),
                    use_network_interfaces: Some(next_ifaces),
                    ..Default::default()
                });
            }),
        ));
    }

    local_card.append(&row_divider(DIVIDER_INSET_NORMAL));

    match ifaces_snapshot {
        None => {
            let loading_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            loading_row.add_css_class("cp-setting-row");
            loading_row.add_css_class("cp-setting-row-small");
            loading_row.set_valign(gtk4::Align::Center);
            let sp = gtk4::Spinner::new();
            sp.set_size_request(16, 16);
            sp.start();
            loading_row.append(&sp);
            local_card.append(&loading_row);
        }
        Some(snap) if snap.interfaces.is_empty() => {
            local_card.append(&setting_list_item_with_options(
                None,
                &ctrl.translate("no_network_interface_available"),
                None,
                None,
                false,
                small_opts,
                None,
            ));
        }
        Some(snap) => {
            let virtual_lbl = ctrl.translate("virtual");
            for iface in snap.interfaces {
                let selected = settings.use_network_interfaces.contains(&iface.name);
                let cidr = format!("{}/{}", iface.host_address, iface.network_prefix_length);
                let c = ctrl.clone();
                let current_sel = settings.use_network_interfaces.clone();
                let name = iface.name.clone();
                local_card.append(&compact_checkbox_row(
                    &iface.name,
                    iface.is_likely_virtual,
                    &virtual_lbl,
                    &cidr,
                    selected,
                    Box::new(move |checked| {
                        let (next, enable_discovery) =
                            compute_network_interface_toggle(&current_sel, &name, checked);
                        c.update_settings_patch(SettingsPatch {
                            use_network_interfaces: Some(next),
                            enable_discovery: Some(enable_discovery),
                            ..Default::default()
                        });
                    }),
                ));
            }
        }
    }

    local_card.append(&row_divider(DIVIDER_INSET_NORMAL));

    let port_text = format_sync_port(settings.port, &ctrl.translate("unknown"));
    let port_lbl = gtk4::Label::new(Some(&port_text));
    port_lbl.add_css_class("cp-row-trailing-mono");
    local_card.append(&setting_list_item_with_options(
        Some((CrossPasteIcon::Power, palette.icon_colors.purple)),
        &ctrl.translate("port"),
        None,
        Some(port_lbl.upcast()),
        false,
        small_opts,
        None,
    ));

    root.append(&local_card);

    // Section 2: Sync Settings (Encrypted Sync, File Size Limit + Counter, Auto Pull + Write, Relay)
    root.append(&section_header(&ctrl.translate("sync_settings"), 16, None));

    let mut sync_rows: Vec<gtk4::Widget> = Vec::new();
    {
        let c = ctrl.clone();
        sync_rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::Shield, palette.icon_colors.green)),
            &ctrl.translate("encrypted_sync"),
            None,
            settings.enable_encrypt_sync,
            true,
            small_opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_encrypt_sync: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    {
        let c = ctrl.clone();
        sync_rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::SyncAlt, palette.icon_colors.indigo)),
            &ctrl.translate("sync_file_size_limit"),
            None,
            settings.enabled_sync_file_size_limit,
            true,
            small_opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enabled_sync_file_size_limit: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    if settings.enabled_sync_file_size_limit {
        let c = ctrl.clone();
        let (counter, handle) = setting_counter_control(
            settings.max_sync_file_size_mib.max(0),
            0,
            None,
            1,
            "MB",
            true,
            Rc::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    max_sync_file_size_mib: Some(v),
                    ..Default::default()
                });
            }),
        );
        ctrl.register_network_counters(ActiveNetworkCounters {
            max_sync_file_size: handle,
        });
        sync_rows.push(setting_list_item_with_options(
            Some((CrossPasteIcon::Docs, palette.icon_colors.red)),
            &ctrl.translate("max_sync_file_size"),
            None,
            Some(counter.upcast()),
            false,
            small_opts,
            None,
        ));
    }
    {
        let c = ctrl.clone();
        sync_rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::Sync, palette.icon_colors.blue)),
            &ctrl.translate("auto_pull_missed_pastes"),
            None,
            settings.enable_auto_paste_pull,
            true,
            small_opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_auto_paste_pull: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    if settings.enable_auto_paste_pull {
        let c = ctrl.clone();
        sync_rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::ContentPaste, palette.icon_colors.purple)),
            &ctrl.translate("auto_pull_write_clipboard"),
            None,
            settings.enable_auto_pull_write_clipboard,
            true,
            small_opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_auto_pull_write_clipboard: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    {
        let c = ctrl.clone();
        sync_rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::Share, palette.icon_colors.yellow)),
            &ctrl.translate("enable_clipboard_relay"),
            None,
            settings.enable_clipboard_relay,
            true,
            small_opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_clipboard_relay: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    root.append(&setting_section_card(sync_rows, DIVIDER_INSET_NORMAL));

    // Section 3: Content types to sync (exact order & PasteTypeExt icons)
    root.append(&section_header_with_info(
        &ctrl.translate("sync_content_types"),
        &ctrl.translate("sync_content_types_desc"),
        16,
        None,
    ));
    let type_icons = palette.paste_type_icons;
    type SyncPatchBuilder = fn(bool) -> SettingsPatch;
    let type_switches: [(&str, CrossPasteIcon, _, bool, SyncPatchBuilder); 7] = [
        (
            "sync_text",
            CrossPasteIcon::Title,
            type_icons.text,
            settings.enable_sync_text,
            |v| SettingsPatch {
                enable_sync_text: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_url",
            CrossPasteIcon::Link,
            type_icons.url,
            settings.enable_sync_url,
            |v| SettingsPatch {
                enable_sync_url: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_html",
            CrossPasteIcon::Code,
            type_icons.html,
            settings.enable_sync_html,
            |v| SettingsPatch {
                enable_sync_html: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_rtf",
            CrossPasteIcon::Article,
            type_icons.rtf,
            settings.enable_sync_rtf,
            |v| SettingsPatch {
                enable_sync_rtf: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_image",
            CrossPasteIcon::Image,
            type_icons.image,
            settings.enable_sync_image,
            |v| SettingsPatch {
                enable_sync_image: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_file",
            CrossPasteIcon::Docs,
            type_icons.file,
            settings.enable_sync_file,
            |v| SettingsPatch {
                enable_sync_file: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_color",
            CrossPasteIcon::Palette,
            type_icons.color,
            settings.enable_sync_color,
            |v| SettingsPatch {
                enable_sync_color: Some(v),
                ..Default::default()
            },
        ),
    ];
    let mut type_rows = Vec::with_capacity(type_switches.len());
    for (key, icon, color_pair, checked, make_patch) in type_switches {
        let c = ctrl.clone();
        type_rows.push(setting_switch_item_with_options(
            Some((icon, color_pair)),
            &ctrl.translate(key),
            None,
            checked,
            true,
            small_opts,
            Box::new(move |v| c.update_settings_patch(make_patch(v))),
        ));
    }
    root.append(&setting_section_card(type_rows, DIVIDER_INSET_NORMAL));

    // Section 4: Blacklist
    root.append(&section_header(&ctrl.translate("blacklist"), 16, None));
    let blocked = ctrl
        .stores
        .devices
        .borrow()
        .snapshot()
        .map(|s| s.blocked_devices.clone())
        .unwrap_or_default();
    if blocked.is_empty() {
        root.append(&setting_section_card(
            vec![setting_list_item_with_options(
                None,
                &ctrl.translate("no_blocked_devices"),
                None,
                None,
                false,
                small_opts,
                None,
            )],
            0,
        ));
    } else {
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        for dev in blocked {
            list.append(
                &crate::ui::main_window::devices_pages::build_blocked_device_row_card(ctrl, &dev),
            );
        }
        root.append(&list);
    }

    root.upcast()
}

// ============================================================================
// Storage Settings (`StorageSettingsContentView.kt` + `StorageStatisticsView.kt`
// + `DesktopStoragePathManager.kt`)
// ============================================================================

/// Weak handle for the mounted `NetworkSettings` counter so echoed numeric saves sync in place.
#[derive(Clone)]
pub struct ActiveNetworkCounters {
    max_sync_file_size: SettingCounterHandle,
}

impl ActiveNetworkCounters {
    pub fn sync_from_settings(&self, settings: &SettingsSnapshot) -> bool {
        self.max_sync_file_size
            .sync_value(settings.max_sync_file_size_mib.max(0))
    }
}

/// Returns `true` when all non-counter `NetworkSettings` fields are unchanged between snapshots.
pub fn network_settings_only_counters_changed(
    prev: &SettingsSnapshot,
    next: &SettingsSnapshot,
) -> bool {
    prev.enable_discovery == next.enable_discovery
        && prev.use_network_interfaces == next.use_network_interfaces
        && prev.port == next.port
        && prev.enable_encrypt_sync == next.enable_encrypt_sync
        && prev.enabled_sync_file_size_limit == next.enabled_sync_file_size_limit
        && prev.enable_auto_paste_pull == next.enable_auto_paste_pull
        && prev.enable_auto_pull_write_clipboard == next.enable_auto_pull_write_clipboard
        && prev.enable_clipboard_relay == next.enable_clipboard_relay
        && prev.enable_sync_text == next.enable_sync_text
        && prev.enable_sync_url == next.enable_sync_url
        && prev.enable_sync_html == next.enable_sync_html
        && prev.enable_sync_rtf == next.enable_sync_rtf
        && prev.enable_sync_image == next.enable_sync_image
        && prev.enable_sync_file == next.enable_sync_file
        && prev.enable_sync_color == next.enable_sync_color
}
