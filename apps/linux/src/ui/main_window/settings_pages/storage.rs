//! Storage settings page, statistics card, and live counter reconciliation.

use super::*;

/// saved values in place without rebuilding sibling counters or discarding an active draft.
#[derive(Clone)]
/// Weak handles for the mounted `StorageSettings` counters so saving one counter on blur syncs
pub struct ActiveStorageCounters {
    max_non_file_paste_size: SettingCounterHandle,
    max_backup_file_size: SettingCounterHandle,
    max_storage: Option<SettingCounterHandle>,
    cleanup_percentage: Option<SettingCounterHandle>,
}

impl ActiveStorageCounters {
    pub fn sync_from_settings(&self, settings: &SettingsSnapshot) -> bool {
        let mut ok = self
            .max_non_file_paste_size
            .sync_value(settings.max_non_file_paste_size_mib.clamp(1, 64))
            && self
                .max_backup_file_size
                .sync_value(settings.max_backup_file_size_mib.max(0));
        if let Some(ref max_storage) = self.max_storage {
            ok = ok && max_storage.sync_value(settings.max_storage_mib.max(256));
        }
        if let Some(ref pct) = self.cleanup_percentage {
            ok = ok && pct.sync_value(i64::from(settings.cleanup_percentage.clamp(10, 50)));
        }
        ok
    }
}

/// Returns `true` when all non-counter `StorageSettings` fields are unchanged between snapshots.
pub fn storage_settings_only_counters_changed(
    prev: &SettingsSnapshot,
    next: &SettingsSnapshot,
) -> bool {
    prev.effective_storage_path == next.effective_storage_path
        && prev.use_default_storage_path == next.use_default_storage_path
        && prev.large_file_destination_path == next.large_file_destination_path
        && prev.resolved_large_file_destination_path == next.resolved_large_file_destination_path
        && prev.enable_expiration_cleanup == next.enable_expiration_cleanup
        && prev.image_clean_time_index == next.image_clean_time_index
        && prev.file_clean_time_index == next.file_clean_time_index
        && prev.text_retention_minutes == next.text_retention_minutes
        && prev.clear_system_clipboard_on_expire == next.clear_system_clipboard_on_expire
        && prev.enable_threshold_cleanup == next.enable_threshold_cleanup
}

type StorageStatSlotPair = (glib::WeakRef<gtk4::Box>, glib::WeakRef<gtk4::Box>);

/// Weak widget handles for the mounted Storage Statistics table so periodic 5s refreshes and
/// `All`/`Tagged` filter toggles update only the statistics cells in place without rebuilding
/// the rest of the `StorageSettings` page (preserving focused counter inputs and open popovers).
#[derive(Clone)]
pub struct ActiveStorageStatsTable {
    filter_handle: AnimatedSegmentedHandle,
    slots: [StorageStatSlotPair; 8],
}

impl ActiveStorageStatsTable {
    pub fn set_tagged_only(&self, tagged_only: bool) -> bool {
        self.filter_handle
            .set_selected(usize::from(tagged_only), true)
    }

    pub fn update_stats(&self, stats: Option<&StorageStatisticsViewModel>) -> bool {
        let values: [Option<(i64, &str)>; 8] = match stats {
            Some(s) => [
                Some((s.paste_count, s.paste_size_formatted.as_str())),
                Some((s.text_count, s.text_size_formatted.as_str())),
                Some((s.color_count, s.color_size_formatted.as_str())),
                Some((s.url_count, s.url_size_formatted.as_str())),
                Some((s.html_count, s.html_size_formatted.as_str())),
                Some((s.rtf_count, s.rtf_size_formatted.as_str())),
                Some((s.image_count, s.image_size_formatted.as_str())),
                Some((s.file_count, s.file_size_formatted.as_str())),
            ],
            None => [None; 8],
        };

        for ((count_weak, size_weak), entry) in self.slots.iter().zip(values) {
            let (Some(count_slot), Some(size_slot)) = (count_weak.upgrade(), size_weak.upgrade())
            else {
                return false;
            };
            let count_text = entry.map(|(c, _)| c.to_string());
            let size_text = entry.map(|(_, sz)| sanitize_for_gtk_label(sz));
            render_storage_stat_slot(&count_slot, count_text.as_deref());
            render_storage_stat_slot(&size_slot, size_text.as_deref());
        }
        true
    }
}

