//! Pure horizontal card strip geometry, LTR/RTL scroll math, virtualization windowing,
//! spacer widths, and in-place removal slide detection.

use super::*;

/// Computes the horizontal adjustment offset corresponding to logical history index 0
/// (`0.0` in LTR; physical right edge `(upper - page).max(0.0)` in RTL).
pub(super) fn compute_start_scroll_offset(upper: f64, page: f64, is_rtl: bool) -> f64 {
    if is_rtl { (upper - page).max(0.0) } else { 0.0 }
}

/// Returns whether the trailing pagination spinner slot (immediately after `total` cards)
/// intersects the measured horizontal viewport `[view_left, view_left + page)`.
pub(super) fn is_trailing_slot_in_viewport(
    view_left: f64,
    page: f64,
    upper: f64,
    metrics: SearchWindowMetrics,
    total: usize,
    is_rtl: bool,
) -> bool {
    let stride = f64::from(metrics.card_stride().max(1));
    if page <= 0.0 || total == 0 {
        return false;
    }
    let padding = f64::from(metrics.padding);
    let cards_extent = padding + (total as f64) * stride;
    let slot_width = f64::from(metrics.card_size.max(1));
    if is_rtl {
        // In RTL, `trailing_spinner_slot` sits on the physical left edge (after `cards_row`
        // logically), immediately left of `cards_row` at `[upper - cards_extent - slot_width, upper - cards_extent]`.
        if upper <= page + 1.0 {
            return true;
        }
        let slot_right = (upper - cards_extent).max(0.0);
        let slot_left = (slot_right - slot_width).max(0.0);
        let view_right = view_left + page;
        slot_right > view_left && slot_left < view_right
    } else {
        let slot_left = cards_extent;
        let slot_right = slot_left + slot_width;
        let view_right = view_left + page;
        slot_right > view_left && slot_left < view_right
    }
}

/// Returns `true` when `view_left` is at the logical start edge of the strip (LTR `0.0` or RTL
/// `(upper - page).max(0.0)` within 1 px), so query/filter resets do not capture a stale anchor.
pub(super) fn is_at_logical_start(view_left: f64, upper: f64, page: f64, is_rtl: bool) -> bool {
    let start_offset = compute_start_scroll_offset(upper, page, is_rtl);
    (view_left - start_offset).abs() <= 1.0
}

/// Converts physical GTK `hadjustment` viewport geometry into a shared [`VirtualStripWindow`]
/// via `crosspaste-ui-core`, accounting for RTL layouts (including unallocated `upper <= page + 1`)
/// and any trailing spinner slot extent.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_strip_window_for_adjustment(
    view_left: f64,
    page: f64,
    upper: f64,
    padding: f64,
    card_size: f64,
    stride: f64,
    total: usize,
    extra_trailing_width: f64,
    overscan_cards: u32,
    use_unmeasured_fallback: bool,
    is_rtl: bool,
) -> (VirtualStripWindow, f64) {
    let spacing = (stride - card_size).max(0.0);
    let metrics = VirtualStripMetrics {
        item_count: total.min(u32::MAX as usize) as u32,
        card_size,
        spacing,
        leading_padding: padding,
        trailing_padding: padding,
        extra_trailing_width,
        is_rtl,
    };
    let content_width = compute_virtual_strip_content_width(metrics);
    let effective_viewport = if page > 1.0 {
        page
    } else if use_unmeasured_fallback {
        stride.max(1.0) * f64::from(VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS)
    } else {
        0.0
    };
    let effective_scroll_x = if is_rtl {
        let right_edge = content_width.max(effective_viewport);
        if page <= 1.0 || upper <= page + 1.0 {
            (right_edge - effective_viewport).max(0.0)
        } else {
            // GTK's GtkViewport preserves distance from the right edge in RTL when `upper`
            // grows or shrinks; translate the measured offset from GTK's current `upper` into
            // the modeled `content_width` space so appending items before GTK's next layout
            // pass keeps the currently visible cards (and any active title editor) mounted.
            let dist_from_right = (upper - (view_left + page)).max(0.0);
            (right_edge - effective_viewport - dist_from_right).max(0.0)
        }
    } else {
        view_left
    };
    let window = compute_virtual_strip_window(
        metrics,
        effective_scroll_x,
        page,
        overscan_cards,
        use_unmeasured_fallback,
    );
    (window, effective_scroll_x)
}

