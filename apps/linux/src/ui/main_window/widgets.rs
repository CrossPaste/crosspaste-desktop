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
use crate::main_window_model::{counter_parse_value, counter_stepped_value};
use crate::ui::icons::icon_image;
use crate::ui::search::paste_card::sanitize_for_gtk_label;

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

/// Weak handle to a mounted `setting_counter_control` allowing in-place synchronization
/// when a `SettingsSnapshot` arrives without rebuilding the page or discarding a focused
/// sibling counter's draft.
#[derive(Clone)]
pub struct SettingCounterHandle {
    entry: glib::WeakRef<gtk4::Entry>,
    dec_btn: glib::WeakRef<gtk4::Button>,
    inc_btn: glib::WeakRef<gtk4::Button>,
    current: Rc<std::cell::Cell<i64>>,
    updating: Rc<std::cell::Cell<bool>>,
    min: i64,
    max: Option<i64>,
    step: i64,
    enabled: Rc<std::cell::Cell<bool>>,
}

impl SettingCounterHandle {
    /// Updates interactive sensitivity in place without rebuilding the counter widget.
    pub fn set_enabled(&self, enabled: bool) -> bool {
        let (Some(entry), Some(dec), Some(inc)) = (
            self.entry.upgrade(),
            self.dec_btn.upgrade(),
            self.inc_btn.upgrade(),
        ) else {
            return false;
        };
        self.enabled.set(enabled);
        entry.set_sensitive(enabled);
        let base = counter_parse_value(entry.text().as_str(), self.min, self.max)
            .unwrap_or_else(|| self.current.get());
        dec.set_sensitive(
            enabled && counter_stepped_value(base, -self.step, self.min, self.max).is_some(),
        );
        inc.set_sensitive(
            enabled && counter_stepped_value(base, self.step, self.min, self.max).is_some(),
        );
        true
    }

    /// Synchronizes the persisted value in place. Returns `false` if any underlying widget has
    /// been dropped. Preserves uncommitted drafts when this counter's persisted value did not
    /// change or when the user is actively editing this entry.
    pub fn sync_value(&self, next: i64) -> bool {
        self.sync_value_inner(next, false)
    }

    /// Forces the entry text and step buttons to match `next` (used to revert a failed save).
    pub fn force_sync_value(&self, next: i64) -> bool {
        self.sync_value_inner(next, true)
    }

    fn sync_value_inner(&self, next: i64, force: bool) -> bool {
        let (Some(entry), Some(dec), Some(inc)) = (
            self.entry.upgrade(),
            self.dec_btn.upgrade(),
            self.inc_btn.upgrade(),
        ) else {
            return false;
        };
        let enabled = self.enabled.get();
        let prev = self.current.replace(next);
        if !force && prev == next {
            return true;
        }
        let current_text = entry.text();
        if !force && entry.has_focus() && current_text.as_str() != prev.to_string() {
            let base =
                counter_parse_value(current_text.as_str(), self.min, self.max).unwrap_or(next);
            dec.set_sensitive(
                enabled && counter_stepped_value(base, -self.step, self.min, self.max).is_some(),
            );
            inc.set_sensitive(
                enabled && counter_stepped_value(base, self.step, self.min, self.max).is_some(),
            );
            return true;
        }

        let next_str = next.to_string();
        if current_text.as_str() != next_str {
            self.updating.set(true);
            entry.set_text(&next_str);
            self.updating.set(false);
        }
        dec.set_sensitive(
            enabled && counter_stepped_value(next, -self.step, self.min, self.max).is_some(),
        );
        inc.set_sensitive(
            enabled && counter_stepped_value(next, self.step, self.min, self.max).is_some(),
        );
        true
    }
}

