use crosspaste_ui_core as ui;

use crate::history::PasteKind;
use crate::settings::{PastePanelButtonSize, ThemeMode};

// MARK: - Shared Layout Metrics, Window Placement, Tag Palette & Web URLs

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiLayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<ui::LayoutRect> for UiLayoutRect {
    fn from(value: ui::LayoutRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

impl From<UiLayoutRect> for ui::LayoutRect {
    fn from(value: UiLayoutRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiLogicalSize {
    pub width: f64,
    pub height: f64,
}

impl From<ui::LogicalSize> for UiLogicalSize {
    fn from(value: ui::LogicalSize) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct SearchWindowLayoutMetrics {
    pub window_height: f64,
    pub top_bar_height: f64,
    pub padding: f64,
    pub card_size: f64,
    pub card_title_height: f64,
    pub card_content_height: f64,
    pub card_title_scale: f64,
    pub card_title_font_size: f64,
    pub card_time_font_size: f64,
    pub card_title_spacing: f64,
    pub card_title_editor_height: f64,
}

impl From<ui::SearchWindowLayoutMetrics> for SearchWindowLayoutMetrics {
    fn from(value: ui::SearchWindowLayoutMetrics) -> Self {
        Self {
            window_height: value.window_height,
            top_bar_height: value.top_bar_height,
            padding: value.padding,
            card_size: value.card_size,
            card_title_height: value.card_title_height,
            card_content_height: value.card_content_height,
            card_title_scale: value.card_title_scale,
            card_title_font_size: value.card_title_font_size,
            card_time_font_size: value.card_time_font_size,
            card_title_spacing: value.card_title_spacing,
            card_title_editor_height: value.card_title_editor_height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct FallbackCardHeaderIconMetrics {
    pub slot_width: f64,
    pub slot_height: f64,
    pub virtual_size: f64,
    pub leading_inset: f64,
    pub corner_radius: f64,
    pub glyph_size: f64,
    pub glyph_trailing_padding: f64,
    pub border_width: f64,
}

impl From<ui::FallbackCardHeaderIconMetrics> for FallbackCardHeaderIconMetrics {
    fn from(value: ui::FallbackCardHeaderIconMetrics) -> Self {
        Self {
            slot_width: value.slot_width,
            slot_height: value.slot_height,
            virtual_size: value.virtual_size,
            leading_inset: value.leading_inset,
            corner_radius: value.corner_radius,
            glyph_size: value.glyph_size,
            glyph_trailing_padding: value.glyph_trailing_padding,
            border_width: value.border_width,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct TopBarColumnWidths {
    pub side_width: f64,
    pub search_width: f64,
}

impl From<ui::TopBarColumnWidths> for TopBarColumnWidths {
    fn from(value: ui::TopBarColumnWidths) -> Self {
        Self {
            side_width: value.side_width,
            search_width: value.search_width,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct TagChipPaletteColors {
    pub accent_argb: u32,
    pub content_argb: u32,
    pub container_argb: u32,
    pub selected_container_argb: u32,
    pub rest_border_argb: u32,
    pub close_icon_argb: u32,
}

impl From<ui::TagChipPaletteColors> for TagChipPaletteColors {
    fn from(value: ui::TagChipPaletteColors) -> Self {
        Self {
            accent_argb: value.accent_argb,
            content_argb: value.content_argb,
            container_argb: value.container_argb,
            selected_container_argb: value.selected_container_argb,
            rest_border_argb: value.rest_border_argb,
            close_icon_argb: value.close_icon_argb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct BubblePlacementResult {
    pub rect: UiLayoutRect,
    pub tail_center_fraction: f64,
}

impl From<ui::BubblePlacementResult> for BubblePlacementResult {
    fn from(value: ui::BubblePlacementResult) -> Self {
        Self {
            rect: value.rect.into(),
            tail_center_fraction: value.tail_center_fraction,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ResolvedHtmlEditorColors {
    pub background_argb: u32,
    pub default_text_argb: u32,
}

impl From<ui::ResolvedHtmlEditorColors> for ResolvedHtmlEditorColors {
    fn from(value: ui::ResolvedHtmlEditorColors) -> Self {
        Self {
            background_argb: value.background_argb,
            default_text_argb: value.default_text_argb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct StackedWindowEntry {
    pub is_fullscreen: bool,
    pub is_ordinary: bool,
}

impl From<StackedWindowEntry> for ui::StackedWindowEntry {
    fn from(value: StackedWindowEntry) -> Self {
        Self {
            is_fullscreen: value.is_fullscreen,
            is_ordinary: value.is_ordinary,
        }
    }
}

#[uniffi::export]
pub fn clamp_search_window_height(height: f64) -> f64 {
    ui::clamp_search_window_height(height)
}

#[uniffi::export]
pub fn compute_search_window_metrics(search_window_height: f64) -> SearchWindowLayoutMetrics {
    ui::compute_search_window_metrics(search_window_height).into()
}

#[uniffi::export]
pub fn search_window_top_bar_column_widths(total_width: f64) -> TopBarColumnWidths {
    ui::search_window_top_bar_column_widths(total_width).into()
}

#[uniffi::export]
pub fn default_tag_color_for_next_sort_order(max_sort_order: i64) -> i64 {
    ui::default_tag_color_for_next_sort_order(max_sort_order)
}

#[uniffi::export]
pub fn resolve_tag_chip_palette(
    tag_color: i64,
    is_dark: bool,
    surface_argb: u32,
) -> TagChipPaletteColors {
    ui::resolve_tag_chip_palette(tag_color, is_dark, surface_argb).into()
}

#[uniffi::export]
pub fn default_paste_kind_title(kind: PasteKind) -> String {
    ui::default_paste_kind_title(kind.into()).to_owned()
}

#[uniffi::export]
pub fn main_window_clamped_logical_size(usable_height: f64) -> UiLogicalSize {
    ui::main_window_clamped_logical_size(usable_height).into()
}

#[uniffi::export]
pub fn main_window_centered_rect(usable: UiLayoutRect) -> UiLayoutRect {
    ui::main_window_centered_rect(usable.into()).into()
}

#[uniffi::export]
pub fn main_window_reclamped_rect(
    previous: UiLayoutRect,
    usable: UiLayoutRect,
    y_axis_up: bool,
) -> UiLayoutRect {
    ui::main_window_reclamped_rect(previous.into(), usable.into(), y_axis_up).into()
}

#[uniffi::export]
pub fn bubble_position_x(
    search_x: f64,
    search_width: f64,
    bubble_width: f64,
    item_center_x: Option<f64>,
) -> f64 {
    ui::bubble_position_x(search_x, search_width, bubble_width, item_center_x)
}

#[uniffi::export]
pub fn bubble_tail_center_fraction(
    search_x: f64,
    bubble_x: f64,
    bubble_width: f64,
    item_center_x: Option<f64>,
) -> f64 {
    ui::bubble_tail_center_fraction(search_x, bubble_x, bubble_width, item_center_x)
}

#[uniffi::export]
pub fn bubble_tail_clamped_center_x(
    width: f64,
    corner_radius: f64,
    tail_width: f64,
    tail_center_fraction: f64,
) -> f64 {
    ui::bubble_tail_clamped_center_x(width, corner_radius, tail_width, tail_center_fraction)
}

#[uniffi::export]
pub fn bubble_placement_y_up(
    search: UiLayoutRect,
    item_center_x: Option<f64>,
    visible_screen: Option<UiLayoutRect>,
) -> BubblePlacementResult {
    ui::bubble_placement_y_up(search.into(), item_center_x, visible_screen.map(Into::into)).into()
}

#[uniffi::export]
pub fn bubble_placement_y_down(
    search: UiLayoutRect,
    bubble_width: f64,
    bubble_height: f64,
    top_bar_height: f64,
    gap: f64,
    item_center_x: Option<f64>,
    work_area: Option<UiLayoutRect>,
) -> BubblePlacementResult {
    ui::bubble_placement_y_down(
        search.into(),
        bubble_width,
        bubble_height,
        top_bar_height,
        gap,
        item_center_x,
        work_area.map(Into::into),
    )
    .into()
}

#[uniffi::export]
pub fn is_dark_srgb_luma(argb: u32) -> bool {
    ui::is_dark_srgb_luma(argb)
}

#[uniffi::export]
pub fn resolve_html_editor_colors(
    html_background_argb: Option<i32>,
    fallback_background_argb: u32,
    scheme_background_argb: u32,
    scheme_on_background_argb: u32,
    is_theme_dark: bool,
    composite_translucent: bool,
    use_wcag_luminance: bool,
) -> ResolvedHtmlEditorColors {
    ui::resolve_html_editor_colors(
        html_background_argb,
        fallback_background_argb,
        scheme_background_argb,
        scheme_on_background_argb,
        is_theme_dark,
        composite_translucent,
        use_wcag_luminance,
    )
    .into()
}

#[uniffi::export]
pub fn paste_panel_button_size(setting: PastePanelButtonSize) -> f64 {
    ui::paste_panel_button_size(setting.into())
}

#[uniffi::export]
pub fn paste_panel_default_button_rect(
    usable: UiLayoutRect,
    button_size: f64,
    edge_inset: f64,
    clamp_to_usable: bool,
) -> UiLayoutRect {
    ui::paste_panel_default_button_rect(usable.into(), button_size, edge_inset, clamp_to_usable)
        .into()
}

#[uniffi::export]
pub fn paste_panel_resized_button_rect(
    current: UiLayoutRect,
    new_size: f64,
    y_axis_up: bool,
) -> UiLayoutRect {
    ui::paste_panel_resized_button_rect(current.into(), new_size, y_axis_up).into()
}

#[uniffi::export]
pub fn paste_panel_rect_beside(
    button: UiLayoutRect,
    usable: UiLayoutRect,
    panel_width: f64,
    panel_height: f64,
    gap: f64,
    y_axis_up: bool,
) -> UiLayoutRect {
    ui::paste_panel_rect_beside(
        button.into(),
        usable.into(),
        panel_width,
        panel_height,
        gap,
        y_axis_up,
    )
    .into()
}

#[uniffi::export]
pub fn is_rect_center_on_any_display(rect: UiLayoutRect, displays: Vec<UiLayoutRect>) -> bool {
    let core_displays: Vec<ui::LayoutRect> = displays.into_iter().map(Into::into).collect();
    ui::is_rect_center_on_any_display(rect.into(), &core_displays)
}

#[uniffi::export]
pub fn is_fullscreen_window_on_top(windows_front_to_back: Vec<StackedWindowEntry>) -> bool {
    let core_windows: Vec<ui::StackedWindowEntry> =
        windows_front_to_back.into_iter().map(Into::into).collect();
    ui::is_fullscreen_window_on_top(&core_windows)
}

#[uniffi::export]
pub fn collapse_whitespace(input: String) -> String {
    ui::collapse_whitespace(&input)
}

#[uniffi::export]
pub fn format_paste_panel_row_title(
    title: Option<String>,
    preview: String,
    is_loading: bool,
    localized_type_name: String,
) -> String {
    ui::format_paste_panel_row_title(title.as_deref(), &preview, is_loading, &localized_type_name)
}

#[uniffi::export]
pub fn crosspaste_web_url(locale_code: String, path: String) -> String {
    ui::crosspaste_web_url(&locale_code, &path)
}

#[uniffi::export]
pub fn crosspaste_faq_url(locale_code: String) -> String {
    ui::crosspaste_faq_url(&locale_code)
}

#[uniffi::export]
pub fn crosspaste_download_url(locale_code: String) -> String {
    ui::crosspaste_download_url(&locale_code)
}

#[uniffi::export]
pub fn crosspaste_tutorial_url(locale_code: String) -> String {
    ui::crosspaste_tutorial_url(&locale_code)
}

#[uniffi::export]
pub fn crosspaste_cloud_subscription_url(locale_code: String) -> Option<String> {
    ui::crosspaste_cloud_subscription_url(&locale_code)
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiScrollbarMetrics {
    pub is_scrollable: bool,
    pub max_scroll_offset: f64,
    pub thumb_length: f64,
    pub thumb_offset: f64,
}

impl From<ui::ScrollbarMetrics> for UiScrollbarMetrics {
    fn from(m: ui::ScrollbarMetrics) -> Self {
        Self {
            is_scrollable: m.is_scrollable,
            max_scroll_offset: m.max_scroll_offset,
            thumb_length: m.thumb_length,
            thumb_offset: m.thumb_offset,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiSegmentedIndicatorGeometry {
    pub offset_x: f64,
    pub width: f64,
    pub height: f64,
}

impl From<ui::SegmentedIndicatorGeometry> for UiSegmentedIndicatorGeometry {
    fn from(g: ui::SegmentedIndicatorGeometry) -> Self {
        Self {
            offset_x: g.offset_x,
            width: g.width,
            height: g.height,
        }
    }
}

#[uniffi::export]
pub fn compute_scrollbar_metrics(
    content_offset: f64,
    viewport_length: f64,
    content_length: f64,
    track_length: f64,
    min_thumb_length: f64,
) -> UiScrollbarMetrics {
    ui::compute_scrollbar_metrics(
        content_offset,
        viewport_length,
        content_length,
        track_length,
        min_thumb_length,
    )
    .into()
}

#[uniffi::export]
pub fn scrollbar_content_offset_for_thumb(
    thumb_offset: f64,
    thumb_length: f64,
    track_length: f64,
    max_scroll_offset: f64,
) -> f64 {
    ui::scrollbar_content_offset_for_thumb(
        thumb_offset,
        thumb_length,
        track_length,
        max_scroll_offset,
    )
}

#[uniffi::export]
pub fn scrollbar_should_show_thumb(
    is_scrollable: bool,
    auto_hide: bool,
    is_temporarily_visible: bool,
    is_hovered: bool,
    is_dragging: bool,
) -> bool {
    ui::scrollbar_should_show_thumb(
        is_scrollable,
        auto_hide,
        is_temporarily_visible,
        is_hovered,
        is_dragging,
    )
}

#[uniffi::export]
pub fn vertical_scrollbar_wheel_step_dip(viewport_height: f64) -> f64 {
    ui::vertical_scrollbar_wheel_step_dip(viewport_height)
}

#[uniffi::export]
pub fn clamp_segmented_index(index: i32, count: u32) -> i32 {
    ui::clamp_segmented_index(index, count)
}

#[uniffi::export]
pub fn compute_segmented_indicator_geometry(
    item_widths: Vec<f64>,
    selected_index: i32,
    track_height: f64,
) -> Option<UiSegmentedIndicatorGeometry> {
    ui::compute_segmented_indicator_geometry(&item_widths, selected_index, track_height)
        .map(Into::into)
}

#[uniffi::export]
pub fn theme_mode_slider_index(mode: ThemeMode) -> i32 {
    ui::theme_mode_slider_index(mode.into())
}

#[uniffi::export]
pub fn compute_fallback_header_icon_metrics(
    card_title_height: f64,
) -> FallbackCardHeaderIconMetrics {
    ui::compute_fallback_header_icon_metrics(card_title_height).into()
}

#[uniffi::export]
pub fn theme_mode_slider_thumb_offset_x(mode: ThemeMode) -> f64 {
    ui::theme_mode_slider_thumb_offset_x(mode.into())
}
