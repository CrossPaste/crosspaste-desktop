//! Settings Overview, Appearance, Pasteboard/Recording, Source Control, Network/Sync,
//! and Storage pages for the GTK4 Main Window (1:1 Kotlin / macOS / Windows parity).

use std::collections::BTreeSet;
use std::rc::Rc;

use crosspaste_ui_core::{
    MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT, NotificationMessageType,
    PastePanelButtonSize, SettingsPatch, SettingsSnapshot, StorageStatisticsViewModel, ThemeMode,
    clean_time_options, text_retention_options_for_selection,
};
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::format_css_u32;
use crate::icons::CrossPasteIcon;
use crate::stores::settings_store::{
    encode_system_font_uri, font_display_name, resolve_font_family_name,
};
use crate::ui::icons::icon_image;
use crate::ui::main_window::router::MainWindowRoute;
use crate::ui::main_window::widgets::{
    AnimatedSegmentedHandle, DIVIDER_INSET_COMPACT, DIVIDER_INSET_NORMAL, PopoverMenuOption,
    SettingCounterHandle, SettingRowOptions, animated_segmented_control,
    animated_segmented_control_with_handle, apply_inline_css, circle_remove_button,
    compact_checkbox_row, open_file_chooser_in_dir, open_folder_chooser, row_divider,
    section_header, section_header_with_info, setting_counter_control, setting_dropdown_button,
    setting_list_item, setting_list_item_with_options, setting_popover_nav_row,
    setting_section_card, setting_switch_item, setting_switch_item_with_options, theme_mode_slider,
    wrap_centered_modal_card,
};
use crate::ui::main_window::{ActiveAppModal, MainWindowController, clear_box};
use crate::ui::search::paste_card::sanitize_for_gtk_label;

mod appearance;
mod network;
mod storage;

pub use appearance::{
    build_appearance_settings_page, build_exclude_app_picker_modal, build_pasteboard_settings_page,
    build_source_control_page,
};
pub use network::{
    ActiveNetworkCounters, build_network_settings_page, network_settings_only_counters_changed,
};
pub use storage::{
    ActiveStorageCounters, ActiveStorageStatsTable, build_storage_settings_page,
    storage_settings_only_counters_changed,
};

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
