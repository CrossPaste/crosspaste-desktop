//! Appearance, Pasteboard/Recording, and Source Control settings pages.

use super::*;

// ============================================================================
// Appearance Settings (`AppearanceSettingsContentView.kt`, `ThemeSettingItem.kt`,
// `FontSettingItemView.kt`)
// ============================================================================

pub fn build_appearance_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() else {
        return root.upcast();
    };

    // Card 1: Theme + Font
    let theme_idx = match settings.theme_mode {
        ThemeMode::Light => 0,
        ThemeMode::System => 1,
        ThemeMode::Dark => 2,
    };
    let light_tip = ctrl.translate("light");
    let system_tip = ctrl.translate("system");
    let dark_tip = ctrl.translate("dark");
    let theme_ctrl = {
        let c = ctrl.clone();
        theme_mode_slider(
            theme_idx,
            [&light_tip, &system_tip, &dark_tip],
            Rc::new(move |idx| {
                let mode = match idx {
                    0 => ThemeMode::Light,
                    2 => ThemeMode::Dark,
                    _ => ThemeMode::System,
                };
                c.update_settings_patch(SettingsPatch {
                    theme_mode: Some(mode),
                    ..Default::default()
                });
            }),
        )
    };

    // Font selector popover (System default + installed Pango font families)
    let system_font_label = ctrl.translate("system");
    let current_font_family = resolve_font_family_name(&settings.font);
    let current_font_display = font_display_name(&settings.font, &system_font_label);

    let mut installed_families: BTreeSet<String> = ctrl
        .window
        .pango_context()
        .list_families()
        .into_iter()
        .map(|f| f.name().to_string())
        .filter(|name| !name.trim().is_empty())
        .collect();
    if let Some(ref cur) = current_font_family {
        installed_families.insert(cur.clone());
    }

    let mut font_uris: Vec<String> = Vec::with_capacity(installed_families.len() + 1);
    let mut font_options: Vec<PopoverMenuOption> = Vec::with_capacity(installed_families.len() + 1);
    font_uris.push(String::new());
    font_options.push(PopoverMenuOption {
        label: system_font_label.clone(),
        selected: current_font_family.is_none(),
        font_family: None,
    });
    for fam in installed_families {
        let is_selected = current_font_family
            .as_deref()
            .is_some_and(|c| c.eq_ignore_ascii_case(&fam));
        font_uris.push(encode_system_font_uri(&fam));
        font_options.push(PopoverMenuOption {
            label: fam.clone(),
            selected: is_selected,
            font_family: Some(fam),
        });
    }

    let font_row = {
        let c = ctrl.clone();
        setting_popover_nav_row(
            Some((CrossPasteIcon::FontDownload, palette.icon_colors.amber)),
            &ctrl.translate("font"),
            None,
            Some(&current_font_display),
            font_options,
            true,
            210,
            Rc::new(move |idx| {
                if let Some(uri) = font_uris.get(idx) {
                    c.update_settings_patch(SettingsPatch {
                        font: Some(uri.clone()),
                        ..Default::default()
                    });
                }
            }),
        )
    };

    let theme_font_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Palette, palette.icon_colors.purple)),
            &ctrl.translate("theme"),
            None,
            Some(theme_ctrl.upcast()),
            false,
            None,
        ),
        font_row,
    ];
    root.append(&setting_section_card(theme_font_rows, DIVIDER_INSET_NORMAL));

    // Section 2: Search Window height slider with live non-activating preview
    root.append(&section_header(&ctrl.translate("search_window"), 16, None));
    let clamped_h = settings
        .search_window_height
        .clamp(MIN_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT);
    let slider_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    slider_row.set_valign(gtk4::Align::Center);

    let scale = gtk4::Scale::with_range(
        gtk4::Orientation::Horizontal,
        f64::from(MIN_SEARCH_WINDOW_HEIGHT),
        f64::from(MAX_SEARCH_WINDOW_HEIGHT),
        1.0,
    );
    scale.add_css_class("cp-height-slider");
    scale.set_value(f64::from(clamped_h));
    scale.set_draw_value(false);
    scale.set_size_request(144, -1);

    let val_lbl = gtk4::Label::new(Some(&clamped_h.to_string()));
    val_lbl.add_css_class("cp-row-trailing-mono");
    val_lbl.set_size_request(32, -1);
    val_lbl.set_xalign(1.0);

    {
        let c = ctrl.clone();
        let v_lbl = val_lbl.clone();
        scale.connect_value_changed(move |sc| {
            let h = sc.value().round() as u32;
            v_lbl.set_text(&h.to_string());
            c.preview_search_height(h);
        });
    }

    slider_row.append(&scale);
    slider_row.append(&val_lbl);

    let c_anim = ctrl.clone();
    let sw_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Height, palette.icon_colors.blue)),
            &ctrl.translate("search_window_height"),
            None,
            Some(slider_row.upcast()),
            false,
            None,
        ),
        setting_switch_item(
            Some((CrossPasteIcon::Animation, palette.icon_colors.violet)),
            &ctrl.translate("search_window_animation"),
            Some(&ctrl.translate("search_window_animation_description")),
            settings.enable_search_window_animation,
            true,
            Box::new(move |checked| {
                c_anim.update_settings_patch(SettingsPatch {
                    enable_search_window_animation: Some(checked),
                    ..Default::default()
                });
            }),
        ),
    ];
    root.append(&setting_section_card(sw_rows, DIVIDER_INSET_NORMAL));

    // Section 3: Paste Panel
    root.append(&section_header(&ctrl.translate("paste_panel"), 16, None));
    let size_labels = vec![
        ctrl.translate("paste_panel_button_size_normal"),
        ctrl.translate("paste_panel_button_size_small"),
    ];
    let size_idx = match settings.paste_panel_button_size {
        PastePanelButtonSize::Normal => 0,
        PastePanelButtonSize::Small => 1,
    };
    let size_ctrl = {
        let c = ctrl.clone();
        animated_segmented_control(
            &size_labels,
            size_idx,
            palette,
            Rc::new(move |idx| {
                let sz = if idx == 1 {
                    PastePanelButtonSize::Small
                } else {
                    PastePanelButtonSize::Normal
                };
                c.update_settings_patch(SettingsPatch {
                    paste_panel_button_size: Some(sz),
                    ..Default::default()
                });
            }),
        )
    };

    let c_panel = ctrl.clone();
    let panel_rows = vec![
        setting_switch_item(
            Some((CrossPasteIcon::SmartButton, palette.icon_colors.indigo)),
            &ctrl.translate("show_paste_panel_button"),
            Some(&ctrl.translate("show_paste_panel_button_description")),
            settings.show_paste_panel_button,
            true,
            Box::new(move |checked| {
                c_panel.update_settings_patch(SettingsPatch {
                    show_paste_panel_button: Some(checked),
                    ..Default::default()
                });
            }),
        ),
        setting_list_item(
            Some((
                CrossPasteIcon::PhotoSizeSelectSmall,
                palette.icon_colors.amber,
            )),
            &ctrl.translate("paste_panel_button_size"),
            None,
            Some(size_ctrl.upcast()),
            false,
            None,
        ),
    ];
    root.append(&setting_section_card(panel_rows, DIVIDER_INSET_NORMAL));

    root.upcast()
}