pub(super) const REMOVAL_SLIDE_DURATION_US: i64 = 220_000;
/// Maximum contiguous card span temporarily retained when keeping an actively inline-edited
/// card mounted across a horizontal scroll step (keeps GTK widget count bounded).
pub(super) const MAX_INLINE_EDIT_PRESERVE_SPAN: usize = 32;

/// Expands `[target_start, target_end)` to keep an actively inline-edited card mounted while
/// scrolling (aligning with macOS/Windows), up to `MAX_INLINE_EDIT_PRESERVE_SPAN` cards so
/// contiguous `GtkBox` spacer virtualization stays strictly bounded.
pub(super) fn preserve_editing_index_in_window(
    target_start: usize,
    target_end: usize,
    editing_idx: Option<usize>,
    total: usize,
) -> (usize, usize) {
    let Some(edit_idx) = editing_idx else {
        return (target_start, target_end);
    };
    if edit_idx >= total || (edit_idx >= target_start && edit_idx < target_end) {
        return (target_start, target_end);
    }
    let expanded_start = target_start.min(edit_idx);
    let expanded_end = target_end.max(edit_idx + 1).min(total);
    if expanded_end.saturating_sub(expanded_start) <= MAX_INLINE_EDIT_PRESERVE_SPAN {
        (expanded_start, expanded_end)
    } else {
        (target_start, target_end)
    }
}

/// Computes `(leading_spacer_width, trailing_spacer_width)` in logical pixels so that
/// `leading + cards_row_with_margins + trailing == padding + total * stride`.
pub(super) fn compute_virtual_spacer_widths(
    mounted_start: usize,
    mounted_end: usize,
    total: usize,
    stride: i32,
) -> (i32, i32) {
    if total == 0 || mounted_start >= mounted_end || mounted_end > total {
        return (0, 0);
    }
    let s = i64::from(stride.max(1));
    let leading = (mounted_start as i64)
        .saturating_mul(s)
        .min(i64::from(i32::MAX)) as i32;
    let trailing = (total.saturating_sub(mounted_end) as i64)
        .saturating_mul(s)
        .min(i64::from(i32::MAX)) as i32;
    (leading, trailing)
}

/// Computes the physical `(left, right)` X coordinates of logical card `logical_idx` in
/// `strip_inner` coordinates via `crosspaste-ui-core` (handling both LTR and RTL without
/// requiring the card to be mounted).
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_card_physical_x_bounds(
    logical_idx: usize,
    total: usize,
    upper: f64,
    page: f64,
    padding: f64,
    card_size: f64,
    stride: f64,
    is_rtl: bool,
) -> (f64, f64) {
    let spacing = (stride - card_size).max(0.0);
    let cards_width = if total > 0 {
        padding + (total as f64) * stride
    } else {
        0.0
    };
    let extra_trailing_width = if upper > cards_width {
        upper - cards_width
    } else {
        0.0
    };
    let metrics = VirtualStripMetrics {
        item_count: total.min(u32::MAX as usize) as u32,
        card_size,
        spacing,
        leading_padding: padding,
        trailing_padding: padding,
        extra_trailing_width,
        is_rtl,
    };
    let left = compute_virtual_card_origin_x(
        metrics,
        logical_idx.min(u32::MAX as usize) as u32,
        page.max(upper),
    );
    (left, left + card_size)
}

/// Callback constructing a single GTK card widget tree on demand for virtualized viewport mounting.
pub type CardBuilderFn = Rc<dyn Fn(usize, &PasteCardViewModel) -> RenderedCardHandle>;

/// Detects a same-query in-place card removal between `prev_ids` and `next_ids` (excluding live
/// prepends at index 0) and returns `(first_shifted_index, removed_slots)` for the surviving card
/// immediately following the removed slot(s).
pub(super) fn compute_removal_slide_target(
    prev_ids: &[i64],
    next_ids: &[i64],
) -> Option<(usize, usize)> {
    if prev_ids.is_empty() || next_ids.is_empty() {
        return None;
    }
    if !prev_ids.contains(&next_ids[0]) {
        return None;
    }
    let first_removed_idx = prev_ids.iter().position(|id| !next_ids.contains(id))?;
    if first_removed_idx >= next_ids.len() {
        return None;
    }
    let mut removed_slots = 0usize;
    for id in &prev_ids[first_removed_idx..] {
        if next_ids.contains(id) {
            break;
        }
        removed_slots += 1;
    }
    (removed_slots > 0).then_some((first_removed_idx, removed_slots))
}