fn render_storage_stat_slot(slot: &gtk4::Box, text: Option<&str>) {
    clear_box(slot);
    if let Some(value) = text {
        let lbl = gtk4::Label::new(Some(value));
        lbl.add_css_class("cp-stat-value-lbl");
        lbl.set_xalign(1.0);
        lbl.set_halign(gtk4::Align::Fill);
        lbl.set_hexpand(true);
        slot.append(&lbl);
    } else {
        let sp = gtk4::Spinner::new();
        sp.set_size_request(14, 14);
        sp.set_halign(gtk4::Align::End);
        sp.set_hexpand(true);
        sp.start();
        slot.append(&sp);
    }
}

pub fn build_storage_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() else {
        return root.upcast();
    };

    // 1. Storage Statistics (with All / Tagged AnimatedSegmentedControl in header)
    let tagged_only = ctrl.stores.storage.borrow().storage_stats_tagged_only();
    let filter_labels = vec![ctrl.translate("all"), ctrl.translate("tagged")];
    let (filter_toggle, filter_handle) = {
        let c = ctrl.clone();
        animated_segmented_control_with_handle(
            &filter_labels,
            usize::from(tagged_only),
            palette,
            Rc::new(move |idx| c.set_storage_stats_tagged_only(idx == 1)),
        )
    };

    root.append(&section_header(
        &ctrl.translate("storage_statistics"),
        0,
        Some(filter_toggle.upcast_ref()),
    ));
    let (stats_card, slots) = build_storage_statistics_card(ctrl);
    ctrl.register_storage_stats_table(ActiveStorageStatsTable {
        filter_handle,
        slots,
    });
    root.append(&stats_card);

    // 2. Storage Directory (`DesktopStoragePathManager.kt`)
    root.append(&section_header(
        &ctrl.translate("storage_directory"),
        16,
        None,
    ));
    let display_path = if settings.effective_storage_path.is_empty() {
        ctrl.translate("storage_path_default")
    } else {
        settings.effective_storage_path.clone()
    };
    let path_subtitle = if settings.use_default_storage_path {
        ctrl.translate("storage_path_default")
    } else {
        ctrl.translate("storage_path_custom")
    };
    let is_migrating = ctrl.stores.storage.borrow().is_migrating();
    let change_btn = gtk4::Button::with_label(&if is_migrating {
        ctrl.translate("loading")
    } else {
        ctrl.translate("change")
    });
    change_btn.add_css_class("cp-tonal-btn");
    change_btn.set_sensitive(!is_migrating);
    {
        let c = ctrl.clone();
        change_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            open_folder_chooser(
                &c.window,
                &c.translate("storage_migration_title"),
                &c.translate("confirm"),
                &c.translate("cancel"),
                Box::new(move |target_path| {
                    match c2.check_storage_migration_path(target_path.clone()) {
                        Ok(Some(err_key)) => {
                            c2.show_toast(
                                &c2.translate_or_raw(&err_key),
                                None,
                                NotificationMessageType::Warning,
                                3_500,
                            );
                            return;
                        }
                        Err(err) => {
                            let message = match &err {
                                crosspaste_ui_core::UiError::InvalidInput(key) => {
                                    c2.translate_or_raw(key)
                                }
                                _ => err.to_string(),
                            };
                            c2.show_toast(
                                &c2.translate("save_failed"),
                                Some(&message),
                                NotificationMessageType::Error,
                                4_500,
                            );
                            return;
                        }
                        Ok(None) => {}
                    }
                    let c3 = c2.clone();
                    let path_c = target_path.clone();
                    c2.open_confirm_modal(
                        c2.translate("storage_migration_title"),
                        format!(
                            "{}\n{}: {}",
                            c2.translate("storage_migration_desc"),
                            c2.translate("storage_migration_path"),
                            target_path
                        ),
                        c2.translate("cancel"),
                        c2.translate("confirm"),
                        false,
                        Rc::new(move || c3.spawn_migrate_storage(path_c.clone())),
                    );
                }),
            );
        });
    }
    root.append(&setting_section_card(
        vec![setting_list_item_with_options(
            Some((CrossPasteIcon::Folder, palette.icon_colors.amber)),
            &display_path,
            Some(&path_subtitle),
            Some(change_btn.upcast()),
            false,
            SettingRowOptions::path_title(),
            None,
        )],
        DIVIDER_INSET_NORMAL,
    ));

    // 3. Size Limits (`SizeLimitsCard`)
    root.append(&section_header(&ctrl.translate("size_limits"), 16, None));

    let (nf_counter, nf_handle) = {
        let c = ctrl.clone();
        setting_counter_control(
            settings.max_non_file_paste_size_mib.clamp(1, 64),
            1,
            Some(64),
            1,
            "MB",
            true,
            Rc::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    max_non_file_paste_size_mib: Some(v),
                    ..Default::default()
                });
            }),
        )
    };
    let (bf_counter, bf_handle) = {
        let c = ctrl.clone();
        setting_counter_control(
            settings.max_backup_file_size_mib.max(0),
            0,
            None,
            1,
            "MB",
            true,
            Rc::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    max_backup_file_size_mib: Some(v),
                    ..Default::default()
                });
            }),
        )
    };

    let dest_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    if !settings.large_file_destination_path.trim().is_empty() {
        let reset_btn = gtk4::Button::with_label(&ctrl.translate("use_default_folder"));
        reset_btn.add_css_class("cp-text-btn");
        let c = ctrl.clone();
        reset_btn.connect_clicked(move |_| {
            c.update_settings_patch(SettingsPatch {
                large_file_destination_path: Some(String::new()),
                ..Default::default()
            });
        });
        dest_actions.append(&reset_btn);
    }
    let pick_btn = gtk4::Button::with_label(&ctrl.translate("change"));
    pick_btn.add_css_class("cp-tonal-btn");
    {
        let c = ctrl.clone();
        pick_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            open_folder_chooser(
                &c.window,
                &c.translate("large_file_destination"),
                &c.translate("confirm"),
                &c.translate("cancel"),
                Box::new(
                    move |dir| match c2.validate_large_file_destination(dir.clone()) {
                        Ok(Some(err_key)) => {
                            c2.show_toast(
                                &c2.translate_or_raw(&err_key),
                                None,
                                NotificationMessageType::Warning,
                                3_500,
                            );
                        }
                        Err(err) => {
                            let message = match &err {
                                crosspaste_ui_core::UiError::InvalidInput(key) => {
                                    c2.translate_or_raw(key)
                                }
                                _ => err.to_string(),
                            };
                            c2.show_toast(
                                &c2.translate("save_failed"),
                                Some(&message),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                        Ok(None) => {
                            c2.update_settings_patch(SettingsPatch {
                                large_file_destination_path: Some(dir),
                                ..Default::default()
                            });
                        }
                    },
                ),
            );
        });
    }
    dest_actions.append(&pick_btn);

    let resolved_dest = if settings.resolved_large_file_destination_path.is_empty() {
        &settings.large_file_destination_path
    } else {
        &settings.resolved_large_file_destination_path
    };

    let size_limit_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Title, palette.icon_colors.cyan)),
            &ctrl.translate("max_non_file_paste_size"),
            Some(&ctrl.translate("max_non_file_paste_size_desc")),
            Some(nf_counter.upcast()),
            false,
            None,
        ),
        setting_list_item(
            Some((CrossPasteIcon::Archive, palette.icon_colors.green)),
            &ctrl.translate("file_storage_limit"),
            Some(&ctrl.translate("file_storage_limit_desc")),
            Some(bf_counter.upcast()),
            false,
            None,
        ),
        setting_list_item_with_options(
            Some((CrossPasteIcon::Download, palette.icon_colors.amber)),
            &ctrl.translate("large_file_destination"),
            Some(resolved_dest),
            Some(dest_actions.upcast()),
            false,
            SettingRowOptions::path_subtitle(),
            None,
        ),
    ];
    root.append(&setting_section_card(size_limit_rows, DIVIDER_INSET_NORMAL));

    // 4. Automatic Cleanup (`StorageSettingsContentView.kt`)
    root.append(&section_header(
        &ctrl.translate("auto_cleanup_settings"),
        16,
        None,
    ));
    let time_opts = clean_time_options();
    let time_labels: Vec<String> = time_opts
        .iter()
        .map(|opt| format!("{} {}", opt.quantity, ctrl.translate(&opt.unit_key)))
        .collect();

    let mut clean_rows: Vec<gtk4::Widget> = Vec::new();
    {
        let c = ctrl.clone();
        clean_rows.push(setting_switch_item(
            Some((CrossPasteIcon::HourglassEmpty, palette.icon_colors.amber)),
            &ctrl.translate("expiration_cleanup"),
            None,
            settings.enable_expiration_cleanup,
            true,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_expiration_cleanup: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    if settings.enable_expiration_cleanup {
        let text_opts = text_retention_options_for_selection(settings.text_retention_minutes);
        let text_labels: Vec<String> = text_opts
            .iter()
            .map(|opt| {
                if opt.quantity == 0 {
                    ctrl.translate(&opt.unit_key)
                } else {
                    format!("{} {}", opt.quantity, ctrl.translate(&opt.unit_key))
                }
            })
            .collect();
        let text_idx = text_opts
            .iter()
            .position(|o| o.minutes == settings.text_retention_minutes)
            .unwrap_or(0);
        let text_dd = {
            let c = ctrl.clone();
            let opts = text_opts.clone();
            setting_dropdown_button(
                &text_labels,
                text_idx,
                Rc::new(move |idx| {
                    if let Some(opt) = opts.get(idx) {
                        c.update_settings_patch(SettingsPatch {
                            text_retention_minutes: Some(opt.minutes),
                            ..Default::default()
                        });
                    }
                }),
            )
        };
        clean_rows.push(setting_list_item(
            Some((CrossPasteIcon::Article, palette.icon_colors.blue)),
            &ctrl.translate("text_retention_period"),
            Some(&ctrl.translate("text_retention_period_desc")),
            Some(text_dd.upcast()),
            false,
            None,
        ));

        if settings.text_retention_minutes > 0 {
            let c = ctrl.clone();
            clean_rows.push(setting_switch_item(
                Some((CrossPasteIcon::ContentPaste, palette.icon_colors.cyan)),
                &ctrl.translate("clear_clipboard_on_text_expire"),
                Some(&ctrl.translate("clear_clipboard_on_text_expire_desc")),
                settings.clear_system_clipboard_on_expire,
                true,
                Box::new(move |v| {
                    c.update_settings_patch(SettingsPatch {
                        clear_system_clipboard_on_expire: Some(v),
                        ..Default::default()
                    });
                }),
            ));
        }

        let img_idx = time_opts
            .iter()
            .position(|o| o.index == settings.image_clean_time_index)
            .unwrap_or(0);
        let img_dd = {
            let c = ctrl.clone();
            let opts = time_opts.clone();
            setting_dropdown_button(
                &time_labels,
                img_idx,
                Rc::new(move |idx| {
                    if let Some(opt) = opts.get(idx) {
                        c.update_settings_patch(SettingsPatch {
                            image_clean_time_index: Some(opt.index),
                            ..Default::default()
                        });
                    }
                }),
            )
        };
        clean_rows.push(setting_list_item(
            Some((CrossPasteIcon::Image, palette.icon_colors.green)),
            &ctrl.translate("image_retention_period"),
            None,
            Some(img_dd.upcast()),
            false,
            None,
        ));

        let file_idx = time_opts
            .iter()
            .position(|o| o.index == settings.file_clean_time_index)
            .unwrap_or(0);
        let file_dd = {
            let c = ctrl.clone();
            let opts = time_opts.clone();
            setting_dropdown_button(
                &time_labels,
                file_idx,
                Rc::new(move |idx| {
                    if let Some(opt) = opts.get(idx) {
                        c.update_settings_patch(SettingsPatch {
                            file_clean_time_index: Some(opt.index),
                            ..Default::default()
                        });
                    }
                }),
            )
        };
        clean_rows.push(setting_list_item(
            Some((CrossPasteIcon::Docs, palette.icon_colors.purple)),
            &ctrl.translate("file_retention_period"),
            None,
            Some(file_dd.upcast()),
            false,
            None,
        ));
    }

    {
        let c = ctrl.clone();
        clean_rows.push(setting_switch_item(
            Some((CrossPasteIcon::AutoDelete, palette.icon_colors.red)),
            &ctrl.translate("threshold_cleanup"),
            None,
            settings.enable_threshold_cleanup,
            true,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_threshold_cleanup: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    let mut max_storage_handle = None;
    let mut cleanup_pct_handle = None;
    if settings.enable_threshold_cleanup {
        let (max_counter, max_handle) = {
            let c = ctrl.clone();
            setting_counter_control(
                settings.max_storage_mib.max(256),
                256,
                None,
                1,
                "MB",
                true,
                Rc::new(move |v| {
                    c.update_settings_patch(SettingsPatch {
                        max_storage_mib: Some(v),
                        ..Default::default()
                    });
                }),
            )
        };
        max_storage_handle = Some(max_handle);
        clean_rows.push(setting_list_item(
            Some((CrossPasteIcon::Storage, palette.icon_colors.blue)),
            &ctrl.translate("maximum_storage"),
            None,
            Some(max_counter.upcast()),
            false,
            None,
        ));

        let (pct_counter, pct_handle) = {
            let c = ctrl.clone();
            setting_counter_control(
                i64::from(settings.cleanup_percentage.clamp(10, 50)),
                10,
                Some(50),
                1,
                "%",
                true,
                Rc::new(move |v| {
                    c.update_settings_patch(SettingsPatch {
                        cleanup_percentage: Some(v as i32),
                        ..Default::default()
                    });
                }),
            )
        };
        cleanup_pct_handle = Some(pct_handle);
        clean_rows.push(setting_list_item(
            Some((CrossPasteIcon::Percent, palette.icon_colors.yellow)),
            &ctrl.translate("cleanup_percentage"),
            None,
            Some(pct_counter.upcast()),
            false,
            None,
        ));
    }

    ctrl.register_storage_counters(ActiveStorageCounters {
        max_non_file_paste_size: nf_handle,
        max_backup_file_size: bf_handle,
        max_storage: max_storage_handle,
        cleanup_percentage: cleanup_pct_handle,
    });

    root.append(&setting_section_card(clean_rows, DIVIDER_INSET_NORMAL));

    root.upcast()
}

fn build_storage_statistics_card(
    ctrl: &Rc<MainWindowController>,
) -> (gtk4::Box, [StorageStatSlotPair; 8]) {
    let palette = ctrl.palette.get();
    let stats = ctrl.stores.storage.borrow().storage_stats().cloned();

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-setting-card");
    card.set_overflow(gtk4::Overflow::Hidden);

    // Table header (48px)
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    hdr.add_css_class("cp-stat-table-row");
    hdr.set_valign(gtk4::Align::Center);

    let type_hdr = gtk4::Label::new(Some(&ctrl.translate("type")));
    type_hdr.add_css_class("cp-stat-header-lbl");
    type_hdr.set_xalign(0.0);
    type_hdr.set_hexpand(true);
    hdr.append(&type_hdr);

    let count_hdr = gtk4::Label::new(Some(&ctrl.translate("count")));
    count_hdr.add_css_class("cp-stat-header-lbl");
    count_hdr.set_xalign(1.0);
    count_hdr.set_halign(gtk4::Align::Fill);
    count_hdr.set_hexpand(false);
    count_hdr.set_size_request(72, -1);
    hdr.append(&count_hdr);

    let size_hdr = gtk4::Label::new(Some(&ctrl.translate("size")));
    size_hdr.add_css_class("cp-stat-header-lbl");
    size_hdr.set_xalign(1.0);
    size_hdr.set_halign(gtk4::Align::Fill);
    size_hdr.set_hexpand(false);
    size_hdr.set_size_request(96, -1);
    hdr.append(&size_hdr);

    card.append(&hdr);
    card.append(&row_divider(0));

    struct StorageStatRow<'a> {
        key: &'a str,
        icon: CrossPasteIcon,
        tint_argb: u32,
        count: Option<i64>,
        size: Option<String>,
    }

    let type_icons = palette.paste_type_icons;
    let rows = [
        StorageStatRow {
            key: "pasteboard",
            icon: CrossPasteIcon::Tag,
            tint_argb: palette.icon_colors.blue.color,
            count: stats.as_ref().map(|s| s.paste_count),
            size: stats.as_ref().map(|s| s.paste_size_formatted.clone()),
        },
        StorageStatRow {
            key: "text",
            icon: CrossPasteIcon::Article,
            tint_argb: type_icons.text.color,
            count: stats.as_ref().map(|s| s.text_count),
            size: stats.as_ref().map(|s| s.text_size_formatted.clone()),
        },
        StorageStatRow {
            key: "color",
            icon: CrossPasteIcon::Palette,
            tint_argb: type_icons.color.color,
            count: stats.as_ref().map(|s| s.color_count),
            size: stats.as_ref().map(|s| s.color_size_formatted.clone()),
        },
        StorageStatRow {
            key: "link",
            icon: CrossPasteIcon::Link,
            tint_argb: type_icons.url.color,
            count: stats.as_ref().map(|s| s.url_count),
            size: stats.as_ref().map(|s| s.url_size_formatted.clone()),
        },
        StorageStatRow {
            key: "html",
            icon: CrossPasteIcon::Code,
            tint_argb: type_icons.html.color,
            count: stats.as_ref().map(|s| s.html_count),
            size: stats.as_ref().map(|s| s.html_size_formatted.clone()),
        },
        StorageStatRow {
            key: "rtf",
            icon: CrossPasteIcon::Docs,
            tint_argb: type_icons.rtf.color,
            count: stats.as_ref().map(|s| s.rtf_count),
            size: stats.as_ref().map(|s| s.rtf_size_formatted.clone()),
        },
        StorageStatRow {
            key: "image",
            icon: CrossPasteIcon::Image,
            tint_argb: type_icons.image.color,
            count: stats.as_ref().map(|s| s.image_count),
            size: stats.as_ref().map(|s| s.image_size_formatted.clone()),
        },
        StorageStatRow {
            key: "file",
            icon: CrossPasteIcon::Folder,
            tint_argb: type_icons.file.color,
            count: stats.as_ref().map(|s| s.file_count),
            size: stats.as_ref().map(|s| s.file_size_formatted.clone()),
        },
    ];

    let mut slot_refs: Vec<StorageStatSlotPair> = Vec::with_capacity(8);

    for (idx, stat) in rows.into_iter().enumerate() {
        let StorageStatRow {
            key,
            icon,
            tint_argb,
            count: count_opt,
            size: size_opt,
        } = stat;
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        row.add_css_class("cp-stat-table-row");
        row.set_valign(gtk4::Align::Center);

        let left = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
        left.set_hexpand(true);
        left.set_valign(gtk4::Align::Center);

        let img = icon_image(icon, 20);
        let tint_css = format_css_u32(tint_argb);
        apply_inline_css(&img, &format!("image {{ color: {tint_css}; }}"));
        left.append(&img);

        let name_lbl = gtk4::Label::new(Some(&ctrl.translate(key)));
        name_lbl.add_css_class("cp-stat-type-lbl");
        name_lbl.set_xalign(0.0);
        name_lbl.set_hexpand(true);
        name_lbl.set_single_line_mode(true);
        name_lbl.set_ellipsize(pango::EllipsizeMode::End);
        left.append(&name_lbl);

        row.append(&left);

        let count_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        count_slot.set_size_request(72, -1);
        count_slot.set_hexpand(false);
        count_slot.set_halign(gtk4::Align::Fill);
        count_slot.set_valign(gtk4::Align::Center);
        let count_text = count_opt.map(|c| c.to_string());
        render_storage_stat_slot(&count_slot, count_text.as_deref());
        row.append(&count_slot);

        let size_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        size_slot.set_size_request(96, -1);
        size_slot.set_hexpand(false);
        size_slot.set_halign(gtk4::Align::Fill);
        size_slot.set_valign(gtk4::Align::Center);
        let size_text = size_opt.as_deref().map(sanitize_for_gtk_label);
        render_storage_stat_slot(&size_slot, size_text.as_deref());
        row.append(&size_slot);

        slot_refs.push((count_slot.downgrade(), size_slot.downgrade()));

        card.append(&row);
        if idx < 7 {
            card.append(&row_divider(DIVIDER_INSET_COMPACT));
        }
    }

    card.append(&row_divider(0));

    // Clear all untagged items row inside the card (matching Kotlin/macOS/Windows)
    let clear_btn = gtk4::Button::with_label(&ctrl.translate("clear_now"));
    clear_btn.add_css_class("cp-destructive-btn");
    {
        let c = ctrl.clone();
        clear_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            c.open_confirm_modal(
                c.translate("clear_untagged_pasteboards"),
                c.translate("clear_untagged_pasteboards_confirm_desc"),
                c.translate("cancel"),
                c.translate("delete"),
                true,
                Rc::new(move || c2.spawn_clear_untagged()),
            );
        });
    }
    card.append(&setting_list_item(
        Some((CrossPasteIcon::Delete, palette.icon_colors.red)),
        &ctrl.translate("clear_untagged_pasteboards"),
        None,
        Some(clear_btn.upcast()),
        false,
        None,
    ));

    let slots: [StorageStatSlotPair; 8] = slot_refs
        .try_into()
        .expect("storage statistics card always has 8 rows");
    (card, slots)
}