/// Builds the unified bordered `[- | value unit | +]` counter matching Kotlin `Counter.kt`
/// and macOS `CrossPasteCounterControl` (`34 px` tall), returning both the container widget
/// and a weak [`SettingCounterHandle`] for in-place snapshot sync.
///
/// Text edits validate the draft in place and refresh the `-`/`+` sensitivity immediately without
/// triggering async settings writes mid-keystroke (preventing multi-digit input interruption).
/// Persistence commits on `-`/`+` clicks, `Enter`, or focus leave. All widget handles captured by
/// signal closures use `WeakRef` so destroyed counters drop cleanly without reference cycles.
#[allow(clippy::too_many_arguments)]
pub fn setting_counter_control(
    value: i64,
    min: i64,
    max: Option<i64>,
    step: i64,
    unit: &str,
    enabled: bool,
    on_change: Rc<dyn Fn(i64)>,
) -> (gtk4::Box, SettingCounterHandle) {
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    container.add_css_class("cp-counter");
    container.set_valign(gtk4::Align::Center);
    container.set_overflow(gtk4::Overflow::Hidden);

    let current = Rc::new(std::cell::Cell::new(value));
    let updating = Rc::new(std::cell::Cell::new(false));

    let dec_btn = gtk4::Button::new();
    dec_btn.add_css_class("cp-counter-btn");
    dec_btn.set_size_request(30, 32);
    dec_btn.set_focus_on_click(false);
    dec_btn.set_child(Some(&icon_image(CrossPasteIcon::Remove, 15)));

    let inc_btn = gtk4::Button::new();
    inc_btn.add_css_class("cp-counter-btn");
    inc_btn.set_size_request(30, 32);
    inc_btn.set_focus_on_click(false);
    inc_btn.set_child(Some(&icon_image(CrossPasteIcon::Add, 15)));

    let entry = gtk4::Entry::new();
    entry.add_css_class("cp-counter-entry");
    entry.set_text(&value.to_string());
    entry.set_width_chars(if unit.is_empty() { 4 } else { 3 });
    entry.set_max_width_chars(5);
    gtk4::prelude::EditableExt::set_alignment(&entry, if unit.is_empty() { 0.5 } else { 1.0 });
    entry.set_sensitive(enabled);

    let enabled_cell = Rc::new(std::cell::Cell::new(enabled));
    let update_step_buttons = {
        let dec_weak = dec_btn.downgrade();
        let inc_weak = inc_btn.downgrade();
        let en = enabled_cell.clone();
        Rc::new(move |val: i64| {
            let is_enabled = en.get();
            if let Some(dec) = dec_weak.upgrade() {
                dec.set_sensitive(
                    is_enabled && counter_stepped_value(val, -step, min, max).is_some(),
                );
            }
            if let Some(inc) = inc_weak.upgrade() {
                inc.set_sensitive(
                    is_enabled && counter_stepped_value(val, step, min, max).is_some(),
                );
            }
        })
    };
    update_step_buttons(value);

    let commit = {
        let cur = current.clone();
        let upd = updating.clone();
        let ent_weak = entry.downgrade();
        let refresh_btns = update_step_buttons.clone();
        let cb = on_change;
        Rc::new(move |next: i64| {
            let prev = cur.get();
            cur.set(next);
            upd.set(true);
            let next_str = next.to_string();
            if let Some(ent) = ent_weak.upgrade()
                && ent.text().as_str() != next_str
            {
                ent.set_text(&next_str);
            }
            upd.set(false);
            refresh_btns(next);
            if next != prev {
                cb(next);
            }
        })
    };

    {
        let cur = current.clone();
        let ent_weak = entry.downgrade();
        let commit_fn = commit.clone();
        dec_btn.connect_clicked(move |_| {
            let base = ent_weak
                .upgrade()
                .and_then(|ent| counter_parse_value(&ent.text(), min, max))
                .unwrap_or_else(|| cur.get());
            if let Some(next) = counter_stepped_value(base, -step, min, max) {
                commit_fn(next);
            }
        });
    }
    {
        let cur = current.clone();
        let ent_weak = entry.downgrade();
        let commit_fn = commit.clone();
        inc_btn.connect_clicked(move |_| {
            let base = ent_weak
                .upgrade()
                .and_then(|ent| counter_parse_value(&ent.text(), min, max))
                .unwrap_or_else(|| cur.get());
            if let Some(next) = counter_stepped_value(base, step, min, max) {
                commit_fn(next);
            }
        });
    }

    // Refresh `-`/`+` sensitivity as the user types a valid draft without writing partial prefixes.
    {
        let upd = updating.clone();
        let cur = current.clone();
        let refresh_btns = update_step_buttons.clone();
        entry.connect_changed(move |e| {
            if upd.get() {
                return;
            }
            let base = counter_parse_value(&e.text(), min, max).unwrap_or_else(|| cur.get());
            refresh_btns(base);
        });
    }

    let normalize_on_commit = {
        let cur = current.clone();
        let upd = updating.clone();
        let en = enabled_cell.clone();
        let refresh_btns = update_step_buttons;
        let commit_fn = commit;
        Rc::new(move |e: &gtk4::Entry| {
            if !en.get() {
                return;
            }
            if let Some(parsed) = counter_parse_value(&e.text(), min, max) {
                commit_fn(parsed);
            } else {
                let fallback = cur.get();
                upd.set(true);
                e.set_text(&fallback.to_string());
                upd.set(false);
                refresh_btns(fallback);
            }
        })
    };
    {
        let norm = normalize_on_commit.clone();
        entry.connect_activate(move |e| norm(e));
    }
    {
        let norm = normalize_on_commit;
        let ent_weak = entry.downgrade();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_leave(move |_| {
            if let Some(e) = ent_weak.upgrade() {
                norm(&e);
            }
        });
        entry.add_controller(focus);
    }

    let vsep1 = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vsep1.add_css_class("cp-counter-divider");
    let vsep2 = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vsep2.add_css_class("cp-counter-divider");

    let value_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    value_box.add_css_class("cp-counter-value-box");
    value_box.set_valign(gtk4::Align::Center);
    value_box.set_halign(gtk4::Align::Center);
    value_box.set_size_request(56, -1);
    value_box.append(&entry);
    if !unit.is_empty() {
        let unit_lbl = gtk4::Label::new(Some(unit));
        unit_lbl.add_css_class("cp-counter-unit");
        value_box.append(&unit_lbl);
    }

    let handle = SettingCounterHandle {
        entry: entry.downgrade(),
        dec_btn: dec_btn.downgrade(),
        inc_btn: inc_btn.downgrade(),
        current,
        updating,
        min,
        max,
        step,
        enabled: enabled_cell,
    };

    container.append(&dec_btn);
    container.append(&vsep1);
    container.append(&value_box);
    container.append(&vsep2);
    container.append(&inc_btn);
    (container, handle)
}

/// An option inside a themed settings selection popover (`Language`, `Font`, `Retention Period`).
#[derive(Debug, Clone)]
pub struct PopoverMenuOption {
    pub label: String,
    pub selected: bool,
    pub font_family: Option<String>,
}

/// Attaches a themed `gtk4::Popover` option list to `anchor_container` and returns a closure
/// that opens the popover cleanly (with scroll support when `scrollable` is true).
pub fn attach_option_popover(
    anchor_container: &gtk4::Box,
    options: Vec<PopoverMenuOption>,
    scrollable: bool,
    popover_width: i32,
    on_select: Rc<dyn Fn(usize)>,
) -> Rc<dyn Fn()> {
    let popover = gtk4::Popover::new();
    popover.add_css_class("cp-setting-popover");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_position(gtk4::PositionType::Bottom);
    popover.set_halign(gtk4::Align::End);
    popover.set_parent(anchor_container);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    list_box.set_size_request(popover_width, -1);

    for (idx, opt) in options.into_iter().enumerate() {
        let item_btn = gtk4::Button::new();
        item_btn.add_css_class("cp-popover-option");
        if opt.selected {
            item_btn.add_css_class("cp-active");
        }
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.set_valign(gtk4::Align::Center);

        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&opt.label)));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        if let Some(ref fam) = opt.font_family {
            let escaped = fam.replace('\\', "\\\\").replace('"', "\\\"");
            apply_inline_css(&lbl, &format!("label {{ font-family: \"{escaped}\"; }}"));
        }
        row.append(&lbl);

        if opt.selected {
            let check = icon_image(CrossPasteIcon::Check, 14);
            check.add_css_class("cp-popover-check");
            row.append(&check);
        }

        item_btn.set_child(Some(&row));
        let pop_weak = popover.downgrade();
        let cb = on_select.clone();
        item_btn.connect_clicked(move |_| {
            if let Some(p) = pop_weak.upgrade() {
                p.popdown();
            }
            cb(idx);
        });
        list_box.append(&item_btn);
    }

    if scrollable {
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(260)
            .propagate_natural_height(true)
            .build();
        scroll.set_child(Some(&list_box));
        popover.set_child(Some(&scroll));
    } else {
        popover.set_child(Some(&list_box));
    }

    let pop_cleanup = popover.downgrade();
    anchor_container.connect_destroy(move |_| {
        if let Some(p) = pop_cleanup.upgrade() {
            p.unparent();
        }
    });

    let pop_open = popover.downgrade();
    Rc::new(move || {
        if let Some(p) = pop_open.upgrade() {
            p.popup();
        }
    })
}

