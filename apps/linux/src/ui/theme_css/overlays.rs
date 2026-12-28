//! Bubble Editor, Color Picker, Floating Paste Panel, and Detail Dialog CSS.

use std::fmt::Write;

use super::CssTokens;

pub(super) fn append_css(out: &mut String, tokens: &CssTokens) {
    let CssTokens {
        card_bg,
        card_border,
        card_shadow,
        error,
        general_bg,
        on_primary,
        on_primary_container,
        on_secondary_container,
        on_surface,
        on_surface_subtle,
        on_surface_variant_disabled,
        outline_variant,
        paste_bg,
        primary,
        primary_container,
        scrollbar_hover,
        scrollbar_unhover,
        secondary_container,
        surface_container,
        surface_container_high,
        surface_highest,
        surface_variant,
        ..
    } = tokens;
    let _ = write!(
        out,
        r#"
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

.cp-detail-cloud-banner {{
    padding: 10px 12px;
    border-radius: 10px;
    background-color: {surface_container};
    border: 1px solid {outline_variant};
    color: {on_surface};
    font-size: 12px;
    font-weight: 500;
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
    );
}
