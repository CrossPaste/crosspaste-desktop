//! Settings Overview, Appearance, Pasteboard/Recording, Source Control, Network/Sync,
//! and Storage pages for the GTK4 Main Window (1:1 Kotlin / macOS / Windows parity).

use std::collections::BTreeSet;
use std::rc::Rc;

use crosspaste_ui_core::{
    MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT, NotificationMessageType,
    PastePanelButtonSize, SettingsPatch, SettingsSnapshot, StorageStatisticsViewModel, ThemeMode,
    clean_time_options,
};
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::format_css_u32;
use crate::icons::CrossPasteIcon;
use crate::main_window_model::{
    MainWindowRoute, compute_discovery_toggle, compute_network_interface_toggle,
    encode_system_font_uri, font_display_name, format_sync_port, resolve_font_family_name,
};
use crate::ui::icons::icon_image;
use crate::ui::main_window::widgets::{
    AnimatedSegmentedHandle, DIVIDER_INSET_COMPACT, DIVIDER_INSET_NORMAL, PopoverMenuOption,
    SettingCounterHandle, SettingRowOptions, animated_segmented_control,
    animated_segmented_control_with_handle, apply_inline_css, circle_remove_button,
    compact_checkbox_row, open_file_chooser_in_dir, open_folder_chooser, row_divider,
    section_header, setting_counter_control, setting_dropdown_button, setting_list_item,
    setting_list_item_with_options, setting_popover_nav_row, setting_section_card,
    setting_switch_item, setting_switch_item_with_options, theme_mode_slider,
    wrap_centered_modal_card,
};
use crate::ui::main_window::{ActiveAppModal, MainWindowController, clear_box};
use crate::ui::search::paste_card::sanitize_for_gtk_label;

// ============================================================================
// Settings Overview (`SettingsContentView.kt` + `MainSettingsContentView.kt`
// + `ClipboardSettingsEntryView.kt`)
// ============================================================================

pub fn build_settings_overview_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let settings = ctrl.stores.settings.borrow().snapshot().cloned();
    let locales = ctrl.supported_locales();
    let current_locale = ctrl.stores.locale.borrow().locale_code().to_owned();

    // General section
    root.append(&section_header(&ctrl.translate("general"), 0, None));

    let current_lang_name = locales
        .iter()
        .find(|l| l.code.eq_ignore_ascii_case(&current_locale))
        .map(|l| l.display_name.clone())
        .unwrap_or_else(|| ctrl.translate("current_language"));

    let locale_options: Vec<PopoverMenuOption> = locales
        .iter()
        .map(|l| PopoverMenuOption {
            label: l.display_name.clone(),
            selected: l.code.eq_ignore_ascii_case(&current_locale),
            font_family: None,
        })
        .collect();

    let language_row = {
        let c = ctrl.clone();
        let locs = locales.clone();
        setting_popover_nav_row(
            Some((CrossPasteIcon::Language, palette.icon_colors.indigo)),
            &ctrl.translate("language"),
            Some(&current_lang_name),
            None,
            locale_options,
            false,
            188,
            Rc::new(move |idx| {
                if let Some(loc) = locs.get(idx)
                    && !loc
                        .code
                        .eq_ignore_ascii_case(c.stores.locale.borrow().locale_code())
                {
                    c.set_locale(loc.code.clone());
                }
            }),
        )
    };

    let version_text = settings
        .as_ref()
        .map(|s| format!("v{}", s.app_version))
        .unwrap_or_default();

    let general_rows = vec![
        language_row,
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::Palette, palette.icon_colors.purple)),
                &ctrl.translate("appearance_settings"),
                Some(&ctrl.translate("appearance_settings_desc")),
                None,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::AppearanceSettings, None)
                })),
            )
        },
        {
            let c = ctrl.clone();
            let auto_start = settings.as_ref().is_some_and(|s| s.enable_auto_start_up);
            setting_switch_item(
                Some((CrossPasteIcon::RocketLaunch, palette.icon_colors.rose)),
                &ctrl.translate("launch_at_startup"),
                None,
                auto_start,
                settings.is_some(),
                Box::new(move |checked| {
                    c.update_settings_patch(SettingsPatch {
                        enable_auto_start_up: Some(checked),
                        ..Default::default()
                    });
                }),
            )
        },
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::Info, palette.icon_colors.blue)),
                &ctrl.translate("about"),
                Some(&version_text),
                None,
                true,
                Some(Box::new(move || c.navigate(MainWindowRoute::About, None))),
            )
        },
    ];
    root.append(&setting_section_card(general_rows, DIVIDER_INSET_NORMAL));

    // Pasteboard section (Recording, Sync, Storage)
    root.append(&section_header(&ctrl.translate("pasteboard"), 16, None));
    let clipboard_rows = vec![
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::ContentPaste, palette.icon_colors.indigo)),
                &ctrl.translate("pasteboard_settings"),
                Some(&ctrl.translate("pasteboard_settings_desc")),
                None,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::PasteboardSettings, None)
                })),
            )
        },
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::Sync, palette.icon_colors.green)),
                &ctrl.translate("network_settings"),
                Some(&ctrl.translate("network_settings_desc")),
                None,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::NetworkSettings, None)
                })),
            )
        },
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::Storage, palette.icon_colors.amber)),
                &ctrl.translate("storage_settings"),
                Some(&ctrl.translate("storage_settings_desc")),
                None,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::StorageSettings, None)
                })),
            )
        },
    ];
    root.append(&setting_section_card(clipboard_rows, DIVIDER_INSET_NORMAL));

    root.upcast()
}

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
        .lifecycle
        .active_host()
        .and_then(|h| h.resolve_source_icon_path(source).ok().flatten())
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
    if let Some(host) = ctrl.lifecycle.active_host() {
        for s in host.list_running_app_names() {
            candidate_set.insert(s);
        }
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
                    let path_ref = std::path::Path::new(&path);
                    let resolved = c2
                        .lifecycle
                        .active_host()
                        .and_then(|host| host.resolve_linux_desktop_source(path_ref))
                        .or_else(|| {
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
    root.append(&section_header(
        &ctrl.translate("sync_content_types"),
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

/// Weak handles for the mounted `StorageSettings` counters so saving one counter on blur syncs
/// saved values in place without rebuilding sibling counters or discarding an active draft.
#[derive(Clone)]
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
                    let check_err = c2
                        .lifecycle
                        .active_host()
                        .and_then(|h| h.check_storage_migration_path(target_path.clone()).ok())
                        .flatten();
                    if let Some(err_key) = check_err {
                        c2.show_toast(
                            &c2.translate(&err_key),
                            None,
                            NotificationMessageType::Warning,
                            3_500,
                        );
                        return;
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
                Box::new(move |dir| {
                    let err = c2
                        .lifecycle
                        .active_host()
                        .and_then(|h| h.validate_large_file_destination(dir.clone()).ok())
                        .flatten();
                    if let Some(err_key) = err {
                        c2.show_toast(
                            &c2.translate(&err_key),
                            None,
                            NotificationMessageType::Warning,
                            3_500,
                        );
                    } else {
                        c2.update_settings_patch(SettingsPatch {
                            large_file_destination_path: Some(dir),
                            ..Default::default()
                        });
                    }
                }),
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
