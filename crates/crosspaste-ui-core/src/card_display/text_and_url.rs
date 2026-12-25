//! URL middle-ellipsis helpers, bounded display text sanitization, title editing decisions,
//! paste detail layout metrics, and card drag preview/hotspot geometry.

use std::borrow::Cow;

use icu_segmenter::GraphemeClusterSegmenter;
use unicode_width::UnicodeWidthStr;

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
