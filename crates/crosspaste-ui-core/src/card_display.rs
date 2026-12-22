//! Shared stateless card display, formatting, media strategy, URL/file/image metadata,
//! drag geometry, and rich-text preview helpers across macOS, Windows, and Linux.
//!
//! Consolidated from macOS (`CardDisplayParity.swift`, `ImageCardPreview.swift`,
//! `CardMediaHelpers.swift`, `ColorFormatting.swift`), Windows (`CardDisplayParity.cs`,
//! `CardDragPayload.cs`), and Linux (`card_helpers.rs`) per `docs/rewrite/ui-patterns.md`
//! (Phase 1 / Step 1D). All behavior matches the Kotlin source of truth in
//! `~/crosspaste-desktop` 1:1.

use std::borrow::Cow;
use std::collections::HashMap;

use crosspaste_core::codec;
use crosspaste_core::file_utils::format_bytes;
use encoding_rs::Encoding;
use icu_segmenter::GraphemeClusterSegmenter;
use unicode_width::UnicodeWidthStr;

use crate::layout_metrics::LogicalSize;
use crate::rich_text::{
    RichTextDocument, RichTextParagraph, RichTextRun, RichTextStyle, parse_html_to_rich_text,
};

// =============================================================================
// SmartImageDisplayStrategy (1:1 Kotlin `SmartImageDisplayStrategy.kt`)
// =============================================================================

pub const SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_THRESHOLD: f64 = 3.0;
pub const SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_MIN_HEIGHT: f64 = 2000.0;
pub const SMART_IMAGE_DEFAULT_ASPECT_RATIO_DIFF_THRESHOLD: f64 = 0.3;
/// Unified static image card decode dimension cap (`2048 px`) shared across macOS, Windows, and Linux.
pub const SMART_IMAGE_CARD_DECODE_MAX_CAP: u32 = 2048;
pub const SMART_IMAGE_DEFAULT_DECODE_MAX_CAP: u32 = SMART_IMAGE_CARD_DECODE_MAX_CAP;
/// Minimum target edge (`64 px`) used when clamping long-screenshot top-slice targets.
pub const SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX: u32 = 64;

/// Scaling rule chosen by [`SmartImageDisplayStrategy::compute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartImageContentScale {
    /// Fill container width, anchored at top-center (tall long screenshots).
    FillWidth,
    /// Center-crop filling the entire container when aspect ratios are similar.
    Crop,
    /// Aspect-fit centered inside the container when aspect ratios diverge.
    Fit,
}

/// Alignment rule chosen by [`SmartImageDisplayStrategy::compute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartImageAlignment {
    TopCenter,
    Center,
}

/// Combined scaling and alignment decision returned by [`SmartImageDisplayStrategy::compute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmartImageDisplayResult {
    pub content_scale: SmartImageContentScale,
    pub alignment: SmartImageAlignment,
}

/// Draw rectangle `(x, y, width, height)` inside a destination box (top-left origin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmartImageDrawRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Scale + top-band crop plan for tall [`SmartImageContentScale::FillWidth`] long screenshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LongScreenshotTopSlicePlan {
    pub scaled_width: u32,
    pub scaled_height: u32,
    pub needs_scaling: bool,
    pub bounds_x: u32,
    pub bounds_y: u32,
    pub slice_width: u32,
    pub slice_height: u32,
}

/// Exact 1:1 port of Kotlin `SmartImageDisplayStrategy.kt`:
/// 1. Long screenshots (`height / width > 3.0` and `height > 2000`): `FillWidth + TopCenter`.
/// 2. Similar aspect ratios (`|scaleX - scaleY| / max(scaleX, scaleY) < 0.3`): `Crop + Center`.
/// 3. Disparate aspect ratios (`>= 0.3`): `Fit + Center`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmartImageDisplayStrategy {
    pub long_screenshot_threshold: f64,
    pub long_screenshot_min_height: f64,
    pub aspect_ratio_difference_threshold: f64,
}

impl Default for SmartImageDisplayStrategy {
    fn default() -> Self {
        Self {
            long_screenshot_threshold: SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_THRESHOLD,
            long_screenshot_min_height: SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_MIN_HEIGHT,
            aspect_ratio_difference_threshold: SMART_IMAGE_DEFAULT_ASPECT_RATIO_DIFF_THRESHOLD,
        }
    }
}

impl SmartImageDisplayStrategy {
    /// Returns `true` when source dimensions qualify as a long vertical screenshot.
    pub fn is_long_screenshot(self, src_width: f64, src_height: f64) -> bool {
        src_width.is_finite()
            && src_height.is_finite()
            && src_width > 0.0
            && src_height > 0.0
            && (src_height / src_width) > self.long_screenshot_threshold
            && src_height > self.long_screenshot_min_height
    }

    /// Computes scaling mode and alignment for `(src_width, src_height)` inside `(dst_width, dst_height)`.
    pub fn compute(
        self,
        src_width: f64,
        src_height: f64,
        dst_width: f64,
        dst_height: f64,
    ) -> SmartImageDisplayResult {
        if !src_width.is_finite()
            || !src_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || src_width <= 0.0
            || src_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return SmartImageDisplayResult {
                content_scale: SmartImageContentScale::Fit,
                alignment: SmartImageAlignment::Center,
            };
        }

        if self.is_long_screenshot(src_width, src_height) {
            return SmartImageDisplayResult {
                content_scale: SmartImageContentScale::FillWidth,
                alignment: SmartImageAlignment::TopCenter,
            };
        }

        let scale_x = dst_width / src_width;
        let scale_y = dst_height / src_height;
        let max_scale = scale_x.max(scale_y);
        if max_scale <= 0.0 {
            return SmartImageDisplayResult {
                content_scale: SmartImageContentScale::Fit,
                alignment: SmartImageAlignment::Center,
            };
        }

        let ratio_diff = (scale_x - scale_y).abs() / max_scale;
        if ratio_diff < self.aspect_ratio_difference_threshold {
            SmartImageDisplayResult {
                content_scale: SmartImageContentScale::Crop,
                alignment: SmartImageAlignment::Center,
            }
        } else {
            SmartImageDisplayResult {
                content_scale: SmartImageContentScale::Fit,
                alignment: SmartImageAlignment::Center,
            }
        }
    }

    /// Computes target request dimensions under [`Self::compute`] (`FillWidth`, `Crop`, or `Fit`),
    /// clamped to at least `1.0` per axis.
    pub fn compute_request_size(
        self,
        src_width: f64,
        src_height: f64,
        dst_width: f64,
        dst_height: f64,
    ) -> LogicalSize {
        if !src_width.is_finite()
            || !src_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || src_width <= 0.0
            || src_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return LogicalSize {
                width: if dst_width.is_finite() {
                    dst_width.max(1.0)
                } else {
                    1.0
                },
                height: if dst_height.is_finite() {
                    dst_height.max(1.0)
                } else {
                    1.0
                },
            };
        }

        let scale = match self
            .compute(src_width, src_height, dst_width, dst_height)
            .content_scale
        {
            SmartImageContentScale::FillWidth => dst_width / src_width,
            SmartImageContentScale::Crop => (dst_width / src_width).max(dst_height / src_height),
            SmartImageContentScale::Fit => (dst_width / src_width).min(dst_height / src_height),
        };

        LogicalSize {
            width: (src_width * scale).max(1.0),
            height: (src_height * scale).max(1.0),
        }
    }

    /// Computes the maximum pixel edge for thumbnail decoding under `self`, including long
    /// screenshots (`FillWidth`), without upscaling past native pixels or exceeding `max_cap`.
    ///
    /// When source dimensions are unknown, falls back to
    /// `ceil(max(max(target_width_px, target_height_px) * unknown_source_scale, unknown_source_min_px))`
    /// clamped to `[1, max_cap]`.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_decode_max_pixel_size(
        self,
        src_width: Option<f64>,
        src_height: Option<f64>,
        target_width_px: f64,
        target_height_px: f64,
        max_cap: u32,
        unknown_source_scale: f64,
        unknown_source_min_px: f64,
    ) -> u32 {
        let safe_cap = max_cap.max(1);
        let safe_target_w = if target_width_px.is_finite() {
            target_width_px.max(0.0)
        } else {
            0.0
        };
        let safe_target_h = if target_height_px.is_finite() {
            target_height_px.max(0.0)
        } else {
            0.0
        };

        let (Some(sw), Some(sh)) = (src_width, src_height) else {
            let target_max = safe_target_w.max(safe_target_h);
            let scale = if unknown_source_scale.is_finite() && unknown_source_scale > 0.0 {
                unknown_source_scale
            } else {
                1.0
            };
            let floor = if unknown_source_min_px.is_finite() && unknown_source_min_px > 0.0 {
                unknown_source_min_px
            } else {
                1.0
            };
            let desired = (target_max * scale).max(floor).ceil();
            return (desired.min(f64::from(safe_cap)) as u32).max(1);
        };

        if !sw.is_finite() || !sh.is_finite() || sw <= 0.0 || sh <= 0.0 {
            let target_max = safe_target_w.max(safe_target_h);
            let scale = if unknown_source_scale.is_finite() && unknown_source_scale > 0.0 {
                unknown_source_scale
            } else {
                1.0
            };
            let floor = if unknown_source_min_px.is_finite() && unknown_source_min_px > 0.0 {
                unknown_source_min_px
            } else {
                1.0
            };
            let desired = (target_max * scale).max(floor).ceil();
            return (desired.min(f64::from(safe_cap)) as u32).max(1);
        }

        let req = self.compute_request_size(sw, sh, safe_target_w, safe_target_h);
        let desired_edge = req.width.max(req.height);
        let native_max = sw.max(sh);
        let bounded = desired_edge.min(native_max).min(f64::from(safe_cap));
        (bounded.ceil() as u32).max(1)
    }

    /// Computes a scale + top-slice crop plan for tall [`SmartImageContentScale::FillWidth`] long
    /// screenshots so card previews decode only the visible top band at crisp display width
    /// instead of allocating a multi-megapixel full-height texture or blurring down to a narrow
    /// width under a max-edge cap.
    ///
    /// Returns `None` for non-long-screenshots, uncropped/detail requests (`target_width_px == 0`
    /// or `target_height_px == 0`), EXIF-rotated raw inputs where pre-rotation bounds do not align
    /// with oriented top coordinates, or images whose scaled height already fits within the slice.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_long_screenshot_top_slice_plan(
        self,
        raw_width: u32,
        raw_height: u32,
        oriented_width: u32,
        oriented_height: u32,
        is_normal_exif_orientation: bool,
        target_width_px: u32,
        target_height_px: u32,
        max_dim_cap_px: u32,
        max_scaled_height: u32,
    ) -> Option<LongScreenshotTopSlicePlan> {
        if !is_normal_exif_orientation
            || raw_width == 0
            || raw_height == 0
            || raw_width != oriented_width
            || raw_height != oriented_height
            || target_width_px == 0
            || target_height_px == 0
            || max_dim_cap_px == 0
            || max_scaled_height == 0
        {
            return None;
        }

        if !self.is_long_screenshot(f64::from(oriented_width), f64::from(oriented_height)) {
            return None;
        }

        let min_target_px = SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX.min(max_dim_cap_px);
        let clamped_target_w = target_width_px.clamp(min_target_px, max_dim_cap_px);
        let clamped_target_h = target_height_px.clamp(min_target_px, max_dim_cap_px);

        let mut scaled_w = oriented_width
            .min(clamped_target_w)
            .clamp(1, max_dim_cap_px);
        let max_scaled_h_u64 = u64::from(max_scaled_height);
        let compute_scaled_h = |w: u32| -> u64 {
            let raw =
                (f64::from(oriented_height) * f64::from(w) / f64::from(oriented_width)).round();
            if !raw.is_finite() || raw <= 1.0 {
                1
            } else {
                (raw as u64).max(1)
            }
        };

        let mut scaled_h = compute_scaled_h(scaled_w);
        if scaled_h > max_scaled_h_u64 {
            let floored_w = (f64::from(max_scaled_height) * f64::from(oriented_width)
                / f64::from(oriented_height))
            .floor();
            scaled_w = if floored_w.is_finite() && floored_w >= 1.0 {
                (floored_w as u32).clamp(1, max_dim_cap_px)
            } else {
                1
            };
            scaled_h = compute_scaled_h(scaled_w).min(max_scaled_h_u64);
        }

        let max_slice_h = clamped_target_h.max(clamped_target_w);
        if scaled_h <= u64::from(max_slice_h) {
            return None;
        }

        let scaled_h_u32 = scaled_h as u32;
        let slice_height = scaled_h_u32.min(max_slice_h);
        let needs_scaling = scaled_w != raw_width || scaled_h_u32 != raw_height;
        Some(LongScreenshotTopSlicePlan {
            scaled_width: scaled_w,
            scaled_height: scaled_h_u32,
            needs_scaling,
            bounds_x: 0,
            bounds_y: 0,
            slice_width: scaled_w,
            slice_height,
        })
    }

    /// Computes bounded integer decode dimensions `(width, height)` that never upscale beyond
    /// source dimensions (used by Linux raster decode cache).
    pub fn compute_bounded_decode_size(
        self,
        src_width: f64,
        src_height: f64,
        dst_width: f64,
        dst_height: f64,
    ) -> (u32, u32) {
        if !src_width.is_finite()
            || !src_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || src_width <= 0.0
            || src_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return (
                dst_width.max(1.0).round() as u32,
                dst_height.max(1.0).round() as u32,
            );
        }
        let scale = match self
            .compute(src_width, src_height, dst_width, dst_height)
            .content_scale
        {
            SmartImageContentScale::FillWidth => dst_width / src_width,
            SmartImageContentScale::Crop => (dst_width / src_width).max(dst_height / src_height),
            SmartImageContentScale::Fit => (dst_width / src_width).min(dst_height / src_height),
        };
        let clamped_scale = scale.min(1.0);
        let out_w = (src_width * clamped_scale).round().max(1.0) as u32;
        let out_h = (src_height * clamped_scale).round().max(1.0) as u32;
        (out_w, out_h)
    }

    /// Computes the rendered frame size for `bitmap` inside `dst` under `scale_mode`.
    pub fn compute_rendered_size(
        bitmap_width: f64,
        bitmap_height: f64,
        dst_width: f64,
        dst_height: f64,
        scale_mode: SmartImageContentScale,
    ) -> LogicalSize {
        if !bitmap_width.is_finite()
            || !bitmap_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || bitmap_width <= 0.0
            || bitmap_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return LogicalSize {
                width: 0.0,
                height: 0.0,
            };
        }
        let scale = match scale_mode {
            SmartImageContentScale::FillWidth => dst_width / bitmap_width,
            SmartImageContentScale::Crop => {
                (dst_width / bitmap_width).max(dst_height / bitmap_height)
            }
            SmartImageContentScale::Fit => {
                (dst_width / bitmap_width).min(dst_height / bitmap_height)
            }
        };
        LogicalSize {
            width: bitmap_width * scale,
            height: bitmap_height * scale,
        }
    }

    /// Computes the `(x, y, width, height)` placement inside `(dst_width, dst_height)` (top-left origin).
    pub fn compute_draw_rect(
        self,
        src_width: f64,
        src_height: f64,
        dst_width: f64,
        dst_height: f64,
    ) -> SmartImageDrawRect {
        if !src_width.is_finite()
            || !src_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || src_width <= 0.0
            || src_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return SmartImageDrawRect {
                x: 0.0,
                y: 0.0,
                width: dst_width,
                height: dst_height,
            };
        }
        let result = self.compute(src_width, src_height, dst_width, dst_height);
        let size = Self::compute_rendered_size(
            src_width,
            src_height,
            dst_width,
            dst_height,
            result.content_scale,
        );
        match result.alignment {
            SmartImageAlignment::TopCenter => SmartImageDrawRect {
                x: 0.0,
                y: 0.0,
                width: dst_width,
                height: size.height,
            },
            SmartImageAlignment::Center => SmartImageDrawRect {
                x: (dst_width - size.width) / 2.0,
                y: (dst_height - size.height) / 2.0,
                width: size.width,
                height: size.height,
            },
        }
    }
}

// =============================================================================
// Image, Video & File Display Helpers (Kotlin `FileUtils`, `OkioPathExtension`, `ImageSidePreviewView`)
// =============================================================================

pub const TRANSPARENT_CHECKER_SQUARE_SIZE: f64 = 5.0;
pub const TRANSPARENT_CHECKER_LIGHT_ARGB: u32 = 0xFFFF_FFFF;
pub const TRANSPARENT_CHECKER_GRAY_ARGB: u32 = 0xFFE2_E2E2;
pub const MIN_ANIMATION_FRAME_DELAY_MS: i32 = 20;
pub const DEFAULT_ANIMATION_FRAME_DELAY_MS: i32 = 100;