/// Builds a clickable navigation-style row that opens a themed `gtk4::Popover` menu anchored
/// to the trailing side (used for `Language` and `Font` settings rows).
#[allow(clippy::too_many_arguments)]
pub fn setting_popover_nav_row(
    icon: Option<(CrossPasteIcon, IconColorPair)>,
    title: &str,
    subtitle: Option<&str>,
    trailing_value: Option<&str>,
    options: Vec<PopoverMenuOption>,
    scrollable: bool,
    popover_width: i32,
    on_select: Rc<dyn Fn(usize)>,
) -> gtk4::Widget {
    // Keep the popover parented to the outer `wrapper` (sibling of the row `Button`, never a
    // descendant) so pointer clicks inside the popover never interact with the enclosing Button.
    let wrapper = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    wrapper.set_hexpand(true);

    let trailing_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    trailing_box.set_valign(gtk4::Align::Center);
    if let Some(val) = trailing_value {
        let val_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(val)));
        val_lbl.add_css_class("cp-row-trailing-value");
        val_lbl.set_ellipsize(pango::EllipsizeMode::End);
        val_lbl.set_max_width_chars(18);
        val_lbl.set_single_line_mode(true);
        trailing_box.append(&val_lbl);
    }
    let chev = icon_image(CrossPasteIcon::ChevronRight, 20);
    chev.add_css_class("cp-muted");
    trailing_box.append(&chev);

    let open_popover =
        attach_option_popover(&wrapper, options, scrollable, popover_width, on_select);

    let row = setting_list_item_with_options(
        icon,
        title,
        subtitle,
        Some(trailing_box.upcast()),
        false,
        SettingRowOptions::default(),
        Some(Box::new(move || open_popover())),
    );
    wrapper.append(&row);
    wrapper.upcast()
}

/// Builds a compact tonal dropdown trigger button with a themed `gtk4::Popover` menu
/// (matches Kotlin `FilledDropdown` and macOS `StorageDropdownRow`).
pub fn setting_dropdown_button(
    options: &[String],
    selected_index: usize,
    on_select: Rc<dyn Fn(usize)>,
) -> gtk4::Box {
    let host = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    host.set_valign(gtk4::Align::Center);

    let current_text = options
        .get(selected_index)
        .map(String::as_str)
        .unwrap_or("");
    let trigger = gtk4::Button::new();
    trigger.add_css_class("cp-dropdown-trigger");

    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    inner.set_valign(gtk4::Align::Center);
    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(current_text)));
    lbl.set_single_line_mode(true);
    inner.append(&lbl);
    inner.append(&icon_image(CrossPasteIcon::ExpandMore, 16));
    trigger.set_child(Some(&inner));

    let menu_opts: Vec<PopoverMenuOption> = options
        .iter()
        .enumerate()
        .map(|(i, label)| PopoverMenuOption {
            label: label.clone(),
            selected: i == selected_index,
            font_family: None,
        })
        .collect();

    let open_popover = attach_option_popover(&host, menu_opts, false, 150, on_select);
    trigger.connect_clicked(move |_| open_popover());

    host.append(&trigger);
    host
}

/// Builds a compact checkbox row matching Kotlin `SettingCheckboxView.kt` & macOS
/// `NetworkInterfaceCheckboxRow`: leading `16×16` checkbox + interface name + optional
/// `Virtual` badge + trailing monospace `IP/CIDR`.
pub fn compact_checkbox_row(
    name: &str,
    is_virtual: bool,
    virtual_label: &str,
    cidr_text: &str,
    checked: bool,
    on_toggle: Box<dyn Fn(bool)>,
) -> gtk4::Widget {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-setting-row");
    btn.add_css_class("cp-setting-row-small");
    btn.set_hexpand(true);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.set_hexpand(true);
    row.set_valign(gtk4::Align::Center);

    let checkbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    checkbox.add_css_class("cp-compact-checkbox");
    checkbox.set_hexpand(false);
    checkbox.set_vexpand(false);
    if checked {
        checkbox.add_css_class("cp-checked");
        let check_ic = icon_image(CrossPasteIcon::Check, 12);
        check_ic.set_halign(gtk4::Align::Center);
        check_ic.set_valign(gtk4::Align::Center);
        check_ic.set_hexpand(true);
        check_ic.set_vexpand(true);
        checkbox.append(&check_ic);
    }
    checkbox.set_size_request(16, 16);
    checkbox.set_halign(gtk4::Align::Start);
    checkbox.set_valign(gtk4::Align::Center);
    row.append(&checkbox);

    let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(name)));
    name_lbl.add_css_class("cp-row-title");
    name_lbl.set_xalign(0.0);
    name_lbl.set_single_line_mode(true);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    row.append(&name_lbl);

    if is_virtual {
        let badge = gtk4::Label::new(Some(&sanitize_for_gtk_label(virtual_label)));
        badge.add_css_class("cp-virtual-badge");
        badge.set_valign(gtk4::Align::Center);
        row.append(&badge);
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);

    let cidr_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(cidr_text)));
    cidr_lbl.add_css_class("cp-row-trailing-mono");
    cidr_lbl.set_single_line_mode(true);
    row.append(&cidr_lbl);

    btn.set_child(Some(&row));
    let next_state = !checked;
    btn.connect_clicked(move |_| on_toggle(next_state));
    btn.upcast()
}

/// Builds a `28×28` circular `errorContainer` remove button matching Kotlin `SourceControlContentView`
/// & macOS `SourceRemovalButton`.
pub fn circle_remove_button(tooltip: &str, on_click: Box<dyn Fn()>) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-remove-circle-btn");
    btn.set_size_request(28, 28);
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    btn.set_child(Some(&icon_image(CrossPasteIcon::Remove, 16)));
    btn.connect_clicked(move |_| on_click());
    btn
}

/// Spring state for [`animated_segmented_control`] (no widget strong refs — cycle-free).
#[derive(Debug)]
struct AnimatedSegmentedState {
    selected_index: usize,
    initialized: bool,
    cur_x: f64,
    cur_w: f64,
    target_x: f64,
    target_w: f64,
    vel_x: f64,
    vel_w: f64,
    tick_active: bool,
    last_tick: Option<Instant>,
}

