//! Dynamic GTK4 CSS generation from `crosspaste_ui_core::ThemePalette` and `SearchWindowMetrics`.
//!
//! Keeps all surfaces, borders, selection rings, focus highlights, card chrome, badges,
//! progress bars, and toast overlays 1:1 aligned with Kotlin `AppUIColors.kt` & `AppUISize.kt`.

use crosspaste_ui_core::{ThemePalette, with_alpha};

use crate::color::{ArgbColor, format_css_u32};
use crate::layout_metrics::SearchWindowMetrics;
use crate::main_window_model::{
    EXPORTABLE_PASTE_KINDS, export_kind_css_class, format_css_font_family,
};

/// Progress bar fill color matching Kotlin `PasteProgressbar.kt` (`Color(0xFFC3FF93)`).
pub const SYNC_PROGRESS_FILL_ARGB: u32 = 0xFFC3_FF93;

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
    let on_background = format_css_u32(palette.scheme.on_background);
    let outline = format_css_u32(palette.scheme.outline);
    let outline_variant = format_css_u32(palette.scheme.outline_variant);
    let outline_variant_half = format_css_u32(with_alpha(palette.scheme.outline_variant, 0.5));
    let modal_border = format_css_u32(with_alpha(
        palette.scheme.outline_variant,
        if palette.is_dark { 0.60 } else { 0.35 },
    ));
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

    format!(
        r#"
{font_rule}
window.cp-search-window {{
    background-color: {general_bg};
    color: {on_surface};
    box-shadow: none;
    border-radius: 0;
}}

window.cp-search-window.cp-search-window-composited {{
    background-color: transparent;
    background-image: none;
}}

.cp-search-root {{
    background-color: {general_bg};
    color: {on_surface};
}}

@keyframes cp-search-slide-in {{
    from {{
        transform: translateY({window_height}px);
    }}
    to {{
        transform: translateY(0px);
    }}
}}

.cp-search-root.cp-search-slide-in {{
    animation: cp-search-slide-in 150ms ease-out 1;
}}

/* Top Bar (64px) */
.cp-top-bar {{
    min-height: 64px;
    background-color: transparent;
}}

.cp-tips-label {{
    color: {general_fg};
    font-size: 13px;
    font-weight: 500;
}}

.cp-quick-keycap {{
    min-height: 22px;
    min-width: 24px;
    padding: 2px 8px;
    border-radius: 6px;
    background-color: {keycap_bg};
    color: {on_surface};
    border: 1px solid {outline_variant};
    font-size: 11px;
    font-weight: 600;
    box-shadow: 0 1px 1px rgba(0, 0, 0, 0.08);
}}

.cp-quick-keycap:hover {{
    background-color: {primary_container};
    color: {on_primary_container};
    border-color: {primary};
}}

.cp-quick-slash {{
    color: {on_surface_subtle};
    font-size: 12px;
}}

button.cp-tutorial-btn {{
    min-height: 28px;
    padding: 2px 10px;
    border-radius: 6px;
    background-image: none;
    background-color: {primary_container};
    color: {on_primary_container};
    font-size: 12px;
    font-weight: 600;
    border: none;
    box-shadow: none;
    outline: none;
}}

button.cp-tutorial-btn:hover {{
    background-image: none;
    background-color: {primary};
    color: {on_primary};
}}

/* Center Search Field (600..800px, total height 40px = 38px content + 2px border, radius 8px) */
.cp-search-box {{
    min-height: 38px;
    border-radius: 8px;
    background-color: {search_field_bg};
    border: 1px solid {outline_variant};
    padding: 0 4px 0 12px;
}}

.cp-search-box.cp-focused {{
    border-color: {primary};
}}

.cp-search-icon {{
    color: {primary};
}}

entry.cp-search-entry {{
    background: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface};
    font-size: 14px;
    min-height: 36px;
    padding: 0 6px;
}}

entry.cp-search-entry > placeholder {{
    color: {on_surface_muted};
}}

/* Type filter & Settings icon triggers (32x32, matching macOS and Windows) */
button.cp-icon-trigger {{
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    border: none;
    color: {primary};
    box-shadow: none;
}}

button.cp-icon-trigger:hover {{
    background-color: alpha({primary}, 0.12);
}}

.cp-kb-ring {{
    outline: 2px solid {primary};
    outline-offset: 0px;
    border-radius: 6px;
}}

popover.cp-type-popover,
popover.cp-context-popover {{
    background-color: transparent;
    background-image: none;
    box-shadow: none;
}}

popover.cp-type-popover > contents,
popover.cp-context-popover > contents {{
    background-image: none;
    background-color: {menu_bg};
    color: {on_surface};
    border-radius: 10px;
    padding: 5px;
    border: 1px solid {menu_border};
    box-shadow: {menu_shadow};
}}

popover.cp-type-popover button.cp-type-menu-row {{
    min-height: 29px;
    min-width: 0;
    padding: 0 10px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {on_surface};
    border: 1.5px solid transparent;
    box-shadow: none;
    outline: none;
    font-size: 13px;
    font-weight: 500;
    transition: background-color 120ms ease, border-color 120ms ease;
}}

popover.cp-type-popover button.cp-type-menu-row:hover {{
    background-image: none;
    background-color: {menu_hover_bg};
}}

popover.cp-type-popover button.cp-type-menu-row:active {{
    background-image: none;
    background-color: {menu_active_bg};
}}

popover.cp-type-popover button.cp-type-menu-row.cp-active,
popover.cp-type-popover button.cp-type-menu-row.cp-active:hover,
popover.cp-type-popover button.cp-type-menu-row.cp-active:active {{
    background-image: none;
    background-color: {secondary_container};
    color: {on_secondary_container};
    font-weight: 600;
}}

popover.cp-type-popover button.cp-type-menu-row.cp-type-highlight {{
    border-color: {primary};
}}

/* Tag bar (32px chip height, 44x32 transparent add pill, matching Kotlin EditableTagChip.kt, macOS, and Windows) */
.cp-tag-chip {{
    min-height: 32px;
    padding: 0 12px;
    border-radius: 999px;
    background-image: none;
    background-color: {surface_bright};
    color: {on_surface};
    border: none;
    font-size: 12px;
    font-weight: 600;
    transition: background-color 120ms ease, box-shadow 120ms ease;
}}

.cp-tag-chip.cp-kb-ring {{
    border-radius: 999px;
    outline: 2px solid {primary};
    outline-offset: 1px;
}}

.cp-tag-chip.cp-dragging {{
    background-color: {surface_highest};
    transform: scale(1.05);
}}

.cp-tag-chip.cp-tag-editing {{
    padding: 0 8px 0 12px;
}}

button.cp-tag-add-btn {{
    min-width: 44px;
    min-height: 32px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    transition: background-color 120ms ease;
}}

button.cp-tag-add-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.08);
}}

button.cp-tag-add-btn:active {{
    background-image: none;
    background-color: alpha({on_surface}, 0.14);
}}

button.cp-tag-add-btn.cp-kb-ring {{
    border-radius: 999px;
    outline: 2px solid {primary};
    outline-offset: 0px;
}}

.cp-tag-inline-measure {{
    min-width: 24px;
    min-height: 18px;
    padding-right: 6px;
    font-size: 12px;
    font-weight: 600;
}}

text.cp-tag-inline-text {{
    min-width: 0;
    min-height: 18px;
    padding: 0;
    margin: 0;
    border: none;
    outline: none;
    box-shadow: none;
    background-image: none;
    background-color: transparent;
    font-size: 12px;
    font-weight: 600;
}}

button.cp-tag-inline-close {{
    min-width: 16px;
    min-height: 16px;
    padding: 0;
    margin: 0;
    border-radius: 999px;
    border: none;
    outline: none;
    box-shadow: none;
    background-image: none;
    background-color: transparent;
}}

button.cp-tag-inline-close:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.10);
}}

/* Cancel Cut pill (exact 20px height, 4px radius) */
button.cp-cancel-cut-pill {{
    min-width: 0;
    min-height: 20px;
    padding: 0 8px;
    border-radius: 4px;
    background-image: none;
    background-color: {primary};
    color: #FFFFFF;
    border: none;
    box-shadow: none;
    font-size: 11px;
    font-weight: 600;
}}

button.cp-cancel-cut-pill:hover {{
    background-color: alpha({primary}, 0.85);
}}

/* Bottom-docked overlay horizontal scrollbar (10px hit area, 6px thumb, 2px bottom inset, 4px horizontal inset) */
scrollbar.horizontal.cp-strip-scrollbar,
scrollbar.horizontal.cp-strip-scrollbar:hover,
scrollbar.horizontal.cp-strip-scrollbar.hovering,
scrollbar.horizontal.cp-strip-scrollbar.fine-tune {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    outline: none;
    margin: 0;
    padding: 0;
    min-height: 10px;
    opacity: 0;
    transition: opacity 180ms ease;
}}

scrollbar.horizontal.cp-strip-scrollbar.cp-visible {{
    opacity: 1;
}}

scrollbar.horizontal.cp-strip-scrollbar > range {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    outline: none;
    margin: 0;
    padding: 0;
    min-height: 10px;
}}

scrollbar.horizontal.cp-strip-scrollbar > range > trough {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    outline: none;
    margin: 0;
    padding: 2px 4px 2px 4px;
    min-height: 6px;
}}

scrollbar.horizontal.cp-strip-scrollbar > range > trough > slider {{
    background-image: none;
    background-color: {scrollbar_strip_idle};
    border: none;
    box-shadow: none;
    outline: none;
    margin: 0;
    padding: 0;
    min-height: 6px;
    min-width: 16px;
    border-radius: 3px;
    transition: background-color 120ms ease;
}}

scrollbar.horizontal.cp-strip-scrollbar:hover > range > trough > slider,
scrollbar.horizontal.cp-strip-scrollbar > range > trough > slider:hover,
scrollbar.horizontal.cp-strip-scrollbar > range > trough > slider:active {{
    background-color: {scrollbar_strip_active};
    min-height: 6px;
    margin: 0;
    padding: 0;
}}

/* Square Paste Card Shell (strictly card_size x card_size, radius 10px) */
.cp-paste-card-outer {{
    min-width: {card_size}px;
    min-height: {card_size}px;
    border-radius: 10px;
    border: none;
    padding: 0;
    background-color: transparent;
}}

.cp-paste-card-outer.cp-dragging {{
    opacity: 0.45;
    transform: scale(0.96);
}}

.cp-paste-card {{
    border-radius: 10px;
    background-color: {paste_bg};
    border: none;
    box-shadow: 0 1px 3px {card_shadow};
}}

/* Keep card shadow blur radius constant on hover so GSK does not re-rasterize
   blur passes as cards glide beneath a stationary pointer; `.cp-card-selection-ring`
   provides crisp hover feedback via border color alone. */

.cp-paste-card-outer .cp-card-selection-ring {{
    border-radius: 10px;
    border: 1px solid {light_border};
    background-color: transparent;
}}