/// Exact Kotlin `ImageInfoLabel.kt` + `AppUIFont.imageResolutionTextStyle` visual tokens.
pub const IMAGE_INFO_LABEL_FONT_SIZE: f64 = 12.0;
pub const IMAGE_INFO_LABEL_CORNER_RADIUS: f64 = 6.0;
pub const IMAGE_INFO_LABEL_HORIZONTAL_PADDING: f64 = 8.0;
pub const IMAGE_INFO_LABEL_VERTICAL_PADDING: f64 = 4.0;
pub const IMAGE_INFO_LABEL_BACKGROUND_ARGB: u32 = 0x8000_0000;
pub const IMAGE_INFO_LABEL_TEXT_ALPHA: f64 = 0.90;
pub const IMAGE_INFO_LABEL_BOTTOM_MARGIN: f64 = 12.0;
pub const IMAGE_INFO_LABEL_CHIP_SPACING: f64 = 4.0;
pub const IMAGE_INFO_LABEL_CHARACTER_SPACING: i32 = 42;

/// Video file extensions matching Kotlin `OkioPathExtension.kt` (`videoExtensions`) plus common
/// Windows container extensions, intentionally omitting `.ts` (TypeScript source) while keeping
/// `.mts` and `.m2ts`.
pub const VIDEO_EXTENSIONS: [&str; 19] = [
    "mp4", "mkv", "mov", "avi", "wmv", "webm", "m4v", "flv", "3gp", "3g2", "mpg", "mpeg", "mts",
    "m2ts", "vob", "ogv", "asf", "rm", "rmvb",
];

/// Raster image extensions previewable directly by default OS apps across macOS, Windows, and
/// Linux. Intentionally excludes `.svg` because opening untrusted SVG files can run active content.
pub const PREVIEWABLE_IMAGE_EXTENSIONS: [&str; 12] = [
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tif", "tiff", "heic", "heif", "avif",
];

/// Filesystem metadata classification reported by the native shell for a card's primary path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalFileProbe {
    Missing,
    RegularFile,
    NonRegularOrDirectory,
}

/// Shared cross-platform decision for opening a clipboard card from search/context actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardOpenDecision {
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

/// Formats a byte count for paste card metadata matching Kotlin `FileUtils.formatBytes`:
/// binary 1024-based units (`B`, `KB`, `MB`, `GB`, `TB`), truncated to 1 decimal place without
/// trailing `.0`, returning `""` for `bytes <= 0`.
pub fn format_card_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return String::new();
    }
    format_bytes(bytes)
}

/// Extracts the file extension (without leading `.`) from either Unix (`/`) or Windows (`\`) paths.
fn extract_path_extension(path: &str) -> Option<&str> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let dot_idx = file_name.rfind('.')?;
    let ext = &file_name[dot_idx + 1..];
    if ext.is_empty() { None } else { Some(ext) }
}

/// Extracts the last path component from either Unix (`/`) or Windows (`\`) paths, trimming
/// trailing path separators.
fn extract_path_file_name(path: &str) -> Option<&str> {
    let stripped = path.trim_end_matches(['/', '\\']);
    if stripped.is_empty() {
        return None;
    }
    let name = stripped.rsplit(['/', '\\']).next().unwrap_or(stripped);
    if name.trim().is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Returns `true` when `path` has a recognized video extension (intentionally excluding `.ts`).
pub fn is_video_file_path(path: &str) -> bool {
    let Some(ext) = extract_path_extension(path) else {
        return false;
    };
    VIDEO_EXTENSIONS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

/// Returns `true` when `path` has a previewable raster image extension (excluding `.svg`).
pub fn is_previewable_image_path(path: &str) -> bool {
    let Some(ext) = extract_path_extension(path) else {
        return false;
    };
    PREVIEWABLE_IMAGE_EXTENSIONS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

/// Returns `true` when `path` is previewable directly as a raster image or video.
pub fn is_previewable_media_path(path: &str) -> bool {
    is_previewable_image_path(path) || is_video_file_path(path)
}

/// Whether opening an `Image` card should launch the file directly instead of revealing it.
pub fn should_open_image_card_directly(path: &str, file_count: u32, is_regular_file: bool) -> bool {
    is_regular_file && file_count <= 1 && is_previewable_image_path(path)
}

/// Whether opening a `File` card should launch the file directly instead of revealing it.
pub fn should_open_file_card_directly(path: &str, file_count: u32, is_regular_file: bool) -> bool {
    is_regular_file && file_count <= 1 && is_previewable_media_path(path)
}

/// Resolves the shared card open action for all native desktop shells from card metadata and the
/// shell's non-symlink filesystem probe (`lstat` / `symlink_metadata` / `FileAttributes.ReparsePoint`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_card_open_decision(
    paste_id: i64,
    kind: crate::PasteKind,
    color_argb: Option<i32>,
    url_raw: Option<&str>,
    url_preview: &str,
    primary_file_path: Option<&str>,
    file_count: u32,
    local_probe: LocalFileProbe,
) -> CardOpenDecision {
    match kind {
        crate::PasteKind::Text | crate::PasteKind::Html => {
            CardOpenDecision::OpenBubbleEditor { paste_id }
        }
        crate::PasteKind::Color => CardOpenDecision::OpenColorPicker {
            paste_id,
            initial_argb: color_argb.unwrap_or(0xFF80_8080_u32 as i32),
        },
        crate::PasteKind::Rtf => CardOpenDecision::OpenRtfExternal { paste_id },
        crate::PasteKind::Url => {
            let raw = url_raw.unwrap_or(url_preview);
            match crate::extensions::normalize_external_url(raw) {
                Some(url) => CardOpenDecision::OpenUrl { url },
                None => CardOpenDecision::InvalidUrl {
                    raw: raw.to_owned(),
                },
            }
        }
        crate::PasteKind::Image | crate::PasteKind::File => {
            let Some(path) = primary_file_path.filter(|p| !p.trim().is_empty()) else {
                return CardOpenDecision::FileNotFound;
            };
            if local_probe == LocalFileProbe::Missing {
                return CardOpenDecision::FileNotFound;
            }
            let is_regular = local_probe == LocalFileProbe::RegularFile;
            let open_direct = if kind == crate::PasteKind::Image {
                should_open_image_card_directly(path, file_count, is_regular)
            } else {
                should_open_file_card_directly(path, file_count, is_regular)
            };
            if open_direct {
                CardOpenDecision::OpenFileDirect {
                    path: path.to_owned(),
                }
            } else {
                CardOpenDecision::RevealFile {
                    path: path.to_owned(),
                }
            }
        }
        crate::PasteKind::Unknown => CardOpenDecision::OpenDetail { paste_id },
    }
}

/// Returns `true` when `path` ends with `.svg` (case-insensitive).
pub fn is_svg_file_path(path: &str) -> bool {
    extract_path_extension(path).is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

/// Returns `true` for extensions treated as animated images by lightweight decoders (`gif` / `webp`).
pub fn is_animated_image_path(path: &str) -> bool {
    extract_path_extension(path)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gif") || ext.eq_ignore_ascii_case("webp"))
}

/// Normalizes a raw image format / extension string (e.g., `".png"`, `" jpeg "`) to uppercase
/// (`"PNG"`, `"JPEG"`), or `None` when blank.
pub fn image_format_label(raw_extension: Option<&str>) -> Option<String> {
    let raw = raw_extension?;
    let trimmed = raw.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_ascii_uppercase())
    }
}

/// Uppercase display format label extracted from an image file path (e.g. `"/a/b.png"` -> `"PNG"`).
pub fn image_format_label_from_path(path: &str) -> Option<String> {
    image_format_label(extract_path_extension(path))
}

/// Formats pixel resolution as `"{width} × {height}"` when both dimensions are positive.
pub fn image_resolution_label(width: Option<i32>, height: Option<i32>) -> Option<String> {
    match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some(format!("{w} × {h}")),
        _ => None,
    }
}

/// Formats a positive byte count for image info chips, or `None` for non-positive counts.
pub fn image_file_size_label(bytes: i64) -> Option<String> {
    let formatted = format_card_bytes(bytes);
    if formatted.is_empty() {
        None
    } else {
        Some(formatted)
    }
}

/// Builds the centered `FlowRow` metadata chips (`[format, resolution, size]`) shown below any
/// optional `in_folder` pill row, matching Kotlin `ImageSidePreviewView.kt`.
pub fn build_image_metadata_chips(
    file_format: Option<&str>,
    pixel_width: Option<i32>,
    pixel_height: Option<i32>,
    file_size_bytes: i64,
) -> Vec<String> {
    let mut chips = Vec::with_capacity(3);
    if let Some(fmt) = image_format_label(file_format) {
        chips.push(fmt);
    }
    if let Some(res) = image_resolution_label(pixel_width, pixel_height) {
        chips.push(res);
    }
    if let Some(size) = image_file_size_label(file_size_bytes) {
        chips.push(size);
    }
    chips
}

/// Builds the full list of image info labels (`[external_folder_label?, format?, resolution?, size?]`).
pub fn build_image_info_labels(
    external_folder_label: Option<&str>,
    file_format: Option<&str>,
    pixel_width: Option<i32>,
    pixel_height: Option<i32>,
    file_size_bytes: i64,
) -> Vec<String> {
    let mut labels = Vec::with_capacity(4);
    if let Some(folder) = external_folder_label
        && !folder.trim().is_empty()
    {
        labels.push(folder.trim().to_owned());
    }
    labels.extend(build_image_metadata_chips(
        file_format,
        pixel_width,
        pixel_height,
        file_size_bytes,
    ));
    labels
}

/// Formats a count badge label capped at `"99+"` (matching Kotlin `ImageCountBadge` / Material 3 `Badge`).
pub fn count_badge_label(count: u32) -> String {
    if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

/// Formats the count badge text (`"2"`..`"99"`, `"99+"`) or `None` when `count <= 1`.
pub fn format_count_badge(count: u32) -> Option<String> {
    (count > 1).then(|| count_badge_label(count))
}

/// Adapts text card font size within Kotlin `AppUIFont.previewAutoSize` (`15..16 sp`) when the
/// Search Window is configured to a compact height.
pub fn resolve_text_card_font_size(card_content_height: f64) -> f64 {
    if card_content_height < 155.0 {
        15.0
    } else {
        16.0
    }
}

// =============================================================================
// SVG Root Dimension Parser
// =============================================================================

/// Parsed positive integer dimensions from an `<svg>` root element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SvgDimensions {
    pub width: i32,
    pub height: i32,
}

/// Lightweight `<svg>` root header parser for `width`/`height` or `viewBox` dimensions.
///
/// Matches macOS `ImageMetadataCache.parseSVGDimensions` and Windows
/// `ImageCardDisplayHelper.ParseSvgDimensions` without requiring a regex engine.
pub fn parse_svg_dimensions(header_text: &str) -> Option<SvgDimensions> {
    if header_text.trim().is_empty() {
        return None;
    }

    let svg_start = find_ascii_case_insensitive(header_text, "<svg")?;
    let after_start = &header_text[svg_start..];
    let svg_end = after_start.find('>')?;
    let tag = &after_start[..=svg_end];

    if let (Some(w_raw), Some(h_raw)) = (
        extract_svg_attr(tag, "width"),
        extract_svg_attr(tag, "height"),
    ) && let (Some(w), Some(h)) = (parse_svg_length_px(w_raw), parse_svg_length_px(h_raw))
    {
        return Some(SvgDimensions {
            width: w,
            height: h,
        });
    }

    if let Some(vb_raw) = extract_svg_attr(tag, "viewBox")
        && let Some((w, h)) = parse_svg_viewbox(vb_raw)
    {
        return Some(SvgDimensions {
            width: w,
            height: h,
        });
    }

    None
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    for i in 0..=(h.len() - n.len()) {
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
    }
    None
}

fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b':'
}

fn extract_svg_attr<'a>(tag: &'a str, attr_name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let name_bytes = attr_name.as_bytes();
    let mut i = 4; // skip "<svg"
    while i + name_bytes.len() <= bytes.len() {
        // Check word boundary before attribute name so `stroke-width` never matches `width`.
        let prev_ok = i == 0 || !is_word_char(bytes[i - 1]);
        if prev_ok && bytes[i..i + name_bytes.len()].eq_ignore_ascii_case(name_bytes) {
            let mut j = i + name_bytes.len();
            // Ensure attribute name ended cleanly before whitespace or '='.
            if j < bytes.len() && is_word_char(bytes[j]) {
                i += 1;
                continue;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    let val_start = j + 1;
                    if let Some(rel_end) = bytes[val_start..].iter().position(|&b| b == quote) {
                        return Some(&tag[val_start..val_start + rel_end]);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_positive_dimension(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Only allow unsigned decimal digits with optional single fractional dot.
    let mut seen_dot = false;
    let mut seen_digit = false;
    for &b in trimmed.as_bytes() {
        if b.is_ascii_digit() {
            seen_digit = true;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
        } else {
            return None;
        }
    }
    if !seen_digit {
        return None;
    }
    let val: f64 = trimmed.parse().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    let rounded = val.round();
    if !(1.0..=(i32::MAX as f64)).contains(&rounded) {
        return None;
    }
    Some(rounded as i32)
}

fn parse_svg_length_px(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let without_px = if bytes.len() >= 2 && bytes[bytes.len() - 2..].eq_ignore_ascii_case(b"px") {
        &trimmed[..trimmed.len() - 2]
    } else {
        trimmed
    };
    parse_positive_dimension(without_px)
}

fn parse_svg_viewbox(raw: &str) -> Option<(i32, i32)> {
    let tokens: Vec<&str> = raw
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .collect();
    if tokens.len() != 4 {
        return None;
    }
    // Validate min-x and min-y are valid signed numbers.
    let min_x: f64 = tokens[0].parse().ok()?;
    let min_y: f64 = tokens[1].parse().ok()?;
    if !min_x.is_finite() || !min_y.is_finite() {
        return None;
    }
    let w = parse_positive_dimension(tokens[2])?;
    let h = parse_positive_dimension(tokens[3])?;
    Some((w, h))
}

// =============================================================================
// Animation Frame Delay, Sampling Plan & EXIF Transform Helpers
// =============================================================================

/// Clamps an animated image frame delay in milliseconds, matching Kotlin/Windows's 20 ms floor
/// and 100 ms default when metadata reports 0 or negative delay.
pub fn clamp_animation_frame_delay_ms(raw_delay_ms: i32) -> i32 {
    if raw_delay_ms <= 0 {
        DEFAULT_ANIMATION_FRAME_DELAY_MS
    } else {
        raw_delay_ms.max(MIN_ANIMATION_FRAME_DELAY_MS)
    }
}

/// Clamps an optional animated image frame delay to at least `20 ms` (matching Kotlin
/// `SkiaAnimatedImageView.kt` / macOS `AnimatedImageFrameDecoder.clampedFrameDurationMs`).
pub fn clamp_min_animation_frame_delay_ms(raw_delay_ms: Option<i32>) -> i32 {
    raw_delay_ms
        .unwrap_or(MIN_ANIMATION_FRAME_DELAY_MS)
        .max(MIN_ANIMATION_FRAME_DELAY_MS)
}

/// Bounded frame-sampling plan preserving total animation loop duration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimatedFrameSamplingPlan {
    pub kept_frame_indices: Vec<i32>,
    pub merged_frame_delays_ms: Vec<i32>,
}

/// Builds a bounded frame-sampling plan covering `0..frame_delays_ms.len()`.
///
/// When all frames fit within `max_kept_frames`, every frame is kept verbatim with clamped delays.
/// Otherwise `max_kept_frames` evenly spaced frames (always including `0` and `len - 1`) are
/// retained and skipped frames' clamped delays are merged into their preceding kept frame so total
/// loop duration matches the original animation exactly.
pub fn build_animated_frame_sampling_plan(
    frame_delays_ms: &[i32],
    max_kept_frames: u32,
) -> AnimatedFrameSamplingPlan {
    let count = frame_delays_ms.len();
    let max_kept = max_kept_frames as usize;
    if count == 0 || max_kept == 0 {
        return AnimatedFrameSamplingPlan {
            kept_frame_indices: Vec::new(),
            merged_frame_delays_ms: Vec::new(),
        };
    }

    if count <= max_kept {
        let indices = (0..count).map(|i| i as i32).collect();
        let delays = frame_delays_ms
            .iter()
            .map(|&d| clamp_animation_frame_delay_ms(d))
            .collect();
        return AnimatedFrameSamplingPlan {
            kept_frame_indices: indices,
            merged_frame_delays_ms: delays,
        };
    }

    if max_kept == 1 {
        let total_ms: i64 = frame_delays_ms
            .iter()
            .map(|&d| i64::from(clamp_animation_frame_delay_ms(d)))
            .sum();
        return AnimatedFrameSamplingPlan {
            kept_frame_indices: vec![0],
            merged_frame_delays_ms: vec![total_ms.min(i64::from(i32::MAX)) as i32],
        };
    }

    let mut indices = Vec::with_capacity(max_kept);
    for slot in 0..max_kept {
        let idx = ((slot as u64) * ((count - 1) as u64) / ((max_kept - 1) as u64)) as usize;
        indices.push(idx as i32);
    }

    let mut delays = Vec::with_capacity(max_kept);
    for slot in 0..max_kept {
        let start = indices[slot] as usize;
        let end_exclusive = if slot + 1 < max_kept {
            indices[slot + 1] as usize
        } else {
            count
        };
        let mut sum_ms: i64 = 0;
        for &raw in &frame_delays_ms[start..end_exclusive] {
            sum_ms += i64::from(clamp_animation_frame_delay_ms(raw));
        }
        delays.push(sum_ms.min(i64::from(i32::MAX)) as i32);
    }

    AnimatedFrameSamplingPlan {
        kept_frame_indices: indices,
        merged_frame_delays_ms: delays,
    }
}

/// Pre-rotation transform scaling and post-rotation oriented output dimensions for EXIF-aware decoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedTransformSizes {
    pub transform_scaled_width: u32,
    pub transform_scaled_height: u32,
    pub output_oriented_width: i32,
    pub output_oriented_height: i32,
    pub needs_scaling: bool,
}

/// Computes pre-rotation scaled transform dimensions and post-rotation oriented output dimensions
/// (for decoders such as WinRT `BitmapDecoder` that apply scaling BEFORE EXIF orientation rotation).
pub fn compute_exif_transform_sizes(
    raw_width: i32,
    raw_height: i32,
    oriented_width: i32,
    oriented_height: i32,
    max_pixel_size: i32,
) -> DecodedTransformSizes {
    let safe_raw_w = raw_width.max(1);
    let safe_raw_h = raw_height.max(1);
    let safe_oriented_w = oriented_width.max(1);
    let safe_oriented_h = oriented_height.max(1);
    let swapped = safe_raw_w != safe_oriented_w || safe_raw_h != safe_oriented_h;

    let max_dim = safe_raw_w.max(safe_raw_h);
    if max_pixel_size > 0 && max_dim > max_pixel_size {
        let scale = f64::from(max_pixel_size) / f64::from(max_dim);
        let scaled_raw_w = (f64::from(safe_raw_w) * scale).round().max(1.0) as i32;
        let scaled_raw_h = (f64::from(safe_raw_h) * scale).round().max(1.0) as i32;
        let (out_w, out_h) = if swapped {
            (scaled_raw_h, scaled_raw_w)
        } else {
            (scaled_raw_w, scaled_raw_h)
        };
        return DecodedTransformSizes {
            transform_scaled_width: scaled_raw_w as u32,
            transform_scaled_height: scaled_raw_h as u32,
            output_oriented_width: out_w,
            output_oriented_height: out_h,
            needs_scaling: true,
        };
    }

    DecodedTransformSizes {
        transform_scaled_width: safe_raw_w as u32,
        transform_scaled_height: safe_raw_h as u32,
        output_oriented_width: safe_oriented_w,
        output_oriented_height: safe_oriented_h,
        needs_scaling: false,
    }
}

// =============================================================================
// File Card Display Info (1:1 Kotlin `FileBottomSolid.kt` + `FilesSidePreviewView.kt`)
// =============================================================================

/// Resolved bottom bar title and subtitle for a File paste card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCardDisplayInfo {
    pub title: Option<String>,
    pub subtitle: String,
}

/// Composes the file card bottom subtitle (`"In <folder> · <detail>"`) matching `FilesSidePreviewView.kt`.
pub fn compose_file_subtitle(in_folder_label: Option<&str>, detail_subtitle: &str) -> String {
    let mut parts = Vec::with_capacity(2);
    if let Some(folder) = in_folder_label
        && !folder.trim().is_empty()
    {
        parts.push(folder.trim());
    }
    if !detail_subtitle.trim().is_empty() {
        parts.push(detail_subtitle.trim());
    }
    parts.join(" · ")
}

/// Resolves the bottom solid bar title and subtitle for a File paste card (1:1 Kotlin
/// `FileBottomSolid.kt` `getFileDisplayInfo` + `FilesSidePreviewView.kt` `FilesPreviewBottomBar`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_file_card_display_info(
    file_count: u32,
    primary_file_name: Option<&str>,
    primary_file_path: Option<&str>,
    preview: &str,
    in_folder_label: Option<&str>,
    fallback_size_bytes: i64,
    is_directory: Option<bool>,
    metadata_file_size_bytes: Option<i64>,
    folder_label: &str,
) -> FileCardDisplayInfo {
    let (title, base_subtitle) = if file_count > 1 {
        let trimmed_preview = preview.trim();
        let sub = if trimmed_preview.is_empty() {
            primary_file_name.unwrap_or("").to_owned()
        } else {
            trimmed_preview.to_owned()
        };
        (None, sub)
    } else {
        let resolved_title = if let Some(name) = primary_file_name
            && !name.trim().is_empty()
        {
            Some(name.to_owned())
        } else if let Some(path) = primary_file_path
            && !path.trim().is_empty()
        {
            Some(extract_path_file_name(path).unwrap_or(path).to_owned())
        } else {
            let trimmed = preview.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };

        let sub = if is_directory == Some(true) {
            folder_label.to_owned()
        } else {
            let effective_bytes = metadata_file_size_bytes.unwrap_or(fallback_size_bytes);
            format_card_bytes(effective_bytes)
        };
        (resolved_title, sub)
    };

    FileCardDisplayInfo {
        title,
        subtitle: compose_file_subtitle(in_folder_label, &base_subtitle),
    }
}