impl AnimatedSegmentedState {
    const fn new(selected_index: usize) -> Self {
        Self {
            selected_index,
            initialized: false,
            cur_x: 0.0,
            cur_w: 0.0,
            target_x: 0.0,
            target_w: 0.0,
            vel_x: 0.0,
            vel_w: 0.0,
            tick_active: false,
            last_tick: None,
        }
    }

    /// Advances the damped harmonic spring (matching Kotlin `dampingRatio = 0.8f` and
    /// macOS `response = 0.32, dampingFraction = 0.8`). Returns `true` if still animating.
    fn step(&mut self, dt_sec: f64) -> bool {
        const OMEGA: f64 = std::f64::consts::TAU / 0.32;
        const ZETA: f64 = 0.8;
        const SUBSTEPS: usize = 4;

        let dt = dt_sec.clamp(0.0, 0.05);
        let sub_dt = dt / (SUBSTEPS as f64);
        for _ in 0..SUBSTEPS {
            let ax =
                -OMEGA * OMEGA * (self.cur_x - self.target_x) - 2.0 * ZETA * OMEGA * self.vel_x;
            self.vel_x += ax * sub_dt;
            self.cur_x += self.vel_x * sub_dt;

            let aw =
                -OMEGA * OMEGA * (self.cur_w - self.target_w) - 2.0 * ZETA * OMEGA * self.vel_w;
            self.vel_w += aw * sub_dt;
            self.cur_w += self.vel_w * sub_dt;
        }

        let settled = (self.cur_x - self.target_x).abs() < 0.25
            && self.vel_x.abs() < 1.0
            && (self.cur_w - self.target_w).abs() < 0.25
            && self.vel_w.abs() < 1.0;
        if settled {
            self.cur_x = self.target_x;
            self.cur_w = self.target_w;
            self.vel_x = 0.0;
            self.vel_w = 0.0;
            false
        } else {
            true
        }
    }
}

fn trace_rounded_rect(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        1.5 * std::f64::consts::PI,
    );
    cr.close_path();
}

/// Weak handle to a mounted [`animated_segmented_control`] for cycle-free programmatic updates
/// (e.g. syncing Storage Statistics `All`/`Tagged` filter state in place).
#[derive(Clone)]
pub struct AnimatedSegmentedHandle {
    state: Rc<RefCell<AnimatedSegmentedState>>,
    items_row: glib::WeakRef<gtk4::Box>,
    thumb_canvas: glib::WeakRef<gtk4::DrawingArea>,
    buttons: Vec<glib::WeakRef<gtk4::Button>>,
}