.cp-paste-card-outer:hover .cp-card-selection-ring {{
    border: 1px solid {card_hover_border};
}}

.cp-paste-card-outer.cp-selected .cp-card-selection-ring {{
    border: 3px solid {important};
}}

/* Card Header */
.cp-card-header {{
    min-height: {card_title_h}px;
    border-top-left-radius: 10px;
    border-top-right-radius: 10px;
}}

.cp-card-header-title {{
    font-size: {card_title_font_px:.2}px;
    font-weight: 600;
}}

.cp-card-header-time {{
    font-size: {card_time_font_px:.2}px;
    font-weight: 300;
    opacity: 0.9;
}}

entry.cp-card-title-entry {{
    background-color: rgba(255, 255, 255, 0.16);
    border: 1px solid rgba(255, 255, 255, 0.4);
    border-radius: 4px;
    padding: 0 4px;
    min-height: {card_title_entry_min_h}px;
    font-size: {card_title_font_px:.2}px;
    font-weight: 600;
}}

.cp-card-type-icon-box {{
    border-top-left-radius: 6px;
    border-bottom-left-radius: 6px;
    padding: 0 8px;
}}

/* Card Content Bodies */
.cp-text-preview {{
    font-size: 16px;
    color: {on_surface};
}}

.cp-text-preview-compact {{
    font-size: 15px;
    color: {on_surface};
}}

.cp-rich-preview {{
    font-size: 14px;
}}

.cp-bottom-gradient-label {{
    color: rgba(138, 138, 138, 0.85);
    font-size: 12px;
    font-weight: 500;
}}

.cp-color-hex-label {{
    font-size: 24px;
    font-weight: 600;
}}

.cp-bottom-solid {{
    min-height: 60px;
    background-color: {top_bg};
    padding: 0 8px;
    border-bottom-left-radius: 10px;
    border-bottom-right-radius: 10px;
}}

.cp-bottom-solid-title {{
    color: {top_fg};
    font-size: 13px;
    font-weight: 600;
}}

.cp-bottom-solid-sub {{
    color: {top_fg_sub};
    font-size: 12px;
    font-weight: 400;
}}

/* Image info pills & count badge */
.cp-image-info-pill {{
    padding: 2px 6px;
    border-radius: 4px;
    background-color: rgba(0, 0, 0, 0.62);
    color: #FFFFFF;
    font-size: 11px;
    font-weight: 500;
}}

.cp-count-badge {{
    min-width: 20px;
    min-height: 20px;
    padding: 0 6px;
    border-radius: 999px;
    background-color: {error};
    color: {on_error};
    font-size: 11px;
    font-weight: 700;
}}

.cp-video-play-circle {{
    min-width: 60px;
    min-height: 60px;
    border-radius: 999px;
    background-color: rgba(0, 0, 0, 0.50);
    color: #FFFFFF;
}}

/* Top-9 quick paste badge (#1..#9) */
.cp-top9-badge {{
    min-width: 20px;
    min-height: 16px;
    padding: 0 4px;
    border-radius: 2px;
    background-color: {important};
    color: {on_important};
    font-size: 11px;
    font-weight: 700;
}}

/* LOADING shimmer skeleton + #C3FF93 progress bar */
@keyframes cp-shimmer {{
    0%   {{ background-color: {shimmer_lo}; }}
    50%  {{ background-color: {shimmer_hi}; }}
    100% {{ background-color: {shimmer_lo}; }}
}}

.cp-shimmer-bar {{
    min-height: {card_title_h}px;
    background-color: {shimmer_hi};
    animation: cp-shimmer 1.4s ease-in-out infinite;
    border-top-left-radius: 10px;
    border-top-right-radius: 10px;
}}

.cp-shimmer-body {{
    border-radius: 16px;
    background-color: {shimmer_hi};
    animation: cp-shimmer 1.4s ease-in-out infinite;
}}

.cp-sync-progress-track {{
    background-color: {progress_track};
    min-height: {card_title_h}px;
    border-top-left-radius: 10px;
    border-top-right-radius: 10px;
}}

.cp-sync-progress-fill {{
    background-color: {progress_fill};
    border-top-left-radius: 10px;
}}

/* ToStart floating button (36x36 circular, alpha 0.5 -> 1.0 hover) */
.cp-to-start-btn {{
    min-width: 36px;
    min-height: 36px;
    padding: 0;
    border-radius: 999px;
    background-color: {app_bg_half};
    color: {important};
    border: none;
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.18);
}}

.cp-to-start-btn:hover {{
    background-color: {app_bg};
}}

/* Empty state (`PasteEmptyScreenView.kt`: 22 pt titleLarge) */
.cp-empty-tips {{
    color: {general_fg};
    font-size: 22px;
    font-weight: 500;
    opacity: 0.72;
}}

.cp-empty-clear-btn {{
    margin-top: 10px;
    padding: 6px 16px;
    border-radius: 999px;
    background-color: {secondary_container};
    color: {on_secondary_container};
    font-size: 13px;
    font-weight: 600;
    border: none;
    background-image: none;
}}

.cp-empty-clear-btn:hover {{
    background-color: {primary_container};
    color: {on_primary_container};
}}

/* Notification toast & status banners */
.cp-toast-info {{
    padding: 8px 14px;
    border-radius: 8px;
    background-color: {info_bg};
    color: {info_fg};
    border: 1px solid {outline_variant};
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.18);
    font-size: 12px;
    font-weight: 500;
}}

.cp-toast-success {{
    padding: 8px 14px;
    border-radius: 8px;
    background-color: {success_bg};
    color: {success_fg};
    border: 1px solid {outline_variant};
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.18);
    font-size: 12px;
    font-weight: 500;
}}

.cp-toast-warn {{
    padding: 8px 14px;
    border-radius: 8px;
    background-color: {warning_bg};
    color: {warning_fg};
    border: 1px solid {outline_variant};
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.18);
    font-size: 12px;
    font-weight: 500;
}}

.cp-toast-error {{
    padding: 8px 14px;
    border-radius: 8px;
    background-color: {error_bg};
    color: {error_fg};
    border: 1px solid {outline_variant};
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.18);
    font-size: 12px;
    font-weight: 500;
}}

popover.cp-context-popover button.cp-context-item {{
    min-height: 30px;
    min-width: 0;
    padding: 0 10px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface};
    font-size: 13px;
    font-weight: 400;
    transition: background-color 110ms ease;
}}

popover.cp-context-popover button.cp-context-item:hover,
popover.cp-context-popover button.cp-context-item.cp-submenu-open {{
    background-image: none;
    background-color: {menu_hover_bg};
}}

popover.cp-context-popover button.cp-context-item:active {{
    background-image: none;
    background-color: {menu_active_bg};
}}

popover.cp-context-popover button.cp-context-item:focus-visible {{
    outline: 1.5px solid {primary};
    outline-offset: -1.5px;
}}

popover.cp-context-popover .cp-context-item-icon {{
    color: {on_surface_variant};
}}

popover.cp-context-popover .cp-context-submenu-arrow {{
    color: {on_surface_variant};
    opacity: 0.78;
}}

popover.cp-context-popover .cp-context-check-icon {{
    color: {primary};
}}

popover.cp-context-popover button.cp-context-item.cp-destructive,
popover.cp-context-popover button.cp-context-item.cp-destructive .cp-context-item-icon {{
    color: {error};
}}

popover.cp-context-popover button.cp-context-item.cp-destructive:hover {{
    background-image: none;
    background-color: alpha({error}, 0.12);
}}

popover.cp-context-popover button.cp-context-item.cp-destructive:active {{
    background-image: none;
    background-color: alpha({error}, 0.18);
}}

popover.cp-context-popover separator.cp-context-separator {{
    min-height: 1px;
    margin: 4px 8px;
    background-image: none;
    background-color: {menu_sep};
}}

popover.cp-context-popover label.cp-context-empty {{
    min-height: 28px;
    padding: 0 10px;
    color: {on_surface_variant};
    font-size: 12px;
}}

popover.cp-context-popover .cp-tag-swatch-row {{
    padding: 6px 8px;
}}

popover.cp-context-popover button.cp-tag-swatch-btn {{
    min-width: 22px;
    min-height: 22px;
    padding: 0;
    margin: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    border: 1.5px solid transparent;
    box-shadow: none;
    outline: none;
    transition: border-color 110ms ease;
}}

popover.cp-context-popover button.cp-tag-swatch-btn:hover {{
    background-image: none;
    background-color: transparent;
    border-color: alpha({on_surface}, 0.45);
}}

popover.cp-context-popover button.cp-tag-swatch-btn.cp-selected,
popover.cp-context-popover button.cp-tag-swatch-btn.cp-selected:hover {{
    background-image: none;
    background-color: transparent;
    border-color: {on_surface};
}}

popover.cp-context-popover button.cp-tag-swatch-btn:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: 1px;
}}

/* ============================================================================
 * Main Window (600x700: 160 sidebar + 1 divider + 439 content, 64 decoration)
 * ============================================================================ */

window.cp-main-window,
window.cp-main-window.csd {{
    background-color: {content_bg};
    color: {on_surface};
    border-radius: 10px;
}}

.cp-main-surface {{
    border-radius: 10px;
}}

.cp-main-outline {{
    border: 1px solid {card_border};
    border-radius: 10px;
    background-color: transparent;
}}

.cp-main-sidebar {{
    background-color: {sidebar_bg};
    color: {on_surface_variant};
}}

.cp-main-sidebar-drag {{
    background-color: {sidebar_bg};
}}

.cp-main-sidebar-scroll,
.cp-main-content-scroll {{
    background-color: transparent;
}}

.cp-main-sidebar-scroll > scrollbar slider,
.cp-main-content-scroll > scrollbar slider {{
    border: none;
    margin: 0;
    padding: 0;
    min-width: 5px;
    min-height: 24px;
    border-radius: 3px;
    background-color: {scrollbar_unhover};
}}

.cp-main-sidebar-scroll > scrollbar:hover slider,
.cp-main-content-scroll > scrollbar:hover slider {{
    background-color: {scrollbar_hover};
}}

.cp-main-divider {{
    min-width: 1px;
    background-color: {outline_variant};
}}

.cp-main-content-pane {{
    background-color: {content_bg};
    color: {on_surface};
}}

.cp-main-decoration {{
    min-height: 64px;
    background-color: {content_bg};
    padding: 0 0 0 16px;
}}

button.cp-main-back-btn {{
    min-height: 48px;
    min-width: 0;
    padding: 0 16px 0 0;
    border-radius: 8px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface};
    transition: background-color 140ms ease, padding-left 140ms ease;
}}

button.cp-main-back-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.14);
    padding-left: 8px;
}}

.cp-main-title {{
    color: {on_surface};
    font-size: 22px;
    font-weight: 500;
}}

button.cp-main-icon-btn {{
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface};
    transition: background-color 120ms ease, color 120ms ease;
}}

button.cp-main-icon-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.08);
}}

