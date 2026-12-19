//! Dynamic GTK4 CSS generation from `crosspaste_ui_core::ThemePalette` and `SearchWindowMetrics`.
//!
//! Keeps all surfaces, borders, selection rings, focus highlights, card chrome, badges,
//! progress bars, and toast overlays 1:1 aligned with Kotlin `AppUIColors.kt` & `AppUISize.kt`.

use crosspaste_ui_core::{ThemePalette, with_alpha};

use crate::color::{ArgbColor, format_css_u32};
use crate::layout_metrics::SearchWindowMetrics;
use crate::stores::settings_store::format_css_font_family;
use crate::stores::storage_store::{EXPORTABLE_PASTE_KINDS, export_kind_css_class};

/// Progress bar fill color matching Kotlin `PasteProgressbar.kt` (`Color(0xFFC3FF93)`).
pub const SYNC_PROGRESS_FILL_ARGB: u32 = 0xFFC3_FF93;

mod devices;
mod main_window;
mod overlays;
mod search_window;
#[cfg(test)]
mod tests;

pub(super) struct CssTokens {
    pub(super) general_bg: String,
    pub(super) general_fg: String,
    pub(super) surface_bright: String,
    pub(super) menu_bg: String,
    pub(super) menu_border: String,
    pub(super) menu_shadow: &'static str,
    pub(super) menu_hover_bg: String,
    pub(super) menu_active_bg: String,
    pub(super) menu_sep: String,
    pub(super) surface_highest: String,
    pub(super) search_field_bg: String,
    pub(super) on_surface: String,
    pub(super) on_surface_muted: String,
    pub(super) on_surface_subtle: String,
    pub(super) primary: String,
    pub(super) on_primary: String,
    pub(super) secondary_container: String,
    pub(super) on_secondary_container: String,
    pub(super) primary_container: String,
    pub(super) on_primary_container: String,
    pub(super) tertiary_container: String,
    pub(super) on_tertiary_container: String,
    pub(super) surface: String,
    pub(super) background: String,
    pub(super) on_background: String,
    pub(super) outline: String,
    pub(super) outline_variant: String,
    pub(super) outline_variant_half: String,
    pub(super) modal_border: String,
    pub(super) pairing_modal_border: String,
    pub(super) dialog_disabled_bg: String,
    pub(super) dialog_disabled_fg: String,
    pub(super) token_card_border: String,
    pub(super) error: String,
    pub(super) on_error: String,
    pub(super) paste_bg: String,
    pub(super) top_bg: String,
    pub(super) top_fg: String,
    pub(super) top_fg_sub: String,
    pub(super) light_border: String,
    pub(super) card_hover_border: String,
    pub(super) important: String,
    pub(super) on_important: String,
    pub(super) app_bg: String,
    pub(super) app_bg_half: String,
    pub(super) shimmer_lo: String,
    pub(super) shimmer_hi: String,
    pub(super) progress_fill: String,
    pub(super) progress_track: String,
    pub(super) keycap_bg: String,
    pub(super) warning_bg: String,
    pub(super) warning_fg: String,
    pub(super) error_bg: String,
    pub(super) error_fg: String,
    pub(super) success_bg: String,
    pub(super) success_fg: String,
    pub(super) success_surface: String,
    pub(super) info_bg: String,
    pub(super) info_fg: String,
    pub(super) neutral_bg: String,
    pub(super) neutral_fg: String,
    pub(super) scrollbar_unhover: String,
    pub(super) scrollbar_hover: String,
    pub(super) scrollbar_strip_idle: String,
    pub(super) scrollbar_strip_active: String,
    pub(super) card_shadow: &'static str,
    pub(super) sidebar_bg: String,
    pub(super) content_bg: String,
    pub(super) card_bg: String,
    pub(super) card_border: String,
    pub(super) section_title: String,
    pub(super) on_surface_variant: String,
    pub(super) on_surface_variant_disabled: String,
    pub(super) surface_variant: String,
    pub(super) surface_container: String,
    pub(super) surface_container_low: String,
    pub(super) surface_container_high: String,
    pub(super) success_color: String,
    pub(super) warning_color: String,
    pub(super) info_color: String,
    pub(super) error_soft: String,
    pub(super) on_error_container_soft: String,
    pub(super) primary_half: String,
    pub(super) devices_scrim_bg: &'static str,
    pub(super) modal_card_shadow: &'static str,
    pub(super) token_card_shadow: &'static str,
    pub(super) qr_card_shadow: &'static str,
    pub(super) fab_shadow: &'static str,
    pub(super) fab_hover_shadow: &'static str,
    pub(super) overflow_btn_bg: String,
    pub(super) overflow_btn_hover_bg: String,
    pub(super) device_card_hover_bg: String,
    pub(super) device_card_hover_shadow: &'static str,
    pub(super) fab_border: String,
    pub(super) export_chip_kind_css: String,
    pub(super) font_rule: String,
    pub(super) window_height: i32,
    pub(super) card_size: i32,
    pub(super) card_title_h: i32,
    pub(super) card_title_font_px: f32,
    pub(super) card_time_font_px: f32,
    pub(super) card_title_entry_min_h: i32,
}