// =============================================================================
// URL Display Helpers (1:1 Kotlin `UrlUtils.kt`)
// =============================================================================

/// Exact port of Kotlin `UrlUtils.removeUrlScheme(url)`: strips up to and including the first `"://"`.
pub fn remove_url_scheme(url: &str) -> String {
    match url.find("://") {
        Some(idx) => url[idx + 3..].to_owned(),
        None => url.to_owned(),
    }
}

/// Computes `(prefix_len, suffix_len)` for Kotlin's middle-ellipsis binary search given
/// `available_for_text` characters and `ellipsis_position` (default `0.6`).
pub fn url_middle_ellipsis_allocation(
    available_for_text: usize,
    ellipsis_position: f64,
) -> (usize, usize) {
    if available_for_text == 0 {
        return (0, 0);
    }
    let prefix_len = ((available_for_text as f64) * ellipsis_position) as usize;
    let prefix_len = prefix_len.max(1).min(available_for_text);
    let suffix_len = available_for_text.saturating_sub(prefix_len);
    (prefix_len, suffix_len)
}

/// Truncates a URL with a middle ellipsis (`…`) at `ellipsis_position` (default `0.6`) when its
/// Unicode scalar length exceeds `max_chars`.
pub fn middle_ellipsis_url(url: &str, max_chars: usize, ellipsis_position: f64) -> String {
    if max_chars <= 3 || url.chars().nth(max_chars).is_none() {
        return url.to_owned();
    }
    let pos = ellipsis_position.clamp(0.1, 0.9);
    let available = max_chars - 1; // 1 char for '…'
    let head_len = ((available as f64) * pos).round() as usize;
    let head_len = head_len.clamp(1, available.saturating_sub(1));
    let tail_len = available - head_len;

    let head_end = url
        .char_indices()
        .nth(head_len)
        .map_or(url.len(), |(idx, _)| idx);
    let tail_start = url
        .char_indices()
        .rev()
        .nth(tail_len.saturating_sub(1))
        .map_or(url.len(), |(idx, _)| idx);

    let mut out = String::with_capacity(head_end + '…'.len_utf8() + (url.len() - tail_start));
    out.push_str(&url[..head_end]);
    out.push('…');
    if tail_len > 0 {
        out.push_str(&url[tail_start..]);
    }
    out
}

/// Estimates character budget for URL bottom bar given `card_width` and `max_lines`.
pub fn url_char_budget(card_width: i32, max_lines: usize) -> usize {
    let inner_px = (card_width - 16).max(120) as usize;
    // Approx 6.8 px average glyph width for 12 pt URL text.
    let chars_per_line = (inner_px * 10 / 68).max(16);
    chars_per_line * max_lines.max(1)
}

/// Strips `<scheme>://` and applies display-width-aware middle ellipsis (`…`) for fixed-width URL
/// labels (such as Linux GTK4 cards), keeping combining marks / ZWJ emoji clusters intact and
/// counting wide CJK/emoji clusters as 2 cells so wide-character URLs stay within `card_width`.
pub fn format_url_middle_ellipsis_for_width(
    url: &str,
    card_width: i32,
    max_lines: usize,
    ellipsis_position: f64,
) -> String {
    let stripped = remove_url_scheme(url);
    let clamped = clamp_url_input_for_ellipsis(&stripped, URL_ELLIPSIS_MAX_INPUT_CHARS as usize);
    let budget = url_char_budget(card_width, max_lines);
    middle_ellipsis_by_display_width(&clamped, budget, ellipsis_position)
}

fn middle_ellipsis_by_display_width(
    text: &str,
    max_cells: usize,
    ellipsis_position: f64,
) -> String {
    if max_cells <= 3 || text.is_empty() {
        return text.to_owned();
    }

    // Segment by full Unicode UAX #29 extended grapheme clusters and measure each cluster via
    // UAX #11 East Asian / emoji width so truncation never splits combining marks (including
    // non-Latin marks such as Japanese U+3099), ZWJ emoji chains, or regional indicator flags.
    let segmenter = GraphemeClusterSegmenter::new();
    let mut breakpoints = segmenter.segment_str(text);
    let Some(mut prev) = breakpoints.next() else {
        return text.to_owned();
    };
    let mut clusters: Vec<(usize, usize, usize)> = Vec::new();
    let mut total_cells = 0usize;
    for end in breakpoints {
        let cluster = &text[prev..end];
        let width = UnicodeWidthStr::width(cluster).max(1);
        total_cells += width;
        clusters.push((prev, end, width));
        prev = end;
    }

    if total_cells <= max_cells || clusters.len() <= 2 {
        return text.to_owned();
    }

    let pos = ellipsis_position.clamp(0.1, 0.9);
    let available = max_cells - 1; // 1 cell for '…'
    let head_budget =
        (((available as f64) * pos).round() as usize).clamp(1, available.saturating_sub(1).max(1));
    let tail_budget = available.saturating_sub(head_budget);

    let mut head_count = 0usize;
    let mut used_head = 0usize;
    while head_count < clusters.len() {
        let w = clusters[head_count].2;
        if used_head + w > head_budget {
            break;
        }
        used_head += w;
        head_count += 1;
    }

    let mut tail_start = clusters.len();
    let mut used_tail = 0usize;
    while tail_start > head_count {
        let w = clusters[tail_start - 1].2;
        if used_tail + w > tail_budget {
            break;
        }
        used_tail += w;
        tail_start -= 1;
    }

    if head_count >= tail_start {
        return text.to_owned();
    }

    let head_end_byte = if head_count > 0 {
        clusters[head_count - 1].1
    } else {
        0
    };
    let tail_start_byte = if tail_start < clusters.len() {
        clusters[tail_start].0
    } else {
        text.len()
    };

    let mut out =
        String::with_capacity(head_end_byte + '…'.len_utf8() + (text.len() - tail_start_byte));
    out.push_str(&text[..head_end_byte]);
    out.push('…');
    if tail_start_byte < text.len() {
        out.push_str(&text[tail_start_byte..]);
    }
    out
}

// =============================================================================
// Shared Display & Preview Text Bounds (macOS / Windows / Linux single source of truth)
// =============================================================================

/// Maximum paragraphs kept when materializing HTML/RTF card previews (cards clamp visually to
/// ~9 lines, so 12 paragraphs / 600 chars preserves full visual fidelity across all card heights
/// while keeping per-card rich-text allocations small).
pub const CARD_RICH_TEXT_PREVIEW_MAX_LINES: u32 = 12;
/// Maximum UTF-16 / character units kept when materializing HTML/RTF card previews.
pub const CARD_RICH_TEXT_PREVIEW_MAX_CHARS: u32 = 600;
/// Maximum characters rendered in the detail dialog text preview body (full copy still uses the
/// untruncated clipboard payload).
pub const DETAIL_TEXT_PREVIEW_MAX_CHARS: u32 = 200_000;
/// Maximum Unicode scalar values passed to single-line or compact title/label widgets.
pub const DISPLAY_LABEL_MAX_CHARS: u32 = 512;
/// Maximum Unicode scalar values passed to wrapped raw URL labels in detail dialogs.
pub const DETAIL_URL_LABEL_MAX_CHARS: u32 = 2_048;
/// Maximum Unicode scalar values passed into native binary-search URL ellipsis formatters so
/// multi-megabyte data URIs cannot stall font shaping or allocate huge character arrays.
pub const URL_ELLIPSIS_MAX_INPUT_CHARS: u32 = 2_048;

/// Snapshot of shared cross-platform UI text & rich-text preview bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiTextPreviewLimits {
    pub card_rich_text_max_lines: u32,
    pub card_rich_text_max_chars: u32,
    pub detail_text_preview_max_chars: u32,
    pub display_label_max_chars: u32,
    pub detail_url_label_max_chars: u32,
    pub url_ellipsis_max_input_chars: u32,
}

/// Returns the canonical cross-platform UI text & rich-text preview bounds.
pub const fn ui_text_preview_limits() -> UiTextPreviewLimits {
    UiTextPreviewLimits {
        card_rich_text_max_lines: CARD_RICH_TEXT_PREVIEW_MAX_LINES,
        card_rich_text_max_chars: CARD_RICH_TEXT_PREVIEW_MAX_CHARS,
        detail_text_preview_max_chars: DETAIL_TEXT_PREVIEW_MAX_CHARS,
        display_label_max_chars: DISPLAY_LABEL_MAX_CHARS,
        detail_url_label_max_chars: DETAIL_URL_LABEL_MAX_CHARS,
        url_ellipsis_max_input_chars: URL_ELLIPSIS_MAX_INPUT_CHARS,
    }
}

/// Result of [`sanitize_bounded_display_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedDisplayText {
    pub text: String,
    pub was_truncated: bool,
}

/// Zero-allocation fast-path version of [`sanitize_bounded_display_text`] for Rust shells.
///
/// Scans at most `max_chars + 1` Unicode scalar values so corrupted multi-megabyte payloads never
/// scan the tail or explode heap usage. Embedded NUL bytes within the kept prefix are replaced
/// with `U+FFFD`; truncated strings receive a trailing `'…'`.
pub fn sanitize_bounded_display_text_cow<'a>(
    input: &'a str,
    max_chars: usize,
) -> (Cow<'a, str>, bool) {
    if max_chars == 0 {
        return (Cow::Borrowed(""), !input.is_empty());
    }
    let mut has_nul = false;
    let mut cutoff_byte = None;
    for (count, (byte_idx, ch)) in input.char_indices().enumerate() {
        if count == max_chars {
            cutoff_byte = Some(byte_idx);
            break;
        }
        if ch == '\0' {
            has_nul = true;
        }
    }
    match cutoff_byte {
        Some(end) => {
            let prefix = &input[..end];
            let mut out = if has_nul {
                prefix.replace('\0', "\u{FFFD}")
            } else {
                let mut s = String::with_capacity(prefix.len() + '…'.len_utf8());
                s.push_str(prefix);
                s
            };
            out.push('…');
            (Cow::Owned(out), true)
        }
        None if has_nul => (Cow::Owned(input.replace('\0', "\u{FFFD}")), false),
        None => (Cow::Borrowed(input), false),
    }
}

/// Bounds and sanitizes display text to at most `max_chars` Unicode scalar values, replacing any
/// embedded NUL bytes with `U+FFFD` and appending `'…'` when truncated.
pub fn sanitize_bounded_display_text(input: &str, max_chars: usize) -> BoundedDisplayText {
    let (cow, was_truncated) = sanitize_bounded_display_text_cow(input, max_chars);
    BoundedDisplayText {
        text: cow.into_owned(),
        was_truncated,
    }
}

/// Pre-clamps an arbitrarily long URL (e.g. a multi-megabyte `data:` URI) while preserving both
/// its leading host/path and trailing segment before handing it to native pixel-measured middle
/// ellipsis formatters. Runs in `O(max_chars)` time and memory.
pub fn clamp_url_input_for_ellipsis(url: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let clamped = if max_chars <= 3 {
        return sanitize_bounded_display_text(url, max_chars).text;
    } else {
        middle_ellipsis_url(url, max_chars, 0.6)
    };
    if clamped.contains('\0') {
        clamped.replace('\0', "\u{FFFD}")
    } else {
        clamped
    }
}

// =============================================================================
// Title Edit Decision (1:1 Kotlin `TitleEditCommitter.kt`)
// =============================================================================

/// Decision produced by [`decide_title_edit`] (matching `TitleEditCommitter.kt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleEditDecision {
    /// Blank/whitespace input reverts to the original display name without writing to DB.
    Revert,
    /// Trimmed text equals the current title; close edit mode without a redundant write.
    Unchanged { title: String },
    /// Save the new trimmed title to the database.
    Commit { title: String },
}

/// Pure decision step for inline card title editing.
pub fn decide_title_edit(original_title: &str, edited_text: &str) -> TitleEditDecision {
    let trimmed = edited_text.trim();
    if trimmed.is_empty() {
        return TitleEditDecision::Revert;
    }
    if edited_text == original_title {
        return TitleEditDecision::Unchanged {
            title: original_title.to_owned(),
        };
    }
    if trimmed == original_title {
        return TitleEditDecision::Unchanged {
            title: trimmed.to_owned(),
        };
    }
    TitleEditDecision::Commit {
        title: trimmed.to_owned(),
    }
}

// =============================================================================
// Paste Detail Dialog Layout Metrics
// =============================================================================