button.cp-main-icon-btn:disabled {{
    opacity: 0.42;
}}

button.cp-main-icon-btn.cp-active {{
    background-image: none;
    background-color: {primary_container};
    color: {on_primary_container};
}}

button.cp-main-icon-btn.cp-pin-active {{
    color: {primary};
}}

button.cp-main-close-btn {{
    min-width: 48px;
    min-height: 64px;
    padding: 0;
    margin: 0;
    border-radius: 0;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface};
    transition: background-color 140ms ease, color 140ms ease;
}}

button.cp-main-close-btn:hover {{
    background-image: none;
    background-color: {error};
    color: {on_error};
}}

button.cp-main-close-btn:active {{
    background-image: none;
    background-color: alpha({error}, 0.85);
    color: {on_error};
}}

.cp-notif-badge-dot {{
    min-width: 7px;
    min-height: 7px;
    border-radius: 999px;
    background-color: {primary};
}}

button.cp-sidebar-item {{
    min-height: 36px;
    min-width: 0;
    padding: 0 12px;
    border-radius: 8px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface_variant};
    font-size: 14px;
    font-weight: 400;
    transition: background-color 120ms ease;
}}

button.cp-sidebar-item.cp-compact {{
    min-height: 34px;
    font-size: 13px;
}}

button.cp-sidebar-item:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-sidebar-item.cp-active,
button.cp-sidebar-item.cp-active:hover {{
    background-image: none;
    background-color: {primary_container};
    color: {on_primary_container};
    font-weight: 500;
}}

button.cp-sidebar-item.cp-quit {{
    color: {error};
}}

button.cp-sidebar-item.cp-quit:hover {{
    background-image: none;
    background-color: alpha({error}, 0.10);
}}

button.cp-sidebar-item.cp-warning {{
    color: {warning_color};
}}

.cp-sidebar-divider {{
    min-height: 1px;
    background-color: {outline_variant};
    margin: 6px 4px;
}}

.cp-badge-dot {{
    min-width: 6px;
    min-height: 6px;
    border-radius: 999px;
    background-color: {error};
}}

.cp-section-header {{
    color: {section_title};
    font-size: 14px;
    font-weight: 600;
}}

.cp-setting-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 16px;
}}

.cp-setting-row,
button.cp-setting-row {{
    min-height: 40px;
    min-width: 0;
    padding: 10px 16px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    border-radius: 0;
    color: {on_surface};
    transition: background-color 110ms ease;
}}

/* Total min-height 48px = 36px content + 6px*2 padding (matches Kotlin xxxxLarge 48dp & macOS 48pt, and aligns 32px badges with 36px counters) */
.cp-setting-row.cp-setting-row-small,
button.cp-setting-row.cp-setting-row-small {{
    min-height: 36px;
    padding: 6px 16px;
}}

/* Total min-height 44px = 28px content + 8px*2 padding (matches macOS/Windows 44px Source Control exclusion & candidate rows) */
.cp-setting-row.cp-source-exclusion-row,
button.cp-setting-row.cp-source-exclusion-row {{
    min-height: 28px;
    padding: 8px 16px;
}}

.cp-setting-row.cp-about-row,
button.cp-setting-row.cp-about-row {{
    min-height: 48px;
    padding: 6px 16px;
}}

button.cp-setting-row:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.04);
}}

button.cp-setting-row:active {{
    background-image: none;
    background-color: alpha({on_surface}, 0.08);
}}

button.cp-setting-row:focus-visible {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
    outline: none;
}}

.cp-row-divider {{
    min-height: 1px;
    background-color: {outline_variant};
}}

.cp-row-title {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 400;
}}

.cp-row-subtitle {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

.cp-row-subtitle.cp-error-text {{
    color: {error};
}}

.cp-row-trailing-value {{
    color: {on_surface_variant};
    font-size: 14px;
    font-weight: 400;
}}

.cp-row-trailing-mono {{
    color: {on_surface_variant};
    font-family: monospace;
    font-size: 13px;
    font-weight: 400;
}}

.cp-icon-badge {{
    min-width: 36px;
    min-height: 36px;
    border-radius: 10px;
}}

.cp-icon-badge.cp-icon-badge-small {{
    min-width: 32px;
    min-height: 32px;
    border-radius: 8px;
}}

/* Material 3 themed GTK Switch inside Main Window settings */
switch.cp-setting-switch {{
    min-width: 44px;
    min-height: 24px;
    padding: 2px;
    border-radius: 999px;
    background-image: none;
    background-color: {surface_container_high};
    border: 1.5px solid {outline};
    box-shadow: none;
    outline: none;
    color: transparent;
    font-size: 0;
    transition: background-color 140ms ease, border-color 140ms ease;
}}

switch.cp-setting-switch.cp-setting-switch-small {{
    min-width: 38px;
    min-height: 22px;
}}

switch.cp-setting-switch:checked {{
    background-image: none;
    background-color: {primary};
    border-color: {primary};
}}

switch.cp-setting-switch > slider {{
    min-width: 16px;
    min-height: 16px;
    margin: 1px;
    border-radius: 999px;
    background-image: none;
    background-color: {outline};
    border: none;
    box-shadow: none;
    transition: background-color 140ms ease;
}}

switch.cp-setting-switch.cp-setting-switch-small > slider {{
    min-width: 14px;
    min-height: 14px;
}}

switch.cp-setting-switch:checked > slider {{
    background-image: none;
    background-color: {on_primary};
}}

switch.cp-setting-switch:disabled {{
    opacity: 0.42;
}}

/* 3-position icon capsule ThemeModeSlider (142 x 32 px = 28px content + 2px*2 padding) */
.cp-theme-slider {{
    background-color: {surface_highest};
    border-radius: 999px;
    padding: 2px;
    min-height: 28px;
}}

button.cp-theme-slider-btn {{
    min-width: 46px;
    min-height: 28px;
    padding: 0;
    margin: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface_variant};
    transition: background-color 150ms ease, color 150ms ease;
}}

button.cp-theme-slider-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-theme-slider-btn.cp-active,
button.cp-theme-slider-btn.cp-active:hover {{
    background-image: none;
    background-color: {primary};
    color: {on_primary};
}}

/* Appearance Search Window height slider */
scale.cp-height-slider {{
    padding: 4px 0;
}}

scale.cp-height-slider > trough {{
    min-height: 4px;
    border-radius: 999px;
    background-image: none;
    background-color: {surface_highest};
    border: none;
    box-shadow: none;
}}

scale.cp-height-slider > trough > highlight {{
    min-width: 0;
    min-height: 4px;
    margin: 0;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    border: none;
}}

scale.cp-height-slider > trough > slider {{
    min-width: 16px;
    min-height: 16px;
    margin: -6px 0;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    border: 2px solid {on_primary};
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.28);
}}

scale.cp-height-slider > trough > slider:hover {{
    box-shadow: 0 0 0 4px alpha({primary}, 0.18);
}}

/* Unified bordered Counter (`[- | value unit | +]`, 34px height) */
.cp-counter {{
    min-height: 34px;
    border-radius: 8px;
    background-color: {surface};
    border: 1px solid {outline_variant};
}}

button.cp-counter-btn {{
    min-width: 30px;
    min-height: 32px;
    padding: 0;
    margin: 0;
    border-radius: 0;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface_variant};
}}

button.cp-counter-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
    color: {on_surface};
}}

button.cp-counter-btn:disabled {{
    opacity: 0.35;
}}

.cp-counter-divider {{
    min-width: 1px;
    background-color: {outline_variant};
}}

.cp-counter-value-box {{
    padding: 0 6px;
}}

entry.cp-counter-entry {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    padding: 0;
    min-height: 26px;
    min-width: 20px;
    color: {on_surface};
    font-family: monospace;
    font-size: 13px;
    font-weight: 500;
}}

.cp-counter-unit {{
    color: {on_surface};
    font-size: 13px;
    font-weight: 500;
}}

/* Settings Popover Dropdowns (Language, Font, Retention Period) */
popover.cp-setting-popover {{
    background-color: transparent;
    background-image: none;
    box-shadow: none;
}}

popover.cp-setting-popover > contents {{
    background-image: none;
    background-color: {menu_bg};
    color: {on_surface};
    border-radius: 10px;
    padding: 5px;
    border: 1px solid {menu_border};
    box-shadow: {menu_shadow};
}}

popover.cp-setting-popover button.cp-popover-option {{
    min-height: 32px;
    min-width: 0;
    padding: 0 10px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface};
    font-size: 13px;
    font-weight: 400;
    transition: background-color 110ms ease;
}}

popover.cp-setting-popover button.cp-popover-option:hover {{
    background-image: none;
    background-color: {menu_hover_bg};
}}

popover.cp-setting-popover button.cp-popover-option.cp-active,
popover.cp-setting-popover button.cp-popover-option.cp-active:hover {{
    background-image: none;
    background-color: {secondary_container};
    color: {on_secondary_container};
    font-weight: 600;
}}

button.cp-dropdown-trigger {{
    min-height: 32px;
    padding: 0 10px 0 12px;
    border-radius: 999px;
    background-image: none;
    background-color: {secondary_container};
    color: {on_secondary_container};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 12px;
    font-weight: 600;
    transition: background-color 120ms ease;
}}

button.cp-dropdown-trigger:hover {{
    background-image: none;
    background-color: {primary_container};
    color: {on_primary_container};
}}

/* Compact Checkbox & Virtual Badge (Network Interfaces) */
.cp-compact-checkbox {{
    min-width: 16px;
    min-height: 16px;
    border-radius: 4px;
    border: 1.5px solid {outline};
    background-color: transparent;
}}

.cp-compact-checkbox.cp-checked {{
    background-color: {primary};
    border-color: {primary};
    color: {on_primary};
}}

.cp-virtual-badge {{
    padding: 2px 8px;
    border-radius: 999px;
    background-color: {secondary_container};
    color: {on_secondary_container};
    border: 1px solid {outline_variant};
    font-size: 11px;
    font-weight: 600;
}}

/* Circular remove button (Source Control) */
button.cp-remove-circle-btn {{
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: {error_bg};
    color: {error_fg};
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease, color 120ms ease;
}}

button.cp-remove-circle-btn:hover {{
    background-image: none;
    background-color: {error};
    color: {on_error};
}}

/* Settings Entry */
entry.cp-setting-entry {{
    min-height: 34px;
    padding: 0 10px;
    border-radius: 8px;
    background-image: none;
    background-color: {surface};
    color: {on_surface};
    border: 1px solid {outline_variant};
    box-shadow: none;
    outline: none;
    font-size: 13px;
}}

entry.cp-setting-entry:focus-within {{
    border-color: {primary};
}}

/* Storage Statistics Table */
.cp-stat-table-row {{
    min-height: 48px;
    padding: 0 16px;
}}

.cp-stat-header-lbl {{
    color: {on_surface};
    font-size: 13px;
    font-weight: 600;
}}

.cp-stat-type-lbl {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 500;
}}