// ============================================================================
// Pasteboard Settings (`PasteboardSettingsContentView.kt`
// + `DesktopPasteboardSettingsContentView.kt`)
// ============================================================================

pub fn build_pasteboard_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() else {
        return root.upcast();
    };

    // Recording section
    root.append(&section_header(&ctrl.translate("recording"), 0, None));
    let c1 = ctrl.clone();
    let c2 = ctrl.clone();
    let c3 = ctrl.clone();
    let c4 = ctrl.clone();
    let recording_rows = vec![
        setting_switch_item(
            Some((CrossPasteIcon::ContentPaste, palette.icon_colors.blue)),
            &ctrl.translate("clipboard_monitoring"),
            None,
            settings.enable_pasteboard_listening,
            true,
            Box::new(move |v| {
                let sound_enabled = c1
                    .stores
                    .settings
                    .borrow()
                    .snapshot()
                    .is_some_and(|s| s.enable_sound_effect);
                crate::platform::sound::play_sound_if_enabled(
                    sound_enabled,
                    if v {
                        crate::platform::sound::SoundEffect::EnablePasteboardListening
                    } else {
                        crate::platform::sound::SoundEffect::DisablePasteboardListening
                    },
                );
                c1.update_settings_patch(SettingsPatch {
                    enable_pasteboard_listening: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item_with_options(
            Some((CrossPasteIcon::Link, palette.icon_colors.indigo)),
            &ctrl.translate("url_preview"),
            Some(&ctrl.translate("url_preview_desc")),
            settings.enable_url_preview,
            true,
            SettingRowOptions::single_line_subtitle(),
            Box::new(move |v| {
                c2.update_settings_patch(SettingsPatch {
                    enable_url_preview: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::MusicNote, palette.icon_colors.red)),
            &ctrl.translate("sound_effect"),
            None,
            settings.enable_sound_effect,
            true,
            Box::new(move |v| {
                c3.update_settings_patch(SettingsPatch {
                    enable_sound_effect: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_list_item(
            Some((CrossPasteIcon::Block, palette.icon_colors.red)),
            &ctrl.translate("source_control_settings"),
            Some(&ctrl.translate("source_control_settings_desc")),
            None,
            true,
            Some(Box::new(move || {
                c4.navigate(MainWindowRoute::SourceControl, None)
            })),
        ),
    ];
    root.append(&setting_section_card(recording_rows, DIVIDER_INSET_NORMAL));

    // Content types to record section (exact order & PasteTypeExt icons matching Sync page)
    root.append(&section_header_with_info(
        &ctrl.translate("record_content_types"),
        &ctrl.translate("record_content_types_desc"),
        16,
        None,
    ));
    let type_icons = palette.paste_type_icons;
    let small_opts = SettingRowOptions::small();
    type RecordPatchBuilder = fn(bool) -> SettingsPatch;
    let type_switches: [(&str, CrossPasteIcon, _, bool, RecordPatchBuilder); 7] = [
        (
            "sync_text",
            CrossPasteIcon::Title,
            type_icons.text,
            settings.enable_record_text,
            |v| SettingsPatch {
                enable_record_text: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_url",
            CrossPasteIcon::Link,
            type_icons.url,
            settings.enable_record_url,
            |v| SettingsPatch {
                enable_record_url: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_html",
            CrossPasteIcon::Code,
            type_icons.html,
            settings.enable_record_html,
            |v| SettingsPatch {
                enable_record_html: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_rtf",
            CrossPasteIcon::Article,
            type_icons.rtf,
            settings.enable_record_rtf,
            |v| SettingsPatch {
                enable_record_rtf: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_image",
            CrossPasteIcon::Image,
            type_icons.image,
            settings.enable_record_image,
            |v| SettingsPatch {
                enable_record_image: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_file",
            CrossPasteIcon::Docs,
            type_icons.file,
            settings.enable_record_file,
            |v| SettingsPatch {
                enable_record_file: Some(v),
                ..Default::default()
            },
        ),
        (
            "sync_color",
            CrossPasteIcon::Palette,
            type_icons.color,
            settings.enable_record_color,
            |v| SettingsPatch {
                enable_record_color: Some(v),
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

    // Pasting section
    root.append(&section_header(&ctrl.translate("pasting"), 16, None));
    let c5 = ctrl.clone();
    let pasting_rows = vec![setting_switch_item_with_options(
        Some((CrossPasteIcon::Stacks, palette.icon_colors.amber)),
        &ctrl.translate("paste_primary_type_only"),
        Some(&ctrl.translate("paste_primary_type_only_desc")),
        settings.paste_primary_type_only,
        true,
        SettingRowOptions::single_line_subtitle(),
        Box::new(move |v| {
            c5.update_settings_patch(SettingsPatch {
                paste_primary_type_only: Some(v),
                ..Default::default()
            });
        }),
    )];
    root.append(&setting_section_card(pasting_rows, DIVIDER_INSET_NORMAL));

    root.upcast()
}

// ============================================================================
// Source Control (`SourceControlContentView.kt` + `SourceExclusionPatternsSection.kt`)
// ============================================================================

pub fn build_source_control_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() else {
        return root.upcast();
    };

    // Card 1: Add app to exclusion list
    let add_app_btn = gtk4::Button::with_label(&ctrl.translate("add"));
    add_app_btn.add_css_class("cp-tonal-btn");
    {
        let c = ctrl.clone();
        add_app_btn.connect_clicked(move |_| c.open_app_modal(ActiveAppModal::ExcludeAppPicker));
    }
    let add_card = setting_section_card(
        vec![setting_list_item_with_options(
            Some((CrossPasteIcon::Add, palette.icon_colors.green)),
            &ctrl.translate("source_exclusion_add_app"),
            Some(&ctrl.translate("source_exclusion_add_app_desc")),
            Some(add_app_btn.upcast()),
            false,
            SettingRowOptions::single_line_subtitle(),
            None,
        )],
        DIVIDER_INSET_NORMAL,
    );
    root.append(&add_card);

    // Card 2: Match rules (patterns) — Linux uses `source_exclusion_linux_wmclass_note` as subtitle
    let patterns_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    patterns_card.add_css_class("cp-setting-card");
    patterns_card.set_overflow(gtk4::Overflow::Hidden);

    patterns_card.append(&setting_list_item(
        Some((CrossPasteIcon::Search, palette.icon_colors.blue)),
        &ctrl.translate("source_exclusion_patterns"),
        Some(&ctrl.translate("source_exclusion_linux_wmclass_note")),
        None,
        false,
        None,
    ));

    let add_pat_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    add_pat_row.set_margin_start(DIVIDER_INSET_NORMAL);
    add_pat_row.set_margin_end(16);
    add_pat_row.set_margin_bottom(14);
    add_pat_row.set_valign(gtk4::Align::Center);

    let pat_entry = gtk4::Entry::new();
    pat_entry.add_css_class("cp-setting-entry");
    pat_entry.set_hexpand(true);
    pat_entry.set_placeholder_text(Some(&ctrl.translate("source_exclusion_pattern_hint")));

    let pat_add_btn = gtk4::Button::with_label(&ctrl.translate("add"));
    pat_add_btn.add_css_class("cp-tonal-btn");
    pat_add_btn.set_sensitive(false);

    {
        let btn = pat_add_btn.clone();
        pat_entry.connect_changed(move |e| {
            btn.set_sensitive(!e.text().trim().is_empty());
        });
    }

    let submit_pattern: Rc<dyn Fn()> = {
        let c = ctrl.clone();
        let entry = pat_entry.clone();
        let existing = settings.source_exclusion_patterns.clone();
        Rc::new(move || {
            let val = entry.text().trim().to_owned();
            if val.is_empty() {
                return;
            }
            entry.set_text("");
            let mut next = existing.clone();
            if !next.iter().any(|p| p.eq_ignore_ascii_case(&val)) {
                next.push(val);
                c.update_settings_patch(SettingsPatch {
                    source_exclusion_patterns: Some(next),
                    ..Default::default()
                });
            }
        })
    };
    {
        let submit = submit_pattern.clone();
        pat_add_btn.connect_clicked(move |_| submit());
    }
    {
        let submit = submit_pattern;
        pat_entry.connect_activate(move |_| submit());
    }

    add_pat_row.append(&pat_entry);
    add_pat_row.append(&pat_add_btn);
    patterns_card.append(&add_pat_row);

    let remove_tip = ctrl.translate("source_exclusion_remove");
    for pat in &settings.source_exclusion_patterns {
        patterns_card.append(&row_divider(DIVIDER_INSET_NORMAL));
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
        row.add_css_class("cp-setting-row");
        row.add_css_class("cp-source-exclusion-row");
        row.set_valign(gtk4::Align::Center);

        let search_ic = icon_image(CrossPasteIcon::Search, 18);
        search_ic.add_css_class("cp-muted");
        search_ic.set_size_request(24, 24);
        row.append(&search_ic);

        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(pat)));
        lbl.add_css_class("cp-row-title");
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        row.append(&lbl);

        let c = ctrl.clone();
        let current = settings.source_exclusion_patterns.clone();
        let target = pat.clone();
        let rm_btn = circle_remove_button(
            &remove_tip,
            Box::new(move || {
                let mut next = current.clone();
                next.retain(|x| x != &target);
                c.update_settings_patch(SettingsPatch {
                    source_exclusion_patterns: Some(next),
                    ..Default::default()
                });
            }),
        );
        row.append(&rm_btn);
        patterns_card.append(&row);
    }
    root.append(&patterns_card);

    // Card 3: Excluded apps list
    if settings.source_exclusions.is_empty() {
        let empty = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_empty")));
        empty.add_css_class("cp-muted");
        empty.set_halign(gtk4::Align::Center);
        empty.set_justify(gtk4::Justification::Center);
        empty.set_wrap(true);
        empty.set_margin_top(16);
        empty.set_margin_bottom(16);
        root.append(&empty);
    } else {
        let mut rows: Vec<gtk4::Widget> = Vec::with_capacity(settings.source_exclusions.len());
        for app in &settings.source_exclusions {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
            row.add_css_class("cp-setting-row");
            row.add_css_class("cp-source-exclusion-row");
            row.set_valign(gtk4::Align::Center);

            row.append(&build_source_app_icon_widget(ctrl, app, 28));

            let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(app)));
            lbl.add_css_class("cp-row-title");
            lbl.set_xalign(0.0);
            lbl.set_hexpand(true);
            lbl.set_single_line_mode(true);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            row.append(&lbl);

            let c = ctrl.clone();
            let current = settings.source_exclusions.clone();
            let target = app.clone();
            let rm_btn = circle_remove_button(
                &remove_tip,
                Box::new(move || {
                    let mut next = current.clone();
                    next.retain(|x| x != &target);
                    c.update_settings_patch(SettingsPatch {
                        source_exclusions: Some(next),
                        ..Default::default()
                    });
                }),
            );
            row.append(&rm_btn);
            rows.push(row.upcast());
        }
        root.append(&setting_section_card(rows, DIVIDER_INSET_NORMAL));
    }

    root.upcast()
}

fn build_source_app_icon_widget(
    ctrl: &Rc<MainWindowController>,
    source: &str,
    size: i32,
) -> gtk4::Widget {
    let icon_path = ctrl
        .resolve_source_icon_path(source)
        .map(std::path::PathBuf::from);
    if let Some(path) = icon_path
        && path.is_file()
    {
        let pic = gtk4::Picture::for_filename(&path);
        pic.set_size_request(size, size);
        pic.set_can_shrink(true);
        #[allow(deprecated)]
        pic.set_keep_aspect_ratio(true);
        pic.set_valign(gtk4::Align::Center);
        return pic.upcast();
    }

    let placeholder = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    placeholder.set_size_request(size, size);
    placeholder.set_hexpand(false);
    placeholder.set_vexpand(false);
    placeholder.set_halign(gtk4::Align::Start);
    placeholder.set_valign(gtk4::Align::Center);
    let palette = ctrl.palette.get();
    let bg = format_css_u32(palette.scheme.surface_container_highest);
    let fg = format_css_u32(palette.scheme.on_surface_variant);
    apply_inline_css(
        &placeholder,
        &format!("box {{ background-color: {bg}; color: {fg}; border-radius: 6px; }}"),
    );
    let img = icon_image(CrossPasteIcon::DesktopWindows, (size * 6) / 10);
    img.set_halign(gtk4::Align::Center);
    img.set_valign(gtk4::Align::Center);
    img.set_hexpand(true);
    img.set_vexpand(true);
    placeholder.append(&img);
    placeholder.upcast()
}

/// Builds the centered in-window `SourceExclusionPickerDialog` matching Kotlin/macOS/Windows.
pub fn build_exclude_app_picker_modal(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 14);

    let title = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_pick_title")));
    title.add_css_class("cp-dialog-title-sm");
    title.set_xalign(0.0);
    stack.append(&title);

    let desc = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_pick_desc")));
    desc.add_css_class("cp-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    stack.append(&desc);

    let existing = ctrl
        .stores
        .settings
        .borrow()
        .snapshot()
        .map(|s| s.source_exclusions.clone())
        .unwrap_or_default();
    let mut candidate_set = BTreeSet::new();
    for s in ctrl.stores.settings.borrow().distinct_sources().iter() {
        candidate_set.insert(s.clone());
    }
    for s in crate::platform::x11_window::list_running_x11_app_names(std::process::id()) {
        candidate_set.insert(s);
    }
    for s in ctrl.list_running_app_names() {
        candidate_set.insert(s);
    }
    let candidates: Vec<String> = candidate_set
        .into_iter()
        .filter(|s| !existing.iter().any(|e| e == s))
        .collect();

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(240)
        .propagate_natural_height(true)
        .build();
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);

    if candidates.is_empty() {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_no_candidates")));
        lbl.add_css_class("cp-muted");
        lbl.set_margin_top(16);
        lbl.set_margin_bottom(16);
        lbl.set_halign(gtk4::Align::Center);
        list_box.append(&lbl);
    } else {
        let mut rows = Vec::new();
        for cand in candidates {
            let c = ctrl.clone();
            let existing_c = existing.clone();
            let cand_c = cand.clone();

            let btn = gtk4::Button::new();
            btn.add_css_class("cp-setting-row");
            btn.add_css_class("cp-source-exclusion-row");
            let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            inner.set_valign(gtk4::Align::Center);
            inner.append(&build_source_app_icon_widget(ctrl, &cand, 24));
            let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&cand)));
            lbl.add_css_class("cp-row-title");
            lbl.set_xalign(0.0);
            lbl.set_hexpand(true);
            lbl.set_single_line_mode(true);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            inner.append(&lbl);
            btn.set_child(Some(&inner));
            btn.connect_clicked(move |_| {
                let mut next = existing_c.clone();
                next.push(cand_c.clone());
                c.update_settings_patch(SettingsPatch {
                    source_exclusions: Some(next),
                    ..Default::default()
                });
                c.close_app_modal();
            });
            rows.push(btn.upcast());
        }
        list_box.append(&setting_section_card(rows, 16));
    }
    scroll.set_child(Some(&list_box));
    stack.append(&scroll);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    footer.set_halign(gtk4::Align::End);

    let close_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    close_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        close_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let browse_btn = gtk4::Button::with_label(&ctrl.translate("source_exclusion_browse"));
    browse_btn.add_css_class("cp-dialog-tonal-btn");
    {
        let c = ctrl.clone();
        let existing_c = existing.clone();
        browse_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            let mut next = existing_c.clone();
            open_file_chooser_in_dir(
                &c.window,
                &c.translate("source_exclusion_add_app"),
                &c.translate("confirm"),
                &c.translate("cancel"),
                Some(("Desktop Entry (*.desktop)", "*.desktop")),
                Some(std::path::Path::new("/usr/share/applications")),
                Box::new(move |path| {
                    let path_ref = path.as_path();
                    let resolved = c2.resolve_linux_desktop_source(path_ref).or_else(|| {
                        let file_name = path_ref.file_name()?.to_str()?;
                        let content = std::fs::read_to_string(path_ref).ok()?;
                        let name = crosspaste_ui_core::parse_linux_desktop_source_name(
                            &content, file_name,
                        );
                        (!name.trim().is_empty()).then_some(name)
                    });
                    if let Some(app_name) = resolved {
                        if !next.iter().any(|x| x == &app_name) {
                            next.push(app_name);
                            c2.update_settings_patch(SettingsPatch {
                                source_exclusions: Some(next),
                                ..Default::default()
                            });
                        }
                        c2.close_app_modal();
                    } else {
                        c2.show_toast(
                            &c2.translate("source_exclusion_add_app_invalid"),
                            Some(&c2.translate("source_exclusion_add_app_invalid_desc")),
                            NotificationMessageType::Warning,
                            3_500,
                        );
                    }
                }),
            );
        });
    }

    footer.append(&close_btn);
    footer.append(&browse_btn);
    stack.append(&footer);

    let close_weak = close_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = close_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 380).upcast()
}