pub const PASTE_DETAIL_DEFAULT_WIDTH: f64 = 560.0;
pub const PASTE_DETAIL_DEFAULT_MAX_HEIGHT: f64 = 460.0;
pub const PASTE_DETAIL_MIN_WIDTH: f64 = 360.0;
pub const PASTE_DETAIL_MIN_HEIGHT: f64 = 200.0;
pub const PASTE_DETAIL_HORIZONTAL_MARGIN: f64 = 32.0;
pub const PASTE_DETAIL_VERTICAL_MARGIN: f64 = 24.0;
pub const PASTE_DETAIL_DEFAULT_IMAGE_PREVIEW_MAX_HEIGHT: f64 = 240.0;
pub const PASTE_DETAIL_MIN_IMAGE_PREVIEW_MAX_HEIGHT: f64 = 88.0;
pub const PASTE_DETAIL_DEFAULT_COLOR_SWATCH_HEIGHT: f64 = 160.0;
pub const PASTE_DETAIL_MIN_COLOR_SWATCH_HEIGHT: f64 = 64.0;
const PASTE_DETAIL_NON_BODY_CHROME_RESERVE_HEIGHT: f64 = 180.0;

/// Responsive bounds for the on-demand paste detail dialog so its fixed header and footer remain
/// visible inside compact Search Window heights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PasteDetailLayoutMetrics {
    pub width: f64,
    pub max_height: f64,
    pub image_preview_max_width: f64,
    pub image_preview_max_height: f64,
    pub color_swatch_height: f64,
}

pub fn compute_paste_detail_layout_metrics(
    host_width: f64,
    host_height: f64,
) -> PasteDetailLayoutMetrics {
    let width = if host_width.is_finite() && host_width > 0.0 {
        let min_w = PASTE_DETAIL_MIN_WIDTH.min(host_width);
        (host_width - PASTE_DETAIL_HORIZONTAL_MARGIN).clamp(min_w, PASTE_DETAIL_DEFAULT_WIDTH)
    } else {
        PASTE_DETAIL_DEFAULT_WIDTH
    };

    let max_height = if host_height.is_finite() && host_height > 0.0 {
        let min_h = PASTE_DETAIL_MIN_HEIGHT.min(host_height);
        (host_height - PASTE_DETAIL_VERTICAL_MARGIN).clamp(min_h, PASTE_DETAIL_DEFAULT_MAX_HEIGHT)
    } else {
        PASTE_DETAIL_DEFAULT_MAX_HEIGHT
    };

    let image_preview_max_width = (width - 32.0).max(120.0);
    let available_body_height = (max_height - PASTE_DETAIL_NON_BODY_CHROME_RESERVE_HEIGHT).max(0.0);
    let image_preview_max_height = available_body_height.clamp(
        PASTE_DETAIL_MIN_IMAGE_PREVIEW_MAX_HEIGHT,
        PASTE_DETAIL_DEFAULT_IMAGE_PREVIEW_MAX_HEIGHT,
    );
    let color_swatch_height = available_body_height.clamp(
        PASTE_DETAIL_MIN_COLOR_SWATCH_HEIGHT,
        PASTE_DETAIL_DEFAULT_COLOR_SWATCH_HEIGHT,
    );

    PasteDetailLayoutMetrics {
        width,
        max_height,
        image_preview_max_width,
        image_preview_max_height,
        color_swatch_height,
    }
}

// =============================================================================
// Card Drag Visual Geometry
// =============================================================================

/// Linear scale applied to the dragged clipboard card ghost (15% smaller).
pub const CARD_DRAG_PREVIEW_SCALE: f64 = 0.85;
/// Translucency applied to the dragged clipboard card ghost so drop targets remain visible.
pub const CARD_DRAG_PREVIEW_OPACITY: f64 = 0.70;
/// Opacity applied to the source card in the strip while dragging is active.
pub const CARD_DRAG_SOURCE_DIM_OPACITY: f64 = 0.45;
/// Subtle scale applied to the source card in the strip while dragging is active.
pub const CARD_DRAG_SOURCE_SCALE: f64 = 0.96;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardDragPreviewSize {
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardDragHotspot {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardDragAnchorPoint {
    pub x: f64,
    pub y: f64,
}

/// Computes the scaled logical preview dimensions `(width, height)` for a dragged clipboard card.
/// Returns `None` if either source dimension is non-positive or non-finite.
pub fn compute_card_drag_preview_size(
    card_width: f64,
    card_height: f64,
) -> Option<CardDragPreviewSize> {
    if !card_width.is_finite()
        || !card_height.is_finite()
        || card_width <= 0.0
        || card_height <= 0.0
    {
        return None;
    }
    let width = (card_width * CARD_DRAG_PREVIEW_SCALE).round().max(1.0) as i32;
    let height = (card_height * CARD_DRAG_PREVIEW_SCALE).round().max(1.0) as i32;
    Some(CardDragPreviewSize { width, height })
}

/// Computes the drag icon hotspot `(x, y)` inside the scaled preview so the shrunk card stays
/// centered over the source card and moves by the exact pointer drag displacement.
pub fn compute_card_drag_hotspot(
    grab_x: Option<f64>,
    grab_y: Option<f64>,
    card_width: i32,
    card_height: i32,
    preview_width: i32,
    preview_height: i32,
) -> CardDragHotspot {
    if preview_width <= 0 || preview_height <= 0 {
        return CardDragHotspot { x: 0, y: 0 };
    }
    let card_w = f64::from(card_width.max(1));
    let card_h = f64::from(card_height.max(1));
    let pw = f64::from(preview_width);
    let ph = f64::from(preview_height);

    let gx = grab_x
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, card_w))
        .unwrap_or(card_w / 2.0);
    let gy = grab_y
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, card_h))
        .unwrap_or(card_h / 2.0);

    let inset_x = (card_w - pw) / 2.0;
    let inset_y = (card_h - ph) / 2.0;

    let hot_x = (gx - inset_x).clamp(0.0, pw).round() as i32;
    let hot_y = (gy - inset_y).clamp(0.0, ph).round() as i32;
    CardDragHotspot { x: hot_x, y: hot_y }
}

/// Maps the pointer grab position inside the source card proportionally into the rendered drag
/// bitmap's pixel coordinate space so the card shrinks smoothly around the cursor.
pub fn compute_card_drag_anchor_point(
    grab_x: f64,
    grab_y: f64,
    card_width: f64,
    card_height: f64,
    bitmap_width: i32,
    bitmap_height: i32,
) -> CardDragAnchorPoint {
    if bitmap_width <= 0 || bitmap_height <= 0 {
        return CardDragAnchorPoint { x: 0.0, y: 0.0 };
    }
    let bw = f64::from(bitmap_width);
    let bh = f64::from(bitmap_height);

    let norm_x = if grab_x.is_finite() && card_width.is_finite() && card_width > 0.0 {
        (grab_x / card_width).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let norm_y = if grab_y.is_finite() && card_height.is_finite() && card_height > 0.0 {
        (grab_y / card_height).clamp(0.0, 1.0)
    } else {
        0.5
    };

    CardDragAnchorPoint {
        x: (norm_x * bw).clamp(0.0, bw),
        y: (norm_y * bh).clamp(0.0, bh),
    }
}

// =============================================================================
// Rich Text Preview Truncation, Digests, HTML Preview, Style Merge & RTF Helpers
// =============================================================================

pub const RICH_TEXT_PREVIEW_MAX_LINES: u32 = CARD_RICH_TEXT_PREVIEW_MAX_LINES;
pub const RICH_TEXT_PREVIEW_MAX_CHARS: u32 = CARD_RICH_TEXT_PREVIEW_MAX_CHARS;
pub const RICH_TEXT_MAX_RTF_INPUT_BYTES: u32 = 2 * 1024 * 1024;
pub const RTF_PREVIEW_MAX_HEADER_BYTES: u32 = 64 * 1024;
pub const RTF_PREVIEW_MAX_OUTPUT_BYTES: u32 = 48 * 1024;
const RTF_PREVIEW_FAST_PATH_BYTES: usize = 16 * 1024;

/// Computes a stable 64-bit uppercase hex digest of rich preview markup so equal-length edits
/// (e.g. `<b>Hello</b>` -> `<i>Hello</i>`) invalidate card body signatures and preview caches.
pub fn compute_rich_text_preview_digest(html: Option<&str>, rtf: Option<&str>) -> String {
    let html_str = html.unwrap_or("");
    let rtf_str = rtf.unwrap_or("");
    if html_str.is_empty() && rtf_str.is_empty() {
        return "0".to_owned();
    }
    let mut payload = Vec::with_capacity(html_str.len() + rtf_str.len() + 1);
    payload.extend_from_slice(html_str.as_bytes());
    payload.push(0);
    payload.extend_from_slice(rtf_str.as_bytes());
    let hex = codec::hash(&payload);
    hex[..16.min(hex.len())].to_ascii_uppercase()
}

/// Computes a stable rich-text preview cache key combining card ID, byte size, and content digest.
pub fn compute_rich_text_preview_cache_key(
    card_id: i64,
    size_bytes: i64,
    html: Option<&str>,
    rtf: Option<&str>,
) -> String {
    format!(
        "{card_id}-{size_bytes}-{}",
        compute_rich_text_preview_digest(html, rtf)
    )
}

/// Truncates a [`RichTextDocument`] to at most `max_lines` paragraphs and `max_chars` UTF-16 code
/// units (matching Windows/macOS preview budgets while never splitting a Unicode scalar / surrogate).
pub fn truncate_rich_text_for_preview(
    document: &RichTextDocument,
    max_lines: usize,
    max_chars: usize,
) -> RichTextDocument {
    let normalized = document.normalized();
    let mut paragraphs = Vec::with_capacity(normalized.paragraphs.len().min(max_lines));
    let mut remaining_chars = max_chars;

    for paragraph in normalized.paragraphs {
        if paragraphs.len() >= max_lines || remaining_chars == 0 {
            break;
        }
        let mut runs = Vec::with_capacity(paragraph.runs.len().min(remaining_chars));
        for run in paragraph.runs {
            if remaining_chars == 0 {
                break;
            }
            if run.text.is_empty() {
                continue;
            }
            let run_utf16_len: usize = run.text.chars().map(char::len_utf16).sum();
            if run_utf16_len <= remaining_chars {
                remaining_chars -= run_utf16_len;
                runs.push(run);
            } else {
                let mut byte_end = 0usize;
                let mut used_utf16 = 0usize;
                for (byte_idx, ch) in run.text.char_indices() {
                    let ch_len = ch.len_utf16();
                    if used_utf16 + ch_len > remaining_chars {
                        break;
                    }
                    used_utf16 += ch_len;
                    byte_end = byte_idx + ch.len_utf8();
                }
                if byte_end > 0 {
                    runs.push(RichTextRun::new(&run.text[..byte_end], run.style));
                }
                remaining_chars = 0;
                break;
            }
        }
        paragraphs.push(RichTextParagraph::new(runs));
        remaining_chars = remaining_chars.saturating_sub(1);
    }

    if paragraphs.is_empty() {
        RichTextDocument::default().normalized()
    } else {
        RichTextDocument { paragraphs }
    }
}

/// Parses HTML into a bounded preview [`RichTextDocument`], returning `None` for blank markup.
pub fn parse_html_preview(
    html: &str,
    max_lines: usize,
    max_chars: usize,
) -> Option<RichTextDocument> {
    if html.trim().is_empty() {
        return None;
    }
    let doc = parse_html_to_rich_text(html);
    let truncated = truncate_rich_text_for_preview(&doc, max_lines, max_chars);
    if truncated.plain_text().trim().is_empty() {
        None
    } else {
        Some(truncated)
    }
}

/// Merges a priority-ordered slice of [`RichTextStyle`] overlays (lowest priority first, highest
/// priority last) into a single [`RichTextStyle`].
pub fn merge_rich_text_styles(styles: &[RichTextStyle]) -> RichTextStyle {
    let mut out = RichTextStyle::default();
    for s in styles {
        if s.bold {
            out.bold = true;
        }
        if s.italic {
            out.italic = true;
        }
        if s.underline {
            out.underline = true;
        }
        if s.strikethrough {
            out.strikethrough = true;
        }
        if let Some(fg) = s.foreground_argb {
            out.foreground_argb = Some(fg);
        }
        if let Some(bg) = s.background_argb {
            out.background_argb = Some(bg);
        }
    }
    out
}

/// Reconstructs a normalized [`RichTextDocument`] from contiguous `(text, style)` segments.
pub fn rich_text_from_styled_segments<'a, I>(segments: I) -> RichTextDocument
where
    I: IntoIterator<Item = (&'a str, RichTextStyle)>,
{
    let runs = segments
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, style)| RichTextRun::new(text, style))
        .collect();
    RichTextDocument {
        paragraphs: vec![RichTextParagraph::new(runs)],
    }
    .normalized()
}

// =============================================================================
// Bounded RTF Preview Truncator & Font-Size Injector (ported from macOS `RtfPreviewTruncator`)
// =============================================================================

const RTF_HEADER_DESTINATIONS: &[&str] = &[
    "fonttbl",
    "colortbl",
    "expandedcolortbl",
    "stylesheet",
    "listtable",
    "listoverridetable",
    "revtbl",
    "rsidtbl",
    "generator",
    "filetbl",
    "pgdsctbl",
];

const RTF_SKIPPED_DESTINATIONS: &[&str] = &[
    "pict",
    "object",
    "shppict",
    "nonshppict",
    "themedata",
    "colorschememapping",
    "datastore",
    "latentstyles",
    "mmathpr",
    "xmlnstbl",
    "header",
    "footer",
    "headerl",
    "headerr",
    "headerf",
    "footerl",
    "footerr",
    "footerf",
    "info",
    "listpicture",
];

const RTF_LINE_BREAK_WORDS: &[&str] = &["par", "line", "row", "page", "column"];

const RTF_VISIBLE_SYMBOL_WORDS: &[&str] = &[
    "tab",
    "emdash",
    "endash",
    "lquote",
    "rquote",
    "ldblquote",
    "rdblquote",
    "bullet",
];

const RTF_HEADER_CHARSET_WORDS: &[&str] = &["ansi", "mac", "pc", "pca", "ansicpg", "deff", "uc"];

/// Returns whether an RTF payload explicitly declares a font table (`\fonttbl`).
pub fn rtf_has_explicit_font_table(rtf: &str) -> bool {
    rtf.contains("\\fonttbl")
}

/// Injects a document-default `\fs<halfPoints>` right after the RTF header prefix (and after
/// `\plain` resets in the body) so runs without an explicit `\fs` inherit `font_size` while any
/// explicit `\fs<N>` overrides it according to standard RTF scoping rules.
pub fn inject_rtf_default_font_size(rtf: &str, font_size: f64) -> String {
    let half_points = (font_size * 2.0).round().max(2.0) as i32;
    let fs_tag = format!("\\fs{half_points}");
    let fs_bytes = fs_tag.as_bytes();
    let bytes = rtf.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 64);

    let mut i = 0usize;
    let mut depth = 0usize;
    let mut injected_root_default = false;
    let mut saw_rtf_header = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'{' {
            if saw_rtf_header && !injected_root_default && depth == 1 {
                out.extend_from_slice(fs_bytes);
                injected_root_default = true;
            }
            if depth >= 1
                && let Some((dest_word, _)) = peek_rtf_group_destination(bytes, i + 1)
                && contains_ascii_ci(RTF_HEADER_DESTINATIONS, dest_word)
                && let Some(after_group) = skip_rtf_balanced_group(bytes, i)
            {
                out.extend_from_slice(&bytes[i..after_group]);
                i = after_group;
                continue;
            }
            depth += 1;
            out.push(b);
            i += 1;
            continue;
        }

        if b == b'}' {
            depth = depth.saturating_sub(1);
            out.push(b);
            i += 1;
            continue;
        }

        if b == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if next.is_ascii_alphabetic() {
                let word_start = i + 1;
                let mut j = word_start;
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let word = std::str::from_utf8(&bytes[word_start..j]).unwrap_or("");
                let param_start = j;
                if j < bytes.len() && bytes[j] == b'-' {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let param_bytes = &bytes[param_start..j];
                let had_space_delimiter = j < bytes.len() && bytes[j] == b' ';
                let token_end = if had_space_delimiter { j + 1 } else { j };

                if word.eq_ignore_ascii_case("bin")
                    && let Some(after_bin) =
                        skip_rtf_binary_payload(param_bytes, token_end, bytes.len())
                {
                    out.extend_from_slice(&bytes[i..after_bin]);
                    i = after_bin;
                    continue;
                }

                if word.eq_ignore_ascii_case("rtf") && depth == 1 {
                    saw_rtf_header = true;
                    out.extend_from_slice(&bytes[i..token_end]);
                    i = token_end;
                    continue;
                }

                if saw_rtf_header && !injected_root_default && depth == 1 {
                    if contains_ascii_ci(RTF_HEADER_CHARSET_WORDS, word) {
                        out.extend_from_slice(&bytes[i..token_end]);
                        i = token_end;
                        continue;
                    }
                    out.extend_from_slice(fs_bytes);
                    injected_root_default = true;
                }

                if word.eq_ignore_ascii_case("plain") {
                    out.extend_from_slice(&bytes[i..j]);
                    out.extend_from_slice(fs_bytes);
                    if had_space_delimiter
                        || (token_end < bytes.len()
                            && !matches!(bytes[token_end], b'\\' | b'{' | b'}'))
                    {
                        out.push(b' ');
                    }
                    i = token_end;
                    continue;
                }

                out.extend_from_slice(&bytes[i..token_end]);
                i = token_end;
                continue;
            }

            if saw_rtf_header && !injected_root_default && depth == 1 {
                out.extend_from_slice(fs_bytes);
                injected_root_default = true;
            }
            out.push(b);
            out.push(next);
            i += 2;
            continue;
        }

        if saw_rtf_header && !injected_root_default && depth == 1 && !b.is_ascii_whitespace() {
            out.extend_from_slice(fs_bytes);
            out.push(b' ');
            injected_root_default = true;
        }

        out.push(b);
        i += 1;
    }

    String::from_utf8_lossy(&out).into_owned()
}

