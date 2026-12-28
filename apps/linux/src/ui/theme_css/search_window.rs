//! Search Window, Top Bar, Tag Bar, Paste Cards, Popovers, and Scrollbar CSS.

use std::fmt::Write;

use super::CssTokens;

pub(super) fn append_css(out: &mut String, tokens: &CssTokens) {
    let CssTokens {
        app_bg,
        app_bg_half,
        card_hover_border,
        card_shadow,
        card_size,
        card_time_font_px,
        card_title_entry_min_h,
        card_title_font_px,
        card_title_h,
        error,
        error_bg,
        error_fg,
        font_rule,
        general_bg,
        general_fg,
        important,
        info_bg,
        info_fg,
        keycap_bg,
        light_border,
        menu_active_bg,
        menu_bg,
        menu_border,
        menu_hover_bg,
        menu_sep,
        menu_shadow,
        on_error,
        on_important,
        on_primary,
        on_primary_container,
        on_secondary_container,
        on_surface,
        on_surface_muted,
        on_surface_subtle,
        on_surface_variant,
        outline_variant,
        paste_bg,
        primary,
        primary_container,
        progress_fill,
        progress_track,
        scrollbar_strip_active,
        scrollbar_strip_idle,
        search_field_bg,
        secondary_container,
        shimmer_hi,
        shimmer_lo,
        success_bg,
        success_fg,
        surface_bright,
        surface_highest,
        top_bg,
        top_fg,
        top_fg_sub,
        warning_bg,
        warning_fg,
        window_height,
        ..
    } = tokens;
    let _ = write!(
        out,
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
    opacity: 1.0;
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

.cp-card-fallback-badge {{
    padding: 0;
    border: none;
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

button.cp-cloud-original-btn {{
    min-height: 22px;
    min-width: 0;
    padding: 3px 8px;
    border-radius: 999px;
    background-image: none;
    background-color: rgba(0, 0, 0, 0.66);
    color: #FFFFFF;
    border: 1px solid rgba(255, 255, 255, 0.18);
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.25);
    outline: none;
    font-size: 11px;
    font-weight: 600;
    transition: background-color 120ms ease;
}}

button.cp-cloud-original-btn:hover {{
    background-image: none;
    background-color: rgba(0, 0, 0, 0.82);
}}

button.cp-cloud-original-btn:disabled {{
    opacity: 0.90;
}}

progressbar.cp-cloud-original-progress {{
    min-height: 3px;
    min-width: 48px;
}}

progressbar.cp-cloud-original-progress > trough {{
    min-height: 3px;
    border-radius: 999px;
    background-image: none;
    background-color: rgba(255, 255, 255, 0.28);
    border: none;
}}

progressbar.cp-cloud-original-progress > trough > progress {{
    min-height: 3px;
    border-radius: 999px;
    background-image: none;
    background-color: #FFFFFF;
    border: none;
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

"#
    );
}
