//! Reusable Kotlin-parity Material 3 widget builders for the GTK4 Main Window.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use crosspaste_ui_core::{DevicePlatformKind, IconColorPair, ShortcutKeyViewModel, ThemePalette};
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::{ArgbColor, format_css_u32};
use crate::icons::CrossPasteIcon;
use crate::ui::icons::icon_image;
use crate::ui::search::paste_card::sanitize_for_gtk_label;

mod controls;
mod counter;
mod dialogs;
mod wrap_flow;

pub use controls::{
    AnimatedSegmentedHandle, PopoverMenuOption, animated_segmented_control,
    animated_segmented_control_with_handle, attach_option_popover, circle_remove_button,
    compact_checkbox_row, segmented_control, setting_dropdown_button, setting_popover_nav_row,
    wire_entry_commit_on_activate_and_blur,
};
pub use counter::{
    SettingCounterHandle, counter_parse_value, counter_stepped_value, setting_counter_control,
};
pub use dialogs::{
    build_in_window_confirm_modal, has_active_native_file_chooser, open_file_chooser,
    open_file_chooser_in_dir, open_folder_chooser, show_confirm_dialog, wrap_centered_modal_card,
    wrap_centered_modal_card_with_classes,
};
#[cfg(test)]
pub(crate) use wrap_flow::tests;
pub use wrap_flow::{WrapFlowBox, WrapFlowLayout, WrapFlowPlacement, compute_wrap_flow_layout};

/// Standard divider inset aligning with row text after a normal `36 px` icon badge (`16 + 36 + 14 = 66`, rounded to `64`).
pub const DIVIDER_INSET_NORMAL: i32 = 64;
/// Compact divider inset used in Storage statistics table (`CrossPasteUISize.xxxLarge`).
pub const DIVIDER_INSET_COMPACT: i32 = 36;

/// Attaches a tiny per-widget CSS snippet at application priority.
pub fn apply_inline_css(widget: &impl IsA<gtk4::Widget>, css: &str) {
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(css);
    #[allow(deprecated)]
    widget
        .style_context()
        .add_provider(&provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

/// Builds a Kotlin-parity `SectionHeader` row with optional right-aligned trailing widget.
pub fn section_header(title: &str, top_margin: i32, trailing: Option<&gtk4::Widget>) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_margin_top(top_margin);
    row.set_margin_bottom(2);
    row.set_margin_start(8);
    row.set_margin_end(8);
    row.set_valign(gtk4::Align::Center);

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    lbl.add_css_class("cp-section-header");
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    row.append(&lbl);

    if let Some(t) = trailing {
        row.append(t);
    }
    row
}

/// Builds a Kotlin-parity `SectionHeader` row with an inline circular info button
/// (hover tooltip + click popover) and an optional right-aligned trailing widget.
pub fn section_header_with_info(
    title: &str,
    info_tooltip: &str,
    top_margin: i32,
    trailing: Option<&gtk4::Widget>,
) -> gtk4::Box {
    let clean_tooltip = sanitize_for_gtk_label(info_tooltip);
    if clean_tooltip.trim().is_empty() {
        return section_header(title, top_margin, trailing);
    }

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    row.set_margin_top(top_margin);
    row.set_margin_bottom(2);
    row.set_margin_start(8);
    row.set_margin_end(8);
    row.set_valign(gtk4::Align::Center);

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    lbl.add_css_class("cp-section-header");
    lbl.set_xalign(0.0);
    row.append(&lbl);

    // Keep the popover parented to a sibling anchor box (never a descendant of the Button)
    // and unparent it on destroy to avoid GTK4 dispose warnings.
    let info_anchor = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    info_anchor.set_valign(gtk4::Align::Center);

    let btn = gtk4::Button::new();
    btn.add_css_class("cp-section-info-btn");
    btn.set_size_request(20, 20);
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(&clean_tooltip));
    btn.update_property(&[gtk4::accessible::Property::Label(&clean_tooltip)]);
    btn.set_child(Some(&icon_image(CrossPasteIcon::Info, 14)));
    info_anchor.append(&btn);

    let popover = gtk4::Popover::new();
    popover.add_css_class("cp-setting-popover");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_position(gtk4::PositionType::Bottom);
    popover.set_parent(&info_anchor);

    let tip_lbl = gtk4::Label::new(Some(&clean_tooltip));
    tip_lbl.add_css_class("cp-section-info-popover-text");
    tip_lbl.set_wrap(true);
    tip_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    tip_lbl.set_max_width_chars(36);
    tip_lbl.set_xalign(0.0);
    popover.set_child(Some(&tip_lbl));

    let pop_cleanup = popover.downgrade();
    info_anchor.connect_destroy(move |_| {
        if let Some(p) = pop_cleanup.upgrade() {
            p.unparent();
        }
    });

    let pop_toggle = popover.downgrade();
    btn.connect_clicked(move |_| {
        if let Some(p) = pop_toggle.upgrade() {
            if p.is_visible() {
                p.popdown();
            } else {
                p.popup();
            }
        }
    });

    row.append(&info_anchor);

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);

    if let Some(t) = trailing {
        row.append(t);
    }
    row
}