/// Produces a compact, syntactically balanced RTF document bounded to `max_lines` / `max_chars`
/// while preserving header font/color tables (up to [`RTF_PREVIEW_MAX_HEADER_BYTES`]) separately
/// from the body budget (`max_bytes`), and skipping heavy binary destinations (`\pict`, `\object`).
pub fn truncate_rtf_for_preview(
    rtf: &str,
    max_lines: usize,
    max_chars: usize,
    max_bytes: usize,
) -> Option<String> {
    let bytes = rtf.as_bytes();
    if bytes.is_empty() || bytes.len() > RICH_TEXT_MAX_RTF_INPUT_BYTES as usize {
        return None;
    }

    let mut start = 0usize;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    if start >= bytes.len() || bytes[start] != b'{' {
        return None;
    }

    if bytes.len() <= RTF_PREVIEW_FAST_PATH_BYTES
        && !rtf.contains("\\pict")
        && !rtf.contains("\\object")
        && !rtf.contains("\\bin")
    {
        return Some(rtf.to_owned());
    }

    let font_encodings = parse_rtf_font_encodings(rtf);
    #[derive(Clone, Copy)]
    struct RtfTruncateState {
        uc_skip: usize,
        font_encoding: Option<&'static Encoding>,
    }
    let mut state_stack: Vec<RtfTruncateState> = Vec::new();
    let mut state = RtfTruncateState {
        uc_skip: 1,
        font_encoding: None,
    };
    let mut doc_encoding: Option<&'static Encoding> = Some(encoding_rs::WINDOWS_1252);
    let mut default_font_encoding: Option<&'static Encoding> = None;
    let mut skip_fallback = 0usize;
    let mut pending_high_surrogate_mark: Option<usize> = None;

    let max_header_bytes = RTF_PREVIEW_MAX_HEADER_BYTES as usize;
    let max_total_bytes = max_header_bytes.saturating_add(max_bytes);
    let mut out = Vec::with_capacity(bytes.len().min(max_bytes.saturating_add(256)));

    let mut i = start;
    let mut depth = 0usize;
    let mut visible_chars = 0usize;
    let mut line_count = 0usize;
    let mut header_bytes = 0usize;
    let mut body_start_out_count: Option<usize> = None;
    let mut truncated_early = false;

    while i < bytes.len() {
        if out.len() >= max_total_bytes {
            truncated_early = true;
            break;
        }
        if let Some(body_start) = body_start_out_count {
            let body_bytes = out.len() - body_start;
            if body_bytes >= max_bytes {
                truncated_early = true;
                break;
            }
            if skip_fallback == 0
                && pending_high_surrogate_mark.is_none()
                && (line_count >= max_lines || visible_chars >= max_chars)
            {
                truncated_early = true;
                break;
            }
        } else if out.len() > max_header_bytes {
            return None;
        }

        let b = bytes[i];
        if b == b'{' {
            if depth >= 1
                && let Some((dest_word, is_ignorable)) = peek_rtf_group_destination(bytes, i + 1)
            {
                let is_header = contains_ascii_ci(RTF_HEADER_DESTINATIONS, dest_word);
                if contains_ascii_ci(RTF_SKIPPED_DESTINATIONS, dest_word)
                    || (is_ignorable && !is_header)
                {
                    let after_group = skip_rtf_balanced_group(bytes, i)?;
                    if skip_fallback > 0 {
                        if out.len() + 2 > max_total_bytes {
                            truncated_early = true;
                            break;
                        }
                        out.extend_from_slice(b"{}");
                        skip_fallback = 0;
                    }
                    pending_high_surrogate_mark = None;
                    i = after_group;
                    continue;
                }
                if depth == 1 && is_header {
                    let after_group = skip_rtf_balanced_group(bytes, i)?;
                    header_bytes += after_group - i;
                    if header_bytes > max_header_bytes {
                        return None;
                    }
                    out.extend_from_slice(&bytes[i..after_group]);
                    skip_fallback = 0;
                    pending_high_surrogate_mark = None;
                    i = after_group;
                    continue;
                }
            }
            skip_fallback = 0;
            pending_high_surrogate_mark = None;
            state_stack.push(state);
            depth += 1;
            out.push(b);
            i += 1;
            continue;
        }

        if b == b'}' {
            if depth == 0 {
                return None;
            }
            skip_fallback = 0;
            pending_high_surrogate_mark = None;
            if let Some(prev) = state_stack.pop() {
                state = prev;
            }
            depth -= 1;
            out.push(b);
            i += 1;
            if depth == 0 {
                break;
            }
            continue;
        }

        if b == b'\\' {
            if i + 1 >= bytes.len() {
                break;
            }
            let next = bytes[i + 1];
            if matches!(next, b'\\' | b'{' | b'}') {
                body_start_out_count.get_or_insert(out.len());
                if out.len() + 2 > max_total_bytes {
                    truncated_early = true;
                    break;
                }
                out.push(b);
                out.push(next);
                if skip_fallback > 0 {
                    skip_fallback -= 1;
                } else {
                    pending_high_surrogate_mark = None;
                    visible_chars += 1;
                }
                i += 2;
                continue;
            }
            if next == b'\'' {
                body_start_out_count.get_or_insert(out.len());
                let end = (i + 4).min(bytes.len());
                if skip_fallback > 0 {
                    if out.len() + (end - i) > max_total_bytes {
                        truncated_early = true;
                        break;
                    }
                    out.extend_from_slice(&bytes[i..end]);
                    skip_fallback -= 1;
                    i = end;
                    continue;
                }
                pending_high_surrogate_mark = None;
                let active_enc = state.font_encoding.or(doc_encoding);
                let seq_end = scan_rtf_multibyte_hex_sequence(bytes, i, active_enc);
                let seq_len = seq_end - i;
                let body_start = body_start_out_count.unwrap_or(out.len());
                if out.len() + seq_len > max_total_bytes
                    || (out.len() - body_start) + seq_len > max_bytes
                {
                    truncated_early = true;
                    break;
                }
                out.extend_from_slice(&bytes[i..seq_end]);
                visible_chars += 1;
                i = seq_end;
                continue;
            }
            if matches!(next, b'\n' | b'\r') {
                body_start_out_count.get_or_insert(out.len());
                pending_high_surrogate_mark = None;
                skip_fallback = 0;
                out.push(b);
                out.push(next);
                i += 2;
                if next == b'\r' && i < bytes.len() && bytes[i] == b'\n' {
                    out.push(bytes[i]);
                    i += 1;
                }
                line_count += 1;
                continue;
            }
            if next.is_ascii_alphabetic() {
                let word_start = i + 1;
                let mut j = word_start;
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let word = std::str::from_utf8(&bytes[word_start..j]).unwrap_or("");
                let param_start = j;
                if j < bytes.len() && bytes[j] == b'-' {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let param_bytes = &bytes[param_start..j];
                if j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }

                if word.eq_ignore_ascii_case("bin") {
                    let after_bin = skip_rtf_binary_payload(param_bytes, j, bytes.len())?;
                    if skip_fallback > 0 {
                        if out.len() + 1 > max_total_bytes {
                            truncated_early = true;
                            break;
                        }
                        out.push(b'?');
                        skip_fallback -= 1;
                    }
                    i = after_bin;
                    continue;
                }

                let parsed_param = std::str::from_utf8(param_bytes)
                    .ok()
                    .and_then(|s| s.parse::<i32>().ok());
                let token_len = j - i;

                if word.eq_ignore_ascii_case("u") {
                    let body_start = *body_start_out_count.get_or_insert(out.len());
                    if out.len() + token_len > max_total_bytes
                        || (out.len() - body_start) + token_len > max_bytes
                    {
                        truncated_early = true;
                        break;
                    }
                    let unit = parsed_param.map(|n| n as i16 as u16);
                    let is_high = unit.is_some_and(|u| (0xD800..=0xDBFF).contains(&u));
                    let is_low = unit.is_some_and(|u| (0xDC00..=0xDFFF).contains(&u));
                    if is_high {
                        pending_high_surrogate_mark = Some(out.len());
                    } else if is_low && pending_high_surrogate_mark.take().is_some() {
                        visible_chars += 1;
                    } else {
                        pending_high_surrogate_mark = None;
                        visible_chars += 1;
                    }
                    out.extend_from_slice(&bytes[i..j]);
                    i = j;
                    skip_fallback = state.uc_skip;
                    continue;
                }

                if out.len() + token_len > max_total_bytes {
                    truncated_early = true;
                    break;
                }
                out.extend_from_slice(&bytes[i..j]);
                i = j;

                if word.eq_ignore_ascii_case("uc") {
                    if let Some(n) = parsed_param
                        && n >= 0
                    {
                        state.uc_skip = n as usize;
                    }
                } else if word.eq_ignore_ascii_case("ansicpg") {
                    if let Some(cp) = parsed_param {
                        doc_encoding = rtf_codepage_to_encoding(cp);
                    }
                } else if word.eq_ignore_ascii_case("mac") {
                    doc_encoding = Some(encoding_rs::MACINTOSH);
                } else if word.eq_ignore_ascii_case("ansi") {
                    doc_encoding = Some(encoding_rs::WINDOWS_1252);
                } else if word.eq_ignore_ascii_case("deff") {
                    if let Some(fid) = parsed_param {
                        default_font_encoding = font_encodings.get(&fid).copied();
                        if state.font_encoding.is_none() {
                            state.font_encoding = default_font_encoding;
                        }
                    }
                } else if word.eq_ignore_ascii_case("f") {
                    if let Some(fid) = parsed_param {
                        state.font_encoding = font_encodings.get(&fid).copied();
                    }
                } else if word.eq_ignore_ascii_case("plain") {
                    state.font_encoding = default_font_encoding;
                } else if contains_ascii_ci(RTF_LINE_BREAK_WORDS, word) {
                    body_start_out_count.get_or_insert(out.len());
                    pending_high_surrogate_mark = None;
                    line_count += 1;
                } else if contains_ascii_ci(RTF_VISIBLE_SYMBOL_WORDS, word) {
                    body_start_out_count.get_or_insert(out.len());
                    pending_high_surrogate_mark = None;
                    visible_chars += 1;
                }
                continue;
            }

            if out.len() + 2 > max_total_bytes {
                truncated_early = true;
                break;
            }
            out.push(b);
            out.push(next);
            if skip_fallback > 0 {
                skip_fallback -= 1;
            } else if matches!(next, b'~' | b'_' | b'-') {
                body_start_out_count.get_or_insert(out.len());
                pending_high_surrogate_mark = None;
                visible_chars += 1;
            }
            i += 2;
            continue;
        }

        if matches!(b, b'\n' | b'\r') {
            out.push(b);
            i += 1;
            continue;
        }

        let ch_len = if b < 0x80 {
            1
        } else {
            rtf.get(i..)
                .and_then(|s| s.chars().next())
                .map_or(1, char::len_utf8)
        };
        let body_start = *body_start_out_count.get_or_insert(out.len());
        if out.len() + ch_len > max_total_bytes
            || (skip_fallback == 0 && (out.len() - body_start) + ch_len > max_bytes)
        {
            truncated_early = true;
            break;
        }
        out.extend_from_slice(&bytes[i..i + ch_len]);
        if skip_fallback > 0 {
            skip_fallback -= 1;
        } else {
            pending_high_surrogate_mark = None;
            visible_chars += 1;
        }
        i += ch_len;
    }

    if truncated_early && let Some(mark) = pending_high_surrogate_mark {
        out.truncate(mark);
    }

    if visible_chars == 0 {
        return None;
    }

    while depth > 0 {
        out.push(b'}');
        depth -= 1;
    }

    Some(String::from_utf8_lossy(&out).into_owned())
}

fn parse_rtf_hex_escape(bytes: &[u8], i: usize) -> Option<u8> {
    if i + 3 >= bytes.len() || bytes[i] != b'\\' || bytes[i + 1] != b'\'' {
        return None;
    }
    let hex = std::str::from_utf8(&bytes[i + 2..i + 4]).ok()?;
    u8::from_str_radix(hex, 16).ok()
}

/// Scans one complete `\'hh` character sequence in `bytes` starting at `i` so multibyte encodings
/// (GBK, Shift_JIS, Big5, EUC-KR, GB18030, UTF-8) are never truncated mid-character.
fn scan_rtf_multibyte_hex_sequence(
    bytes: &[u8],
    i: usize,
    encoding: Option<&'static Encoding>,
) -> usize {
    let first_end = (i + 4).min(bytes.len());
    let Some(first_byte) = parse_rtf_hex_escape(bytes, i) else {
        return first_end;
    };
    let Some(enc) = encoding else {
        return first_end;
    };
    if enc.is_single_byte() {
        return first_end;
    }

    let mut needed_trail = if enc == encoding_rs::UTF_8 {
        match first_byte {
            0xC2..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF4 => 3,
            _ => 0,
        }
    } else if enc == encoding_rs::SHIFT_JIS {
        if matches!(first_byte, 0x81..=0x9F | 0xE0..=0xFC) {
            1
        } else {
            0
        }
    } else if first_byte >= 0x81 {
        1
    } else {
        0
    };

    let mut pos = first_end;
    let mut last_byte_end = first_end;
    let mut second_byte: Option<u8> = None;
    let mut consumed_trail = 0usize;
    while consumed_trail < needed_trail && pos < bytes.len() {
        while pos < bytes.len() && matches!(bytes[pos], b'\r' | b'\n') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        if let Some(b) = parse_rtf_hex_escape(bytes, pos) {
            if consumed_trail == 0 {
                second_byte = Some(b);
            }
            pos += 4;
            last_byte_end = pos;
        } else if enc != encoding_rs::UTF_8
            && bytes[pos] == b'\\'
            && pos + 1 < bytes.len()
            && matches!(bytes[pos + 1], b'\\' | b'{' | b'}')
        {
            if consumed_trail == 0 {
                second_byte = Some(bytes[pos + 1]);
            }
            pos += 2;
            last_byte_end = pos;
        } else if enc != encoding_rs::UTF_8 && !matches!(bytes[pos], b'{' | b'}' | b'\\') {
            if consumed_trail == 0 {
                second_byte = Some(bytes[pos]);
            }
            pos += 1;
            last_byte_end = pos;
        } else {
            break;
        }
        consumed_trail += 1;
        if consumed_trail == 1
            && enc == encoding_rs::GB18030
            && second_byte.is_some_and(|b| (0x30..=0x39).contains(&b))
        {
            needed_trail = 3;
        }
    }
    last_byte_end
}

fn pending_hex_needs_trail_byte(bytes: &[u8], enc: &'static Encoding) -> bool {
    if bytes.is_empty() || enc.is_single_byte() || enc == encoding_rs::UTF_8 {
        return false;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let is_lead = if enc == encoding_rs::SHIFT_JIS {
            matches!(b, 0x81..=0x9F | 0xE0..=0xFC)
        } else {
            b >= 0x81
        };
        if !is_lead {
            i += 1;
            continue;
        }
        if i + 1 >= bytes.len() {
            return true;
        }
        let b2 = bytes[i + 1];
        if enc == encoding_rs::GB18030 && (0x30..=0x39).contains(&b2) {
            if i + 3 >= bytes.len() {
                return true;
            }
            i += 4;
        } else {
            i += 2;
        }
    }
    false
}

fn contains_ascii_ci(list: &[&str], word: &str) -> bool {
    list.iter().any(|&item| item.eq_ignore_ascii_case(word))
}

fn peek_rtf_group_destination(bytes: &[u8], index: usize) -> Option<(&str, bool)> {
    let mut i = index;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i + 1 >= bytes.len() || bytes[i] != b'\\' {
        return None;
    }
    let mut is_ignorable = false;
    if bytes[i + 1] == b'*' {
        is_ignorable = true;
        i += 2;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 >= bytes.len() || bytes[i] != b'\\' {
            return Some(("", true));
        }
    }
    if !bytes[i + 1].is_ascii_alphabetic() {
        return is_ignorable.then_some(("", true));
    }
    let start = i + 1;
    let mut j = start;
    while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
        j += 1;
    }
    let word = std::str::from_utf8(&bytes[start..j]).ok()?;
    Some((word, is_ignorable))
}

