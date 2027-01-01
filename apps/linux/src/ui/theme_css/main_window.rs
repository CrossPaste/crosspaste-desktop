//! Main Window shell, Sidebar, Settings pages, and Import/Export Transfer CSS.

use std::fmt::Write;

use super::CssTokens;

pub(super) fn append_css(out: &mut String, tokens: &CssTokens) {
    let CssTokens {
        card_bg,
        card_border,
        content_bg,
        error,
        error_bg,
        error_fg,
        export_chip_kind_css,
        info_bg,
        info_color,
        info_fg,
        menu_bg,
        menu_border,
        menu_hover_bg,
        menu_shadow,
        on_error,
        on_primary,
        on_primary_container,
        on_secondary_container,
        on_surface,
        on_surface_variant,
        outline,
        outline_variant,
        primary,
        primary_container,
        scrollbar_hover,
        scrollbar_unhover,
        secondary_container,
        section_title,
        sidebar_bg,
        success_bg,
        success_color,
        success_fg,
        surface,
        surface_container,
        surface_container_high,
        surface_highest,
        warning_bg,
        warning_color,
        warning_fg,
        ..
    } = tokens;
    let _ = write!(
        out,
        r#"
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

.cp-sidebar-badge-dot {{
    transform: translate(2px, -2px);
}}

.cp-sidebar-badge-dot:dir(rtl) {{
    transform: translate(-2px, -2px);
}}

.cp-section-header {{
    color: {section_title};
    font-size: 14px;
    font-weight: 600;
}}

.cp-section-info-badge {{
    min-width: 20px;
    min-height: 20px;
    border-radius: 999px;
    background-color: transparent;
    color: {section_title};
    opacity: 0.75;
    transition: background-color 110ms ease, opacity 110ms ease;
}}

.cp-section-info-badge:hover {{
    background-color: {menu_hover_bg};
    opacity: 1.0;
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
 * Cloud Account Avatar, Storage Bar & Management Controls
 * ============================================================================ */

.cp-account-avatar-circle {{
    min-width: 26px;
    min-height: 26px;
    border-radius: 999px;
    background-color: {primary_container};
    color: {on_primary_container};
}}

.cp-account-avatar-circle.cp-active {{
    border: 1.5px solid {primary};
}}

.cp-account-avatar-lbl {{
    color: {on_primary_container};
    font-size: 12px;
    font-weight: 600;
}}

.cp-account-device-badge {{
    min-width: 32px;
    min-height: 32px;
    border-radius: 8px;
    background-color: {surface_container};
    color: {on_surface_variant};
}}

progressbar.cp-account-storage-bar {{
    min-height: 6px;
}}

progressbar.cp-account-storage-bar > trough {{
    min-height: 6px;
    border-radius: 999px;
    background-image: none;
    background-color: alpha({outline_variant}, 0.45);
    border: none;
    box-shadow: none;
}}

progressbar.cp-account-storage-bar > trough > progress {{
    min-height: 6px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    border: none;
}}

button.cp-account-remove-btn {{
    min-height: 28px;
    padding: 0 8px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    color: {error};
    font-size: 12px;
    font-weight: 500;
}}

button.cp-account-remove-btn:hover {{
    background-image: none;
    background-color: alpha({error}, 0.08);
}}

button.cp-account-remove-btn:disabled {{
    color: alpha({on_surface_variant}, 0.45);
}}

button.cp-account-action-row {{
    min-height: 44px;
    padding: 10px 16px;
    border-radius: 0;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    color: {on_surface};
    font-size: 14px;
    font-weight: 500;
}}

button.cp-account-action-row:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.05);
}}

button.cp-account-action-row.cp-destructive {{
    color: {error};
}}

button.cp-account-action-row.cp-destructive:hover {{
    background-image: none;
    background-color: alpha({error}, 0.06);
}}

button.cp-account-action-row:disabled {{
    opacity: 0.45;
}}

/* ============================================================================
 * CrossMouse Top Manual-Close Lightweight Notice & Discovery Banner Card
 * ============================================================================ */

.cp-crossmouse-notice {{
    padding: 14px;
    border-radius: 12px;
    background-color: {card_bg};
    border: 1px solid {outline_variant};
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.22);
}}

.cp-crossmouse-notice.cp-owned {{
    border-color: alpha({primary}, 0.32);
}}

.cp-crossmouse-notice-title {{
    color: {on_surface};
    font-size: 13px;
    font-weight: 600;
}}

.cp-crossmouse-notice-desc {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

button.cp-crossmouse-notice-close {{
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    color: {on_surface_variant};
}}

button.cp-crossmouse-notice-close:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.08);
    color: {on_surface};
}}

button.cp-crossmouse-notice-cta {{
    min-height: 26px;
    padding: 4px 12px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    font-size: 12px;
    font-weight: 600;
}}

button.cp-crossmouse-notice-cta:hover {{
    opacity: 0.92;
}}

.cp-crossmouse-banner {{
    padding: 16px;
    border-radius: 16px;
    background-color: {card_bg};
    border: 1px solid {card_border};
}}

.cp-crossmouse-banner.cp-owned {{
    background-color: {primary_container};
    border-color: alpha({primary}, 0.28);
}}

.cp-crossmouse-banner-title {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 600;
}}

.cp-crossmouse-banner.cp-owned .cp-crossmouse-banner-title {{
    color: {on_primary_container};
}}

.cp-crossmouse-banner-desc {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

.cp-crossmouse-banner.cp-owned .cp-crossmouse-banner-desc {{
    color: alpha({on_primary_container}, 0.85);
}}

button.cp-crossmouse-dismiss-btn {{
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    color: {on_surface_variant};
}}

.cp-crossmouse-banner.cp-owned button.cp-crossmouse-dismiss-btn {{
    color: alpha({on_primary_container}, 0.75);
}}

button.cp-crossmouse-dismiss-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.08);
}}

.cp-official-plugin-version {{
    color: {on_surface_variant};
    font-size: 11.5px;
    font-weight: 500;
}}

.cp-official-plugin-version.cp-update-accent {{
    color: {primary};
}}

.cp-official-plugin-progress-text {{
    color: {on_surface_variant};
    font-size: 11.5px;
}}

.cp-official-plugin-progress trough {{
    min-height: 4px;
    border-radius: 2px;
    background-color: alpha({on_surface}, 0.12);
}}

.cp-official-plugin-progress progress {{
    min-height: 4px;
    border-radius: 2px;
    background-color: {primary};
}}

button.cp-plugin-update-pill {{
    padding: 4px 10px;
    min-height: 24px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    font-size: 11.5px;
    font-weight: 600;
}}

button.cp-plugin-update-pill:hover {{
    background-image: none;
    opacity: 0.92;
}}

"#
    );
}