/// Builds a rounded `SettingSectionCard` containing rows separated by inset horizontal dividers.
pub fn setting_section_card(rows: Vec<gtk4::Widget>, divider_start_margin: i32) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-setting-card");
    card.set_overflow(gtk4::Overflow::Hidden);

    for (idx, child) in rows.into_iter().enumerate() {
        if idx > 0 {
            card.append(&row_divider(divider_start_margin));
        }
        card.append(&child);
    }
    card
}

/// Builds a `1 px` horizontal divider with optional leading inset.
pub fn row_divider(start_margin: i32) -> gtk4::Box {
    let sep = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    sep.add_css_class("cp-row-divider");
    sep.set_margin_start(start_margin);
    sep
}

/// Builds a rounded colored square badge around a shared `CrossPasteIcon` (`IconData` parity).
pub fn icon_badge(icon: CrossPasteIcon, colors: IconColorPair) -> gtk4::Box {
    icon_badge_sized(icon, colors, false)
}

/// Builds a rounded colored square badge sized for normal (`36×36`, glyph `18`, radius `10`)
/// or compact (`32×32`, glyph `16`, radius `8`) setting rows, matching Kotlin `IconData.IconContent`.
pub fn icon_badge_sized(icon: CrossPasteIcon, colors: IconColorPair, is_small: bool) -> gtk4::Box {
    let (badge_px, glyph_px, radius_px) = if is_small { (32, 16, 8) } else { (36, 18, 10) };

    let badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    badge.add_css_class("cp-icon-badge");
    if is_small {
        badge.add_css_class("cp-icon-badge-small");
    }
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    badge.set_halign(gtk4::Align::Start);
    badge.set_valign(gtk4::Align::Center);
    badge.set_size_request(badge_px, badge_px);

    let bg = format_css_u32(colors.bg_color);
    let fg = format_css_u32(colors.color);
    apply_inline_css(
        &badge,
        &format!(
            "box.cp-icon-badge {{ background-color: {bg}; color: {fg}; border-radius: {radius_px}px; }}"
        ),
    );

    let img = icon_image(icon, glyph_px);
    img.set_halign(gtk4::Align::Center);
    img.set_valign(gtk4::Align::Center);
    img.set_hexpand(true);
    img.set_vexpand(true);
    badge.append(&img);
    badge
}

/// Options controlling row density and text truncation for [`setting_list_item_with_options`].
#[derive(Debug, Clone, Copy)]
pub struct SettingRowOptions {
    pub is_small: bool,
    pub title_max_lines: i32,
    pub title_ellipsize: pango::EllipsizeMode,
    pub subtitle_max_lines: i32,
    pub subtitle_ellipsize: pango::EllipsizeMode,
}

impl Default for SettingRowOptions {
    fn default() -> Self {
        Self {
            is_small: false,
            title_max_lines: 1,
            title_ellipsize: pango::EllipsizeMode::End,
            subtitle_max_lines: 2,
            subtitle_ellipsize: pango::EllipsizeMode::End,
        }
    }
}

impl SettingRowOptions {
    pub const fn small() -> Self {
        Self {
            is_small: true,
            title_max_lines: 1,
            title_ellipsize: pango::EllipsizeMode::End,
            subtitle_max_lines: 1,
            subtitle_ellipsize: pango::EllipsizeMode::End,
        }
    }

    pub const fn single_line_subtitle() -> Self {
        Self {
            is_small: false,
            title_max_lines: 1,
            title_ellipsize: pango::EllipsizeMode::End,
            subtitle_max_lines: 1,
            subtitle_ellipsize: pango::EllipsizeMode::End,
        }
    }

    pub const fn path_title() -> Self {
        Self {
            is_small: false,
            title_max_lines: 2,
            title_ellipsize: pango::EllipsizeMode::Middle,
            subtitle_max_lines: 1,
            subtitle_ellipsize: pango::EllipsizeMode::End,
        }
    }

    pub const fn path_subtitle() -> Self {
        Self {
            is_small: false,
            title_max_lines: 1,
            title_ellipsize: pango::EllipsizeMode::End,
            subtitle_max_lines: 2,
            subtitle_ellipsize: pango::EllipsizeMode::Middle,
        }
    }