impl AnimatedSegmentedHandle {
    /// Selects `index` in place, smoothly animating the sliding thumb when `animate` is `true`
    /// and desktop animations are enabled. Returns `false` if any underlying widget was dropped.
    pub fn set_selected(&self, index: usize, animate: bool) -> bool {
        let (Some(row), Some(canvas)) = (self.items_row.upgrade(), self.thumb_canvas.upgrade())
        else {
            return false;
        };
        let mut live_buttons = Vec::with_capacity(self.buttons.len());
        for weak_btn in &self.buttons {
            let Some(btn) = weak_btn.upgrade() else {
                return false;
            };
            live_buttons.push(btn);
        }
        let Some(target_btn) = live_buttons.get(index) else {
            return false;
        };

        for (i, btn) in live_buttons.iter().enumerate() {
            if i == index {
                btn.add_css_class("cp-active");
            } else {
                btn.remove_css_class("cp-active");
            }
        }

        let target_bounds = target_btn.compute_bounds(&row);
        let animations_enabled =
            animate && gtk4::Settings::default().is_none_or(|s| s.is_gtk_enable_animations());

        let should_start_tick = {
            let mut st = self.state.borrow_mut();
            let changed = st.selected_index != index;
            st.selected_index = index;
            if let Some(bounds) = target_bounds
                && bounds.width() > 0.0
            {
                let tx = f64::from(bounds.x());
                let tw = f64::from(bounds.width());
                if !st.initialized || !animations_enabled || (!changed && !st.tick_active) {
                    st.cur_x = tx;
                    st.cur_w = tw;
                    st.target_x = tx;
                    st.target_w = tw;
                    st.vel_x = 0.0;
                    st.vel_w = 0.0;
                    st.initialized = true;
                    false
                } else {
                    st.target_x = tx;
                    st.target_w = tw;
                    if !st.tick_active {
                        st.last_tick = Some(Instant::now());
                        st.tick_active = true;
                        true
                    } else {
                        false
                    }
                }
            } else {
                st.initialized = false;
                false
            }
        };

        canvas.queue_draw();

        if should_start_tick {
            let tick_state = Rc::clone(&self.state);
            canvas.add_tick_callback(move |widget, _| {
                let now = Instant::now();
                let keep_going = {
                    let mut st = tick_state.borrow_mut();
                    let dt = st
                        .last_tick
                        .map_or(1.0 / 60.0, |prev| now.duration_since(prev).as_secs_f64());
                    st.last_tick = Some(now);
                    let active = st.step(dt);
                    if !active {
                        st.tick_active = false;
                        st.last_tick = None;
                    }
                    active
                };
                widget.queue_draw();
                if keep_going {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            });
        }

        true
    }
}

/// Builds a Kotlin/macOS/Windows-parity `AnimatedSegmentedControl` with a spring-animated
/// sliding thumb (`surface`, `8 px` radius) moving smoothly behind clickable segment buttons.
pub fn animated_segmented_control(
    labels: &[String],
    selected_index: usize,
    palette: ThemePalette,
    on_select: Rc<dyn Fn(usize)>,
) -> gtk4::Box {
    animated_segmented_control_with_handle(labels, selected_index, palette, on_select).0
}

/// Same as [`animated_segmented_control`], also returning a cycle-free [`AnimatedSegmentedHandle`]
/// for in-place programmatic selection updates.
pub fn animated_segmented_control_with_handle(
    labels: &[String],
    selected_index: usize,
    palette: ThemePalette,
    on_select: Rc<dyn Fn(usize)>,
) -> (gtk4::Box, AnimatedSegmentedHandle) {
    let clamped_selected = if labels.is_empty() {
        0
    } else {
        selected_index.min(labels.len() - 1)
    };
    let state = Rc::new(RefCell::new(AnimatedSegmentedState::new(clamped_selected)));

    let track = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    track.add_css_class("cp-animated-segmented");
    track.set_halign(gtk4::Align::Start);
    track.set_valign(gtk4::Align::Center);
    track.set_hexpand(false);

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(false);
    overlay.set_vexpand(false);

    let thumb_canvas = gtk4::DrawingArea::new();
    thumb_canvas.add_css_class("cp-animated-segmented-thumb");
    thumb_canvas.set_hexpand(true);
    thumb_canvas.set_vexpand(true);
    thumb_canvas.set_halign(gtk4::Align::Fill);
    thumb_canvas.set_valign(gtk4::Align::Fill);
    thumb_canvas.set_can_target(false);

    let items_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    items_row.set_hexpand(false);
    items_row.set_valign(gtk4::Align::Center);

    let mut buttons: Vec<gtk4::Button> = Vec::with_capacity(labels.len());
    for (idx, label) in labels.iter().enumerate() {
        let clean = sanitize_for_gtk_label(label);

        // Reserve bold width with an invisible sibling so toggling active weight never jitters layout.
        let label_overlay = gtk4::Overlay::new();
        let reserve = gtk4::Label::new(Some(&clean));
        reserve.add_css_class("cp-animated-segmented-reserve");
        reserve.set_can_target(false);
        reserve.set_single_line_mode(true);
        reserve.update_state(&[gtk4::accessible::State::Hidden(true)]);
        label_overlay.set_child(Some(&reserve));

        let visible_lbl = gtk4::Label::new(Some(&clean));
        visible_lbl.add_css_class("cp-animated-segmented-label");
        visible_lbl.set_single_line_mode(true);
        visible_lbl.set_halign(gtk4::Align::Center);
        visible_lbl.set_valign(gtk4::Align::Center);
        label_overlay.add_overlay(&visible_lbl);

        let btn = gtk4::Button::new();
        btn.add_css_class("cp-animated-segmented-item");
        btn.update_property(&[gtk4::accessible::Property::Label(&clean)]);
        if idx == clamped_selected {
            btn.add_css_class("cp-active");
        }
        btn.set_child(Some(&label_overlay));
        items_row.append(&btn);
        buttons.push(btn);
    }

    let weak_buttons: Vec<glib::WeakRef<gtk4::Button>> =
        buttons.iter().map(ObjectExt::downgrade).collect();

    let handle = AnimatedSegmentedHandle {
        state: Rc::clone(&state),
        items_row: items_row.downgrade(),
        thumb_canvas: thumb_canvas.downgrade(),
        buttons: weak_buttons.clone(),
    };

    // Draw the sliding thumb behind the segment labels.
    {
        let st_ref = Rc::clone(&state);
        let row_weak = items_row.downgrade();
        let btns_weak = weak_buttons;
        let surface = ArgbColor::from_u32(palette.scheme.surface);
        let on_surface = ArgbColor::from_u32(palette.scheme.on_surface);
        let is_dark = palette.is_dark;

        thumb_canvas.set_draw_func(move |_, cr, width, height| {
            if width <= 0 || height <= 0 {
                return;
            }
            let (x, w) = {
                let mut st = st_ref.borrow_mut();
                if !st.initialized
                    && let Some(row) = row_weak.upgrade()
                    && let Some(btn) = btns_weak
                        .get(st.selected_index)
                        .and_then(glib::WeakRef::upgrade)
                    && let Some(bounds) = btn.compute_bounds(&row)
                    && bounds.width() > 0.0
                {
                    st.cur_x = f64::from(bounds.x());
                    st.cur_w = f64::from(bounds.width());
                    st.target_x = st.cur_x;
                    st.target_w = st.cur_w;
                    st.initialized = true;
                }
                if !st.initialized || st.cur_w <= 0.0 {
                    return;
                }
                (st.cur_x, st.cur_w)
            };

            let thumb_h = (f64::from(height) - 1.0).max(1.0);
            let radius = 8.0;

            // Subtle downward elevation shadow
            trace_rounded_rect(cr, x, 1.0, w, thumb_h, radius);
            cr.set_source_rgba(0.0, 0.0, 0.0, if is_dark { 0.24 } else { 0.07 });
            let _ = cr.fill();

            // Elevated surface thumb fill
            trace_rounded_rect(cr, x, 0.0, w, thumb_h, radius);
            cr.set_source_rgba(
                f64::from(surface.r) / 255.0,
                f64::from(surface.g) / 255.0,
                f64::from(surface.b) / 255.0,
                f64::from(surface.a) / 255.0,
            );
            let _ = cr.fill();

            // Subtle hairline border (matching Windows AnimatedSegmentedControl)
            if w > 1.0 && thumb_h > 1.0 {
                trace_rounded_rect(
                    cr,
                    x + 0.5,
                    0.5,
                    w - 1.0,
                    thumb_h - 1.0,
                    (radius - 0.5).max(0.0),
                );
                cr.set_line_width(1.0);
                cr.set_source_rgba(
                    f64::from(on_surface.r) / 255.0,
                    f64::from(on_surface.g) / 255.0,
                    f64::from(on_surface.b) / 255.0,
                    if is_dark { 0.10 } else { 0.06 },
                );
                let _ = cr.stroke();
            }
        });
    }

    // Wire segment clicks via weak handle (zero strong reference cycles).
    for (idx, btn) in buttons.iter().enumerate() {
        let h = handle.clone();
        let cb = Rc::clone(&on_select);
        btn.connect_clicked(move |_| {
            if h.state.borrow().selected_index == idx {
                return;
            }
            h.set_selected(idx, true);
            cb(idx);
        });
    }

    overlay.set_child(Some(&thumb_canvas));
    overlay.add_overlay(&items_row);
    overlay.set_measure_overlay(&items_row, true);
    track.append(&overlay);
    (track, handle)
}

/// Builds a horizontal segmented pill control matching Kotlin `SegmentedControlSettingsRow`.
pub fn segmented_control(
    labels: &[String],
    selected_index: usize,
    on_select: std::rc::Rc<dyn Fn(usize)>,
) -> gtk4::Box {
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    container.add_css_class("cp-segmented");
    container.set_valign(gtk4::Align::Center);

    for (idx, label) in labels.iter().enumerate() {
        let btn = gtk4::Button::with_label(&sanitize_for_gtk_label(label));
        btn.add_css_class("cp-segmented-item");
        if idx == selected_index {
            btn.add_css_class("cp-active");
        }
        let cb = on_select.clone();
        btn.connect_clicked(move |_| cb(idx));
        container.append(&btn);
    }
    container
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

/// Commits an editable text `Entry` both on `Enter` (`activate`) and when focus leaves,
/// skipping duplicate commits when the text has not changed since the last committed value.
pub fn wire_entry_commit_on_activate_and_blur(
    entry: &gtk4::Entry,
    initial_text: &str,
    on_commit: Box<dyn Fn(String)>,
) {
    let last_committed = Rc::new(std::cell::RefCell::new(initial_text.trim().to_owned()));
    let on_commit = Rc::new(on_commit);

    let commit_if_changed = {
        let last = last_committed.clone();
        let cb = on_commit.clone();
        Rc::new(move |entry: &gtk4::Entry, force: bool| {
            let text = entry.text().trim().to_owned();
            if !force && *last.borrow() == text {
                return;
            }
            *last.borrow_mut() = text.clone();
            cb(text);
        })
    };

    {
        let commit = commit_if_changed.clone();
        entry.connect_activate(move |e| commit(e, true));
    }
    {
        let commit = commit_if_changed;
        let entry_weak = entry.downgrade();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_leave(move |_| {
            if let Some(e) = entry_weak.upgrade() {
                commit(&e, false);
            }
        });
        entry.add_controller(focus);
    }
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

/// Wraps modal card content inside a centered `cp-devices-modal-card` container of `width` px
/// so backdrop scrim hit-testing (`is_inside_devices_modal_card`) works consistently across all
/// Main Window modals.
pub fn wrap_centered_modal_card(content: &gtk4::Widget, width: i32) -> gtk4::Box {
    let center = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    center.set_halign(gtk4::Align::Center);
    center.set_valign(gtk4::Align::Center);
    center.set_hexpand(true);
    center.set_vexpand(true);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-devices-modal-card");
    card.set_size_request(width, -1);
    card.append(content);

    center.append(&card);
    center
}

/// Builds a centered in-window confirmation modal matching macOS/Windows `CrossPasteDialogButton`
/// layout (340 px width, title + body + right-aligned Cancel / Confirm actions).
pub fn build_in_window_confirm_modal(
    ctrl: &Rc<crate::ui::main_window::MainWindowController>,
    pending: crate::ui::main_window::PendingConfirmModal,
) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&pending.title)));
    title_lbl.add_css_class("cp-dialog-title-sm");
    title_lbl.set_xalign(0.0);
    title_lbl.set_wrap(true);
    stack.append(&title_lbl);

    let body_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&pending.body)));
    body_lbl.add_css_class("cp-dialog-desc");
    body_lbl.set_xalign(0.0);
    body_lbl.set_wrap(true);
    stack.append(&body_lbl);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&pending.cancel_label);
    cancel_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let confirm_btn = gtk4::Button::with_label(&pending.confirm_label);
    confirm_btn.add_css_class(if pending.destructive {
        "cp-dialog-error-btn"
    } else {
        "cp-dialog-filled-btn"
    });
    {
        let c = ctrl.clone();
        let on_confirm = pending.on_confirm;
        confirm_btn.connect_clicked(move |_| {
            c.close_app_modal();
            on_confirm();
        });
    }

    actions.append(&cancel_btn);
    actions.append(&confirm_btn);
    stack.append(&actions);

    let cancel_weak = cancel_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = cancel_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 340).upcast()
}