/// Generates the complete application CSS for the active [`ThemePalette`], [`SearchWindowMetrics`],
/// and optional user-configured font family.
pub fn build_search_window_css(
    palette: &ThemePalette,
    metrics: SearchWindowMetrics,
    font_family: &str,
) -> String {
    let general_bg = format_css_u32(palette.ui.general_background);
    let general_fg = ArgbColor::from_u32(palette.ui.general_background)
        .best_text_color()
        .to_css_rgba();
    let surface_bright = format_css_u32(palette.scheme.surface_bright);
    let menu_bg = format_css_u32(palette.ui.menu_background);
    let menu_border = if palette.is_dark {
        "rgba(255, 255, 255, 0.12)".to_owned()
    } else {
        format_css_u32(with_alpha(palette.scheme.on_surface, 0.10))
    };
    let menu_shadow = if palette.is_dark {
        "0 10px 28px rgba(0, 0, 0, 0.50), 0 2px 8px rgba(0, 0, 0, 0.30)"
    } else {
        "0 8px 24px rgba(0, 0, 0, 0.14), 0 2px 6px rgba(0, 0, 0, 0.06)"
    };
    let menu_hover_bg = if palette.is_dark {
        "rgba(255, 255, 255, 0.09)".to_owned()
    } else {
        format_css_u32(with_alpha(palette.scheme.on_surface, 0.06))
    };
    let menu_active_bg = if palette.is_dark {
        "rgba(255, 255, 255, 0.14)".to_owned()
    } else {
        format_css_u32(with_alpha(palette.scheme.on_surface, 0.11))
    };
    let menu_sep = if palette.is_dark {
        "rgba(255, 255, 255, 0.10)".to_owned()
    } else {
        format_css_u32(with_alpha(palette.scheme.on_surface, 0.09))
    };
    let surface_highest = format_css_u32(palette.scheme.surface_container_highest);
    let search_field_bg = if palette.is_dark {
        format_css_u32(palette.scheme.surface_container_high)
    } else {
        format_css_u32(palette.scheme.surface_container_lowest)
    };
    let on_surface = format_css_u32(palette.scheme.on_surface);
    let on_surface_muted = format_css_u32(with_alpha(palette.scheme.on_surface, 0.55));
    let on_surface_subtle = format_css_u32(with_alpha(palette.scheme.on_surface, 0.65));
    let primary = format_css_u32(palette.scheme.primary);
    let on_primary = format_css_u32(palette.scheme.on_primary);
    let secondary_container = format_css_u32(palette.scheme.secondary_container);
    let on_secondary_container = format_css_u32(palette.scheme.on_secondary_container);
    let primary_container = format_css_u32(palette.scheme.primary_container);
    let on_primary_container = format_css_u32(palette.scheme.on_primary_container);
    let tertiary_container = format_css_u32(palette.scheme.tertiary_container);
    let on_tertiary_container = format_css_u32(palette.scheme.on_tertiary_container);
    let surface = format_css_u32(palette.scheme.surface);
    let background = format_css_u32(palette.scheme.background);
    let on_background = format_css_u32(palette.scheme.on_background);
    let outline = format_css_u32(palette.scheme.outline);
    let outline_variant = format_css_u32(palette.scheme.outline_variant);
    let outline_variant_half = format_css_u32(with_alpha(palette.scheme.outline_variant, 0.5));
    let modal_border = format_css_u32(with_alpha(
        palette.scheme.outline_variant,
        if palette.is_dark { 0.60 } else { 0.35 },
    ));
    let pairing_modal_border = if palette.is_dark {
        modal_border.clone()
    } else {
        "transparent".to_owned()
    };
    let dialog_disabled_bg = format_css_u32(with_alpha(palette.scheme.on_surface, 0.12));
    let dialog_disabled_fg = format_css_u32(with_alpha(palette.scheme.on_surface, 0.38));
    let token_card_border = format_css_u32(with_alpha(
        palette.scheme.outline_variant,
        if palette.is_dark { 0.55 } else { 0.35 },
    ));
    let error = format_css_u32(palette.scheme.error);
    let on_error = format_css_u32(palette.scheme.on_error);
    let paste_bg = format_css_u32(palette.ui.paste_background);
    let top_bg = format_css_u32(palette.ui.top_background);
    let top_fg = ArgbColor::from_u32(palette.ui.top_background)
        .best_text_color()
        .to_css_rgba();
    let top_fg_sub = ArgbColor::from_u32(palette.ui.top_background)
        .best_text_color()
        .with_alpha(0.65)
        .to_css_rgba();
    let light_border = format_css_u32(palette.ui.light_border_color);
    let card_hover_border = format_css_u32(with_alpha(palette.scheme.outline, 0.24));
    let important = format_css_u32(palette.ui.important_color);
    let on_important = ArgbColor::from_u32(palette.ui.important_color)
        .best_text_color()
        .to_css_rgba();
    let app_bg = format_css_u32(palette.ui.app_background);
    let app_bg_half = format_css_u32(with_alpha(palette.ui.app_background, 0.5));
    let shimmer_lo = format_css_u32(with_alpha(palette.ui.paste_shimmer_color, 0.35));
    let shimmer_hi = format_css_u32(with_alpha(palette.ui.paste_shimmer_color, 0.90));
    let progress_fill = format_css_u32(SYNC_PROGRESS_FILL_ARGB);
    let progress_track = format_css_u32(palette.scheme.background);
    let keycap_bg = if palette.is_dark {
        format_css_u32(palette.scheme.surface_container_high)
    } else {
        format_css_u32(palette.scheme.surface_container_lowest)
    };
    let warning_bg = format_css_u32(palette.warning.container);
    let warning_fg = format_css_u32(palette.warning.on_container);
    let error_bg = format_css_u32(palette.scheme.error_container);
    let error_fg = format_css_u32(palette.scheme.on_error_container);
    let success_bg = format_css_u32(palette.success.container);
    let success_fg = format_css_u32(palette.success.on_container);
    let success_surface = format_css_u32(palette.success.surface);
    let info_bg = format_css_u32(palette.info.container);
    let info_fg = format_css_u32(palette.info.on_container);
    let neutral_bg = format_css_u32(palette.neutral.container);
    let neutral_fg = format_css_u32(palette.neutral.on_container);
    let scrollbar_unhover = format_css_u32(with_alpha(palette.scheme.on_surface, 0.48));
    let scrollbar_hover = format_css_u32(palette.scheme.on_surface);
    let scrollbar_strip_idle = format_css_u32(with_alpha(
        palette.scheme.on_surface,
        crate::ui::search::horizontal_scrollbar::IDLE_THUMB_ALPHA as f32,
    ));
    let scrollbar_strip_active = format_css_u32(with_alpha(
        palette.scheme.on_surface,
        crate::ui::search::horizontal_scrollbar::ACTIVE_THUMB_ALPHA as f32,
    ));
    let card_shadow = if palette.is_dark {
        "rgba(0, 0, 0, 0.45)"
    } else {
        "rgba(0, 0, 0, 0.10)"
    };
    let sidebar_bg = format_css_u32(palette.ui.sidebar_background);
    let content_bg = format_css_u32(palette.ui.content_background);
    let card_bg = format_css_u32(palette.ui.section_card_background);
    let card_border = format_css_u32(palette.ui.section_card_border);
    let section_title = format_css_u32(palette.ui.section_title_color);
    let on_surface_variant = format_css_u32(palette.scheme.on_surface_variant);
    let on_surface_variant_disabled =
        format_css_u32(with_alpha(palette.scheme.on_surface_variant, 0.30));
    let surface_variant = format_css_u32(palette.scheme.surface_variant);
    let surface_container = format_css_u32(palette.scheme.surface_container);
    let surface_container_low = format_css_u32(palette.scheme.surface_container_low);
    let surface_container_high = format_css_u32(palette.scheme.surface_container_high);
    let success_color = format_css_u32(palette.success.color);
    let warning_color = format_css_u32(palette.warning.color);
    let info_color = format_css_u32(palette.info.color);
    let error_soft = format_css_u32(with_alpha(palette.scheme.error, 0.8));
    let on_error_container_soft =
        format_css_u32(with_alpha(palette.scheme.on_error_container, 0.8));
    let primary_half = format_css_u32(with_alpha(palette.scheme.primary, 0.5));
    let devices_scrim_bg = if palette.is_dark {
        "rgba(0, 0, 0, 0.55)"
    } else {
        "rgba(0, 0, 0, 0.32)"
    };
    let modal_card_shadow = if palette.is_dark {
        "0 10px 28px rgba(0, 0, 0, 0.55)"
    } else {
        "0 10px 28px rgba(0, 0, 0, 0.18)"
    };
    let token_card_shadow = if palette.is_dark {
        "0 4px 16px rgba(0, 0, 0, 0.45)"
    } else {
        "0 4px 16px rgba(0, 0, 0, 0.14)"
    };
    let qr_card_shadow = if palette.is_dark {
        "0 2px 8px rgba(0, 0, 0, 0.35)"
    } else {
        "0 2px 8px rgba(0, 0, 0, 0.14)"
    };
    let fab_shadow = if palette.is_dark {
        "0 2px 6px rgba(0, 0, 0, 0.45)"
    } else {
        "0 2px 6px rgba(0, 0, 0, 0.10)"
    };
    let fab_hover_shadow = if palette.is_dark {
        "0 4px 12px rgba(0, 0, 0, 0.50)"
    } else {
        "0 4px 10px rgba(0, 0, 0, 0.16)"
    };
    let overflow_btn_bg = format_css_u32(with_alpha(
        palette.scheme.on_surface,
        if palette.is_dark { 0.08 } else { 0.05 },
    ));
    let overflow_btn_hover_bg = format_css_u32(with_alpha(
        palette.scheme.on_surface,
        if palette.is_dark { 0.16 } else { 0.10 },
    ));
    let device_card_hover_bg = if palette.is_dark {
        surface_highest.clone()
    } else {
        card_bg.clone()
    };
    let device_card_hover_shadow = if palette.is_dark {
        "none"
    } else {
        "0 2px 6px rgba(0, 0, 0, 0.08)"
    };
    let fab_border = format_css_u32(with_alpha(palette.success.color, 0.25));
    let mut export_chip_kind_css = String::new();
    for kind in EXPORTABLE_PASTE_KINDS {
        use std::fmt::Write;
        let cls = export_kind_css_class(kind);
        let pair = palette.paste_type_icons.for_kind(kind);
        let bg = format_css_u32(pair.bg_color);
        let hover_bg = format_css_u32(with_alpha(pair.bg_color, 0.85));
        let fg = format_css_u32(pair.color);
        let _ = write!(
            &mut export_chip_kind_css,
            "button.cp-export-type-chip.{cls}.cp-selected {{\n    \
                 background-image: none;\n    \
                 background-color: {bg};\n    \
                 color: {fg};\n    \
                 border-color: transparent;\n\
             }}\n\
             button.cp-export-type-chip.{cls}.cp-selected:hover {{\n    \
                 background-image: none;\n    \
                 background-color: {hover_bg};\n\
             }}\n"
        );
    }
    let font_rule = format_css_font_family(font_family)
        .map(|fam| {
            format!(
                "window.cp-search-window, window.cp-main-window, window.cp-bubble-window, \
                 window.cp-paste-panel-window, window.cp-paste-panel-menu-window, \
                 window.cp-color-picker-dialog, popover.cp-type-popover, \
                 popover.cp-context-popover, popover.cp-setting-popover {{\n    font-family: {fam};\n}}\n"
            )
        })
        .unwrap_or_default();
    let window_height = metrics.window_height;
    let card_size = metrics.card_size;
    let card_title_h = metrics.card_title_height;
    let card_title_font_px = metrics.card_title_font_size();
    let card_time_font_px = metrics.card_time_font_size();
    let card_title_entry_min_h = metrics.card_title_entry_min_height();

    let tokens = CssTokens {
        general_bg,
        general_fg,
        surface_bright,
        menu_bg,
        menu_border,
        menu_shadow,
        menu_hover_bg,
        menu_active_bg,
        menu_sep,
        surface_highest,
        search_field_bg,
        on_surface,
        on_surface_muted,
        on_surface_subtle,
        primary,
        on_primary,
        secondary_container,
        on_secondary_container,
        primary_container,
        on_primary_container,
        tertiary_container,
        on_tertiary_container,
        surface,
        background,
        on_background,
        outline,
        outline_variant,
        outline_variant_half,
        modal_border,
        pairing_modal_border,
        dialog_disabled_bg,
        dialog_disabled_fg,
        token_card_border,
        error,
        on_error,
        paste_bg,
        top_bg,
        top_fg,
        top_fg_sub,
        light_border,
        card_hover_border,
        important,
        on_important,
        app_bg,
        app_bg_half,
        shimmer_lo,
        shimmer_hi,
        progress_fill,
        progress_track,
        keycap_bg,
        warning_bg,
        warning_fg,
        error_bg,
        error_fg,
        success_bg,
        success_fg,
        success_surface,
        info_bg,
        info_fg,
        neutral_bg,
        neutral_fg,
        scrollbar_unhover,
        scrollbar_hover,
        scrollbar_strip_idle,
        scrollbar_strip_active,
        card_shadow,
        sidebar_bg,
        content_bg,
        card_bg,
        card_border,
        section_title,
        on_surface_variant,
        on_surface_variant_disabled,
        surface_variant,
        surface_container,
        surface_container_low,
        surface_container_high,
        success_color,
        warning_color,
        info_color,
        error_soft,
        on_error_container_soft,
        primary_half,
        devices_scrim_bg,
        modal_card_shadow,
        token_card_shadow,
        qr_card_shadow,
        fab_shadow,
        fab_hover_shadow,
        overflow_btn_bg,
        overflow_btn_hover_bg,
        device_card_hover_bg,
        device_card_hover_shadow,
        fab_border,
        export_chip_kind_css,
        font_rule,
        window_height,
        card_size,
        card_title_h,
        card_title_font_px,
        card_time_font_px,
        card_title_entry_min_h,
    };
    let mut out = String::with_capacity(64 * 1024);
    search_window::append_css(&mut out, &tokens);
    main_window::append_css(&mut out, &tokens);
    devices::append_css(&mut out, &tokens);
    overlays::append_css(&mut out, &tokens);
    out
}

/// Builds a 6-stop vertical gradient CSS matching Kotlin `BottomGradient.kt` for `background`.
pub fn bottom_gradient_css(background: ArgbColor) -> String {
    let c20 = background.with_alpha(0.2).to_css_rgba();
    let c80 = background.with_alpha(0.8).to_css_rgba();
    let c90 = background.with_alpha(0.9).to_css_rgba();
    let c100 = background.with_alpha(1.0).to_css_rgba();
    format!(
        "box {{ min-height: 36px; padding: 0 16px; background-image: linear-gradient(to bottom, \
         {c20} 0%, {c80} 20%, {c90} 40%, {c100} 60%, {c100} 80%, {c100} 100%); \
         border-bottom-left-radius: 8px; border-bottom-right-radius: 8px; }}"
    )
}