fn skip_rtf_balanced_group(bytes: &[u8], open_brace_index: usize) -> Option<usize> {
    if open_brace_index >= bytes.len() || bytes[open_brace_index] != b'{' {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_brace_index;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            if i + 1 >= bytes.len() {
                return None;
            }
            let next = bytes[i + 1];
            if next.is_ascii_alphabetic() {
                let word_start = i + 1;
                let mut j = word_start;
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let is_bin = bytes[word_start..j].eq_ignore_ascii_case(b"bin");
                let param_start = j;
                if j < bytes.len() && bytes[j] == b'-' {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let param_bytes = &bytes[param_start..j];
                if j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if is_bin {
                    i = skip_rtf_binary_payload(param_bytes, j, bytes.len())?;
                    continue;
                }
                i = j;
                continue;
            }
            i += 2;
            continue;
        }
        if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

fn skip_rtf_binary_payload(param_bytes: &[u8], index: usize, total_count: usize) -> Option<usize> {
    if param_bytes.is_empty() {
        return Some(index);
    }
    let s = std::str::from_utf8(param_bytes).ok()?;
    let count: usize = s.parse().ok()?;
    let end = index.checked_add(count)?;
    if end <= total_count { Some(end) } else { None }
}

// =============================================================================
// Lightweight WebKit-free RTF -> RichTextDocument Parser (ported from Linux `card_helpers.rs`)
// =============================================================================

/// Lightweight WebKit-free RTF -> [`RichTextDocument`] parser for RTF Paste Card previews.
///
/// Supports group-scoped formatting (`\b`, `\i`, `\ul`, `\strike`, `\plain`), `\colortbl`
/// foreground/background colors (`\cfN`, `\highlightN`, `\cbN`), paragraphs (`\par`, `\line`,
/// `\tab`), Unicode escapes (`\uN` including UTF-16 surrogate pairs), explicit code pages
/// (`\ansicpgN`, `\mac`, `\fonttbl` `\fcharsetM`/`\cpgM` + `\fN`) decoded via `encoding_rs`,
/// and skips non-text destinations (`fonttbl`, `colortbl`, `stylesheet`, `info`, `pict`, `\*`).
pub fn parse_rtf_to_rich_text(rtf: &str) -> Option<RichTextDocument> {
    let bytes = rtf.as_bytes();
    if bytes.is_empty() || !rtf.trim_start().starts_with('{') {
        return None;
    }

    let color_table = parse_rtf_color_table(rtf);
    let font_encodings = parse_rtf_font_encodings(rtf);

    #[derive(Clone, Copy)]
    struct RtfState {
        style: RichTextStyle,
        uc_skip: usize,
        skip_group: bool,
        font_encoding: Option<&'static Encoding>,
    }

    let mut stack: Vec<RtfState> = Vec::new();
    let mut state = RtfState {
        style: RichTextStyle::default(),
        uc_skip: 1,
        skip_group: false,
        font_encoding: None,
    };

    let mut paragraphs: Vec<RichTextParagraph> = Vec::new();
    let mut current_runs: Vec<RichTextRun> = Vec::new();
    let mut i = 0usize;
    let mut skip_chars_after_unicode = 0usize;
    let mut pending_high_surrogate: Option<u16> = None;
    let mut doc_encoding: Option<&'static Encoding> = Some(encoding_rs::WINDOWS_1252);
    let mut pending_hex_bytes: Vec<u8> = Vec::new();
    let mut pending_hex_style = RichTextStyle::default();
    let mut pending_hex_enc: Option<&'static Encoding> = Some(encoding_rs::WINDOWS_1252);

    let push_str = |runs: &mut Vec<RichTextRun>, text: &str, style: RichTextStyle| {
        if text.is_empty() {
            return;
        }
        if let Some(last) = runs.last_mut()
            && last.style == style
        {
            last.text.push_str(text);
        } else {
            runs.push(RichTextRun::new(text, style));
        }
    };

    let flush_hex = |hex_bytes: &mut Vec<u8>,
                     hex_style: RichTextStyle,
                     hex_enc: Option<&'static Encoding>,
                     runs: &mut Vec<RichTextRun>|
     -> bool {
        if hex_bytes.is_empty() {
            return true;
        }
        let Some(enc) = hex_enc else {
            if hex_bytes.iter().any(|&b| b >= 0x80) {
                return false;
            }
            let ascii: String = hex_bytes.iter().map(|&b| char::from(b)).collect();
            push_str(runs, &ascii, hex_style);
            hex_bytes.clear();
            return true;
        };
        let (decoded, _) = enc.decode_without_bom_handling(hex_bytes);
        push_str(runs, &decoded, hex_style);
        hex_bytes.clear();
        true
    };

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'{' => {
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                skip_chars_after_unicode = 0;
                stack.push(state);
                i += 1;
            }
            b'}' => {
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                skip_chars_after_unicode = 0;
                if let Some(prev) = stack.pop() {
                    state = prev;
                }
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let next = bytes[i];
                match next {
                    b'\\' | b'{' | b'}' => {
                        if !state.skip_group
                            && skip_chars_after_unicode == 0
                            && pending_hex_enc.is_some_and(|enc| {
                                pending_hex_needs_trail_byte(&pending_hex_bytes, enc)
                            })
                        {
                            pending_hex_bytes.push(next);
                            i += 1;
                            continue;
                        }
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            if skip_chars_after_unicode > 0 {
                                skip_chars_after_unicode -= 1;
                            } else {
                                pending_high_surrogate = None;
                                let ch = next as char;
                                push_str(&mut current_runs, &ch.to_string(), state.style);
                            }
                        }
                        i += 1;
                    }
                    b'*' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        state.skip_group = true;
                        i += 1;
                    }
                    b'~' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            pending_high_surrogate = None;
                            push_str(&mut current_runs, "\u{00A0}", state.style);
                        }
                        i += 1;
                    }
                    b'_' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            pending_high_surrogate = None;
                            push_str(&mut current_runs, "-", state.style);
                        }
                        i += 1;
                    }
                    b'\'' => {
                        if i + 2 < bytes.len() {
                            if !state.skip_group {
                                if skip_chars_after_unicode > 0 {
                                    skip_chars_after_unicode -= 1;
                                } else if let Ok(hex_str) =
                                    std::str::from_utf8(&bytes[i + 1..i + 3])
                                    && let Ok(val) = u8::from_str_radix(hex_str, 16)
                                {
                                    pending_high_surrogate = None;
                                    let active_enc = state.font_encoding.or(doc_encoding);
                                    if !pending_hex_bytes.is_empty()
                                        && (pending_hex_style != state.style
                                            || pending_hex_enc != active_enc)
                                        && !flush_hex(
                                            &mut pending_hex_bytes,
                                            pending_hex_style,
                                            pending_hex_enc,
                                            &mut current_runs,
                                        )
                                    {
                                        return None;
                                    }
                                    if pending_hex_bytes.is_empty() {
                                        pending_hex_style = state.style;
                                        pending_hex_enc = active_enc;
                                    }
                                    pending_hex_bytes.push(val);
                                }
                            }
                            i += 3;
                        } else {
                            i += 1;
                        }
                    }
                    b if b.is_ascii_alphabetic() => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        let word_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = std::str::from_utf8(&bytes[word_start..i]).unwrap_or("");

                        let param_start = i;
                        let mut neg = false;
                        if i < bytes.len() && bytes[i] == b'-' {
                            neg = true;
                            i += 1;
                        }
                        let num_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        let param_bytes = &bytes[param_start..i];
                        let param: Option<i32> = if i > num_start {
                            std::str::from_utf8(&bytes[num_start..i])
                                .ok()
                                .and_then(|s| s.parse::<i32>().ok())
                                .map(|v| if neg { -v } else { v })
                        } else {
                            None
                        };
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }

                        if word == "bin" {
                            i = skip_rtf_binary_payload(param_bytes, i, bytes.len())?;
                            if !state.skip_group {
                                skip_chars_after_unicode =
                                    skip_chars_after_unicode.saturating_sub(1);
                            }
                            continue;
                        }

                        if matches!(
                            word,
                            "fonttbl"
                                | "colortbl"
                                | "stylesheet"
                                | "info"
                                | "pict"
                                | "header"
                                | "footer"
                                | "listtable"
                                | "listoverridetable"
                                | "generator"
                        ) {
                            state.skip_group = true;
                            continue;
                        }
                        if state.skip_group {
                            continue;
                        }

                        match word {
                            "ansicpg" => {
                                if let Some(cp) = param {
                                    doc_encoding = rtf_codepage_to_encoding(cp);
                                }
                            }
                            "mac" => doc_encoding = Some(encoding_rs::MACINTOSH),
                            "ansi" => doc_encoding = Some(encoding_rs::WINDOWS_1252),
                            "deff" => {
                                if let Some(font_id) = param
                                    && state.font_encoding.is_none()
                                {
                                    state.font_encoding = font_encodings.get(&font_id).copied();
                                }
                            }
                            "f" => {
                                if let Some(font_id) = param {
                                    state.font_encoding = font_encodings.get(&font_id).copied();
                                }
                            }
                            "b" => state.style.bold = param != Some(0),
                            "i" => state.style.italic = param != Some(0),
                            "ul" => state.style.underline = param != Some(0),
                            "ulnone" => state.style.underline = false,
                            "strike" | "striked" => state.style.strikethrough = param != Some(0),
                            "plain" => state.style = RichTextStyle::default(),
                            "cf" => {
                                state.style.foreground_argb = param
                                    .and_then(|idx| usize::try_from(idx).ok())
                                    .and_then(|idx| color_table.get(idx).copied().flatten());
                            }
                            "highlight" | "cb" | "chcbpat" => {
                                state.style.background_argb = param
                                    .and_then(|idx| usize::try_from(idx).ok())
                                    .and_then(|idx| color_table.get(idx).copied().flatten());
                            }
                            "uc" => {
                                if let Some(n) = param
                                    && n >= 0
                                {
                                    state.uc_skip = n as usize;
                                }
                            }
                            "u" => {
                                if let Some(code) = param {
                                    let unit = if code < 0 {
                                        (code + 65536) as u16
                                    } else {
                                        (code & 0xFFFF) as u16
                                    };
                                    if (0xD800..=0xDBFF).contains(&unit) {
                                        pending_high_surrogate = Some(unit);
                                    } else if (0xDC00..=0xDFFF).contains(&unit) {
                                        if let Some(hi) = pending_high_surrogate.take() {
                                            let cp = 0x10000
                                                + ((u32::from(hi - 0xD800) << 10)
                                                    | u32::from(unit - 0xDC00));
                                            if let Some(ch) = char::from_u32(cp) {
                                                push_str(
                                                    &mut current_runs,
                                                    &ch.to_string(),
                                                    state.style,
                                                );
                                            }
                                        }
                                    } else {
                                        pending_high_surrogate = None;
                                        if let Some(ch) = char::from_u32(u32::from(unit)) {
                                            push_str(
                                                &mut current_runs,
                                                &ch.to_string(),
                                                state.style,
                                            );
                                        }
                                    }
                                    skip_chars_after_unicode = state.uc_skip;
                                }
                            }
                            "par" | "line" => {
                                pending_high_surrogate = None;
                                paragraphs.push(RichTextParagraph::new(std::mem::take(
                                    &mut current_runs,
                                )));
                            }
                            "tab" => {
                                pending_high_surrogate = None;
                                push_str(&mut current_runs, "\t", state.style);
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        i += 1;
                    }
                }
            }
            _ => {
                if !state.skip_group
                    && skip_chars_after_unicode == 0
                    && b < 0x80
                    && pending_hex_enc
                        .is_some_and(|enc| pending_hex_needs_trail_byte(&pending_hex_bytes, enc))
                {
                    pending_hex_bytes.push(b);
                    i += 1;
                    continue;
                }
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                let ch = if b < 0x80 {
                    i += 1;
                    char::from(b)
                } else if let Some(c) = rtf.get(i..).and_then(|s| s.chars().next()) {
                    i += c.len_utf8();
                    c
                } else {
                    i += 1;
                    char::from(b)
                };
                if !state.skip_group {
                    if skip_chars_after_unicode > 0 {
                        skip_chars_after_unicode -= 1;
                    } else {
                        pending_high_surrogate = None;
                        push_str(&mut current_runs, &ch.to_string(), state.style);
                    }
                }
            }
        }
    }

    if !flush_hex(
        &mut pending_hex_bytes,
        pending_hex_style,
        pending_hex_enc,
        &mut current_runs,
    ) {
        return None;
    }

    if !current_runs.is_empty() || paragraphs.is_empty() {
        paragraphs.push(RichTextParagraph::new(current_runs));
    }

    let doc = RichTextDocument { paragraphs }.normalized();
    if doc.plain_text().trim().is_empty() {
        None
    } else {
        Some(doc)
    }
}

fn rtf_codepage_to_encoding(codepage: i32) -> Option<&'static Encoding> {
    Some(match codepage {
        874 => encoding_rs::WINDOWS_874,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 | 28591 => encoding_rs::WINDOWS_1252,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        10000 => encoding_rs::MACINTOSH,
        54936 => encoding_rs::GB18030,
        65001 => encoding_rs::UTF_8,
        _ => return None,
    })
}

fn rtf_fcharset_to_encoding(fcharset: i32) -> Option<&'static Encoding> {
    Some(match fcharset {
        0 => encoding_rs::WINDOWS_1252,
        128 => encoding_rs::SHIFT_JIS,
        129 => encoding_rs::EUC_KR,
        134 => encoding_rs::GBK,
        136 => encoding_rs::BIG5,
        161 => encoding_rs::WINDOWS_1253,
        162 => encoding_rs::WINDOWS_1254,
        163 => encoding_rs::WINDOWS_1258,
        177 => encoding_rs::WINDOWS_1255,
        178 => encoding_rs::WINDOWS_1256,
        186 => encoding_rs::WINDOWS_1257,
        204 => encoding_rs::WINDOWS_1251,
        222 => encoding_rs::WINDOWS_874,
        238 => encoding_rs::WINDOWS_1250,
        _ => return None,
    })
}