/// Builds a clean modal confirmation dialog parented to `transient_for`.
#[allow(dead_code)]
pub fn show_confirm_dialog(
    parent: &gtk4::Window,
    title: &str,
    body: &str,
    cancel_label: &str,
    confirm_label: &str,
    destructive: bool,
    on_confirm: Box<dyn FnOnce()>,
) {
    let dialog = gtk4::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(title)
        .default_width(360)
        .resizable(false)
        .build();
    dialog.add_css_class("cp-main-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    title_lbl.add_css_class("cp-row-title");
    title_lbl.set_xalign(0.0);
    root.append(&title_lbl);

    let body_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(body)));
    body_lbl.add_css_class("cp-row-subtitle");
    body_lbl.set_xalign(0.0);
    body_lbl.set_wrap(true);
    body_lbl.set_max_width_chars(46);
    root.append(&body_lbl);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_row.set_halign(gtk4::Align::End);
    btn_row.set_margin_top(6);

    let cancel_btn = gtk4::Button::with_label(cancel_label);
    cancel_btn.add_css_class("cp-tonal-btn");
    let dlg_cancel = dialog.clone();
    cancel_btn.connect_clicked(move |_| dlg_cancel.close());

    let confirm_btn = gtk4::Button::with_label(confirm_label);
    confirm_btn.add_css_class(if destructive {
        "cp-destructive-btn"
    } else {
        "cp-primary-btn"
    });
    let cb_cell = std::cell::RefCell::new(Some(on_confirm));
    let dlg_ok = dialog.clone();
    confirm_btn.connect_clicked(move |_| {
        dlg_ok.close();
        if let Some(cb) = cb_cell.borrow_mut().take() {
            cb();
        }
    });

    btn_row.append(&cancel_btn);
    btn_row.append(&confirm_btn);
    root.append(&btn_row);

    dialog.set_child(Some(&root));
    dialog.present();
}

thread_local! {
    static ACTIVE_NATIVE_FILE_CHOOSERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Returns `true` while any native folder/file chooser opened from the Main Window is active.
pub fn has_active_native_file_chooser() -> bool {
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.get() > 0)
}

/// Opens a GTK 4.8-compatible native folder chooser dialog.
#[allow(deprecated)]
pub fn open_folder_chooser(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    on_selected: Box<dyn FnOnce(String)>,
) {
    let chooser = gtk4::FileChooserNative::new(
        Some(title),
        Some(parent),
        gtk4::FileChooserAction::SelectFolder,
        Some(confirm_label),
        Some(cancel_label),
    );
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_add(1)));
    let released = std::cell::Cell::new(false);
    let cb_cell = std::cell::RefCell::new(Some(on_selected));
    let keep_alive = std::cell::RefCell::new(Some(chooser.clone()));
    chooser.connect_response(move |dlg, resp| {
        if !released.replace(true) {
            ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_sub(1)));
        }
        if resp == gtk4::ResponseType::Accept
            && let Some(file) = dlg.file()
            && let Some(path) = file.path()
            && let Some(cb) = cb_cell.borrow_mut().take()
        {
            cb(path.to_string_lossy().into_owned());
        }
        dlg.destroy();
        keep_alive.borrow_mut().take();
    });
    chooser.show();
}