.cp-stat-value-lbl {{
    color: {on_surface_variant};
    font-family: monospace;
    font-size: 13px;
    font-weight: 400;
}}

/* Pill / Action Buttons */
button.cp-primary-btn {{
    min-height: 32px;
    padding: 0 14px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 12px;
    font-weight: 600;
}}

button.cp-primary-btn:hover {{
    background-image: none;
    background-color: alpha({primary}, 0.88);
}}

button.cp-primary-btn:disabled {{
    opacity: 0.42;
}}

button.cp-tonal-btn {{
    min-height: 30px;
    padding: 0 12px;
    border-radius: 999px;
    background-image: none;
    background-color: {secondary_container};
    color: {on_secondary_container};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 12px;
    font-weight: 600;
}}

button.cp-tonal-btn:hover {{
    background-image: none;
    background-color: {primary_container};
    color: {on_primary_container};
}}

button.cp-tonal-btn:disabled {{
    opacity: 0.42;
}}

button.cp-text-btn {{
    min-height: 30px;
    padding: 0 10px;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 12px;
    font-weight: 600;
}}

button.cp-text-btn:hover {{
    background-image: none;
    background-color: alpha({primary}, 0.10);
}}

button.cp-destructive-btn {{
    min-height: 30px;
    padding: 0 12px;
    border-radius: 999px;
    background-image: none;
    background-color: {error};
    color: {on_error};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 12px;
    font-weight: 600;
}}

button.cp-destructive-btn:hover {{
    background-image: none;
    background-color: alpha({error}, 0.86);
}}

button.cp-destructive-btn:disabled {{
    opacity: 0.42;
}}

.cp-segmented {{
    background-color: {surface_highest};
    border: none;
    border-radius: 999px;
    padding: 2px;
}}

button.cp-segmented-item {{
    min-height: 26px;
    min-width: 0;
    padding: 0 12px;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 500;
    transition: background-color 120ms ease, color 120ms ease;
}}

button.cp-segmented-item:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-segmented-item.cp-active,
button.cp-segmented-item.cp-active:hover {{
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    font-weight: 600;
}}

/* AnimatedSegmentedControl parity (`AnimatedSegmentedControl.kt` / macOS / Windows) */
.cp-animated-segmented {{
    background-color: {surface_highest};
    border: none;
    border-radius: 12px;
    padding: 4px;
}}

button.cp-animated-segmented-item {{
    min-height: 0;
    min-width: 0;
    padding: 8px 16px;
    border-radius: 8px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
    transition: background-color 150ms ease, color 200ms ease;
}}

button.cp-animated-segmented-item:hover:not(.cp-active) {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-animated-segmented-item.cp-active,
button.cp-animated-segmented-item.cp-active:hover {{
    background-image: none;
    background-color: transparent;
    color: {primary};
    font-weight: 700;
}}

.cp-animated-segmented-reserve {{
    font-size: 12px;
    font-weight: 700;
    opacity: 0;
}}

.cp-animated-segmented-label {{
    font-size: 12px;
}}

/* Extension Proxy Section (`ProxySection.kt` / macOS / Windows) */
image.cp-proxy-chevron {{
    transition: transform 200ms ease;
}}

image.cp-proxy-chevron.cp-expanded {{
    transform: rotate(180deg);
}}

/* Total min-height 36px = 20px content + 8px*2 padding (matches macOS/Windows 36px radio row) */
button.cp-proxy-radio-row {{
    min-height: 20px;
    padding: 8px;
    border-radius: 10px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease;
}}

button.cp-proxy-radio-row:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.05);
}}

button.cp-proxy-radio-row:active {{
    background-image: none;
    background-color: alpha({on_surface}, 0.10);
}}

button.cp-proxy-radio-row:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: -2px;
}}

.cp-proxy-radio-ring {{
    min-width: 14px;
    min-height: 14px;
    border-radius: 999px;
    border: 2px solid {on_surface_variant};
    background-color: transparent;
    transition: border-color 120ms ease;
}}

.cp-proxy-radio-ring.cp-selected {{
    border-color: {primary};
}}

.cp-proxy-radio-dot {{
    min-width: 10px;
    min-height: 10px;
    border-radius: 999px;
    background-color: transparent;
    transition: background-color 120ms ease;
}}

.cp-proxy-radio-ring.cp-selected .cp-proxy-radio-dot {{
    background-color: {primary};
}}

.cp-proxy-radio-label {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 400;
}}

button.cp-proxy-save-btn {{
    min-height: 38px;
    padding: 0 18px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 13px;
    font-weight: 600;
    transition: background-color 120ms ease;
}}

button.cp-proxy-save-btn:hover {{
    background-image: none;
    background-color: alpha({primary}, 0.88);
}}

button.cp-proxy-save-btn:active {{
    background-image: none;
    background-color: alpha({primary}, 0.80);
}}

.cp-status-pill {{
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
}}

.cp-status-success {{
    background-color: {success_bg};
    color: {success_fg};
}}

.cp-status-info {{
    background-color: {info_bg};
    color: {info_fg};
}}

.cp-status-warn {{
    background-color: {warning_bg};
    color: {warning_fg};
}}

.cp-status-error {{
    background-color: {error_bg};
    color: {error_fg};
}}

.cp-status-neutral {{
    background-color: {surface_container_high};
    color: {on_surface_variant};
}}

.cp-status-dot-online {{
    min-width: 8px;
    min-height: 8px;
    border-radius: 999px;
    background-color: {success_color};
}}

.cp-status-dot-info {{
    min-width: 8px;
    min-height: 8px;
    border-radius: 999px;
    background-color: {info_color};
}}

.cp-status-dot-warn {{
    min-width: 8px;
    min-height: 8px;
    border-radius: 999px;
    background-color: {warning_color};
}}

.cp-status-dot-offline {{
    min-width: 8px;
    min-height: 8px;
    border-radius: 999px;
    background-color: {on_surface_variant};
}}

.cp-keycap {{
    min-height: 24px;
    min-width: 24px;
    padding: 2px 7px;
    border-radius: 6px;
    background-color: {surface_container};
    color: {on_surface};
    border: 1px solid {outline_variant};
    font-size: 11px;
    font-weight: 600;
}}

.cp-keycap.cp-keycap-error {{
    background-color: {error_bg};
    color: {error_fg};
    border-color: {error};
}}

.cp-pin-display {{
    font-size: 28px;
    font-weight: 700;
    letter-spacing: 6px;
    color: {primary};
    padding: 12px 20px;
    border-radius: 10px;
    background-color: {primary_container};
}}

.cp-mono-box {{
    font-family: monospace;
    font-size: 12px;
    padding: 8px 10px;
    border-radius: 8px;
    background-color: {surface_container};
    border: 1px solid {outline_variant};
    color: {on_surface};
}}

button.cp-about-logo-btn {{
    min-width: 0;
    min-height: 0;
    padding: 0;
    border: none;
    border-radius: 16px;
    background-image: none;
    background-color: transparent;
    box-shadow: none;
    outline: none;
}}

button.cp-about-logo-btn:hover,
button.cp-about-logo-btn:active {{
    background-image: none;
    background-color: transparent;
    box-shadow: none;
}}

button.cp-about-logo-btn:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: 2px;
}}

button.cp-social-circle {{
    min-width: 36px;
    min-height: 36px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: {card_bg};
    color: {on_surface_variant};
    border: 1px solid {card_border};
    box-shadow: none;
    outline: none;
    transition: background-color 150ms ease, border-color 150ms ease, color 150ms ease;
}}

button.cp-social-circle:hover {{
    background-image: none;
    background-color: {primary_container};
    border-color: alpha({primary}, 0.35);
    color: {primary};
}}

button.cp-social-circle:active {{
    background-image: none;
    background-color: alpha({primary}, 0.20);
    border-color: alpha({primary}, 0.45);
    color: {primary};
}}

button.cp-social-circle:focus-visible {{
    background-image: none;
    background-color: {primary_container};
    border-color: {primary};
    color: {primary};
    outline: 2px solid {primary};
    outline-offset: 2px;
}}

.cp-drop-overlay {{
    background-color: alpha({primary}, 0.14);
    border: 2px dashed {primary};
    border-radius: 12px;
    margin: 12px;
}}

.cp-modal-scrim {{
    background-color: rgba(0, 0, 0, 0.42);
}}

.cp-modal-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 14px;
    padding: 18px;
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.30);
}}

.cp-qr-frame {{
    background-color: #FFFFFF;
    border-radius: 12px;
    padding: 12px;
    border: 1px solid {outline_variant};
}}

.cp-about-title {{
    font-size: 21px;
    font-weight: 700;
    color: {on_surface};
}}

.cp-about-version {{
    font-size: 12px;
    color: {on_surface_variant};
}}

.cp-about-footer-text {{
    font-size: 11px;
    color: {on_surface_variant};
}}

.cp-about-heart {{
    color: {error};
}}

.cp-muted {{
    color: {on_surface_variant};
    font-size: 12px;
}}

.cp-alert-card-info {{
    background-color: {info_bg};
    color: {info_fg};
    border-radius: 10px;
    padding: 10px 12px;
}}

.cp-alert-card-warn {{
    background-color: {warning_bg};
    color: {warning_fg};
    border-radius: 10px;
    padding: 10px 12px;
}}

.cp-alert-card-error {{
    background-color: {error_bg};
    color: {error_fg};
    border-radius: 10px;
    padding: 10px 12px;
}}

.cp-alert-card-success {{
    background-color: {success_bg};
    color: {success_fg};
    border-radius: 10px;
    padding: 10px 12px;
}}

/* ============================================================================
 * Import / Export Pages (`PasteExportContentView.kt`, `PasteImportContentView.kt`)
 * ============================================================================ */

button.cp-export-type-chip {{
    min-height: 32px;
    min-width: 0;
    padding: 0 12px;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    border: 1px solid {outline_variant};
    box-shadow: none;
    outline: none;
    color: {on_surface};
    font-size: 12px;
    font-weight: 400;
    transition: background-color 120ms ease, border-color 120ms ease, color 120ms ease;
}}

button.cp-export-type-chip:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.05);
}}

button.cp-export-type-chip:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: 1px;
}}

button.cp-export-type-chip:disabled {{
    opacity: 0.55;
}}

button.cp-export-type-chip:not(.cp-selected) .cp-export-chip-icon {{
    color: {on_surface_variant};
}}

button.cp-export-type-chip:not(.cp-selected) .cp-export-chip-label {{
    color: {on_surface};
}}

button.cp-export-type-chip .cp-export-chip-label {{
    font-size: 12px;
    font-weight: 400;
}}

button.cp-export-type-chip.cp-selected .cp-export-chip-label {{
    font-weight: 500;
}}

{export_chip_kind_css}

.cp-import-empty-picker {{
    padding: 24px 16px;
}}

.cp-import-hero-badge {{
    min-width: 64px;
    min-height: 64px;
    border-radius: 32px;
    background-color: {primary_container};
    color: {on_primary_container};
}}

