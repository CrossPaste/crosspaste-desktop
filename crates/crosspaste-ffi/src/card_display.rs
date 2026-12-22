use crosspaste_ui_core as ui;

use crate::editor::RichTextDocument;
use crate::history::PasteKind;
use crate::layout::UiLogicalSize;

// MARK: - Shared Card Display, Media Strategy, Formatting & Preview Helpers

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UiSmartImageContentScale {
    FillWidth,
    Crop,
    Fit,
}

impl From<ui::SmartImageContentScale> for UiSmartImageContentScale {
    fn from(value: ui::SmartImageContentScale) -> Self {
        match value {
            ui::SmartImageContentScale::FillWidth => Self::FillWidth,
            ui::SmartImageContentScale::Crop => Self::Crop,
            ui::SmartImageContentScale::Fit => Self::Fit,
        }
    }
}

impl From<UiSmartImageContentScale> for ui::SmartImageContentScale {
    fn from(value: UiSmartImageContentScale) -> Self {
        match value {
            UiSmartImageContentScale::FillWidth => Self::FillWidth,
            UiSmartImageContentScale::Crop => Self::Crop,
            UiSmartImageContentScale::Fit => Self::Fit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UiSmartImageAlignment {
    TopCenter,
    Center,
}

impl From<ui::SmartImageAlignment> for UiSmartImageAlignment {
    fn from(value: ui::SmartImageAlignment) -> Self {
        match value {
            ui::SmartImageAlignment::TopCenter => Self::TopCenter,
            ui::SmartImageAlignment::Center => Self::Center,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiSmartImageDisplayResult {
    pub content_scale: UiSmartImageContentScale,
    pub alignment: UiSmartImageAlignment,
}

impl From<ui::SmartImageDisplayResult> for UiSmartImageDisplayResult {
    fn from(value: ui::SmartImageDisplayResult) -> Self {
        Self {
            content_scale: value.content_scale.into(),
            alignment: value.alignment.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiSmartImageStrategyConfig {
    pub long_screenshot_threshold: f64,
    pub long_screenshot_min_height: f64,
    pub aspect_ratio_difference_threshold: f64,
}

impl From<UiSmartImageStrategyConfig> for ui::SmartImageDisplayStrategy {
    fn from(value: UiSmartImageStrategyConfig) -> Self {
        Self {
            long_screenshot_threshold: value.long_screenshot_threshold,
            long_screenshot_min_height: value.long_screenshot_min_height,
            aspect_ratio_difference_threshold: value.aspect_ratio_difference_threshold,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiSvgDimensions {
    pub width: i32,
    pub height: i32,
}

impl From<ui::SvgDimensions> for UiSvgDimensions {
    fn from(value: ui::SvgDimensions) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiAnimatedFrameSamplingPlan {
    pub kept_frame_indices: Vec<i32>,
    pub merged_frame_delays_ms: Vec<i32>,
}

impl From<ui::AnimatedFrameSamplingPlan> for UiAnimatedFrameSamplingPlan {
    fn from(value: ui::AnimatedFrameSamplingPlan) -> Self {
        Self {
            kept_frame_indices: value.kept_frame_indices,
            merged_frame_delays_ms: value.merged_frame_delays_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiLongScreenshotTopSlicePlan {
    pub scaled_width: u32,
    pub scaled_height: u32,
    pub needs_scaling: bool,
    pub bounds_x: u32,
    pub bounds_y: u32,
    pub slice_width: u32,
    pub slice_height: u32,
}

impl From<ui::LongScreenshotTopSlicePlan> for UiLongScreenshotTopSlicePlan {
    fn from(value: ui::LongScreenshotTopSlicePlan) -> Self {
        Self {
            scaled_width: value.scaled_width,
            scaled_height: value.scaled_height,
            needs_scaling: value.needs_scaling,
            bounds_x: value.bounds_x,
            bounds_y: value.bounds_y,
            slice_width: value.slice_width,
            slice_height: value.slice_height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiDecodedTransformSizes {
    pub transform_scaled_width: u32,
    pub transform_scaled_height: u32,
    pub output_oriented_width: i32,
    pub output_oriented_height: i32,
    pub needs_scaling: bool,
}

impl From<ui::DecodedTransformSizes> for UiDecodedTransformSizes {
    fn from(value: ui::DecodedTransformSizes) -> Self {
        Self {
            transform_scaled_width: value.transform_scaled_width,
            transform_scaled_height: value.transform_scaled_height,
            output_oriented_width: value.output_oriented_width,
            output_oriented_height: value.output_oriented_height,
            needs_scaling: value.needs_scaling,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiFileCardDisplayInfo {
    pub title: Option<String>,
    pub subtitle: String,
}

impl From<ui::FileCardDisplayInfo> for UiFileCardDisplayInfo {
    fn from(value: ui::FileCardDisplayInfo) -> Self {
        Self {
            title: value.title,
            subtitle: value.subtitle,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UiTitleEditDecision {
    Revert,
    Unchanged { title: String },
    Commit { title: String },
}

impl From<ui::TitleEditDecision> for UiTitleEditDecision {
    fn from(value: ui::TitleEditDecision) -> Self {
        match value {
            ui::TitleEditDecision::Revert => Self::Revert,
            ui::TitleEditDecision::Unchanged { title } => Self::Unchanged { title },
            ui::TitleEditDecision::Commit { title } => Self::Commit { title },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiPasteDetailLayoutMetrics {
    pub width: f64,
    pub max_height: f64,
    pub image_preview_max_width: f64,
    pub image_preview_max_height: f64,
    pub color_swatch_height: f64,
}

impl From<ui::PasteDetailLayoutMetrics> for UiPasteDetailLayoutMetrics {
    fn from(value: ui::PasteDetailLayoutMetrics) -> Self {
        Self {
            width: value.width,
            max_height: value.max_height,
            image_preview_max_width: value.image_preview_max_width,
            image_preview_max_height: value.image_preview_max_height,
            color_swatch_height: value.color_swatch_height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiCardDragPreviewSize {
    pub width: i32,
    pub height: i32,
}

impl From<ui::CardDragPreviewSize> for UiCardDragPreviewSize {
    fn from(value: ui::CardDragPreviewSize) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiCardDragAnchorPoint {
    pub x: f64,
    pub y: f64,
}

impl From<ui::CardDragAnchorPoint> for UiCardDragAnchorPoint {
    fn from(value: ui::CardDragAnchorPoint) -> Self {
        Self {
            x: value.x,
            y: value.y,
        }
    }
}

#[uniffi::export]
pub fn smart_image_card_decode_max_cap() -> u32 {
    ui::SMART_IMAGE_CARD_DECODE_MAX_CAP
}

#[uniffi::export]
pub fn smart_image_min_top_slice_target_px() -> u32 {
    ui::SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX
}

#[uniffi::export]
pub fn smart_image_is_long_screenshot(
    strategy: UiSmartImageStrategyConfig,
    src_width: f64,
    src_height: f64,
) -> bool {
    ui::SmartImageDisplayStrategy::from(strategy).is_long_screenshot(src_width, src_height)
}

#[uniffi::export]
pub fn smart_image_compute(
    strategy: UiSmartImageStrategyConfig,
    src_width: f64,
    src_height: f64,
    dst_width: f64,
    dst_height: f64,
) -> UiSmartImageDisplayResult {
    ui::SmartImageDisplayStrategy::from(strategy)
        .compute(src_width, src_height, dst_width, dst_height)
        .into()
}

#[uniffi::export]
pub fn smart_image_compute_request_size(
    strategy: UiSmartImageStrategyConfig,
    src_width: f64,
    src_height: f64,
    dst_width: f64,
    dst_height: f64,
) -> UiLogicalSize {
    ui::SmartImageDisplayStrategy::from(strategy)
        .compute_request_size(src_width, src_height, dst_width, dst_height)
        .into()
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn smart_image_compute_long_screenshot_top_slice_plan(
    strategy: UiSmartImageStrategyConfig,
    raw_width: u32,
    raw_height: u32,
    oriented_width: u32,
    oriented_height: u32,
    is_normal_exif_orientation: bool,
    target_width_px: u32,
    target_height_px: u32,
    max_dim_cap_px: u32,
    max_scaled_height: u32,
) -> Option<UiLongScreenshotTopSlicePlan> {
    ui::SmartImageDisplayStrategy::from(strategy)
        .compute_long_screenshot_top_slice_plan(
            raw_width,
            raw_height,
            oriented_width,
            oriented_height,
            is_normal_exif_orientation,
            target_width_px,
            target_height_px,
            max_dim_cap_px,
            max_scaled_height,
        )
        .map(Into::into)
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn smart_image_compute_decode_max_pixel_size(
    strategy: UiSmartImageStrategyConfig,
    src_width: Option<f64>,
    src_height: Option<f64>,
    target_width_px: f64,
    target_height_px: f64,
    max_cap: u32,
    unknown_source_scale: f64,
    unknown_source_min_px: f64,
) -> u32 {
    ui::SmartImageDisplayStrategy::from(strategy).compute_decode_max_pixel_size(
        src_width,
        src_height,
        target_width_px,
        target_height_px,
        max_cap,
        unknown_source_scale,
        unknown_source_min_px,
    )
}

#[uniffi::export]
pub fn smart_image_compute_rendered_size(
    bitmap_width: f64,
    bitmap_height: f64,
    dst_width: f64,
    dst_height: f64,
    scale_mode: UiSmartImageContentScale,
) -> UiLogicalSize {
    ui::SmartImageDisplayStrategy::compute_rendered_size(
        bitmap_width,
        bitmap_height,
        dst_width,
        dst_height,
        scale_mode.into(),
    )
    .into()
}

#[uniffi::export]
pub fn format_card_bytes(bytes: i64) -> String {
    ui::format_card_bytes(bytes)
}

#[uniffi::export]
pub fn is_video_file_path(path: String) -> bool {
    ui::is_video_file_path(&path)
}

#[uniffi::export]
pub fn is_previewable_image_path(path: String) -> bool {
    ui::is_previewable_image_path(&path)
}

#[uniffi::export]
pub fn is_previewable_media_path(path: String) -> bool {
    ui::is_previewable_media_path(&path)
}

#[uniffi::export]
pub fn should_open_image_card_directly(
    path: String,
    file_count: u32,
    is_regular_file: bool,
) -> bool {
    ui::should_open_image_card_directly(&path, file_count, is_regular_file)
}

#[uniffi::export]
pub fn should_open_file_card_directly(
    path: String,
    file_count: u32,
    is_regular_file: bool,
) -> bool {
    ui::should_open_file_card_directly(&path, file_count, is_regular_file)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UiLocalFileProbe {
    Missing,
    RegularFile,
    NonRegularOrDirectory,
}

impl From<UiLocalFileProbe> for ui::LocalFileProbe {
    fn from(value: UiLocalFileProbe) -> Self {
        match value {
            UiLocalFileProbe::Missing => Self::Missing,
            UiLocalFileProbe::RegularFile => Self::RegularFile,
            UiLocalFileProbe::NonRegularOrDirectory => Self::NonRegularOrDirectory,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UiCardOpenDecision {
    OpenBubbleEditor { paste_id: i64 },
    OpenColorPicker { paste_id: i64, initial_argb: i32 },
    OpenRtfExternal { paste_id: i64 },
    OpenUrl { url: String },
    InvalidUrl { raw: String },
    OpenFileDirect { path: String },
    RevealFile { path: String },
    FileNotFound,
    OpenDetail { paste_id: i64 },
}

impl From<ui::CardOpenDecision> for UiCardOpenDecision {
    fn from(value: ui::CardOpenDecision) -> Self {
        match value {
            ui::CardOpenDecision::OpenBubbleEditor { paste_id } => {
                Self::OpenBubbleEditor { paste_id }
            }
            ui::CardOpenDecision::OpenColorPicker {
                paste_id,
                initial_argb,
            } => Self::OpenColorPicker {
                paste_id,
                initial_argb,
            },
            ui::CardOpenDecision::OpenRtfExternal { paste_id } => {
                Self::OpenRtfExternal { paste_id }
            }
            ui::CardOpenDecision::OpenUrl { url } => Self::OpenUrl { url },
            ui::CardOpenDecision::InvalidUrl { raw } => Self::InvalidUrl { raw },
            ui::CardOpenDecision::OpenFileDirect { path } => Self::OpenFileDirect { path },
            ui::CardOpenDecision::RevealFile { path } => Self::RevealFile { path },
            ui::CardOpenDecision::FileNotFound => Self::FileNotFound,
            ui::CardOpenDecision::OpenDetail { paste_id } => Self::OpenDetail { paste_id },
        }
    }
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn resolve_card_open_decision(
    paste_id: i64,
    kind: PasteKind,
    color_argb: Option<i32>,
    url_raw: Option<String>,
    url_preview: String,
    primary_file_path: Option<String>,
    file_count: u32,
    local_probe: UiLocalFileProbe,
) -> UiCardOpenDecision {
    ui::resolve_card_open_decision(
        paste_id,
        kind.into(),
        color_argb,
        url_raw.as_deref(),
        &url_preview,
        primary_file_path.as_deref(),
        file_count,
        local_probe.into(),
    )
    .into()
}

#[uniffi::export]
pub fn is_svg_file_path(path: String) -> bool {
    ui::is_svg_file_path(&path)
}

#[uniffi::export]
pub fn image_format_label(raw_extension: Option<String>) -> Option<String> {
    ui::image_format_label(raw_extension.as_deref())
}

#[uniffi::export]
pub fn image_resolution_label(width: Option<i32>, height: Option<i32>) -> Option<String> {
    ui::image_resolution_label(width, height)
}

#[uniffi::export]
pub fn image_file_size_label(bytes: i64) -> Option<String> {
    ui::image_file_size_label(bytes)
}

#[uniffi::export]
pub fn build_image_metadata_chips(
    file_format: Option<String>,
    pixel_width: Option<i32>,
    pixel_height: Option<i32>,
    file_size_bytes: i64,
) -> Vec<String> {
    ui::build_image_metadata_chips(
        file_format.as_deref(),
        pixel_width,
        pixel_height,
        file_size_bytes,
    )
}

#[uniffi::export]
pub fn build_image_info_labels(
    external_folder_label: Option<String>,
    file_format: Option<String>,
    pixel_width: Option<i32>,
    pixel_height: Option<i32>,
    file_size_bytes: i64,
) -> Vec<String> {
    ui::build_image_info_labels(
        external_folder_label.as_deref(),
        file_format.as_deref(),
        pixel_width,
        pixel_height,
        file_size_bytes,
    )
}

#[uniffi::export]
pub fn count_badge_label(count: u32) -> String {
    ui::count_badge_label(count)
}

#[uniffi::export]
pub fn resolve_text_card_font_size(card_content_height: f64) -> f64 {
    ui::resolve_text_card_font_size(card_content_height)
}

#[uniffi::export]
pub fn parse_svg_dimensions(header_text: String) -> Option<UiSvgDimensions> {
    ui::parse_svg_dimensions(&header_text).map(Into::into)
}

#[uniffi::export]
pub fn clamp_animation_frame_delay_ms(raw_delay_ms: i32) -> i32 {
    ui::clamp_animation_frame_delay_ms(raw_delay_ms)
}

#[uniffi::export]
pub fn clamp_min_animation_frame_delay_ms(raw_delay_ms: Option<i32>) -> i32 {
    ui::clamp_min_animation_frame_delay_ms(raw_delay_ms)
}

#[uniffi::export]
pub fn build_animated_frame_sampling_plan(
    frame_delays_ms: Vec<i32>,
    max_kept_frames: u32,
) -> UiAnimatedFrameSamplingPlan {
    ui::build_animated_frame_sampling_plan(&frame_delays_ms, max_kept_frames).into()
}

#[uniffi::export]
pub fn compute_exif_transform_sizes(
    raw_width: i32,
    raw_height: i32,
    oriented_width: i32,
    oriented_height: i32,
    max_pixel_size: i32,
) -> UiDecodedTransformSizes {
    ui::compute_exif_transform_sizes(
        raw_width,
        raw_height,
        oriented_width,
        oriented_height,
        max_pixel_size,
    )
    .into()
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn resolve_file_card_display_info(
    file_count: u32,
    primary_file_name: Option<String>,
    primary_file_path: Option<String>,
    preview: String,
    in_folder_label: Option<String>,
    fallback_size_bytes: i64,
    is_directory: Option<bool>,
    metadata_file_size_bytes: Option<i64>,
    folder_label: String,
) -> UiFileCardDisplayInfo {
    ui::resolve_file_card_display_info(
        file_count,
        primary_file_name.as_deref(),
        primary_file_path.as_deref(),
        &preview,
        in_folder_label.as_deref(),
        fallback_size_bytes,
        is_directory,
        metadata_file_size_bytes,
        &folder_label,
    )
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiTextPreviewLimits {
    pub card_rich_text_max_lines: u32,
    pub card_rich_text_max_chars: u32,
    pub detail_text_preview_max_chars: u32,
    pub display_label_max_chars: u32,
    pub detail_url_label_max_chars: u32,
    pub url_ellipsis_max_input_chars: u32,
}

impl From<ui::UiTextPreviewLimits> for UiTextPreviewLimits {
    fn from(value: ui::UiTextPreviewLimits) -> Self {
        Self {
            card_rich_text_max_lines: value.card_rich_text_max_lines,
            card_rich_text_max_chars: value.card_rich_text_max_chars,
            detail_text_preview_max_chars: value.detail_text_preview_max_chars,
            display_label_max_chars: value.display_label_max_chars,
            detail_url_label_max_chars: value.detail_url_label_max_chars,
            url_ellipsis_max_input_chars: value.url_ellipsis_max_input_chars,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiBoundedDisplayText {
    pub text: String,
    pub was_truncated: bool,
}

impl From<ui::BoundedDisplayText> for UiBoundedDisplayText {
    fn from(value: ui::BoundedDisplayText) -> Self {
        Self {
            text: value.text,
            was_truncated: value.was_truncated,
        }
    }
}

#[uniffi::export]
pub fn ui_text_preview_limits() -> UiTextPreviewLimits {
    ui::ui_text_preview_limits().into()
}

#[uniffi::export]
pub fn sanitize_bounded_display_text(input: String, max_chars: u32) -> UiBoundedDisplayText {
    ui::sanitize_bounded_display_text(&input, max_chars as usize).into()
}

#[uniffi::export]
pub fn clamp_url_input_for_ellipsis(url: String, max_chars: u32) -> String {
    ui::clamp_url_input_for_ellipsis(&url, max_chars as usize)
}

#[uniffi::export]
pub fn remove_url_scheme(url: String) -> String {
    ui::remove_url_scheme(&url)
}

#[uniffi::export]
pub fn decide_title_edit(original_title: String, edited_text: String) -> UiTitleEditDecision {
    ui::decide_title_edit(&original_title, &edited_text).into()
}

#[uniffi::export]
pub fn compute_paste_detail_layout_metrics(
    host_width: f64,
    host_height: f64,
) -> UiPasteDetailLayoutMetrics {
    ui::compute_paste_detail_layout_metrics(host_width, host_height).into()
}

#[uniffi::export]
pub fn compute_card_drag_preview_size(
    card_width: f64,
    card_height: f64,
) -> Option<UiCardDragPreviewSize> {
    ui::compute_card_drag_preview_size(card_width, card_height).map(Into::into)
}

#[uniffi::export]
pub fn compute_card_drag_anchor_point(
    grab_x: f64,
    grab_y: f64,
    card_width: f64,
    card_height: f64,
    bitmap_width: i32,
    bitmap_height: i32,
) -> UiCardDragAnchorPoint {
    ui::compute_card_drag_anchor_point(
        grab_x,
        grab_y,
        card_width,
        card_height,
        bitmap_width,
        bitmap_height,
    )
    .into()
}

#[uniffi::export]
pub fn compute_rich_text_preview_digest(html: Option<String>, rtf: Option<String>) -> String {
    ui::compute_rich_text_preview_digest(html.as_deref(), rtf.as_deref())
}

#[uniffi::export]
pub fn compute_rich_text_preview_cache_key(
    card_id: i64,
    size_bytes: i64,
    html: Option<String>,
    rtf: Option<String>,
) -> String {
    ui::compute_rich_text_preview_cache_key(card_id, size_bytes, html.as_deref(), rtf.as_deref())
}

#[uniffi::export]
pub fn truncate_rich_text_for_preview(
    document: RichTextDocument,
    max_lines: u32,
    max_chars: u32,
) -> RichTextDocument {
    let core_doc: ui::RichTextDocument = document.into();
    ui::truncate_rich_text_for_preview(&core_doc, max_lines as usize, max_chars as usize).into()
}

#[uniffi::export]
pub fn parse_html_preview(
    html: String,
    max_lines: u32,
    max_chars: u32,
) -> Option<RichTextDocument> {
    ui::parse_html_preview(&html, max_lines as usize, max_chars as usize).map(Into::into)
}

#[uniffi::export]
pub fn parse_rtf_to_rich_text(rtf: String) -> Option<RichTextDocument> {
    ui::parse_rtf_to_rich_text(&rtf).map(Into::into)
}

#[uniffi::export]
pub fn rtf_has_explicit_font_table(rtf: String) -> bool {
    ui::rtf_has_explicit_font_table(&rtf)
}

#[uniffi::export]
pub fn inject_rtf_default_font_size(rtf: String, font_size: f64) -> String {
    ui::inject_rtf_default_font_size(&rtf, font_size)
}

#[uniffi::export]
pub fn truncate_rtf_for_preview(
    rtf: String,
    max_lines: u32,
    max_chars: u32,
    max_bytes: u32,
) -> Option<String> {
    ui::truncate_rtf_for_preview(
        &rtf,
        max_lines as usize,
        max_chars as usize,
        max_bytes as usize,
    )
}