/// Opens a GTK 4.8-compatible native file chooser dialog with optional extension filter.
#[allow(deprecated)]
pub fn open_file_chooser(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    pattern: Option<(&str, &str)>,
    on_selected: Box<dyn FnOnce(String)>,
) {
    open_file_chooser_in_dir(
        parent,
        title,
        confirm_label,
        cancel_label,
        pattern,
        None,
        on_selected,
    );
}

/// Opens a GTK 4.8-compatible native file chooser dialog with optional extension filter and
/// initial directory (e.g. `/usr/share/applications` for `.desktop` app pickers).
#[allow(deprecated)]
pub fn open_file_chooser_in_dir(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    pattern: Option<(&str, &str)>,
    initial_dir: Option<&std::path::Path>,
    on_selected: Box<dyn FnOnce(String)>,
) {
    let chooser = gtk4::FileChooserNative::new(
        Some(title),
        Some(parent),
        gtk4::FileChooserAction::Open,
        Some(confirm_label),
        Some(cancel_label),
    );
    if let Some(dir) = initial_dir
        && dir.is_dir()
    {
        let _ = chooser.set_current_folder(Some(&gtk4::gio::File::for_path(dir)));
    }
    if let Some((filter_name, glob)) = pattern {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some(filter_name));
        filter.add_pattern(glob);
        chooser.add_filter(&filter);
    }
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_add(1)));
    let released = std::cell::Cell::new(false);
    let cb_cell = std::cell::RefCell::new(Some(on_selected));
    let keep_alive = std::cell::RefCell::new(Some(chooser.clone()));
    chooser.connect_response(move |dlg, resp| {
        if !released.replace(true) {
            ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_sub(1)));
        }
        if resp == gtk4::ResponseType::Accept
            && let Some(file) = dlg.file()
            && let Some(path) = file.path()
            && let Some(cb) = cb_cell.borrow_mut().take()
        {
            cb(path.to_string_lossy().into_owned());
        }
        dlg.destroy();
        keep_alive.borrow_mut().take();
    });
    chooser.show();
}

// ============================================================================
// Variable-width Wrapping Flow Container (`FlowRow` / `WrappingFlowLayout` / `FlowWrapPanel`)
// ============================================================================

mod wrap_flow_imp {
    use std::cell::Cell;

    use gtk4::glib;
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;

    use crate::main_window_model::compute_wrap_flow_layout;

    #[derive(Default)]
    pub struct WrapFlowLayout {
        pub(super) h_spacing: Cell<i32>,
        pub(super) v_spacing: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WrapFlowLayout {
        const NAME: &'static str = "CrossPasteWrapFlowLayout";
        type Type = super::WrapFlowLayout;
        type ParentType = gtk4::LayoutManager;
    }

    impl ObjectImpl for WrapFlowLayout {}

    impl LayoutManagerImpl for WrapFlowLayout {
        fn request_mode(&self, _widget: &gtk4::Widget) -> gtk4::SizeRequestMode {
            gtk4::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk4::Widget,
            orientation: gtk4::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let h_gap = self.h_spacing.get().max(0);
            let v_gap = self.v_spacing.get().max(0);

            let mut sizes: Vec<(i32, i32)> = Vec::new();
            let mut max_child_min_w = 0i32;
            let mut total_nat_w = 0i32;
            let mut child_opt = widget.first_child();
            while let Some(child) = child_opt {
                if child.should_layout() {
                    let (min_w, nat_w, _, _) = child.measure(gtk4::Orientation::Horizontal, -1);
                    let (_min_h, nat_h, _, _) = child.measure(gtk4::Orientation::Vertical, -1);
                    max_child_min_w = max_child_min_w.max(min_w);
                    if !sizes.is_empty() {
                        total_nat_w = total_nat_w.saturating_add(h_gap);
                    }
                    total_nat_w = total_nat_w.saturating_add(nat_w);
                    sizes.push((nat_w, nat_h));
                }
                child_opt = child.next_sibling();
            }

            if sizes.is_empty() {
                return (0, 0, -1, -1);
            }

            match orientation {
                gtk4::Orientation::Horizontal => {
                    let nat = total_nat_w.max(max_child_min_w);
                    (max_child_min_w, nat, -1, -1)
                }
                gtk4::Orientation::Vertical => {
                    let avail_w = if for_size > 0 {
                        for_size
                    } else {
                        total_nat_w.max(1)
                    };
                    let (_, total_h) = compute_wrap_flow_layout(&sizes, avail_w, h_gap, v_gap);
                    (total_h, total_h, -1, -1)
                }
                _ => (0, 0, -1, -1),
            }
        }

        fn allocate(&self, widget: &gtk4::Widget, width: i32, _height: i32, _baseline: i32) {
            let h_gap = self.h_spacing.get().max(0);
            let v_gap = self.v_spacing.get().max(0);

            let mut children: Vec<gtk4::Widget> = Vec::new();
            let mut sizes: Vec<(i32, i32)> = Vec::new();
            let mut child_opt = widget.first_child();
            while let Some(child) = child_opt {
                if child.should_layout() {
                    let (_min_w, nat_w, _, _) = child.measure(gtk4::Orientation::Horizontal, -1);
                    let (_min_h, nat_h, _, _) = child.measure(gtk4::Orientation::Vertical, -1);
                    children.push(child.clone());
                    sizes.push((nat_w, nat_h));
                }
                child_opt = child.next_sibling();
            }

            let (placements, _) = compute_wrap_flow_layout(&sizes, width.max(1), h_gap, v_gap);
            for (child, rect) in children.into_iter().zip(placements) {
                child.size_allocate(
                    &gtk4::Allocation::new(rect.x, rect.y, rect.width, rect.height),
                    -1,
                );
            }
        }
    }

    #[derive(Default)]
    pub struct WrapFlowBox;

    #[glib::object_subclass]
    impl ObjectSubclass for WrapFlowBox {
        const NAME: &'static str = "CrossPasteWrapFlowBox";
        type Type = super::WrapFlowBox;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("box");
        }
    }

