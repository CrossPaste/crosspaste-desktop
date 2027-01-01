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
        assert!(css.contains("popover.cp-context-popover button.cp-tag-swatch-btn:focus-visible"));
        assert!(css.contains("background-image: none;"));
        assert!(css.contains("popover.cp-type-popover, popover.cp-context-popover"));
    }
}

#[test]
fn tag_bar_css_matches_editable_tag_chip_and_transparent_add_pill() {
    for is_dark in [false, true] {
        let css =
            build_search_window_css(&theme_palette(is_dark), SearchWindowMetrics::default(), "");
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
        assert!(css.contains(".cp-badge-dot"));
        assert!(css.contains(".cp-sidebar-badge-dot {\n    transform: translate(2px, -2px);\n}"));
        assert!(css.contains(
            ".cp-sidebar-badge-dot:dir(rtl) {\n    transform: translate(-2px, -2px);\n}"
        ));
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
        assert!(css.contains(".cp-pairing-modal-card"));
        assert!(css.contains(".cp-token-device-badge"));
        assert!(css.contains(".cp-pin-digit-box"));
        assert!(css.contains(".cp-pin-caret"));
        assert!(css.contains(".cp-token-popup-card"));
        assert!(css.contains(".cp-animated-segmented"));
        assert!(css.contains("button.cp-animated-segmented-item"));
        assert!(css.contains("image.cp-proxy-chevron.cp-expanded"));
        assert!(css.contains("button.cp-proxy-radio-row"));
        assert!(css.contains(".cp-proxy-radio-ring.cp-selected"));
        assert!(css.contains("button.cp-proxy-save-btn"));
        assert!(css.contains("button.cp-export-type-chip"));
        assert!(css.contains("button.cp-export-type-chip:not(.cp-selected) .cp-export-chip-icon"));
        assert!(css.contains("button.cp-export-type-chip:not(.cp-selected) .cp-export-chip-label"));
        assert!(css.contains("button.cp-export-type-chip.cp-export-kind-url.cp-selected"));
        assert!(css.contains(".cp-import-hero-badge"));
        assert!(css.contains("button.cp-import-browse-btn"));
        assert!(css.contains("button.cp-import-remove-btn"));
        assert!(css.contains(".cp-inline-alert"));
        assert!(css.contains(".cp-transfer-bottom-bar"));
        assert!(css.contains("progressbar.cp-transfer-progress"));
        assert!(css.contains("button.cp-transfer-action-btn"));
        assert!(css.contains("button.cp-dialog-error-text-btn"));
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