.cp-import-empty-title {{
    color: {on_surface};
    font-size: 16px;
    font-weight: 500;
}}

.cp-import-empty-hint {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

button.cp-import-browse-btn {{
    min-height: 40px;
    min-width: 0;
    padding: 0 24px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 14px;
    font-weight: 500;
    transition: background-color 120ms ease;
}}

button.cp-import-browse-btn:hover {{
    background-image: none;
    background-color: alpha({primary}, 0.90);
}}

button.cp-import-browse-btn:active {{
    background-image: none;
    background-color: alpha({primary}, 0.85);
}}

button.cp-import-browse-btn:disabled {{
    background-color: alpha({on_surface}, 0.12);
    color: alpha({on_surface}, 0.38);
}}

button.cp-import-remove-btn {{
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {on_surface_variant};
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease, color 120ms ease;
}}

button.cp-import-remove-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.08);
    color: {on_surface};
}}

button.cp-import-remove-btn:disabled {{
    color: alpha({on_surface}, 0.30);
}}

.cp-inline-alert {{
    min-height: 32px;
    border-radius: 16px;
    padding: 12px 16px;
}}

.cp-inline-alert-info {{
    background-color: {info_bg};
    color: {info_fg};
}}

.cp-inline-alert-info .cp-inline-alert-icon {{
    color: {info_fg};
    opacity: 0.80;
}}

.cp-inline-alert-success {{
    background-color: {success_bg};
    color: {success_fg};
}}

.cp-inline-alert-success .cp-inline-alert-icon {{
    color: {success_fg};
    opacity: 0.80;
}}

.cp-inline-alert-warn {{
    background-color: {warning_bg};
    color: {warning_fg};
}}

.cp-inline-alert-warn .cp-inline-alert-icon {{
    color: {warning_fg};
    opacity: 0.80;
}}

.cp-inline-alert-error {{
    background-color: {error_bg};
    color: {error_fg};
}}

.cp-inline-alert-error .cp-inline-alert-icon {{
    color: {error_fg};
    opacity: 0.80;
}}

.cp-inline-alert-title {{
    font-size: 14px;
    font-weight: 500;
}}

.cp-inline-alert-message {{
    font-size: 12px;
    font-weight: 400;
    opacity: 0.70;
}}

button.cp-inline-alert-dismiss {{
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: inherit;
    opacity: 0.50;
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease, opacity 120ms ease;
}}

button.cp-inline-alert-dismiss:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.08);
    opacity: 1.0;
}}

.cp-transfer-bottom-bar {{
    padding: 12px 16px 14px 16px;
    background-color: {content_bg};
}}

progressbar.cp-transfer-progress {{
    min-height: 4px;
}}

progressbar.cp-transfer-progress > trough {{
    min-height: 4px;
    border-radius: 999px;
    background-image: none;
    background-color: {surface_highest};
    border: none;
    box-shadow: none;
}}

progressbar.cp-transfer-progress > trough > progress {{
    min-height: 4px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    border: none;
}}

button.cp-transfer-action-btn {{
    min-height: 40px;
    min-width: 0;
    padding: 0 20px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 14px;
    font-weight: 600;
    transition: background-color 120ms ease, color 120ms ease;
}}

button.cp-transfer-action-btn:hover {{
    background-image: none;
    background-color: alpha({primary}, 0.90);
}}

button.cp-transfer-action-btn:active {{
    background-image: none;
    background-color: alpha({primary}, 0.85);
}}

button.cp-transfer-action-btn:disabled {{
    background-image: none;
    background-color: alpha({on_surface}, 0.12);
    color: alpha({on_surface}, 0.38);
}}

button.cp-transfer-action-btn:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: 2px;
}}

/* ============================================================================
 * Devices Pages, Detail Views, Pairing Code, In-Window Modals & Token Overlay
 * (1:1 Kotlin `ui/devices/*`, `TokenView.kt`, `PairingCodeContentView.kt`)
 * ============================================================================ */

@keyframes cp-spin {{
    from {{ transform: rotate(0deg); }}
    to   {{ transform: rotate(360deg); }}
}}

.cp-spinning {{
    animation: cp-spin 1s linear infinite;
}}

/* Individual Device Row Card (`DeviceRowContent.kt`: 16px radius, 16px padding) */
.cp-device-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 16px;
    padding: 16px;
    transition: background-color 120ms ease, box-shadow 120ms ease;
}}

.cp-device-card.cp-clickable {{
    padding: 0;
}}

.cp-device-card.cp-clickable:hover {{
    background-color: {device_card_hover_bg};
    box-shadow: {device_card_hover_shadow};
}}

button.cp-device-card-main {{
    min-width: 0;
    min-height: 0;
    padding: 16px;
    margin: 0;
    border: none;
    border-radius: 15px;
    background-image: none;
    background-color: transparent;
    box-shadow: none;
    outline: none;
}}

button.cp-device-card-main.cp-has-trailing {{
    padding: 16px 8px 16px 16px;
}}

button.cp-device-card-main:hover,
button.cp-device-card-main:active {{
    background-image: none;
    background-color: transparent;
    box-shadow: none;
}}

button.cp-device-card-main:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: -2px;
}}

.cp-device-card-trailing {{
    padding: 16px 16px 16px 0;
}}

.cp-device-platform-badge {{
    min-width: 48px;
    min-height: 48px;
    border-radius: 12px;
    background-color: {content_bg};
}}

.cp-device-name {{
    color: {on_background};
    font-size: 15px;
    font-weight: 600;
}}

.cp-device-this-marker {{
    color: {primary};
    font-size: 12px;
    font-weight: 700;
}}

.cp-device-os {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

.cp-device-legacy-hint {{
    margin-top: 2px;
    color: {warning_color};
    font-size: 11px;
    font-weight: 500;
}}

.cp-offline-toggle-lbl {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 500;
}}

/* Sync State Tag (`DeviceStateView.kt`: 24px height, 8px radius, 11px bold uppercase) */
.cp-sync-tag {{
    min-height: 24px;
    padding: 0 10px;
    border-radius: 8px;
    font-size: 11px;
    font-weight: 700;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
}}

.cp-sync-tag-connecting {{
    background-color: {primary};
    color: {on_primary};
}}

.cp-sync-tag-synced {{
    background-color: {success_bg};
    color: {success_fg};
}}

.cp-sync-tag-info {{
    background-color: {info_bg};
    color: {info_fg};
}}

.cp-sync-tag-paused {{
    background-color: {neutral_bg};
    color: {neutral_fg};
}}

.cp-sync-tag-disconnected {{
    background-color: {error_bg};
    color: {error_fg};
}}

.cp-sync-tag-warning {{
    background-color: {warning_bg};
    color: {warning_fg};
}}

.cp-sync-tag-incompatible {{
    background-color: {error};
    color: {on_error};
}}

/* Circular 32x32 Device Action & Overflow Buttons */
button.cp-device-circle-btn {{
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    margin: 0;
    border-radius: 999px;
    background-image: none;
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease, opacity 120ms ease;
}}

button.cp-device-circle-btn:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: 1px;
}}

button.cp-device-circle-btn.cp-circle-primary {{
    background-color: {primary_container};
    color: {on_primary_container};
}}

button.cp-device-circle-btn.cp-circle-primary:hover {{
    background-color: alpha({primary_container}, 0.85);
}}

button.cp-device-circle-btn.cp-circle-error {{
    background-color: {error_bg};
    color: {error_fg};
}}

button.cp-device-circle-btn.cp-circle-error:hover {{
    background-color: alpha({error_bg}, 0.85);
}}

button.cp-device-circle-btn.cp-circle-tertiary {{
    background-color: {tertiary_container};
    color: {on_tertiary_container};
}}

button.cp-device-circle-btn.cp-circle-tertiary:hover {{
    background-color: alpha({tertiary_container}, 0.85);
}}

button.cp-device-circle-btn.cp-circle-connecting {{
    background-color: {primary};
    color: {on_primary};
}}

button.cp-device-circle-btn.cp-circle-connecting:hover {{
    background-color: alpha({primary}, 0.88);
}}

button.cp-device-circle-btn.cp-circle-overflow {{
    background-color: {overflow_btn_bg};
    color: {on_surface_variant};
}}

button.cp-device-circle-btn.cp-circle-overflow:hover,
button.cp-device-circle-btn.cp-circle-overflow:active {{
    background-color: {overflow_btn_hover_bg};
}}

button.cp-nearby-refresh-btn {{
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    margin: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease;
}}

button.cp-nearby-refresh-btn:hover {{
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-nearby-refresh-btn:disabled {{
    opacity: 0.9;
}}

/* Empty / Searching Nearby Devices Card (`24px` radius, `24px` padding) */
.cp-device-large-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 24px;
    padding: 24px;
}}

.cp-device-empty-title {{
    color: {on_surface};
    font-size: 16px;
    font-weight: 500;
}}

.cp-device-empty-desc {{
    color: {on_surface_variant};
    font-size: 14px;
    font-weight: 400;
}}

.cp-promote-title {{
    color: {primary};
    font-size: 12px;
    font-weight: 600;
}}

button.cp-store-badge-btn {{
    min-height: 0;
    padding: 8px 12px;
    border-radius: 8px;
    background-image: none;
    background-color: {on_surface};
    color: {surface};
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease;
}}

button.cp-store-badge-btn:hover {{
    background-color: alpha({on_surface}, 0.88);
}}

.cp-store-badge-top {{
    color: {surface};
    font-size: 9px;
    font-weight: 400;
}}

.cp-store-badge-bottom {{
    color: {surface};
    font-size: 13px;
    font-weight: 600;
}}

/* Floating Action Button (`+ Add Device Manually`) */
button.cp-add-device-fab {{
    min-height: 40px;
    padding: 8px 16px;
    border-radius: 999px;
    background-image: none;
    background-color: {success_surface};
    color: {success_fg};
    border: 1px solid {fab_border};
    box-shadow: {fab_shadow};
    outline: none;
    font-size: 13px;
    font-weight: 500;
    transition: background-color 140ms ease, box-shadow 140ms ease;
}}

button.cp-add-device-fab:hover {{
    background-color: {success_bg};
    box-shadow: {fab_hover_shadow};
}}

button.cp-add-device-fab:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: 2px;
}}

/* Incompatible Device Alert Card (`IncompatibleSection.kt`) */
.cp-incompatible-card {{
    background-color: {error_bg};
    border-radius: 24px;
    padding: 24px;
}}

.cp-incompatible-icon {{
    color: {error_soft};
}}

.cp-incompatible-title {{
    color: {error_fg};
    font-size: 16px;
    font-weight: 700;
}}

.cp-incompatible-desc {{
    color: {on_error_container_soft};
    font-size: 14px;
    font-weight: 400;
}}

/* Sync Control Section (`SyncControlSection.kt`) */
.cp-sync-control-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 24px;
    padding: 12px 16px;
}}