fn parse_rtf_font_encodings(rtf: &str) -> HashMap<i32, &'static Encoding> {
    let mut map = HashMap::new();
    let Some(start) = rtf.find("{\\fonttbl") else {
        return map;
    };
    let bytes = &rtf.as_bytes()[start + "{\\fonttbl".len()..];
    let mut depth = 1usize;
    let mut i = 0usize;
    let mut current_font: Option<i32> = None;
    let mut current_enc: Option<&'static Encoding> = None;

    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                if let (Some(fid), Some(enc)) = (current_font, current_enc) {
                    map.insert(fid, enc);
                }
                if depth > 1 {
                    current_font = None;
                    current_enc = None;
                }
                depth -= 1;
                i += 1;
            }
            b';' => {
                if let (Some(fid), Some(enc)) = (current_font, current_enc) {
                    map.insert(fid, enc);
                }
                current_font = None;
                current_enc = None;
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                if bytes[i].is_ascii_alphabetic() {
                    let word_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word = std::str::from_utf8(&bytes[word_start..i]).unwrap_or("");
                    let mut neg = false;
                    if i < bytes.len() && bytes[i] == b'-' {
                        neg = true;
                        i += 1;
                    }
                    let num_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let param = if i > num_start {
                        std::str::from_utf8(&bytes[num_start..i])
                            .ok()
                            .and_then(|s| s.parse::<i32>().ok())
                            .map(|v| if neg { -v } else { v })
                    } else {
                        None
                    };
                    if i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                    match (word, param) {
                        ("f", Some(fid)) => current_font = Some(fid),
                        ("fcharset", Some(cs)) => {
                            if let Some(enc) = rtf_fcharset_to_encoding(cs) {
                                current_enc = Some(enc);
                            }
                        }
                        ("cpg", Some(cp)) => {
                            if let Some(enc) = rtf_codepage_to_encoding(cp) {
                                current_enc = Some(enc);
                            }
                        }
                        _ => {}
                    }
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    map
}

fn parse_rtf_color_table(rtf: &str) -> Vec<Option<i32>> {
    let Some(start) = rtf.find("{\\colortbl") else {
        return Vec::new();
    };
    let rest = &rtf[start + "{\\colortbl".len()..];
    let Some(end) = rest.find('}') else {
        return Vec::new();
    };
    let body = &rest[..end];
    let mut table = Vec::new();
    for entry in body.split(';') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            table.push(None);
            continue;
        }
        let mut r: Option<u8> = None;
        let mut g: Option<u8> = None;
        let mut b: Option<u8> = None;
        for token in trimmed.split('\\') {
            if let Some(v) = token.strip_prefix("red") {
                r = v.trim().parse::<u8>().ok();
            } else if let Some(v) = token.strip_prefix("green") {
                g = v.trim().parse::<u8>().ok();
            } else if let Some(v) = token.strip_prefix("blue") {
                b = v.trim().parse::<u8>().ok();
            }
        }
        if let (Some(r), Some(g), Some(b)) = (r, g, b) {
            let argb = ((0xFFu32 << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
                as i32;
            table.push(Some(argb));
        } else {
            table.push(None);
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_image_strategy_matches_kotlin_thresholds_and_decode_sizes() {
        let s = SmartImageDisplayStrategy::default();

        // Long screenshot: aspect > 3.0 AND height > 2000 -> FillWidth + TopCenter.
        assert_eq!(
            s.compute(1080.0, 4000.0, 252.0, 192.0),
            SmartImageDisplayResult {
                content_scale: SmartImageContentScale::FillWidth,
                alignment: SmartImageAlignment::TopCenter,
            }
        );
        // Boundary cases -> Fit + Center.
        assert_eq!(
            s.compute(500.0, 2000.0, 252.0, 192.0).content_scale,
            SmartImageContentScale::Fit
        );
        assert_eq!(
            s.compute(1000.0, 3000.0, 252.0, 192.0).content_scale,
            SmartImageContentScale::Fit
        );

        // Similar aspect ratios -> Crop + Center.
        assert_eq!(
            s.compute(1920.0, 1080.0, 252.0, 192.0).content_scale,
            SmartImageContentScale::Crop
        );
        assert_eq!(
            s.compute(512.0, 512.0, 252.0, 192.0).content_scale,
            SmartImageContentScale::Crop
        );

        // Disparate aspect ratios -> Fit + Center.
        assert_eq!(
            s.compute(1920.0, 400.0, 252.0, 192.0).content_scale,
            SmartImageContentScale::Fit
        );
        assert_eq!(
            s.compute(1170.0, 2532.0, 252.0, 192.0).content_scale,
            SmartImageContentScale::Fit
        );

        // Decode max pixel sizes.
        assert_eq!(
            s.compute_decode_max_pixel_size(
                Some(1920.0),
                Some(1080.0),
                504.0,
                384.0,
                4096,
                1.0,
                1.0
            ),
            683
        );
        assert_eq!(
            s.compute_decode_max_pixel_size(
                Some(1080.0),
                Some(4000.0),
                504.0,
                384.0,
                4096,
                1.0,
                1.0
            ),
            1867
        );
        assert_eq!(
            s.compute_decode_max_pixel_size(
                Some(1080.0),
                Some(20000.0),
                504.0,
                384.0,
                4096,
                1.0,
                1.0
            ),
            4096
        );
        assert_eq!(
            s.compute_decode_max_pixel_size(Some(64.0), Some(64.0), 504.0, 384.0, 4096, 1.0, 1.0),
            64
        );
        // Unknown source fallback honors scale and floor.
        assert_eq!(
            s.compute_decode_max_pixel_size(
                None,
                None,
                200.0,
                100.0,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                1.5,
                512.0
            ),
            512
        );
        assert_eq!(
            s.compute_decode_max_pixel_size(
                None,
                None,
                200.0,
                100.0,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                1.0,
                1.0
            ),
            200
        );
        assert_eq!(SMART_IMAGE_CARD_DECODE_MAX_CAP, 2048);
        assert_eq!(
            s.compute_decode_max_pixel_size(
                Some(1080.0),
                Some(20000.0),
                504.0,
                384.0,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                1.0,
                1.0
            ),
            2048
        );

        // Unified compute_request_size handles FillWidth, Crop, and Fit consistently.
        let req_long = s.compute_request_size(1080.0, 4000.0, 504.0, 384.0);
        assert!((req_long.width - 504.0).abs() < 0.5);
        assert!((req_long.height - 1866.67).abs() < 0.5);
        let req_crop = s.compute_request_size(1920.0, 1080.0, 504.0, 384.0);
        assert!((req_crop.width - 682.67).abs() < 0.5);
        assert!((req_crop.height - 384.0).abs() < 0.5);
        let req_fit = s.compute_request_size(1920.0, 400.0, 504.0, 384.0);
        assert!((req_fit.width - 504.0).abs() < 0.5);
        assert!((req_fit.height - 105.0).abs() < 0.5);
    }

    #[test]
    fn long_screenshot_top_slice_plan_covers_normal_narrow_clamped_and_skipped_cases() {
        let s = SmartImageDisplayStrategy::default();

        // Standard long screenshot: 1000x12000 on 504x400 card -> 504x6048 scaled, 504x504 top slice.
        assert_eq!(
            s.compute_long_screenshot_top_slice_plan(
                1000,
                12000,
                1000,
                12000,
                true,
                504,
                400,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                65535
            ),
            Some(LongScreenshotTopSlicePlan {
                scaled_width: 504,
                scaled_height: 6048,
                needs_scaling: true,
                bounds_x: 0,
                bounds_y: 0,
                slice_width: 504,
                slice_height: 504,
            })
        );

        // Narrow long screenshot: 400x4800 on 504x400 card -> never upscales past native 400px width.
        assert_eq!(
            s.compute_long_screenshot_top_slice_plan(
                400,
                4800,
                400,
                4800,
                true,
                504,
                400,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                65535
            ),
            Some(LongScreenshotTopSlicePlan {
                scaled_width: 400,
                scaled_height: 4800,
                needs_scaling: false,
                bounds_x: 0,
                bounds_y: 0,
                slice_width: 400,
                slice_height: 504,
            })
        );

        // Extreme tall screenshot triggers max_scaled_height=65535 (WIC) clamp cleanly.
        let wic_clamped = s
            .compute_long_screenshot_top_slice_plan(
                1000,
                200_000,
                1000,
                200_000,
                true,
                504,
                400,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                65535,
            )
            .expect("extreme tall screenshot should produce clamped slice plan");
        assert!(wic_clamped.scaled_height <= 65535);
        assert_eq!(wic_clamped.scaled_width, 327);
        assert_eq!(wic_clamped.slice_width, 327);
        assert_eq!(wic_clamped.slice_height, 504);
        assert!(wic_clamped.needs_scaling);

        // Ordinary portrait image (Crop) -> None.
        assert_eq!(
            s.compute_long_screenshot_top_slice_plan(
                1000,
                1050,
                1000,
                1050,
                true,
                504,
                384,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                65535
            ),
            None
        );

        // EXIF-rotated image (flag false or swapped raw/oriented dims) -> None.
        assert_eq!(
            s.compute_long_screenshot_top_slice_plan(
                1000,
                12000,
                1000,
                12000,
                false,
                504,
                400,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                65535
            ),
            None
        );
        assert_eq!(
            s.compute_long_screenshot_top_slice_plan(
                12000,
                1000,
                1000,
                12000,
                true,
                504,
                400,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                65535
            ),
            None
        );

        // Detail dialog / zero target -> None.
        assert_eq!(
            s.compute_long_screenshot_top_slice_plan(
                1000,
                12000,
                1000,
                12000,
                true,
                0,
                0,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                65535
            ),
            None
        );

        // Boundary: scaled_height <= max_slice_h -> None (no slice needed).
        assert_eq!(
            s.compute_long_screenshot_top_slice_plan(
                600,
                2001,
                600,
                2001,
                true,
                600,
                2048,
                SMART_IMAGE_CARD_DECODE_MAX_CAP,
                65535
            ),
            None
        );

        // Small max_dim_cap_px below SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX must never panic.
        let small_cap = s
            .compute_long_screenshot_top_slice_plan(
                1000, 12000, 1000, 12000, true, 504, 400, 32, 65535,
            )
            .expect("small cap should clamp safely without panicking");
        assert_eq!(small_cap.scaled_width, 32);
        assert_eq!(small_cap.slice_width, 32);
        assert_eq!(small_cap.slice_height, 32);
    }

    #[test]
    fn bytes_labels_badges_and_extensions_match_kotlin() {
        assert_eq!(format_card_bytes(0), "");
        assert_eq!(format_card_bytes(-10), "");
        assert_eq!(format_card_bytes(500), "500 B");
        assert_eq!(format_card_bytes(1023), "1023 B");
        assert_eq!(format_card_bytes(1024), "1 KB");
        assert_eq!(format_card_bytes(1536), "1.5 KB");
        assert_eq!(format_card_bytes(2048), "2 KB");
        assert_eq!(format_card_bytes(1024 * 1024), "1 MB");
        assert_eq!(format_card_bytes(1_863_330), "1.7 MB");
        assert_eq!(format_card_bytes(1024 * 1024 * 1024), "1 GB");

        assert_eq!(image_format_label(Some(".png")), Some("PNG".into()));
        assert_eq!(image_format_label(Some(" jpeg ")), Some("JPEG".into()));
        assert_eq!(image_format_label(Some("   ")), None);
        assert_eq!(
            image_format_label_from_path("/tmp/photo.WebP"),
            Some("WEBP".into())
        );

        assert_eq!(
            image_resolution_label(Some(1920), Some(1080)),
            Some("1920 × 1080".into())
        );
        assert_eq!(image_resolution_label(Some(0), Some(1080)), None);

        assert_eq!(count_badge_label(2), "2");
        assert_eq!(count_badge_label(99), "99");
        assert_eq!(count_badge_label(100), "99+");
        assert_eq!(format_count_badge(1), None);
        assert_eq!(format_count_badge(5), Some("5".into()));
        assert_eq!(format_count_badge(120), Some("99+".into()));

        assert!(is_video_file_path(r"C:\clips\demo.mp4"));
        assert!(is_video_file_path("/clips/cam.mts"));
        assert!(is_video_file_path("/clips/disc.vob"));
        assert!(is_video_file_path("/clips/clip.ogv"));
        assert!(!is_video_file_path(r"C:\src\index.ts"));
        assert!(!is_video_file_path("/src/app.ts"));

        assert!(is_svg_file_path(r"C:\icons\logo.SVG"));
        assert!(!is_svg_file_path("/icons/logo.png"));
        assert!(is_animated_image_path("/a/b.gif"));
        assert!(is_animated_image_path("/a/b.WEBP"));
        assert!(!is_animated_image_path("/a/b.png"));

        assert_eq!(
            build_image_info_labels(
                Some("In Downloads"),
                Some(".png"),
                Some(1920),
                Some(1080),
                1536
            ),
            vec!["In Downloads", "PNG", "1920 × 1080", "1.5 KB"]
        );
        assert_eq!(
            build_image_metadata_chips(Some(".webp"), Some(1200), Some(800), 2048),
            vec!["WEBP", "1200 × 800", "2 KB"]
        );
        assert_eq!(resolve_text_card_font_size(140.0), 15.0);
        assert_eq!(resolve_text_card_font_size(192.0), 16.0);
    }

    #[test]
    fn svg_dimension_parser_handles_explicit_viewbox_and_overflow_bounds() {
        assert_eq!(
            parse_svg_dimensions(
                r#"<svg width="256px" height="128px" xmlns="http://www.w3.org/2000/svg"></svg>"#
            ),
            Some(SvgDimensions {
                width: 256,
                height: 128
            })
        );
        assert_eq!(
            parse_svg_dimensions(r#"<svg viewBox="0 0 640 480"></svg>"#),
            Some(SvgDimensions {
                width: 640,
                height: 480
            })
        );
        assert_eq!(
            parse_svg_dimensions(r#"<svg viewBox="-10,-20 100.4,49.6">"#),
            Some(SvgDimensions {
                width: 100,
                height: 50
            })
        );
        // Must not confuse stroke-width with width.
        assert_eq!(
            parse_svg_dimensions(r#"<svg stroke-width="2" viewBox="0 0 32 16"></svg>"#),
            Some(SvgDimensions {
                width: 32,
                height: 16
            })
        );
        assert_eq!(parse_svg_dimensions("not an svg"), None);
        assert_eq!(
            parse_svg_dimensions(r#"<svg width="0" height="100"></svg>"#),
            None
        );
        assert_eq!(
            parse_svg_dimensions(r#"<svg width="0.2" height="0.2"></svg>"#),
            None
        );
        let huge = "9".repeat(30);
        assert_eq!(
            parse_svg_dimensions(&format!(r#"<svg width="{huge}" height="100"></svg>"#)),
            None
        );
        let inf = "9".repeat(320);
        assert_eq!(
            parse_svg_dimensions(&format!(r#"<svg viewBox="0 0 {inf} 100"></svg>"#)),
            None
        );
        // Non-ASCII trailing units must never panic on UTF-8 byte boundaries and should fall back to viewBox.
        assert_eq!(
            parse_svg_dimensions(
                r#"<svg width="100像素" height="50像素" viewBox="0 0 320 180"></svg>"#
            ),
            Some(SvgDimensions {
                width: 320,
                height: 180
            })
        );
        assert_eq!(
            parse_svg_dimensions(r#"<svg width="100😀" height="50°"></svg>"#),
            None
        );
        assert_eq!(
            parse_svg_dimensions(r#"<svg width="°" height="50"></svg>"#),
            None
        );
    }

    #[test]
    fn file_card_display_info_handles_single_folder_and_multi_file() {
        let single = resolve_file_card_display_info(
            1,
            Some("report.pdf"),
            Some("/tmp/report.pdf"),
            "report.pdf",
            Some("In Downloads"),
            0,
            Some(false),
            Some(1536),
            "Folder",
        );
        assert_eq!(single.title.as_deref(), Some("report.pdf"));
        assert_eq!(single.subtitle, "In Downloads · 1.5 KB");

        let folder = resolve_file_card_display_info(
            1,
            Some("Projects"),
            Some(r"C:\Projects\"),
            "Projects",
            Some("In Desktop"),
            4096,
            Some(true),
            None,
            "Folder",
        );
        assert_eq!(folder.title.as_deref(), Some("Projects"));
        assert_eq!(folder.subtitle, "In Desktop · Folder");

        let multi = resolve_file_card_display_info(
            3,
            Some("a.txt"),
            Some("/tmp/a.txt"),
            "a.txt, b.txt, c.txt",
            Some("In Work"),
            999,
            None,
            None,
            "Folder",
        );
        assert_eq!(multi.title, None);
        assert_eq!(multi.subtitle, "In Work · a.txt, b.txt, c.txt");

        let fallback_name = resolve_file_card_display_info(
            1,
            None,
            Some(r"C:\dir\sub\archive.tar.gz\"),
            "",
            None,
            1024,
            None,
            None,
            "Folder",
        );
        assert_eq!(fallback_name.title.as_deref(), Some("archive.tar.gz"));
        assert_eq!(fallback_name.subtitle, "1 KB");
    }

    #[test]
    fn url_helpers_strip_scheme_and_middle_ellipsize() {
        assert_eq!(
            remove_url_scheme("https://crosspaste.com/docs/intro"),
            "crosspaste.com/docs/intro"
        );
        assert_eq!(
            remove_url_scheme("crosspaste.com/no-scheme"),
            "crosspaste.com/no-scheme"
        );

        let url = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/138/files";
        let truncated = middle_ellipsis_url(url, 30, 0.6);
        assert_eq!(truncated.chars().count(), 30);
        assert_eq!(truncated, "https://github.co…ll/138/files");

        // Width-aware URL card formatter strips scheme, accounts for wide CJK/emoji cells, and
        // never splits combining marks or ZWJ emoji sequences.
        let cjk_url = "https://example.com/这是一段非常长的中文路径标题内容测试地址/末端";
        let formatted_cjk = format_url_middle_ellipsis_for_width(cjk_url, 260, 1, 0.6);
        assert!(!formatted_cjk.starts_with("https://"));
        assert!(formatted_cjk.starts_with("example.com/"));
        assert!(formatted_cjk.contains('…'));
        assert!(formatted_cjk.ends_with("末端"));
        let cjk_cells = UnicodeWidthStr::width(formatted_cjk.as_str());
        assert!(cjk_cells <= url_char_budget(260, 1));

        let zwj_url = format!(
            "https://a.co/{}e\u{0301}👨‍👩‍👧‍👦/{}",
            "x".repeat(12),
            "y".repeat(40)
        );
        let formatted_zwj = format_url_middle_ellipsis_for_width(&zwj_url, 200, 1, 0.6);
        assert!(!formatted_zwj.contains("\u{200D}…"));
        assert!(!formatted_zwj.contains("…\u{0301}"));
        assert!(!formatted_zwj.contains("…\u{200D}"));

        // Non-Latin combining marks (e.g. Japanese voiced sound mark U+3099) must stay attached to
        // their base kana rather than detaching onto the ellipsis.
        let jp_nfd_url = format!(
            "https://example.com/{}か\u{3099}{}",
            "x".repeat(32),
            "y".repeat(12)
        );
        let formatted_jp = format_url_middle_ellipsis_for_width(&jp_nfd_url, 260, 1, 0.6);
        assert!(formatted_jp.contains('…'));
        assert!(!formatted_jp.contains("…\u{3099}"));
        assert!(!formatted_jp.contains("か…"));
    }

    #[test]
    fn animated_sampling_plan_and_exif_transform_sizes() {
        assert_eq!(clamp_animation_frame_delay_ms(0), 100);
        assert_eq!(clamp_animation_frame_delay_ms(10), 20);
        assert_eq!(clamp_animation_frame_delay_ms(125), 125);
        assert_eq!(clamp_min_animation_frame_delay_ms(None), 20);
        assert_eq!(clamp_min_animation_frame_delay_ms(Some(0)), 20);
        assert_eq!(clamp_min_animation_frame_delay_ms(Some(150)), 150);

        let delays130 = vec![33; 130];
        let plan = build_animated_frame_sampling_plan(&delays130, 32);
        assert_eq!(plan.kept_frame_indices.len(), 32);
        assert_eq!(plan.kept_frame_indices[0], 0);
        assert_eq!(*plan.kept_frame_indices.last().unwrap(), 129);
        assert_eq!(plan.merged_frame_delays_ms.iter().sum::<i32>(), 130 * 33);

        let rotated = compute_exif_transform_sizes(1200, 600, 600, 1200, 160);
        assert!(rotated.needs_scaling);
        assert_eq!(rotated.transform_scaled_width, 160);
        assert_eq!(rotated.transform_scaled_height, 80);
        assert_eq!(rotated.output_oriented_width, 80);
        assert_eq!(rotated.output_oriented_height, 160);
    }

    #[test]
    fn title_edit_decision_paste_detail_and_drag_geometry() {
        assert_eq!(decide_title_edit("Text", "   "), TitleEditDecision::Revert);
        assert_eq!(
            decide_title_edit("Notes", "  Notes "),
            TitleEditDecision::Unchanged {
                title: "Notes".into()
            }
        );
        assert_eq!(
            decide_title_edit("Text", "  Snippet  "),
            TitleEditDecision::Commit {
                title: "Snippet".into()
            }
        );
        // Untouched legacy untrimmed title (e.g. opened then blurred) must NOT trigger a write.
        assert_eq!(
            decide_title_edit("  Legacy  ", "  Legacy  "),
            TitleEditDecision::Unchanged {
                title: "  Legacy  ".into()
            }
        );
        // Trimming leading/trailing whitespace off a legacy untrimmed title must persist.
        assert_eq!(
            decide_title_edit("  Legacy  ", "Legacy"),
            TitleEditDecision::Commit {
                title: "Legacy".into()
            }
        );

        let min_host = compute_paste_detail_layout_metrics(1280.0, 250.0);
        assert_eq!(min_host.max_height, 226.0);
        let large_host = compute_paste_detail_layout_metrics(1920.0, 1080.0);
        assert_eq!(large_host.width, PASTE_DETAIL_DEFAULT_WIDTH);
        assert_eq!(large_host.max_height, PASTE_DETAIL_DEFAULT_MAX_HEIGHT);

        assert_eq!(
            compute_card_drag_preview_size(258.0, 258.0),
            Some(CardDragPreviewSize {
                width: 219,
                height: 219
            })
        );
        assert_eq!(compute_card_drag_preview_size(0.0, 258.0), None);
        assert_eq!(
            compute_card_drag_hotspot(None, None, 258, 258, 219, 219),
            CardDragHotspot { x: 110, y: 110 }
        );
        assert_eq!(
            compute_card_drag_anchor_point(65.0, 195.0, 260.0, 260.0, 200, 200),
            CardDragAnchorPoint { x: 50.0, y: 150.0 }
        );
    }

    #[test]
    fn rich_text_digest_truncation_rtf_parser_and_rtf_truncator() {
        assert_eq!(compute_rich_text_preview_digest(None, None), "0");
        let d1 = compute_rich_text_preview_digest(Some("<b>Hello</b>"), None);
        let d2 = compute_rich_text_preview_digest(Some("<i>Hello</i>"), None);
        assert_ne!(d1, d2);
        assert_eq!(
            d1,
            compute_rich_text_preview_digest(Some("<b>Hello</b>"), None)
        );

        // RTF parser: bold, italic, color, surrogate emoji, GBK codepage.
        let rtf =
            r#"{\rtf1\ansi{\colortbl;\red255\green0\blue0;}{\b Hello }{\i\cf1 World}\par Next}"#;
        let doc = parse_rtf_to_rich_text(rtf).expect("valid RTF");
        assert_eq!(doc.paragraphs.len(), 2);
        assert_eq!(doc.plain_text(), "Hello World\nNext");
        assert!(doc.paragraphs[0].runs[0].style.bold);
        assert_eq!(
            doc.paragraphs[0].runs[1].style.foreground_argb,
            Some(0xFFFF_0000u32 as i32)
        );

        let emoji_rtf = r#"{\rtf1\ansi\uc1 Hi \u-10179?\u-8704?!}"#;
        assert_eq!(
            parse_rtf_to_rich_text(emoji_rtf).unwrap().plain_text(),
            "Hi 😀!"
        );

        let gbk_rtf = r#"{\rtf1\ansi\ansicpg936 \'c4\'e3\'ba\'c3}"#;
        assert_eq!(
            parse_rtf_to_rich_text(gbk_rtf).unwrap().plain_text(),
            "你好"
        );

        // RTF parser skips \binN payloads, resets \u fallback on group boundaries, and decodes
        // Shift_JIS hex lead bytes followed by literal ASCII trail bytes (\'83A -> ア).
        assert_eq!(
            parse_rtf_to_rich_text(r#"{\rtf1\ansi before\bin5 }xyz}after}"#)
                .unwrap()
                .plain_text(),
            "beforeafter"
        );
        assert_eq!(
            parse_rtf_to_rich_text(r#"{\rtf1\ansi\uc1 {\b \u20013}abc}"#)
                .unwrap()
                .plain_text(),
            "中abc"
        );
        assert_eq!(
            parse_rtf_to_rich_text(
                r#"{\rtf1\ansi\ansicpg932{\fonttbl{\f0\fcharset128 MS;}}\f0\'83A~\'83\\}"#
            )
            .unwrap()
            .plain_text(),
            "ア~ソ"
        );
        assert!(parse_rtf_to_rich_text(r#"{\rtf1\ansi\bin99999999999999999999 abc}"#).is_none());

        // RTF truncator guards \bin overflow and strips \pict.
        assert!(
            truncate_rtf_for_preview(
                r#"{\rtf1\ansi \bin99999999999999999999999999 Hello}"#,
                20,
                1600,
                48 * 1024
            )
            .is_none()
        );
        assert!(
            truncate_rtf_for_preview(r#"{\rtf1\ansi \bin-5 Hello}"#, 20, 1600, 48 * 1024).is_none()
        );
        let valid_bin =
            truncate_rtf_for_preview(r#"{\rtf1\ansi \bin4 ABCDHello}"#, 20, 1600, 48 * 1024)
                .unwrap();
        assert!(!valid_bin.contains("ABCD"));
        assert!(valid_bin.contains("Hello"));

        // RTF truncator preserves complete raw UTF-8 characters, paired \uN UTF-16 surrogates,
        // \uc2 fallback bytes, and multibyte \'hh CJK sequences at the truncation boundary.
        let utf8_trunc = truncate_rtf_for_preview(r#"{\rtf1\ansi\bin0 你好世界}"#, 20, 2, 4096)
            .expect("truncated utf8 rtf");
        assert!(!utf8_trunc.contains('\u{FFFD}'));
        assert_eq!(
            parse_rtf_to_rich_text(&utf8_trunc).unwrap().plain_text(),
            "你好"
        );

        let surrogate_trunc =
            truncate_rtf_for_preview(r#"{\rtf1\ansi\uc1\bin0 A\u-10179?\u-8704?B}"#, 20, 2, 4096)
                .expect("truncated surrogate rtf");
        assert_eq!(
            parse_rtf_to_rich_text(&surrogate_trunc)
                .unwrap()
                .plain_text(),
            "A😀"
        );

        // Tight max_bytes cutting between high and low surrogate rewinds cleanly before the high surrogate.
        let tight_surrogate =
            truncate_rtf_for_preview(r#"{\rtf1\ansi\uc1\bin0 A\u-10179?\u-8704?B}"#, 20, 10, 12)
                .expect("tight surrogate rtf");
        assert_eq!(
            parse_rtf_to_rich_text(&tight_surrogate)
                .unwrap()
                .plain_text(),
            "A"
        );

        let uc2_trunc = truncate_rtf_for_preview(
            r#"{\rtf1\ansi\uc2\bin0 \u20013\'d6\'d0\u25991\'ce\'c4\u23383\'d7\'d6}"#,
            20,
            2,
            4096,
        )
        .expect("truncated uc2 rtf");
        assert_eq!(
            parse_rtf_to_rich_text(&uc2_trunc).unwrap().plain_text(),
            "中文"
        );

        let gbk_trunc = truncate_rtf_for_preview(
            r#"{\rtf1\ansi\ansicpg936\bin0 \'c4\'e3\'ba\'c3}"#,
            20,
            1,
            4096,
        )
        .expect("truncated gbk rtf");
        assert_eq!(
            parse_rtf_to_rich_text(&gbk_trunc).unwrap().plain_text(),
            "你"
        );

        // Raw CR/LF between multibyte hex escape bytes must not split the character at max_chars.
        let gbk_crlf_rtf = format!(
            "{{\\rtf1\\ansi\\ansicpg936\\bin0 {}\\'c4\r\n\\'e3tail}}",
            "a".repeat(599)
        );
        let gbk_crlf_trunc =
            truncate_rtf_for_preview(&gbk_crlf_rtf, 20, 600, 4096).expect("crlf gbk rtf");
        let gbk_crlf_text = parse_rtf_to_rich_text(&gbk_crlf_trunc)
            .unwrap()
            .plain_text();
        assert_eq!(gbk_crlf_text.chars().count(), 600);
        assert!(gbk_crlf_text.ends_with('你'));

        // Stripping \binN fallbacks or skipped groups after \uN must not eat subsequent body text.
        let bin_fallback =
            truncate_rtf_for_preview(r#"{\rtf1\ansi\uc1 \u123\bin3 xyzword}"#, 20, 10, 4096)
                .expect("bin fallback rtf");
        assert_eq!(
            parse_rtf_to_rich_text(&bin_fallback).unwrap().plain_text(),
            "{word"
        );
        let pict_after_unicode =
            truncate_rtf_for_preview(r#"{\rtf1\ansi\uc1 \u20013{\pict 00}BC}"#, 20, 10, 4096)
                .expect("pict after unicode rtf");
        assert_eq!(
            parse_rtf_to_rich_text(&pict_after_unicode)
                .unwrap()
                .plain_text(),
            "中BC"
        );

        let injected =
            inject_rtf_default_font_size(r#"{\rtf1\ansi {\b Bold}\par \plain Reset}"#, 14.0);
        assert!(injected.contains(r"\fs28"));
        assert!(injected.contains(r"\plain\fs28"));
    }

    #[test]
    fn shared_text_preview_limits_and_sanitizers_bound_large_inputs() {
        let limits = ui_text_preview_limits();
        assert_eq!(limits.card_rich_text_max_lines, 12);
        assert_eq!(limits.card_rich_text_max_chars, 600);
        assert_eq!(limits.detail_text_preview_max_chars, 200_000);
        assert_eq!(limits.display_label_max_chars, 512);
        assert_eq!(limits.detail_url_label_max_chars, 2_048);
        assert_eq!(limits.url_ellipsis_max_input_chars, 2_048);

        let clean = sanitize_bounded_display_text("hello", 10);
        assert_eq!(clean.text, "hello");
        assert!(!clean.was_truncated);

        let exact = sanitize_bounded_display_text("你好世界", 4);
        assert_eq!(exact.text, "你好世界");
        assert!(!exact.was_truncated);

        let trunc = sanitize_bounded_display_text("你好世界!", 4);
        assert_eq!(trunc.text, "你好世界…");
        assert!(trunc.was_truncated);

        let nul_and_trunc = sanitize_bounded_display_text("a\0b\0cdef", 4);
        assert_eq!(nul_and_trunc.text, "a\u{FFFD}b\u{FFFD}…");
        assert!(nul_and_trunc.was_truncated);

        let nul_within = sanitize_bounded_display_text("a\0b", 10);
        assert_eq!(nul_within.text, "a\u{FFFD}b");
        assert!(!nul_within.was_truncated);

        let zero = sanitize_bounded_display_text("abc", 0);
        assert_eq!(zero.text, "");
        assert!(zero.was_truncated);

        let zero_empty = sanitize_bounded_display_text("", 0);
        assert_eq!(zero_empty.text, "");
        assert!(!zero_empty.was_truncated);

        // Zero-allocation Cow fast path borrows unchanged strings.
        let (cow, was_trunc) = sanitize_bounded_display_text_cow("plain-ascii", 32);
        assert!(matches!(cow, Cow::Borrowed("plain-ascii")));
        assert!(!was_trunc);

        // Pre-clamping a huge URL preserves head + tail and replaces embedded NULs.
        let huge_url = format!(
            "example.com/start/{}/end-segment\0tail",
            "x".repeat(100_000)
        );
        let clamped = clamp_url_input_for_ellipsis(&huge_url, 64);
        assert_eq!(clamped.chars().count(), 64);
        assert!(clamped.starts_with("example.com/start/"));
        assert!(clamped.contains('…'));
        assert!(clamped.ends_with("end-segment\u{FFFD}tail"));
        assert!(!clamped.contains('\0'));

        assert_eq!(clamp_url_input_for_ellipsis("abcdef", 3), "abc…");
        assert_eq!(clamp_url_input_for_ellipsis("abcdef", 0), "");

        // Truncated rich-text previews must not retain original multi-thousand run capacity.
        let mut many_runs_html = String::from("<p>");
        for i in 0..3_600 {
            if i % 2 == 0 {
                many_runs_html.push_str("<b>a</b>");
            } else {
                many_runs_html.push_str("<i>b</i>");
            }
        }
        many_runs_html.push_str("</p>");
        let preview = parse_html_preview(
            &many_runs_html,
            CARD_RICH_TEXT_PREVIEW_MAX_LINES as usize,
            CARD_RICH_TEXT_PREVIEW_MAX_CHARS as usize,
        )
        .expect("html preview");
        assert_eq!(preview.paragraphs.len(), 1);
        assert_eq!(
            preview.paragraphs[0].runs.len(),
            CARD_RICH_TEXT_PREVIEW_MAX_CHARS as usize
        );
        assert!(
            preview.paragraphs[0].runs.capacity() <= CARD_RICH_TEXT_PREVIEW_MAX_CHARS as usize,
            "retained run capacity {} should not exceed preview char budget {}",
            preview.paragraphs[0].runs.capacity(),
            CARD_RICH_TEXT_PREVIEW_MAX_CHARS
        );
    }

    #[test]
    fn card_open_decision_aligns_url_media_multi_file_and_non_regular_rules() {
        assert!(!is_previewable_image_path("/tmp/icon.svg"));
        assert!(!is_previewable_media_path(r"C:\Sync\icon.SVG"));
        assert!(is_previewable_image_path("/tmp/photo.HEIC"));
        assert!(is_previewable_media_path(r"C:\Videos\clip.mp4"));
        assert!(!is_previewable_media_path("/tmp/index.ts"));

        assert_eq!(
            resolve_card_open_decision(
                1,
                crate::PasteKind::Text,
                None,
                None,
                "",
                None,
                1,
                LocalFileProbe::Missing,
            ),
            CardOpenDecision::OpenBubbleEditor { paste_id: 1 }
        );
        assert_eq!(
            resolve_card_open_decision(
                2,
                crate::PasteKind::Color,
                Some(0xFF11_2233_u32 as i32),
                None,
                "",
                None,
                1,
                LocalFileProbe::Missing,
            ),
            CardOpenDecision::OpenColorPicker {
                paste_id: 2,
                initial_argb: 0xFF11_2233_u32 as i32
            }
        );
        assert_eq!(
            resolve_card_open_decision(
                3,
                crate::PasteKind::Rtf,
                None,
                None,
                "",
                None,
                1,
                LocalFileProbe::Missing,
            ),
            CardOpenDecision::OpenRtfExternal { paste_id: 3 }
        );
        assert_eq!(
            resolve_card_open_decision(
                4,
                crate::PasteKind::Url,
                None,
                Some("crosspaste.com/docs"),
                "",
                None,
                1,
                LocalFileProbe::Missing,
            ),
            CardOpenDecision::OpenUrl {
                url: "https://crosspaste.com/docs".into()
            }
        );
        assert_eq!(
            resolve_card_open_decision(
                5,
                crate::PasteKind::Url,
                None,
                Some("https://example.com/\nfoo"),
                "",
                None,
                1,
                LocalFileProbe::Missing,
            ),
            CardOpenDecision::InvalidUrl {
                raw: "https://example.com/\nfoo".into()
            }
        );
        assert_eq!(
            resolve_card_open_decision(
                6,
                crate::PasteKind::File,
                None,
                None,
                "",
                Some(r"C:\Pictures\a.png"),
                2,
                LocalFileProbe::RegularFile,
            ),
            CardOpenDecision::RevealFile {
                path: r"C:\Pictures\a.png".into()
            }
        );
        assert_eq!(
            resolve_card_open_decision(
                7,
                crate::PasteKind::File,
                None,
                None,
                "",
                Some("/tmp/link.png"),
                1,
                LocalFileProbe::NonRegularOrDirectory,
            ),
            CardOpenDecision::RevealFile {
                path: "/tmp/link.png".into()
            }
        );
        assert_eq!(
            resolve_card_open_decision(
                8,
                crate::PasteKind::Image,
                None,
                None,
                "",
                Some("/tmp/vector.svg"),
                1,
                LocalFileProbe::RegularFile,
            ),
            CardOpenDecision::RevealFile {
                path: "/tmp/vector.svg".into()
            }
        );
        assert_eq!(
            resolve_card_open_decision(
                9,
                crate::PasteKind::Image,
                None,
                None,
                "",
                Some("/tmp/missing.png"),
                1,
                LocalFileProbe::Missing,
            ),
            CardOpenDecision::FileNotFound
        );
        assert_eq!(
            resolve_card_open_decision(
                10,
                crate::PasteKind::Unknown,
                None,
                None,
                "",
                None,
                1,
                LocalFileProbe::Missing,
            ),
            CardOpenDecision::OpenDetail { paste_id: 10 }
        );
    }
}