    pub const fn middle_ellipsize_single_line() -> Self {
        Self {
            is_small: false,
            title_max_lines: 1,
            title_ellipsize: pango::EllipsizeMode::Middle,
            subtitle_max_lines: 1,
            subtitle_ellipsize: pango::EllipsizeMode::Middle,
        }
    }
}

/// Builds a standard `SettingListItem` row (clickable if `on_click` is `Some`).
pub fn setting_list_item(
    icon: Option<(CrossPasteIcon, IconColorPair)>,
    title: &str,
    subtitle: Option<&str>,
    trailing: Option<gtk4::Widget>,
    show_chevron: bool,
    on_click: Option<Box<dyn Fn()>>,
) -> gtk4::Widget {
    setting_list_item_with_options(
        icon,
        title,
        subtitle,
        trailing,
        show_chevron,
        SettingRowOptions::default(),
        on_click,
    )
}

/// Builds a `SettingListItem` row with explicit density and truncation options.
pub fn setting_list_item_with_options(
    icon: Option<(CrossPasteIcon, IconColorPair)>,
    title: &str,
    subtitle: Option<&str>,
    trailing: Option<gtk4::Widget>,
    show_chevron: bool,
    opts: SettingRowOptions,
    on_click: Option<Box<dyn Fn()>>,
) -> gtk4::Widget {
    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    inner.set_hexpand(true);
    inner.set_halign(gtk4::Align::Fill);
    inner.set_valign(gtk4::Align::Center);

    if let Some((ic, col)) = icon {
        inner.append(&icon_badge_sized(ic, col, opts.is_small));
    }

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    text_col.set_hexpand(true);
    text_col.set_halign(gtk4::Align::Fill);
    text_col.set_valign(gtk4::Align::Center);

    let title_clean = sanitize_for_gtk_label(title);
    let title_lbl = gtk4::Label::new(Some(&title_clean));
    title_lbl.add_css_class("cp-row-title");
    title_lbl.set_halign(gtk4::Align::Fill);
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_ellipsize(opts.title_ellipsize);
    if opts.title_max_lines > 1 {
        title_lbl.set_wrap(true);
        title_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        title_lbl.set_lines(opts.title_max_lines);
        title_lbl.set_tooltip_text(Some(&title_clean));
    } else {
        title_lbl.set_single_line_mode(true);
    }
    text_col.append(&title_lbl);

    if let Some(sub) = subtitle
        && !sub.is_empty()
    {
        let sub_clean = sanitize_for_gtk_label(sub);
        let sub_lbl = gtk4::Label::new(Some(&sub_clean));
        sub_lbl.add_css_class("cp-row-subtitle");
        sub_lbl.set_halign(gtk4::Align::Fill);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_hexpand(true);
        sub_lbl.set_ellipsize(opts.subtitle_ellipsize);
        if opts.subtitle_max_lines > 1 {
            sub_lbl.set_wrap(true);
            sub_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            sub_lbl.set_lines(opts.subtitle_max_lines);
        } else {
            sub_lbl.set_single_line_mode(true);
        }
        sub_lbl.set_tooltip_text(Some(&sub_clean));
        text_col.append(&sub_lbl);
    }

    inner.append(&text_col);

    if let Some(t) = trailing {
        t.set_valign(gtk4::Align::Center);
        inner.append(&t);
    }

    if show_chevron {
        let chev = icon_image(CrossPasteIcon::ChevronRight, 20);
        chev.add_css_class("cp-muted");
        inner.append(&chev);
    }

    if let Some(cb) = on_click {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-setting-row");
        if opts.is_small {
            btn.add_css_class("cp-setting-row-small");
        }
        btn.set_hexpand(true);
        btn.set_child(Some(&inner));
        btn.connect_clicked(move |_| cb());
        btn.upcast()
    } else {
        inner.add_css_class("cp-setting-row");
        if opts.is_small {
            inner.add_css_class("cp-setting-row-small");
        }
        inner.upcast()
    }
}

/// Builds a Kotlin-parity `SettingListSwitchItem` where clicking anywhere on the row toggles
/// the switch (matching Kotlin `Settings.desktop.kt`, macOS `SettingSwitchRow`, and Windows).
pub fn setting_switch_item(
    icon: Option<(CrossPasteIcon, IconColorPair)>,
    title: &str,
    subtitle: Option<&str>,
    checked: bool,
    sensitive: bool,
    on_toggle: Box<dyn Fn(bool)>,
) -> gtk4::Widget {
    setting_switch_item_with_options(
        icon,
        title,
        subtitle,
        checked,
        sensitive,
        SettingRowOptions::default(),
        on_toggle,
    )
}