    impl ObjectImpl for WrapFlowBox {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for WrapFlowBox {}
}

glib::wrapper! {
    pub struct WrapFlowLayout(ObjectSubclass<wrap_flow_imp::WrapFlowLayout>)
        @extends gtk4::LayoutManager;
}

impl WrapFlowLayout {
    pub fn new(h_spacing: i32, v_spacing: i32) -> Self {
        let obj: Self = glib::Object::new();
        let imp = gtk4::subclass::prelude::ObjectSubclassIsExt::imp(&obj);
        imp.h_spacing.set(h_spacing);
        imp.v_spacing.set(v_spacing);
        obj
    }
}

glib::wrapper! {
    /// Horizontal wrapping container matching Compose `FlowRow`, macOS `WrappingFlowLayout`,
    /// and Windows `FlowWrapPanel`.
    pub struct WrapFlowBox(ObjectSubclass<wrap_flow_imp::WrapFlowBox>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl WrapFlowBox {
    pub fn new(h_spacing: i32, v_spacing: i32) -> Self {
        let obj: Self = glib::Object::new();
        obj.set_layout_manager(Some(WrapFlowLayout::new(h_spacing, v_spacing)));
        obj.set_hexpand(true);
        obj.set_halign(gtk4::Align::Fill);
        obj
    }

    pub fn append(&self, child: &impl IsA<gtk4::Widget>) {
        child.set_parent(self);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn find_counter_parts(container: &gtk4::Box) -> (gtk4::Button, gtk4::Entry, gtk4::Button) {
        let dec = container
            .first_child()
            .and_then(|w| w.downcast::<gtk4::Button>().ok())
            .expect("first child should be decrement button");
        let inc = container
            .last_child()
            .and_then(|w| w.downcast::<gtk4::Button>().ok())
            .expect("last child should be increment button");
        let value_box = dec
            .next_sibling()
            .and_then(|w| w.next_sibling())
            .and_then(|w| w.downcast::<gtk4::Box>().ok())
            .expect("middle child should be value_box");
        let entry = value_box
            .first_child()
            .and_then(|w| w.downcast::<gtk4::Entry>().ok())
            .expect("value_box first child should be Entry");
        (dec, entry, inc)
    }

    /// Invoked from the single GTK4 Xvfb test thread in `ui::tests::xvfb_gtk4_menus_css_and_submenus`.
    pub(crate) fn assert_xvfb_setting_counter_control_behavior() {
        // 1. Multi-digit typing does not trigger intermediate writes until activate/step.
        let committed = Rc::new(std::cell::RefCell::new(Vec::<i64>::new()));
        let committed_cb = committed.clone();
        let (counter, handle) = setting_counter_control(
            10,
            10,
            Some(50),
            1,
            "%",
            true,
            Rc::new(move |v| committed_cb.borrow_mut().push(v)),
        );
        let (dec, entry, inc) = find_counter_parts(&counter);

        assert!(
            !dec.is_sensitive(),
            "decrement should be disabled at min=10"
        );
        assert!(inc.is_sensitive(), "increment should be enabled at 10<50");

        // Typing a valid prefix/draft ("3" -> "30") must NOT invoke on_change mid-keystroke.
        entry.set_text("3");
        assert!(committed.borrow().is_empty());
        assert!(!dec.is_sensitive(), "invalid draft < min keeps min state");

        entry.set_text("30");
        assert!(
            committed.borrow().is_empty(),
            "typing 30 must not write before submit"
        );
        assert!(
            dec.is_sensitive(),
            "typing valid draft 30 must immediately enable decrement button"
        );

        // Unchanged persisted snapshot sync must preserve uncommitted draft text.
        assert!(handle.sync_value(10));
        assert_eq!(entry.text().as_str(), "30");

        // Clicking `-` steps from the valid draft (30 -> 29) and commits once.
        dec.emit_clicked();
        assert_eq!(entry.text().as_str(), "29");
        assert_eq!(*committed.borrow(), vec![29]);

        // Submitting a new multi-digit value via activate commits once.
        entry.set_text("42");
        assert_eq!(*committed.borrow(), vec![29]);
        entry.emit_activate();
        assert_eq!(entry.text().as_str(), "42");
        assert_eq!(*committed.borrow(), vec![29, 42]);

        // External persisted value change syncs entry and stepper buttons in place.
        assert!(handle.sync_value(50));
        assert_eq!(entry.text().as_str(), "50");
        assert!(!inc.is_sensitive());

        // Invalid draft reverts on activate without calling on_change.
        entry.set_text("999");
        entry.emit_activate();
        assert_eq!(entry.text().as_str(), "50");
        assert_eq!(*committed.borrow(), vec![29, 42]);

        // 2. WeakRef cycle check: dropping all strong handles frees child widgets even while handle lives.
        let dec_weak = dec.downgrade();
        let entry_weak = entry.downgrade();
        let inc_weak = inc.downgrade();
        let container_weak = counter.downgrade();
        drop((dec, entry, inc, counter));
        assert!(container_weak.upgrade().is_none(), "counter box leaked");
        assert!(dec_weak.upgrade().is_none(), "decrement button leaked");
        assert!(entry_weak.upgrade().is_none(), "counter entry leaked");
        assert!(inc_weak.upgrade().is_none(), "increment button leaked");
        assert!(!handle.sync_value(20));
    }

    #[test]
    fn animated_segmented_spring_interpolates_and_settles_smoothly() {
        let mut st = AnimatedSegmentedState::new(0);
        st.initialized = true;
        st.cur_x = 0.0;
        st.cur_w = 56.0;
        st.target_x = 56.0;
        st.target_w = 68.0;

        // First frame moves partway toward the target rather than snapping immediately.
        assert!(st.step(1.0 / 60.0));
        assert!(st.cur_x > 0.0 && st.cur_x < 56.0);
        assert!(st.cur_w > 56.0 && st.cur_w < 68.0);

        // Spring settles cleanly within ~0.6s of simulated 60fps frames.
        let mut settled = false;
        for _ in 0..45 {
            if !st.step(1.0 / 60.0) {
                settled = true;
                break;
            }
        }
        assert!(settled, "spring must settle within 0.75s");
        assert_eq!(st.cur_x, 56.0);
        assert_eq!(st.cur_w, 68.0);
        assert_eq!(st.vel_x, 0.0);
        assert_eq!(st.vel_w, 0.0);
    }
}
