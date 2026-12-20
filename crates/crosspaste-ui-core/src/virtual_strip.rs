//! Shared O(1) fixed-stride horizontal virtualized card-strip geometry and pagination rules
//! for macOS (`NSScrollView`), Windows (WinUI `Canvas` + `ScrollViewer`), and Linux (`GtkBox`
//! spacer virtualization).

/// Default number of extra cards kept mounted on each side of the visible horizontal viewport.
pub const VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS: u32 = 2;

/// Fallback visible-card count assumed when the horizontal viewport has not yet been measured
/// (e.g. before initial native layout allocates `viewport_width > 1.0`).
pub const VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS: u32 = 10;

/// Uniform fixed-stride layout geometry of a horizontal virtualized card strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualStripMetrics {
    pub item_count: u32,
    pub card_size: f64,
    pub spacing: f64,
    pub leading_padding: f64,
    pub trailing_padding: f64,
    /// Optional trailing content extent after the last card's `trailing_padding`
    /// (for example a load-more spinner/footer slot of width `card_size + spacing`).
    pub extra_trailing_width: f64,
    /// Whether physical X coordinates run right-to-left (index 0 anchored at the physical right
    /// edge, as in AppKit `NSScrollView` and GTK4 `GtkScrolledWindow` in RTL locales).
    /// Platforms whose scroll containers already mirror coordinates logically (such as WinUI 3
    /// `FlowDirection.RightToLeft`) pass `false`.
    pub is_rtl: bool,
}

impl VirtualStripMetrics {
    /// Returns the sanitized per-card stride (`(card_size + spacing).max(1.0)`).
    pub fn stride(self) -> f64 {
        (sanitize_card_size(self.card_size) + sanitize_non_negative(self.spacing)).max(1.0)
    }
}

/// Computed visible range, overscanned mount window, total content width, and spacer extents
/// for a horizontal virtualized card strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualStripWindow {
    /// Inclusive logical start index of cards intersecting the viewport.
    pub visible_start: u32,
    /// Exclusive logical end index of cards intersecting the viewport.
    pub visible_end: u32,
    /// Inclusive logical start index of cards to mount (expanded by `overscan_cards`).
    pub mounted_start: u32,
    /// Exclusive logical end index of cards to mount (expanded by `overscan_cards`).
    pub mounted_end: u32,
    /// Total logical content width of the strip (including padding and `extra_trailing_width`).
    pub content_width: f64,
    /// Leading spacer width in logical pixels (`mounted_start * stride`) for spacer-based shells.
    pub leading_spacer_width: f64,
    /// Trailing spacer width in logical pixels (`(item_count - mounted_end) * stride`).
    pub trailing_spacer_width: f64,
}

fn sanitize_card_size(card_size: f64) -> f64 {
    if card_size.is_finite() {
        card_size.max(1.0)
    } else {
        1.0
    }
}

fn sanitize_non_negative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Computes the total horizontal content width of the strip in logical pixels.
///
/// Returns `0.0` when `metrics.item_count == 0`. Otherwise equals:
/// `leading_padding + (item_count - 1) * stride + card_size + trailing_padding + extra_trailing_width`
/// (which simplifies to `padding + item_count * stride + extra_trailing_width` when
/// `leading_padding == trailing_padding == spacing`).
pub fn compute_virtual_strip_content_width(metrics: VirtualStripMetrics) -> f64 {
    if metrics.item_count == 0 {
        return 0.0;
    }
    let card_size = sanitize_card_size(metrics.card_size);
    let spacing = sanitize_non_negative(metrics.spacing);
    let stride = (card_size + spacing).max(1.0);
    let leading = sanitize_non_negative(metrics.leading_padding);
    let trailing = sanitize_non_negative(metrics.trailing_padding);
    let extra = sanitize_non_negative(metrics.extra_trailing_width);

    let cards_width = leading + f64::from(metrics.item_count - 1) * stride + card_size + trailing;
    cards_width + extra
}