/// Builds a `SettingListSwitchItem` with explicit row density and subtitle truncation options.
pub fn setting_switch_item_with_options(
    icon: Option<(CrossPasteIcon, IconColorPair)>,
    title: &str,
    subtitle: Option<&str>,
    checked: bool,
    sensitive: bool,
    opts: SettingRowOptions,
    on_toggle: Box<dyn Fn(bool)>,
) -> gtk4::Widget {
    let sw = gtk4::Switch::new();
    sw.add_css_class("cp-setting-switch");
    if opts.is_small {
        sw.add_css_class("cp-setting-switch-small");
    }
    sw.set_active(checked);
    sw.set_sensitive(sensitive);
    sw.set_valign(gtk4::Align::Center);
    // The enclosing row button owns pointer & keyboard activation so the row and switch never
    // double-fire (identical to Kotlin `Settings.desktop.kt` `onCheckedChange = null`).
    sw.set_can_target(false);
    sw.set_focusable(false);

    let state_cell = std::rc::Rc::new(std::cell::Cell::new(checked));
    let sw_for_cb = sw.clone();
    let row = setting_list_item_with_options(
        icon,
        title,
        subtitle,
        Some(sw.upcast()),
        false,
        opts,
        Some(Box::new(move || {
            let next = !state_cell.get();
            state_cell.set(next);
            sw_for_cb.set_active(next);
            on_toggle(next);
        })),
    );
    row.set_sensitive(sensitive);
    row
}

/// Builds the 3-position icon capsule theme selector (`Light` / `System` / `Dark`) matching
/// Kotlin `ThemeSettingItem.kt` and macOS `ThemeModeSlider` (`142 × 32 px`).
pub fn theme_mode_slider(
    selected_index: usize,
    tooltips: [&str; 3],
    on_select: Rc<dyn Fn(usize)>,
) -> gtk4::Box {
    let track = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    track.add_css_class("cp-theme-slider");
    track.set_valign(gtk4::Align::Center);

    let icons = [
        CrossPasteIcon::LightMode,
        CrossPasteIcon::Routine,
        CrossPasteIcon::DarkMode,
    ];

    for (idx, (ic, tip)) in icons.into_iter().zip(tooltips).enumerate() {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-theme-slider-btn");
        if idx == selected_index {
            btn.add_css_class("cp-active");
        }
        btn.set_size_request(46, 28);
        btn.set_tooltip_text(Some(tip));
        btn.set_child(Some(&icon_image(ic, 18)));
        let cb = on_select.clone();
        btn.connect_clicked(move |_| cb(idx));
        track.append(&btn);
    }

    track
}

/// Builds a row of shortcut keycap pills (or an `unassigned` muted label when empty).
pub fn keycap_row(keys: &[ShortcutKeyViewModel], unassigned_label: &str) -> gtk4::Box {
    keycap_row_with_error(keys, unassigned_label, false)
}

/// Builds a row of shortcut keycap pills, tinting keycaps in error colors when `is_error` is true
/// (e.g. X11 `GrabKey` registration conflict).
pub fn keycap_row_with_error(
    keys: &[ShortcutKeyViewModel],
    unassigned_label: &str,
    is_error: bool,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    row.set_valign(gtk4::Align::Center);

    if keys.is_empty() {
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(unassigned_label)));
        lbl.add_css_class("cp-muted");
        row.append(&lbl);
    } else {
        for key in keys {
            let cap = gtk4::Label::new(Some(&sanitize_for_gtk_label(&key.label)));
            cap.add_css_class("cp-keycap");
            if is_error {
                cap.add_css_class("cp-keycap-error");
            }
            row.append(&cap);
        }
    }
    row
}

/// Maps `DevicePlatformKind` to its bundled `CrossPasteIcon`.
pub const fn platform_icon(kind: DevicePlatformKind) -> CrossPasteIcon {
    match kind {
        DevicePlatformKind::Windows => CrossPasteIcon::DeviceWindows,
        DevicePlatformKind::Macos => CrossPasteIcon::DeviceMacos,
        DevicePlatformKind::Linux => CrossPasteIcon::DeviceLinux,
        DevicePlatformKind::Iphone => CrossPasteIcon::DeviceIphone,
        DevicePlatformKind::IphoneDuo => CrossPasteIcon::DeviceIphoneDuo,
        DevicePlatformKind::Ipad => CrossPasteIcon::DeviceIpad,
        DevicePlatformKind::Android => CrossPasteIcon::DeviceAndroid,
        DevicePlatformKind::Harmony => CrossPasteIcon::DeviceHarmony,
        DevicePlatformKind::ChromeExtension => CrossPasteIcon::ChromeExtension,
        DevicePlatformKind::Unknown => CrossPasteIcon::DesktopWindows,
    }
}

/// Builds a small semantic pill badge.
pub fn status_pill(text: &str, style_class: &str) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(text)));
    lbl.add_css_class("cp-status-pill");
    lbl.add_css_class(style_class);
    lbl.set_valign(gtk4::Align::Center);
    lbl
}
