//! Media/file display metadata, open-target resolution, SVG dimensions, animated frame sampling,
//! EXIF transform sizes, and file card subtitle helpers.

use crosspaste_core::file_utils::format_bytes;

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