/// Computes the physical leading-edge X coordinate of card `index` in document coordinates.
///
/// In LTR, returns `leading_padding + index * stride`.
/// In RTL, anchors logical index `0` to the physical right edge of
/// `max(content_width, viewport_width)`, returning
/// `(effective_width - leading_padding - index * stride - card_size).max(0.0)`.
/// Passing `index == metrics.item_count` yields the trailing footer/load-more slot origin when
/// `extra_trailing_width` reserves that slot.
pub fn compute_virtual_card_origin_x(
    metrics: VirtualStripMetrics,
    index: u32,
    viewport_width: f64,
) -> f64 {
    let card_size = sanitize_card_size(metrics.card_size);
    let spacing = sanitize_non_negative(metrics.spacing);
    let stride = (card_size + spacing).max(1.0);
    let leading = sanitize_non_negative(metrics.leading_padding);

    if metrics.is_rtl {
        let content_width = compute_virtual_strip_content_width(metrics);
        let effective_width = content_width.max(sanitize_non_negative(viewport_width));
        (effective_width - leading - f64::from(index) * stride - card_size).max(0.0)
    } else {
        leading + f64::from(index) * stride
    }
}

/// Computes the visible index range, overscanned mount window, total content width, and
/// leading/trailing spacer widths for a fixed-stride horizontal card strip.
///
/// When `viewport_width <= 1.0`:
/// - if `use_unmeasured_fallback` is `true`, uses `stride * VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS`;
/// - otherwise returns an empty window (`0..0`) while still populating `content_width`.
///
/// Whenever `item_count > 0` and an effective viewport is available, `mounted_start < mounted_end`
/// is guaranteed so spacer-based containers (`leading_spacer + cards_row + trailing_spacer`)
/// preserve exact total strip width.
pub fn compute_virtual_strip_window(
    metrics: VirtualStripMetrics,
    scroll_offset_x: f64,
    viewport_width: f64,
    overscan_cards: u32,
    use_unmeasured_fallback: bool,
) -> VirtualStripWindow {
    let content_width = compute_virtual_strip_content_width(metrics);
    if metrics.item_count == 0 {
        return VirtualStripWindow {
            visible_start: 0,
            visible_end: 0,
            mounted_start: 0,
            mounted_end: 0,
            content_width: 0.0,
            leading_spacer_width: 0.0,
            trailing_spacer_width: 0.0,
        };
    }

    let card_size = sanitize_card_size(metrics.card_size);
    let spacing = sanitize_non_negative(metrics.spacing);
    let stride = (card_size + spacing).max(1.0);
    let leading = sanitize_non_negative(metrics.leading_padding);
    let measured_viewport = sanitize_non_negative(viewport_width);

    let effective_viewport = if measured_viewport > 1.0 {
        measured_viewport
    } else if use_unmeasured_fallback {
        stride * f64::from(VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS)
    } else {
        return VirtualStripWindow {
            visible_start: 0,
            visible_end: 0,
            mounted_start: 0,
            mounted_end: 0,
            content_width,
            leading_spacer_width: 0.0,
            trailing_spacer_width: 0.0,
        };
    };

    let clamped_offset = sanitize_non_negative(scroll_offset_x);
    let (logical_start, logical_end) = if metrics.is_rtl {
        let right_edge = content_width.max(effective_viewport);
        let dist_start = (right_edge - (clamped_offset + effective_viewport)).max(0.0);
        let dist_end = (right_edge - clamped_offset).max(0.0);
        (
            (dist_start - leading).max(0.0),
            (dist_end - leading).max(0.0),
        )
    } else {
        (
            (clamped_offset - leading).max(0.0),
            (clamped_offset + effective_viewport - leading).max(0.0),
        )
    };

    let item_count = metrics.item_count;
    let visible_start = ((logical_start / stride).floor().max(0.0) as u32).min(item_count);
    let visible_end =
        ((logical_end / stride).ceil().max(0.0) as u32).clamp(visible_start, item_count);

    let mounted_start = visible_start
        .saturating_sub(overscan_cards)
        .min(item_count - 1);
    let mounted_end = visible_end
        .saturating_add(overscan_cards)
        .max(mounted_start + 1)
        .min(item_count);

    let leading_spacer_width = f64::from(mounted_start) * stride;
    let trailing_spacer_width = f64::from(item_count - mounted_end) * stride;

    VirtualStripWindow {
        visible_start,
        visible_end,
        mounted_start,
        mounted_end,
        content_width,
        leading_spacer_width,
        trailing_spacer_width,
    }
}