.cp-sync-icon-tile {{
    min-width: 48px;
    min-height: 48px;
    border-radius: 12px;
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

.cp-sync-row-title {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 500;
}}

button.cp-sync-control-row {{
    padding: 4px 0;
    margin: 0;
    border-radius: 12px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
}}

button.cp-sync-control-row:hover {{
    background-color: alpha({on_surface}, 0.04);
}}

/* Device Info Card (`DeviceInfoSection.kt`, `CurrentDeviceDialog.kt`) */
.cp-device-info-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 24px;
    padding: 8px 20px;
}}

.cp-device-info-card.cp-dialog-surface {{
    background-color: {surface_container};
    border: none;
}}

.cp-device-info-row {{
    padding: 12px 0;
}}

.cp-device-info-key {{
    color: {on_surface_variant};
    font-size: 14px;
    font-weight: 500;
}}

.cp-device-info-val {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 400;
}}

.cp-device-info-sep {{
    min-height: 1px;
    background-color: {outline_variant_half};
}}

/* Pairing Code Page (`PairingCodeContentView.kt`) */
.cp-pairing-page-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 24px;
}}

.cp-pairing-scanner-badge {{
    min-width: 48px;
    min-height: 48px;
    border-radius: 16px;
    background-color: {primary_container};
    color: {on_primary_container};
}}

.cp-pairing-locked-banner {{
    background-color: {error_bg};
    color: {error_fg};
    border-radius: 16px;
    padding: 12px 16px;
    font-size: 12px;
}}

.cp-pairing-title {{
    color: {on_surface};
    font-size: 24px;
    font-weight: 700;
}}

.cp-pairing-subtitle {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

.cp-pairing-qr-box {{
    background-color: #FFFFFF;
    border-radius: 24px;
    border: 1px solid {outline_variant};
    box-shadow: {qr_card_shadow};
}}

.cp-pairing-security-icon {{
    color: {success_color};
}}

.cp-pairing-security-text {{
    color: {on_surface_variant};
    font-size: 11px;
    font-weight: 500;
}}

.cp-pairing-expiry-text {{
    color: {outline};
    font-size: 11px;
    font-weight: 500;
    letter-spacing: 0.5px;
}}

button.cp-pairing-remote-row {{
    min-height: 56px;
    padding: 12px 16px;
    border-radius: 12px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface};
    font-size: 14px;
    font-weight: 400;
    transition: background-color 120ms ease;
}}

button.cp-pairing-remote-row:hover {{
    background-color: alpha({on_surface}, 0.04);
}}

/* Centered In-Window Devices Modal Overlay (`DevicesModalOverlay`) */
.cp-devices-modal-scrim {{
    background-color: {devices_scrim_bg};
}}

.cp-devices-modal-card {{
    background-color: {surface};
    border: 1px solid {modal_border};
    border-radius: 24px;
    padding: 20px;
    box-shadow: {modal_card_shadow};
}}

.cp-dialog-title {{
    color: {on_surface};
    font-size: 20px;
    font-weight: 600;
}}

.cp-dialog-desc {{
    color: {on_surface_variant};
    font-size: 13px;
    font-weight: 400;
}}

.cp-dialog-field-label {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 500;
}}

entry.cp-dialog-entry {{
    min-height: 40px;
    padding: 0 12px;
    border-radius: 10px;
    background-image: none;
    background-color: {surface_container_low};
    color: {on_surface};
    border: 1px solid {outline_variant};
    box-shadow: none;
    outline: none;
    font-size: 14px;
}}

entry.cp-dialog-entry.cp-mono {{
    font-family: monospace;
}}

entry.cp-dialog-entry:focus-within {{
    border-color: {primary};
}}

button.cp-dialog-close-btn {{
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {on_surface_variant};
    border: none;
    box-shadow: none;
    outline: none;
}}

button.cp-dialog-close-btn:hover {{
    background-color: alpha({on_surface}, 0.08);
    color: {on_surface};
}}

button.cp-dialog-text-btn {{
    min-height: 36px;
    padding: 0 14px;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 13px;
    font-weight: 600;
}}

button.cp-dialog-text-btn:hover {{
    background-color: alpha({primary}, 0.10);
}}

button.cp-dialog-text-btn:disabled {{
    opacity: 0.42;
}}

button.cp-dialog-filled-btn {{
    min-height: 36px;
    padding: 0 18px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 13px;
    font-weight: 600;
}}

button.cp-dialog-filled-btn:hover {{
    background-color: alpha({primary}, 0.88);
}}

button.cp-dialog-filled-btn:disabled {{
    opacity: 0.42;
}}

button.cp-dialog-error-btn {{
    min-height: 36px;
    padding: 0 18px;
    border-radius: 999px;
    background-image: none;
    background-color: {error};
    color: {on_error};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 13px;
    font-weight: 600;
}}

button.cp-dialog-error-btn:hover {{
    background-color: alpha({error}, 0.88);
}}

button.cp-dialog-error-btn:disabled {{
    opacity: 0.42;
}}

button.cp-dialog-tonal-btn {{
    min-height: 36px;
    padding: 0 18px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary_container};
    color: {on_primary_container};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 13px;
    font-weight: 600;
}}

button.cp-dialog-tonal-btn:hover {{
    background-color: alpha({primary_container}, 0.85);
}}

button.cp-dialog-tonal-btn:disabled {{
    opacity: 0.42;
}}

.cp-dialog-title-sm {{
    font-size: 17px;
    font-weight: 600;
    color: {on_surface};
}}

/* Secondary Settings Sub-Pages (MCP, OCR, CLI Tool, Plugins, Notifications, ChangeLog, Share, Shortcuts) */
.cp-code-text {{
    font-family: monospace;
    font-size: 12px;
    color: {on_surface_variant};
}}

.cp-shortcut-capture-box {{
    min-height: 44px;
    padding: 0 16px;
    border-radius: 8px;
    border: 1px solid {on_surface};
    background-color: transparent;
}}

.cp-shortcut-capture-box:focus-visible {{
    border-color: {primary};
}}

.cp-shortcut-waiting {{
    font-size: 12.5px;
    color: {on_surface_variant};
}}

.cp-shortcut-unassigned {{
    font-size: 12px;
    font-weight: 500;
    color: {on_surface_variant};
}}

/* Total min-height 48px = 28px content + 10px*2 padding (matches Kotlin xxxxLarge 48dp & macOS/Windows 48px) */
.cp-ocr-lang-row {{
    min-height: 28px;
    padding: 10px 16px;
}}

.cp-ocr-index-lbl {{
    font-size: 13px;
    font-weight: 500;
    color: {on_surface_variant};
}}

.cp-ocr-lang-name-selected {{
    font-size: 14px;
    font-weight: 500;
    color: {on_surface};
}}

.cp-ocr-lang-code {{
    font-family: monospace;
    font-size: 11px;
    color: {on_surface_variant};
}}

button.cp-ocr-move-btn {{
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {on_surface_variant};
    border: none;
    box-shadow: none;
}}