/// Unified horizontal auto-pagination policy across macOS, Windows, and Linux:
/// triggers loading the next page when the remaining scroll extent toward the logical trailing
/// edge is at most one `viewport_width`.
pub fn should_trigger_virtual_pagination(
    scroll_offset_x: f64,
    viewport_width: f64,
    content_width: f64,
    has_more: bool,
    is_rtl: bool,
) -> bool {
    if !has_more
        || !viewport_width.is_finite()
        || viewport_width <= 0.0
        || !content_width.is_finite()
        || content_width <= 0.0
    {
        return false;
    }

    let max_scroll = (content_width - viewport_width).max(0.0);
    let clamped_offset = if scroll_offset_x.is_finite() {
        scroll_offset_x.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let remaining_px = if is_rtl {
        clamped_offset
    } else {
        max_scroll - clamped_offset
    };
    remaining_px <= viewport_width
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standard_metrics(
        item_count: u32,
        extra_trailing_width: f64,
        is_rtl: bool,
    ) -> VirtualStripMetrics {
        VirtualStripMetrics {
            item_count,
            card_size: 252.0,
            spacing: 16.0,
            leading_padding: 16.0,
            trailing_padding: 16.0,
            extra_trailing_width,
            is_rtl,
        }
    }

    #[test]
    fn empty_list_returns_zero_content_width_and_empty_window() {
        let metrics = standard_metrics(0, 268.0, false);
        assert_eq!(compute_virtual_strip_content_width(metrics), 0.0);

        let win = compute_virtual_strip_window(
            metrics,
            0.0,
            1280.0,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            true,
        );
        assert_eq!(
            win,
            VirtualStripWindow {
                visible_start: 0,
                visible_end: 0,
                mounted_start: 0,
                mounted_end: 0,
                content_width: 0.0,
                leading_spacer_width: 0.0,
                trailing_spacer_width: 0.0,
            }
        );
    }

    #[test]
    fn unmeasured_viewport_respects_fallback_flag() {
        let metrics = standard_metrics(50, 0.0, false);
        let expected_width = 16.0 + 50.0 * 268.0;

        let without_fallback = compute_virtual_strip_window(
            metrics,
            0.0,
            0.0,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            false,
        );
        assert_eq!(without_fallback.visible_start, 0);
        assert_eq!(without_fallback.visible_end, 0);
        assert_eq!(without_fallback.mounted_start, 0);
        assert_eq!(without_fallback.mounted_end, 0);
        assert_eq!(without_fallback.content_width, expected_width);
        assert_eq!(without_fallback.leading_spacer_width, 0.0);
        assert_eq!(without_fallback.trailing_spacer_width, 0.0);

        let with_fallback = compute_virtual_strip_window(
            metrics,
            0.0,
            0.5,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            true,
        );
        assert_eq!(with_fallback.visible_start, 0);
        assert_eq!(
            with_fallback.visible_end,
            VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS
        );
        assert_eq!(with_fallback.mounted_start, 0);
        assert_eq!(
            with_fallback.mounted_end,
            VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS + VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS
        );
        assert_eq!(with_fallback.content_width, expected_width);
    }

    #[test]
    fn ltr_and_rtl_coordinates_and_windows_mirror_cleanly() {
        // Matches macOS testVirtualizedCardStripGeometryLTRAndRTL geometry (260 + 12 = 272).
        let ltr = VirtualStripMetrics {
            item_count: 100,
            card_size: 260.0,
            spacing: 12.0,
            leading_padding: 12.0,
            trailing_padding: 12.0,
            extra_trailing_width: 0.0,
            is_rtl: false,
        };
        let rtl = VirtualStripMetrics {
            is_rtl: true,
            ..ltr
        };
        let total_w = compute_virtual_strip_content_width(ltr);
        assert_eq!(total_w, 12.0 + 100.0 * 272.0);
        assert_eq!(compute_virtual_strip_content_width(rtl), total_w);

        // Card origins
        assert_eq!(compute_virtual_card_origin_x(ltr, 0, 1200.0), 12.0);
        assert_eq!(compute_virtual_card_origin_x(ltr, 1, 1200.0), 284.0);
        assert_eq!(
            compute_virtual_card_origin_x(rtl, 0, 1200.0),
            total_w - 12.0 - 260.0
        );
        assert_eq!(
            compute_virtual_card_origin_x(rtl, 1, 1200.0),
            total_w - 12.0 - 272.0 - 260.0
        );

        // Narrow RTL content (< viewport_width) anchors card 0 to physical right edge of viewport.
        let narrow_rtl = VirtualStripMetrics {
            item_count: 2,
            ..rtl
        };
        assert_eq!(
            compute_virtual_card_origin_x(narrow_rtl, 0, 1200.0),
            1200.0 - 12.0 - 260.0
        );
        let narrow_win = compute_virtual_strip_window(narrow_rtl, 0.0, 1200.0, 2, false);
        assert_eq!((narrow_win.visible_start, narrow_win.visible_end), (0, 2));
        assert_eq!((narrow_win.mounted_start, narrow_win.mounted_end), (0, 2));

        // LTR start & middle windows
        let ltr_start = compute_virtual_strip_window(ltr, 0.0, 1200.0, 2, false);
        assert_eq!((ltr_start.visible_start, ltr_start.visible_end), (0, 5));
        assert_eq!((ltr_start.mounted_start, ltr_start.mounted_end), (0, 7));

        let ltr_mid = compute_virtual_strip_window(ltr, 13_600.0, 1200.0, 2, false);
        assert_eq!((ltr_mid.visible_start, ltr_mid.visible_end), (49, 55));
        assert_eq!((ltr_mid.mounted_start, ltr_mid.mounted_end), (47, 57));

        // RTL start (physical right edge) & end (physical left edge)
        let rtl_start = compute_virtual_strip_window(rtl, total_w - 1200.0, 1200.0, 2, false);
        assert_eq!((rtl_start.visible_start, rtl_start.visible_end), (0, 5));
        assert_eq!((rtl_start.mounted_start, rtl_start.mounted_end), (0, 7));

        let rtl_end = compute_virtual_strip_window(rtl, 0.0, 1200.0, 2, false);
        assert_eq!((rtl_end.visible_start, rtl_end.visible_end), (95, 100));
        assert_eq!((rtl_end.mounted_start, rtl_end.mounted_end), (93, 100));
    }

    #[test]
    fn extra_trailing_width_positions_footer_slot_and_preserves_spacer_invariant() {
        let stride = 268.0;
        let ltr = standard_metrics(50, stride, false);
        let rtl = standard_metrics(50, stride, true);

        let expected_total = 16.0 + 51.0 * stride;
        assert_eq!(compute_virtual_strip_content_width(ltr), expected_total);
        assert_eq!(compute_virtual_strip_content_width(rtl), expected_total);

        // Footer sits at index == item_count.
        assert_eq!(
            compute_virtual_card_origin_x(ltr, 50, 1280.0),
            16.0 + 50.0 * stride
        );
        assert_eq!(compute_virtual_card_origin_x(rtl, 50, 1280.0), 16.0);

        // Spacer widths always sum with mounted cards_row width to cards_content_width.
        let cards_content_width = 16.0 + 50.0 * stride;
        for offset in [-100.0, 0.0, 500.0, 6_000.0, 12_400.0, 20_000.0] {
            let win = compute_virtual_strip_window(ltr, offset, 1280.0, 2, false);
            assert!(win.mounted_start < win.mounted_end && win.mounted_end <= 50);
            let mounted = f64::from(win.mounted_end - win.mounted_start);
            let cards_row_with_padding = 16.0 + mounted * stride;
            assert_eq!(
                win.leading_spacer_width + cards_row_with_padding + win.trailing_spacer_width,
                cards_content_width
            );
        }
    }

    #[test]
    fn scroll_out_of_bounds_clamps_safely_in_ltr_and_rtl() {
        let ltr = standard_metrics(20, 0.0, false);
        let neg = compute_virtual_strip_window(ltr, -250.0, 1280.0, 2, false);
        let zero = compute_virtual_strip_window(ltr, 0.0, 1280.0, 2, false);
        assert_eq!(neg, zero);

        let past_end = compute_virtual_strip_window(ltr, 999_999.0, 1280.0, 2, false);
        assert_eq!((past_end.visible_start, past_end.visible_end), (20, 20));
        assert_eq!((past_end.mounted_start, past_end.mounted_end), (18, 20));

        let rtl = standard_metrics(20, 0.0, true);
        let past_right = compute_virtual_strip_window(rtl, 999_999.0, 1280.0, 2, false);
        assert_eq!((past_right.visible_start, past_right.visible_end), (0, 0));
        assert_eq!((past_right.mounted_start, past_right.mounted_end), (0, 2));
    }

    #[test]
    fn pagination_triggers_within_one_viewport_of_logical_trailing_edge() {
        let content_width = 16.0 + 50.0 * 268.0; // 13,416
        let viewport = 1280.0;
        let max_scroll = content_width - viewport; // 12,136

        // Disabled when has_more is false or dimensions are invalid.
        assert!(!should_trigger_virtual_pagination(
            max_scroll,
            viewport,
            content_width,
            false,
            false
        ));
        assert!(!should_trigger_virtual_pagination(
            0.0,
            0.0,
            content_width,
            true,
            false
        ));
        assert!(!should_trigger_virtual_pagination(
            0.0, viewport, 0.0, true, false
        ));

        // Single-page content (fits in viewport) triggers immediately in both LTR and RTL.
        assert!(should_trigger_virtual_pagination(
            0.0, viewport, 800.0, true, false
        ));
        assert!(should_trigger_virtual_pagination(
            0.0, viewport, 800.0, true, true
        ));

        // Multi-page LTR: remaining = max_scroll - offset <= viewport.
        assert!(!should_trigger_virtual_pagination(
            0.0,
            viewport,
            content_width,
            true,
            false
        ));
        assert!(!should_trigger_virtual_pagination(
            max_scroll - viewport - 1.0,
            viewport,
            content_width,
            true,
            false
        ));
        assert!(should_trigger_virtual_pagination(
            max_scroll - viewport,
            viewport,
            content_width,
            true,
            false
        ));
        assert!(should_trigger_virtual_pagination(
            max_scroll + 50.0,
            viewport,
            content_width,
            true,
            false
        ));

        // Multi-page RTL: logical start is max_scroll, logical end is 0.0; remaining = offset <= viewport.
        assert!(!should_trigger_virtual_pagination(
            max_scroll,
            viewport,
            content_width,
            true,
            true
        ));
        assert!(!should_trigger_virtual_pagination(
            viewport + 1.0,
            viewport,
            content_width,
            true,
            true
        ));
        assert!(should_trigger_virtual_pagination(
            viewport,
            viewport,
            content_width,
            true,
            true
        ));
        assert!(should_trigger_virtual_pagination(
            -40.0,
            viewport,
            content_width,
            true,
            true
        ));
    }
}