button.cp-ocr-move-btn:hover {{
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-ocr-move-btn:disabled {{
    opacity: 0.30;
}}

button.cp-ocr-pill-add {{
    min-height: 26px;
    padding: 3px 12px;
    border-radius: 12px;
    background-image: none;
    background-color: {primary_container};
    color: {on_primary_container};
    border: none;
    box-shadow: none;
    font-size: 12px;
    font-weight: 500;
}}

button.cp-ocr-pill-add:hover {{
    background-color: alpha({primary_container}, 0.85);
}}

button.cp-ocr-pill-remove {{
    min-height: 26px;
    padding: 3px 12px;
    border-radius: 12px;
    background-image: none;
    background-color: alpha({error}, 0.18);
    color: {error};
    border: none;
    box-shadow: none;
    font-size: 12px;
    font-weight: 500;
}}

button.cp-ocr-pill-remove:hover {{
    background-color: alpha({error}, 0.26);
}}

.cp-row-disabled {{
    opacity: 0.55;
}}

button.cp-cli-action-btn {{
    min-height: 30px;
    padding: 4px 10px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    font-size: 13px;
    font-weight: 600;
}}

button.cp-cli-action-btn:hover {{
    background-color: alpha({primary}, 0.08);
}}

button.cp-cli-action-btn:disabled {{
    color: {on_surface_variant};
    opacity: 0.65;
}}

.cp-cli-status-available {{
    font-size: 12px;
    color: {primary};
}}

.cp-cli-status-unavailable {{
    font-size: 12px;
    color: {error};
}}

.cp-cli-status-muted {{
    font-size: 12px;
    color: {on_surface_variant};
}}

/* Total min-height 44px = 24px content + 10px*2 padding (matches macOS/Windows 44px shell row) */
.cp-cli-shell-row {{
    min-height: 24px;
    padding: 10px 16px;
}}

.cp-cli-shell-name {{
    font-family: monospace;
    font-size: 13px;
    color: {on_surface};
}}

.cp-cli-shell-path {{
    font-family: monospace;
    font-size: 11px;
    color: {on_surface_variant};
}}

/* Total min-height 60px = 40px content + 10px*2 padding inherited from .cp-setting-row (matches Kotlin/macOS/Windows 60px) */
.cp-plugin-row {{
    min-height: 40px;
}}

.cp-plugin-disabled-text {{
    opacity: 0.38;
}}

.cp-plugins-empty-lbl {{
    font-size: 13px;
    color: {on_surface_variant};
}}

.cp-plugin-consent-detail {{
    font-size: 12px;
    color: {on_surface};
}}

button.cp-notif-header-btn {{
    min-height: 28px;
    padding: 4px 8px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    font-size: 13px;
    font-weight: 500;
}}

button.cp-notif-header-btn:hover {{
    background-color: alpha({primary}, 0.08);
}}

button.cp-notif-header-btn:disabled {{
    color: alpha({on_surface_variant}, 0.40);
}}

.cp-notif-empty-lbl {{
    font-size: 14px;
    color: {on_surface_variant};
}}

.cp-notif-time-lbl {{
    font-size: 11px;
    color: {on_surface_variant};
}}

.cp-notif-entry-card {{
    padding: 16px;
}}

.cp-notif-entry-title {{
    font-size: 14px;
    font-weight: 500;
    color: {on_surface};
}}

.cp-notif-entry-msg {{
    font-size: 12px;
    color: {on_surface_variant};
}}

.cp-changelog-update-banner {{
    background-color: {primary_container};
    border-radius: 12px;
    padding: 16px;
}}

.cp-changelog-update-title {{
    font-size: 14px;
    font-weight: 600;
    color: {on_primary_container};
}}

.cp-changelog-version {{
    font-size: 20px;
    font-weight: 700;
    color: {on_surface};
}}

.cp-changelog-date {{
    font-size: 12px;
    color: {on_surface_variant};
}}

.cp-changelog-heading {{
    font-size: 14px;
    font-weight: 600;
    color: {on_surface};
}}

.cp-changelog-body {{
    font-size: 13px;
    color: {on_surface_variant};
}}

button.cp-changelog-toggle-btn {{
    min-height: 28px;
    padding: 4px 8px 4px 4px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    font-size: 13px;
    font-weight: 600;
}}

button.cp-changelog-toggle-btn:hover {{
    background-color: alpha({primary}, 0.08);
}}

.cp-share-preview-text {{
    font-size: 14px;
    font-weight: 400;
    color: {on_surface_variant};
}}

button.cp-share-tile-btn {{
    min-width: 0;
    min-height: 0;
    padding: 8px 0;
    border-radius: 12px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease;
}}

button.cp-share-tile-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-share-tile-btn:active {{
    background-image: none;
    background-color: alpha({on_surface}, 0.10);
}}

button.cp-share-tile-btn:focus-visible {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
    outline: 2px solid {primary};
    outline-offset: 1px;
}}

.cp-share-tile-label {{
    font-size: 12px;
    font-weight: 500;
    color: {section_title};
}}

/* Pairing v3 Peer Card & 6-Digit PIN Boxes (`TokenInputRow.kt`, `TokenView.kt`) */
.cp-pairing-peer-card {{
    background-color: {surface_container_high};
    border-radius: 12px;
    padding: 12px;
}}

.cp-pairing-fingerprint {{
    font-family: monospace;
    font-size: 12px;
    font-weight: 500;
    color: {on_surface_variant};
}}

.cp-pin-row.cp-locked {{
    opacity: 0.5;
}}

.cp-pin-digit-box {{
    min-width: 36px;
    min-height: 48px;
    border-radius: 12px;
    background-color: {surface_highest};
    border: 1px solid {outline_variant};
}}

.cp-pin-digit-box.cp-active {{
    border: 2px solid {primary};
}}

.cp-pin-digit-box.cp-error {{
    border: 2px solid {error};
}}

.cp-pin-digit-box.cp-token-display {{
    border: 1px solid {primary_half};
}}

.cp-pin-digit-lbl {{
    font-family: monospace;
    font-size: 28px;
    font-weight: 400;
    color: {primary};
}}

.cp-pin-digit-box.cp-error .cp-pin-digit-lbl {{
    color: {error};
}}

.cp-pairing-error-lbl {{
    color: {error};
    font-size: 12px;
    font-weight: 400;
}}

/* Floating Top-Centered Acceptor Token Card (`TokenPopupOverlay` / `TokenView.kt`) */
.cp-token-popup-card {{
    min-width: 320px;
    background-color: {surface_container};
    border: 1px solid {token_card_border};
    border-radius: 16px;
    box-shadow: {token_card_shadow};
}}

.cp-token-popup-title {{
    color: {on_surface_variant};
    font-size: 22px;
    font-weight: 400;
}}

.cp-token-popup-device {{
    color: {on_surface};
    font-size: 16px;
    font-weight: 500;
}}

.cp-token-popup-meta {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

.cp-token-popup-state-primary {{
    color: {primary};
    font-size: 12px;
    font-weight: 400;
}}

.cp-token-popup-state-error {{
    color: {error};
    font-size: 12px;
    font-weight: 400;
}}

.cp-token-progress-track {{
    min-height: 6px;
    border-radius: 999px;
    background-color: {surface_variant};
}}

.cp-token-progress-fill {{
    min-height: 6px;
    border-radius: 999px;
    background-color: {primary};
}}

/* ==========================================================================
   Bubble Editor, Color Picker, Floating Paste Panel & Edge Button
   ========================================================================== */

.cp-modal-barrier {{
    background-color: transparent;
}}

window.cp-bubble-window {{
    background-color: transparent;
    box-shadow: none;
    color: {on_surface};
}}

box.cp-bubble-editor-box {{
    background-color: {surface_container_high};
    color: {on_surface};
    border-radius: 12px;
    border: 1px solid {card_border};
}}

textview.cp-bubble-text-view,
textview.cp-bubble-text-view text {{
    background-color: transparent;
    color: {on_surface};
    font-size: 14px;
}}

box.cp-bubble-toolbar {{
    background-color: {surface_container_high};
    border: 1px solid {card_border};
    border-radius: 999px;
    padding: 4px 8px;
    box-shadow: 0 3px 10px {card_shadow};
}}

button.cp-bubble-tool-btn {{
    min-width: 34px;
    min-height: 34px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    color: {on_surface};
}}

button.cp-bubble-tool-btn:hover {{
    background-color: {surface_highest};
}}

button.cp-bubble-tool-btn.active {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

button.cp-bubble-tool-btn:disabled {{
    opacity: 0.35;
}}

button.cp-bubble-save-fab {{
    min-width: 44px;
    min-height: 44px;
    padding: 0;
    border-radius: 14px;
    background-image: none;
    background-color: {surface_variant};
    color: {on_surface_variant_disabled};
    border: none;
    box-shadow: 0 3px 10px {card_shadow};
}}

button.cp-bubble-save-fab.active {{
    background-color: {primary_container};
    color: {on_primary_container};
}}

button.cp-bubble-save-fab.active:hover {{
    background-color: {primary};
    color: {on_primary};
}}

/* Color Picker Dialog */
window.cp-color-picker-dialog {{
    background-color: {card_bg};
    color: {on_surface};
}}

label.cp-color-picker-title {{
    font-size: 16px;
    font-weight: 600;
    color: {on_surface};
}}

label.cp-color-picker-preview-hex {{
    font-family: monospace;
    font-size: 18px;
    font-weight: 700;
}}

entry.cp-color-picker-hex-entry {{
    font-family: monospace;
    font-size: 13px;
}}

entry.cp-color-picker-hex-entry.error {{
    border-color: {error};
}}

/* Floating Paste Panel Edge Button */
window.cp-paste-panel-button-window {{
    background-color: transparent;
    box-shadow: none;
}}

image.cp-paste-panel-button-glyph {{
    color: #FFFFFF;
}}

/* Linux Floating Button Context Menu Window (`PastePanelMenuWindow.kt`) */
window.cp-paste-panel-menu-window {{
    background-color: transparent;
    box-shadow: none;
    color: {on_surface};
}}

box.cp-paste-panel-menu-card {{
    background-color: {general_bg};
    border: 1px solid {card_border};
    border-radius: 8px;
    padding: 4px 0;
    box-shadow: 0 4px 14px {card_shadow};
}}

button.cp-paste-panel-menu-item {{
    min-height: 32px;
    padding: 4px 16px;
    border-radius: 0;
    border: none;
    box-shadow: none;
    background-image: none;
    background-color: transparent;
    color: {on_surface};
    font-size: 13px;
}}

button.cp-paste-panel-menu-item:hover {{
    background-color: {surface_container_high};
}}

separator.cp-paste-panel-menu-sep {{
    margin: 4px 0;
    background-color: {card_border};
}}

/* Quick Paste Panel (`300×420` opaque square window on Linux) */
window.cp-paste-panel-window {{
    background-color: {general_bg};
    color: {on_surface};
    border: 1px solid {card_border};
}}

scrolledwindow.cp-paste-panel-scroll scrollbar slider {{
    border: none;
    margin: 0;
    padding: 0;
    min-width: 6px;
    border-radius: 3px;
    background-color: transparent;
    transition: background-color 200ms ease;
}}

scrolledwindow.cp-paste-panel-scroll.scrolling scrollbar slider {{
    background-color: {scrollbar_unhover};
}}

scrolledwindow.cp-paste-panel-scroll scrollbar:hover slider {{
    background-color: {scrollbar_hover};
}}

button.cp-paste-panel-row {{
    min-height: 44px;
    padding: 0;
    border-radius: 0;
    border: none;
    box-shadow: none;
    background-image: none;
    background-color: transparent;
    color: {on_surface};
}}

button.cp-paste-panel-row:hover {{
    background-color: {surface_container};
}}

button.cp-paste-panel-row.highlighted {{
    background-color: {primary_container};
    color: {on_primary_container};
}}

label.cp-paste-panel-row-label {{
    font-size: 13px;
}}

/* Paste Detail Dialog (`PasteDetailSheetView` / `PasteDetailDialog` parity) */
window.cp-detail-window {{
    background-color: {general_bg};
    color: {on_surface};
}}

.cp-detail-header {{
    padding: 14px 18px;
}}

.cp-detail-title {{
    font-size: 15px;
    font-weight: 700;
}}

.cp-detail-subtitle {{
    font-size: 12px;
    opacity: 0.82;
}}

.cp-detail-body-scroll {{
    background-color: {paste_bg};
    border: 1px solid {outline_variant};
    border-radius: 10px;
}}

.cp-detail-textview {{
    background-color: transparent;
    color: {on_surface};
    font-size: 13px;
    padding: 12px;
}}

.cp-detail-textview text {{
    background-color: transparent;
    color: {on_surface};
}}

.cp-detail-url-title {{
    font-size: 15px;
    font-weight: 600;
    color: {on_surface};
}}

.cp-detail-url-raw {{
    font-size: 13px;
    color: {primary};
}}

.cp-detail-file-header {{
    font-size: 12px;
    font-weight: 600;
    color: {on_surface_subtle};
}}

.cp-detail-file-row {{
    padding: 6px 10px;
    border-radius: 8px;
    background-color: {surface_container};
}}

button.cp-detail-tag-chip {{
    min-height: 26px;
    padding: 2px 10px;
    border-radius: 999px;
    border: 1px solid {outline_variant};
    background-color: {surface_container};
    background-image: none;
    color: {on_surface};
    font-size: 12px;
    font-weight: 500;
}}

button.cp-detail-tag-chip.cp-active {{
    border-color: {primary};
    background-color: {primary_container};
    color: {on_primary_container};
    font-weight: 600;
}}

.cp-detail-footer {{
    padding: 10px 16px 14px 16px;
    border-top: 1px solid {outline_variant};
    background-color: {general_bg};
}}
"#
    )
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

#[cfg(test)]
mod tests {
    use crosspaste_ui_core::theme_palette;

    use super::*;

    #[test]
    fn generates_valid_light_and_dark_css_with_card_metrics() {
        let light_css =
            build_search_window_css(&theme_palette(false), SearchWindowMetrics::default(), "");
        assert!(light_css.contains("min-width: 252px;"));
        assert!(light_css.contains("min-height: 60px;"));
        assert!(light_css.contains("rgba(195, 255, 147, 1.000)"));
        assert!(!light_css.contains("font-family: \""));

        let dark_css = build_search_window_css(
            &theme_palette(true),
            SearchWindowMetrics::from_height(400),
            "Inter",
        );
        assert!(dark_css.contains("min-width: 320px;"));
        assert!(dark_css.contains("font-family: \"Inter\", sans-serif;"));
    }

    #[test]
    fn card_header_css_scales_title_and_time_font_sizes_with_search_height() {
        let default_css =
            build_search_window_css(&theme_palette(false), SearchWindowMetrics::default(), "");
        assert!(default_css.contains(".cp-card-header-title {\n    font-size: 15.00px;"));
        assert!(default_css.contains(".cp-card-header-time {\n    font-size: 12.00px;"));
        assert!(default_css.contains("min-height: 24px;\n    font-size: 15.00px;"));

        let tall_css = build_search_window_css(
            &theme_palette(false),
            SearchWindowMetrics::from_height(420),
            "",
        );
        assert!(tall_css.contains(".cp-card-header-title {\n    font-size: 20.24px;"));
        assert!(tall_css.contains(".cp-card-header-time {\n    font-size: 16.19px;"));
        assert!(tall_css.contains("min-height: 32px;\n    font-size: 20.24px;"));
        // GTK4 translateY() only accepts CSS length units (not percentage), and composited
        // windows keep the outer window transparent so the background slides in with .cp-search-root.
        assert!(default_css.contains("transform: translateY(332px);"));
        assert!(default_css.contains("transform: translateY(0px);"));
        assert!(tall_css.contains("transform: translateY(420px);"));
        assert!(!default_css.contains("translateY(100%)"));
        assert!(default_css.contains(
            "window.cp-search-window.cp-search-window-composited {\n    background-color: transparent;\n    background-image: none;\n}"
        ));
    }

    #[test]
    fn bottom_gradient_css_contains_six_stops() {
        let css = bottom_gradient_css(ArgbColor::WHITE);
        assert!(css.contains("0%"));
        assert!(css.contains("20%"));
        assert!(css.contains("40%"));
        assert!(css.contains("60%"));
        assert!(css.contains("80%"));
        assert!(css.contains("100%"));
    }

    #[test]
    fn popover_menu_css_strips_theme_button_backgrounds_and_styles_submenus_and_swatches() {
        for is_dark in [false, true] {
            let css = build_search_window_css(
                &theme_palette(is_dark),
                SearchWindowMetrics::default(),
                "Inter",
            );
            assert!(css.contains("popover.cp-type-popover button.cp-type-menu-row"));
            assert!(css.contains("popover.cp-context-popover button.cp-context-item"));
            assert!(css.contains("button.cp-context-item.cp-submenu-open"));
            assert!(css.contains("popover.cp-context-popover button.cp-tag-swatch-btn"));
            assert!(
                css.contains("popover.cp-context-popover button.cp-tag-swatch-btn:focus-visible")
            );
            assert!(css.contains("background-image: none;"));
            assert!(css.contains("popover.cp-type-popover, popover.cp-context-popover"));
        }
    }

    #[test]
    fn tag_bar_css_matches_editable_tag_chip_and_transparent_add_pill() {
        for is_dark in [false, true] {
            let css = build_search_window_css(
                &theme_palette(is_dark),
                SearchWindowMetrics::default(),
                "",
            );
            assert!(css.contains(".cp-tag-chip"));
            assert!(css.contains(".cp-tag-chip.cp-tag-editing"));
            assert!(css.contains("button.cp-tag-add-btn"));
            assert!(css.contains(".cp-tag-inline-measure"));
            assert!(css.contains("text.cp-tag-inline-text"));
            assert!(css.contains("button.cp-tag-inline-close"));
            assert!(!css.contains("entry.cp-tag-inline-entry"));
        }
    }

    #[test]
    fn main_window_undecorated_and_settings_css_rules_present() {
        for is_dark in [false, true] {
            let css = build_search_window_css(
                &theme_palette(is_dark),
                SearchWindowMetrics::default(),
                "Inter",
            );
            assert!(css.contains("window.cp-main-window.csd"));
            assert!(css.contains(".cp-main-surface"));
            assert!(css.contains(".cp-main-outline"));
            assert!(css.contains(".cp-main-sidebar-drag"));
            assert!(css.contains("button.cp-main-close-btn"));
            assert!(css.contains("min-width: 48px;"));
            assert!(css.contains("min-height: 64px;"));
            assert!(css.contains("button.cp-tutorial-btn"));
            assert!(css.contains(".cp-theme-slider"));
            assert!(css.contains(".cp-counter"));
            assert!(css.contains("popover.cp-setting-popover"));
            assert!(css.contains("switch.cp-setting-switch"));
            assert!(css.contains("scale.cp-height-slider > trough > highlight"));
            assert!(css.contains(".cp-compact-checkbox"));
            assert!(css.contains("button.cp-remove-circle-btn"));
            assert!(css.contains("button.cp-about-logo-btn:focus-visible"));
            assert!(css.contains("button.cp-social-circle:focus-visible"));
            assert!(css.contains("button.cp-setting-row.cp-about-row"));
            assert!(css.contains(".cp-device-card"));
            assert!(css.contains("button.cp-device-card-main:focus-visible"));
            assert!(css.contains(".cp-device-platform-badge"));
            assert!(css.contains(".cp-sync-tag"));
            assert!(css.contains("button.cp-device-circle-btn"));
            assert!(css.contains("button.cp-add-device-fab"));
            assert!(css.contains(".cp-device-large-card"));
            assert!(css.contains("button.cp-store-badge-btn"));
            assert!(css.contains(".cp-incompatible-card"));
            assert!(css.contains(".cp-sync-control-card"));
            assert!(css.contains(".cp-device-info-card"));
            assert!(css.contains(".cp-pairing-page-card"));
            assert!(css.contains(".cp-devices-modal-card"));
            assert!(css.contains(".cp-pin-digit-box"));
            assert!(css.contains(".cp-token-popup-card"));
            assert!(css.contains(".cp-animated-segmented"));
            assert!(css.contains("button.cp-animated-segmented-item"));
            assert!(css.contains("image.cp-proxy-chevron.cp-expanded"));
            assert!(css.contains("button.cp-proxy-radio-row"));
            assert!(css.contains(".cp-proxy-radio-ring.cp-selected"));
            assert!(css.contains("button.cp-proxy-save-btn"));
            assert!(css.contains("button.cp-export-type-chip"));
            assert!(
                css.contains("button.cp-export-type-chip:not(.cp-selected) .cp-export-chip-icon")
            );
            assert!(
                css.contains("button.cp-export-type-chip:not(.cp-selected) .cp-export-chip-label")
            );
            assert!(css.contains("button.cp-export-type-chip.cp-export-kind-url.cp-selected"));
            assert!(css.contains(".cp-import-hero-badge"));
            assert!(css.contains("button.cp-import-browse-btn"));
            assert!(css.contains("button.cp-import-remove-btn"));
            assert!(css.contains(".cp-inline-alert"));
            assert!(css.contains(".cp-transfer-bottom-bar"));
            assert!(css.contains("progressbar.cp-transfer-progress"));
            assert!(css.contains("button.cp-transfer-action-btn"));
            assert!(css.contains("button.cp-dialog-tonal-btn"));
            assert!(css.contains(".cp-dialog-title-sm"));
            assert!(css.contains(".cp-code-text"));
            assert!(css.contains(".cp-shortcut-capture-box"));
            assert!(css.contains(".cp-ocr-lang-row"));
            assert!(css.contains("button.cp-ocr-pill-add"));
            assert!(css.contains("button.cp-ocr-pill-remove"));
            assert!(css.contains("button.cp-cli-action-btn"));
            assert!(css.contains(".cp-cli-shell-row"));
            assert!(css.contains(".cp-plugin-row"));
            assert!(css.contains(".cp-notif-entry-card"));
            assert!(css.contains(".cp-changelog-update-banner"));
            assert!(css.contains(".cp-changelog-version"));
            assert!(css.contains("button.cp-share-tile-btn"));
            assert!(css.contains("button.cp-share-tile-btn:focus-visible"));
            assert!(css.contains(".cp-share-tile-label"));
        }
    }

    #[test]
    fn settings_subpage_row_heights_account_for_gtk_content_box_padding() {
        let css = build_search_window_css(
            &theme_palette(false),
            SearchWindowMetrics::default(),
            "Inter",
        );

        let block_for = |selector: &str| -> &str {
            let start = css
                .find(selector)
                .unwrap_or_else(|| panic!("missing selector `{selector}`"));
            let open = css[start..]
                .find('{')
                .map(|i| start + i + 1)
                .expect("selector must open a CSS block");
            let close = css[open..]
                .find('}')
                .map(|i| open + i)
                .expect("CSS block must close");
            &css[open..close]
        };

        // GTK4 CSS min-height applies to the content box (excluding padding), so each rule's
        // min-height + 2 * vertical_padding must match Kotlin / macOS / Windows total min-height.
        let normal = block_for(".cp-setting-row,\nbutton.cp-setting-row {");
        assert!(normal.contains("min-height: 40px;"));
        assert!(normal.contains("padding: 10px 16px;"));

        let small = block_for(
            ".cp-setting-row.cp-setting-row-small,\nbutton.cp-setting-row.cp-setting-row-small {",
        );
        assert!(small.contains("min-height: 36px;"));
        assert!(small.contains("padding: 6px 16px;"));

        let source_exclusion = block_for(
            ".cp-setting-row.cp-source-exclusion-row,\nbutton.cp-setting-row.cp-source-exclusion-row {",
        );
        assert!(source_exclusion.contains("min-height: 28px;"));
        assert!(source_exclusion.contains("padding: 8px 16px;"));

        let theme_slider = block_for(".cp-theme-slider {");
        assert!(theme_slider.contains("min-height: 28px;"));
        assert!(theme_slider.contains("padding: 2px;"));

        let proxy_radio = block_for("button.cp-proxy-radio-row {");
        assert!(proxy_radio.contains("min-height: 20px;"));
        assert!(proxy_radio.contains("padding: 8px;"));

        let ocr_row = block_for(".cp-ocr-lang-row {");
        assert!(ocr_row.contains("min-height: 28px;"));
        assert!(ocr_row.contains("padding: 10px 16px;"));

        let cli_shell_row = block_for(".cp-cli-shell-row {");
        assert!(cli_shell_row.contains("min-height: 24px;"));
        assert!(cli_shell_row.contains("padding: 10px 16px;"));

        // .cp-plugin-row inherits padding: 10px 16px from .cp-setting-row -> 40 + 20 = 60px total.
        let plugin_row = block_for(".cp-plugin-row {");
        assert!(plugin_row.contains("min-height: 40px;"));

        // Scrollbar sliders must reset theme borders/margins (e.g. KDE Breeze 4px transparent
        // borders) so narrow min-width (5px/6px) never triggers negative GtkGizmo min-size warnings.
        let main_slider = block_for(
            ".cp-main-sidebar-scroll > scrollbar slider,\n.cp-main-content-scroll > scrollbar slider {",
        );
        assert!(main_slider.contains("border: none;"));
        assert!(main_slider.contains("margin: 0;"));
        assert!(main_slider.contains("padding: 0;"));

        let panel_slider = block_for("scrolledwindow.cp-paste-panel-scroll scrollbar slider {");
        assert!(panel_slider.contains("border: none;"));
        assert!(panel_slider.contains("margin: 0;"));
        assert!(panel_slider.contains("padding: 0;"));
    }
}
