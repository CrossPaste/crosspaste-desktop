//! 1:1 GTK4 port of Kotlin `SidePasteboardContentView.kt` and `ToStartView.kt`:
//! horizontal card strip, mouse vertical wheel -> horizontal scroll translation,
//! auto-pagination with trailing loading spinner, prepend anchoring, auto-scroll on
//! selection change, empty state, and `ToStartView` (>3 screens) return button.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crosspaste_ui_core::{
    PasteCardViewModel, ThemePalette, VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
    VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS, VirtualStripMetrics, VirtualStripWindow,
    compute_virtual_card_origin_x, compute_virtual_strip_content_width,
    compute_virtual_strip_window, should_trigger_virtual_pagination,
};

use crate::card_helpers::{
    CARD_DRAG_PREVIEW_OPACITY, compute_card_drag_hotspot, compute_card_drag_preview_size,
};
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::SearchWindowMetrics;
use crate::ui::icons::icon_image;
use crate::ui::media_cache::{CachedCardImage, CachedSourceIcon, FileCardMeta, MediaCache};
use crate::ui::search::horizontal_scrollbar::{
    HorizontalStripScrollbar, HorizontalWheelScrollTranslator, SmoothHorizontalWheelAnimator,
    VERTICAL_WHEEL_SCROLL_STEP_PX, WheelScrollAction, classify_scroll_event_detail,
};
use crate::ui::search::paste_card::{
    CardCallbacks, RenderedCardHandle, build_card_drag_preview_paintable,
    build_drag_content_provider, show_paste_context_menu,
};

/// Callbacks emitted by the horizontal card strip.
#[derive(Clone)]
pub struct CardStripCallbacks {
    pub on_need_load_more: Rc<dyn Fn()>,
    pub on_scrolled: Rc<dyn Fn()>,
    pub on_viewport_range_changed: Rc<dyn Fn(usize, usize)>,
    pub on_clear_filters: Rc<dyn Fn()>,
    pub on_popover_closed: Rc<dyn Fn()>,
    pub translate: Rc<dyn Fn(&str) -> String>,
}

struct PendingCardDrag {
    outer: glib::WeakRef<gtk4::Box>,
    inner_card: glib::WeakRef<gtk4::Box>,
    local_x: f64,
    local_y: f64,
}

#[derive(Clone, Copy)]
struct ScrollAnchor {
    anchor_id: Option<i64>,
    offset_within_card: f64,
    fallback_view_left: f64,
}

/// Computes the horizontal adjustment offset corresponding to logical history index 0
/// (`0.0` in LTR; physical right edge `(upper - page).max(0.0)` in RTL).
fn compute_start_scroll_offset(upper: f64, page: f64, is_rtl: bool) -> f64 {
    if is_rtl { (upper - page).max(0.0) } else { 0.0 }
}

/// Returns whether the trailing pagination spinner slot (immediately after `total` cards)
/// intersects the measured horizontal viewport `[view_left, view_left + page)`.
fn is_trailing_slot_in_viewport(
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
fn is_at_logical_start(view_left: f64, upper: f64, page: f64, is_rtl: bool) -> bool {
    let start_offset = compute_start_scroll_offset(upper, page, is_rtl);
    (view_left - start_offset).abs() <= 1.0
}

/// Converts physical GTK `hadjustment` viewport geometry into a shared [`VirtualStripWindow`]
/// via `crosspaste-ui-core`, accounting for RTL layouts (including unallocated `upper <= page + 1`)
/// and any trailing spinner slot extent.
#[allow(clippy::too_many_arguments)]
fn compute_strip_window_for_adjustment(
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

const REMOVAL_SLIDE_DURATION_US: i64 = 220_000;
/// Maximum contiguous card span temporarily retained when keeping an actively inline-edited
/// card mounted across a horizontal scroll step (keeps GTK widget count bounded).
const MAX_INLINE_EDIT_PRESERVE_SPAN: usize = 32;

/// Expands `[target_start, target_end)` to keep an actively inline-edited card mounted while
/// scrolling (aligning with macOS/Windows), up to `MAX_INLINE_EDIT_PRESERVE_SPAN` cards so
/// contiguous `GtkBox` spacer virtualization stays strictly bounded.
fn preserve_editing_index_in_window(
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
fn compute_virtual_spacer_widths(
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
fn compute_card_physical_x_bounds(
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
fn compute_removal_slide_target(prev_ids: &[i64], next_ids: &[i64]) -> Option<(usize, usize)> {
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

/// Horizontal card strip container with overlay empty state and `ToStartView` button.
pub struct HorizontalCardStrip {
    pub root: gtk4::Overlay,
    pub scrolled: gtk4::ScrolledWindow,
    strip_inner: gtk4::Box,
    leading_spacer: gtk4::Box,
    cards_row: gtk4::Box,
    trailing_spacer: gtk4::Box,
    trailing_spinner_slot: gtk4::Box,
    trailing_spinner: gtk4::Spinner,
    empty_box: gtk4::Box,
    empty_label: gtk4::Label,
    clear_filters_button: gtk4::Button,
    to_start_button: gtk4::Button,
    scrollbar: Rc<HorizontalStripScrollbar>,
    smooth_wheel: Rc<SmoothHorizontalWheelAnimator>,
    callbacks: CardStripCallbacks,

    metrics: Cell<SearchWindowMetrics>,
    virtual_mode: Cell<bool>,
    items: RefCell<Vec<PasteCardViewModel>>,
    mounted_start: Cell<usize>,
    handles: RefCell<VecDeque<RenderedCardHandle>>,
    card_builder: RefCell<Option<CardBuilderFn>>,
    card_callbacks: RefCell<Option<CardCallbacks>>,
    window_visible: Cell<bool>,
    last_active_range: Cell<(usize, usize)>,
    last_prefetch_range: Cell<(usize, usize)>,
    last_mounted_range: Cell<(usize, usize)>,
    last_click_paste_id: Cell<Option<i64>>,
    pending_drag: RefCell<Option<PendingCardDrag>>,
    active_drag_widget: RefCell<Option<glib::WeakRef<gtk4::Box>>>,
    open_context_popover: RefCell<Option<glib::WeakRef<gtk4::Popover>>>,
    pending_scroll_anchor: RefCell<Option<ScrollAnchor>>,
    scroll_restore_scheduled: Cell<bool>,
    suppress_next_removal_animation: Cell<bool>,
    removal_anim_epoch: Cell<u64>,
}

/// Pins a `gtk4::ScrolledWindow`'s min and max content height to `height` without
/// violating GTK4's `min_content_height <= max_content_height` invariant when growing
/// or shrinking.
fn set_fixed_content_height(scrolled: &gtk4::ScrolledWindow, height: i32) {
    let current_max = scrolled.max_content_height();
    if current_max >= 0 && height > current_max {
        scrolled.set_max_content_height(height);
        scrolled.set_min_content_height(height);
    } else {
        scrolled.set_min_content_height(height);
        scrolled.set_max_content_height(height);
    }
}

impl HorizontalCardStrip {
    pub fn new(metrics: SearchWindowMetrics, callbacks: CardStripCallbacks) -> Rc<Self> {
        let root = gtk4::Overlay::new();
        root.set_hexpand(true);
        root.set_vexpand(true);

        let leading_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        leading_spacer.set_valign(gtk4::Align::Start);
        leading_spacer.set_vexpand(false);
        leading_spacer.set_can_target(false);
        leading_spacer.set_focusable(false);
        leading_spacer.set_visible(false);

        let cards_row = gtk4::Box::new(gtk4::Orientation::Horizontal, metrics.padding);
        cards_row.set_margin_start(metrics.padding);
        cards_row.set_margin_end(metrics.padding);
        cards_row.set_valign(gtk4::Align::Start);
        cards_row.set_vexpand(false);

        let trailing_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        trailing_spacer.set_valign(gtk4::Align::Start);
        trailing_spacer.set_vexpand(false);
        trailing_spacer.set_can_target(false);
        trailing_spacer.set_focusable(false);
        trailing_spacer.set_visible(false);

        let trailing_spinner_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        trailing_spinner_slot.set_size_request(metrics.card_size, metrics.card_size);
        trailing_spinner_slot.set_margin_end(metrics.padding);
        trailing_spinner_slot.set_halign(gtk4::Align::Center);
        trailing_spinner_slot.set_valign(gtk4::Align::Start);
        let spinner = gtk4::Spinner::new();
        spinner.set_size_request(32, 32);
        spinner.set_halign(gtk4::Align::Center);
        spinner.set_valign(gtk4::Align::Center);
        spinner.set_vexpand(true);
        // Keep stopped until the trailing slot is actually visible near the viewport so GTK4's
        // frame clock sleeps at 0 Hz when idle at offset 0.
        trailing_spinner_slot.append(&spinner);
        trailing_spinner_slot.set_visible(false);

        // Place the 16 px bottom padding *inside* the scroll content (matching macOS
        // `HistoryPanelView.swift` and Windows `MainWindow.xaml`) so the custom horizontal
        // scrollbar docks flush at the bottom of the Search Window inside that 16 px strip
        // without overlapping the square cards.
        let strip_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        strip_inner.set_valign(gtk4::Align::Start);
        strip_inner.set_margin_bottom(metrics.padding);
        strip_inner.append(&leading_spacer);
        strip_inner.append(&cards_row);
        strip_inner.append(&trailing_spacer);
        strip_inner.append(&trailing_spinner_slot);

        // `PolicyType::External` on both axes suppresses GTK4's theme-dependent native scrollbars
        // while keeping wheel/touchpad/programmatic horizontal scrolling intact and preventing
        // child minimum heights from inflating the Search Window.
        let strip_h = metrics.card_size + metrics.padding;
        let scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::External)
            .vscrollbar_policy(gtk4::PolicyType::External)
            .propagate_natural_height(false)
            .overlay_scrolling(true)
            .focusable(true)
            .hexpand(true)
            .vexpand(true)
            .child(&strip_inner)
            .build();
        set_fixed_content_height(&scrolled, strip_h);
        scrolled.add_css_class("cp-card-strip");
        root.set_child(Some(&scrolled));

        // Empty state overlay (`PasteEmptyScreenView.kt`), offset up by the 16 px bottom padding
        // to match macOS and Windows centering.
        let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        empty_box.set_halign(gtk4::Align::Center);
        empty_box.set_valign(gtk4::Align::Center);
        empty_box.set_margin_bottom(metrics.padding);
        empty_box.set_can_target(false);
        let empty_label = gtk4::Label::new(Some(&(callbacks.translate)(
            "no_pasteboard_activity_detected_yet",
        )));
        empty_label.add_css_class("cp-empty-tips");
        empty_label.set_wrap(true);
        empty_label.set_justify(gtk4::Justification::Center);
        empty_label.set_max_width_chars(64);
        empty_box.append(&empty_label);

        let clear_filters_button =
            gtk4::Button::with_label(&(callbacks.translate)("clear_filters"));
        clear_filters_button.add_css_class("cp-empty-clear-btn");
        clear_filters_button.set_halign(gtk4::Align::Center);
        clear_filters_button.set_focusable(false);
        clear_filters_button.set_visible(false);
        {
            let cb = callbacks.on_clear_filters.clone();
            clear_filters_button.connect_clicked(move |_| cb());
        }
        empty_box.append(&clear_filters_button);

        empty_box.set_visible(false);
        root.add_overlay(&empty_box);
        root.set_measure_overlay(&empty_box, false);

        // Bottom-docked overlay horizontal scrollbar (1:1 with macOS & Windows, native GtkScrollbar).
        let scrollbar = HorizontalStripScrollbar::new(&scrolled);
        root.add_overlay(&scrollbar.widget);
        root.set_measure_overlay(&scrollbar.widget, false);

        // `ToStartView`: 36x36 circular button at bottom-end (margin end=32, bottom=32+16=48 from window bottom).
        let to_start_button = gtk4::Button::new();
        to_start_button.add_css_class("cp-to-start-btn");
        to_start_button.set_child(Some(&icon_image(CrossPasteIcon::ArrowLeftAlt, 20)));
        to_start_button.set_tooltip_text(Some(&(callbacks.translate)("scroll_to_top")));
        to_start_button.set_focusable(false);
        to_start_button.set_halign(gtk4::Align::End);
        to_start_button.set_valign(gtk4::Align::End);
        to_start_button.set_margin_end(32);
        to_start_button.set_margin_bottom(32 + metrics.padding);
        to_start_button.set_visible(false);
        root.add_overlay(&to_start_button);
        root.set_measure_overlay(&to_start_button, false);

        let smooth_wheel = SmoothHorizontalWheelAnimator::new(&scrolled);

        let strip = Rc::new(Self {
            root,
            scrolled: scrolled.clone(),
            strip_inner,
            leading_spacer,
            cards_row,
            trailing_spacer,
            trailing_spinner_slot,
            trailing_spinner: spinner,
            empty_box,
            empty_label,
            clear_filters_button,
            to_start_button: to_start_button.clone(),
            scrollbar,
            smooth_wheel: smooth_wheel.clone(),
            callbacks,
            metrics: Cell::new(metrics),
            virtual_mode: Cell::new(false),
            items: RefCell::new(Vec::new()),
            mounted_start: Cell::new(0),
            handles: RefCell::new(VecDeque::new()),
            card_builder: RefCell::new(None),
            card_callbacks: RefCell::new(None),
            window_visible: Cell::new(true),
            last_active_range: Cell::new((0, 0)),
            last_prefetch_range: Cell::new((0, 0)),
            last_mounted_range: Cell::new((0, 0)),
            last_click_paste_id: Cell::new(None),
            pending_drag: RefCell::new(None),
            active_drag_widget: RefCell::new(None),
            open_context_popover: RefCell::new(None),
            pending_scroll_anchor: RefCell::new(None),
            scroll_restore_scheduled: Cell::new(false),
            suppress_next_removal_animation: Cell::new(false),
            removal_anim_epoch: Cell::new(0),
        });

        strip.wire_card_strip_interactions();

        // Axis-locked touchpad + display-synced smooth mouse wheel horizontal scroll translation.
        {
            let hadj = scrolled.hadjustment();
            let translator = Rc::new(RefCell::new(HorizontalWheelScrollTranslator::new(
                VERTICAL_WHEEL_SCROLL_STEP_PX,
            )));
            let scroll_ctrl = gtk4::EventControllerScroll::new(
                gtk4::EventControllerScrollFlags::VERTICAL
                    | gtk4::EventControllerScrollFlags::HORIZONTAL,
            );
            {
                let tr = translator.clone();
                scroll_ctrl.connect_scroll_begin(move |_| tr.borrow_mut().reset());
            }
            {
                let tr = translator.clone();
                scroll_ctrl.connect_scroll_end(move |_| tr.borrow_mut().reset());
            }
            {
                let tr = translator;
                let anim = smooth_wheel;
                scroll_ctrl.connect_scroll(move |ctrl, dx, dy| {
                    let class = classify_scroll_event_detail(ctrl, dx, dy);
                    let action = tr
                        .borrow_mut()
                        .translate(class, dx, dy, glib::monotonic_time());
                    match action {
                        WheelScrollAction::PassThrough => glib::Propagation::Proceed,
                        WheelScrollAction::ApplyImmediate(delta) => {
                            anim.cancel();
                            let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
                            let next = (hadj.value() + delta).clamp(0.0, max_val);
                            hadj.set_value(next);
                            glib::Propagation::Stop
                        }
                        WheelScrollAction::SmoothDelta(delta) => {
                            anim.add_delta(delta);
                            glib::Propagation::Stop
                        }
                    }
                });
            }
            scrolled.add_controller(scroll_ctrl);
        }

        // Scroll value listener: auto-pagination + `ToStartView` visibility (>3 screens).
        {
            let strip_weak = Rc::downgrade(&strip);
            scrolled.hadjustment().connect_value_changed(move |_| {
                if let Some(s) = strip_weak.upgrade() {
                    s.on_scroll_changed();
                }
            });
        }
        // Re-evaluate virtual window, prefetch range, trailing spinner & viewport activity whenever
        // viewport `page_size` or content `upper` changes (e.g., window resize, pagination append, or slot show/hide).
        {
            let strip_weak = Rc::downgrade(&strip);
            scrolled.hadjustment().connect_changed(move |_| {
                if let Some(s) = strip_weak.upgrade() {
                    s.sync_virtual_window();
                    s.sync_viewport_activity();
                    s.sync_trailing_spinner_state();
                    s.sync_prefetch_range();
                }
            });
        }

        // `ToStartView` click -> smooth jump back to index 0.
        {
            let strip_weak = Rc::downgrade(&strip);
            to_start_button.connect_clicked(move |_| {
                if let Some(s) = strip_weak.upgrade() {
                    s.scroll_to_start();
                }
            });
        }

        strip
    }

    pub fn update_metrics(&self, metrics: SearchWindowMetrics) {
        self.metrics.set(metrics);
        let strip_h = metrics.card_size + metrics.padding;
        set_fixed_content_height(&self.scrolled, strip_h);
        self.trailing_spinner_slot
            .set_size_request(metrics.card_size, metrics.card_size);
        if self.virtual_mode.get() {
            let total = self.items.borrow().len();
            let start = self.mounted_start.get();
            let end = start.saturating_add(self.handles.borrow().len());
            self.apply_virtual_spacers(start, end, total);
        }
        self.scrollbar.sync_from_adjustment(false);
    }

    fn total_item_count(&self) -> usize {
        if self.virtual_mode.get() {
            self.items.borrow().len()
        } else {
            self.handles.borrow().len()
        }
    }

    /// Returns the `[start, end)` range of currently mounted card widget indices.
    pub fn mounted_range(&self) -> (usize, usize) {
        let start = self.mounted_start.get();
        let end = start.saturating_add(self.handles.borrow().len());
        (start, end)
    }

    /// Returns the number of currently mounted GTK card widget trees (O(visible) in virtual mode).
    #[cfg(test)]
    pub fn mounted_card_count(&self) -> usize {
        self.handles.borrow().len()
    }

    fn apply_virtual_spacers(&self, mounted_start: usize, mounted_end: usize, total: usize) {
        let (leading_w, trailing_w) = compute_virtual_spacer_widths(
            mounted_start,
            mounted_end,
            total,
            self.metrics.get().card_stride(),
        );
        if leading_w > 0 {
            self.leading_spacer.set_size_request(leading_w, 1);
            self.leading_spacer.set_visible(true);
        } else {
            self.leading_spacer.set_size_request(0, 0);
            self.leading_spacer.set_visible(false);
        }
        if trailing_w > 0 {
            self.trailing_spacer.set_size_request(trailing_w, 1);
            self.trailing_spacer.set_visible(true);
        } else {
            self.trailing_spacer.set_size_request(0, 0);
            self.trailing_spacer.set_visible(false);
        }
    }

    /// Tears down all mounted GTK card widgets, virtual item buffers, spacers, and callbacks
    /// immediately when the Search Window hides so textures and surfaces are released right away.
    pub fn clear_cards(&self) {
        self.smooth_wheel.cancel();
        self.removal_anim_epoch
            .set(self.removal_anim_epoch.get().wrapping_add(1));
        self.clear_dragging_visual();
        self.pending_drag.borrow_mut().take();
        self.pending_scroll_anchor.borrow_mut().take();
        self.close_context_menu();

        {
            let mut handles = self.handles.borrow_mut();
            for handle in handles.drain(..) {
                handle.set_viewport_active(false);
                self.cards_row.remove(&handle.root);
            }
            handles.shrink_to_fit();
        }
        while let Some(child) = self.cards_row.first_child() {
            self.cards_row.remove(&child);
        }
        {
            let mut items = self.items.borrow_mut();
            *items = Vec::new();
        }
        self.mounted_start.set(0);
        self.virtual_mode.set(false);
        *self.card_builder.borrow_mut() = None;
        *self.card_callbacks.borrow_mut() = None;
        self.last_active_range.set((0, 0));
        self.last_prefetch_range.set((0, 0));
        self.last_mounted_range.set((0, 0));
        self.apply_virtual_spacers(0, 0, 0);
        self.trailing_spinner.stop();
        self.trailing_spinner_slot.set_visible(false);
        self.to_start_button.set_visible(false);
    }

    pub fn reset_scrollbar_visibility(&self) {
        self.scrollbar.reset_visibility();
    }

    pub fn refresh_translations(&self) {
        self.to_start_button
            .set_tooltip_text(Some(&(self.callbacks.translate)("scroll_to_top")));
        self.clear_filters_button
            .set_label(&(self.callbacks.translate)("clear_filters"));
    }

    pub fn set_empty_state(&self, visible: bool, message: &str, show_clear_filters: bool) {
        self.empty_label.set_text(message);
        self.clear_filters_button
            .set_visible(visible && show_clear_filters);
        self.empty_box.set_can_target(visible && show_clear_filters);
        self.empty_box.set_visible(visible);
        if visible {
            self.scrollbar.reset_visibility();
        }
    }

    pub fn set_trailing_loading(&self, visible: bool) {
        self.trailing_spinner_slot.set_visible(visible);
        self.sync_trailing_spinner_state();
    }

    pub fn set_window_visible(&self, visible: bool) {
        if self.window_visible.replace(visible) == visible {
            return;
        }
        if !visible {
            self.smooth_wheel.cancel();
            let handles = self.handles.borrow();
            for handle in handles.iter() {
                handle.set_viewport_active(false);
            }
            self.last_active_range.set((0, 0));
            self.trailing_spinner.stop();
        } else {
            self.sync_virtual_window();
            self.sync_viewport_activity();
            self.sync_trailing_spinner_state();
            self.sync_prefetch_range();
        }
    }

    pub fn scroll_to_start(&self) {
        self.smooth_wheel.cancel();
        self.pending_scroll_anchor.borrow_mut().take();
        self.suppress_next_removal_animation.set(true);
        let hadj = self.scrolled.hadjustment();
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        let target = compute_start_scroll_offset(hadj.upper(), hadj.page_size(), is_rtl);
        hadj.set_value(target);
        if self.to_start_button.is_visible() {
            self.to_start_button.set_visible(false);
        }
    }

    fn compute_strip_window(
        &self,
        total: usize,
        overscan_cards: u32,
        use_unallocated_fallback: bool,
    ) -> (VirtualStripWindow, f64, f64, bool) {
        let hadj = self.scrolled.hadjustment();
        let metrics = self.metrics.get();
        let page = hadj.page_size();
        let stride = f64::from(metrics.card_stride().max(1));
        let extra_trailing_width = if self.trailing_spinner_slot.is_visible() {
            stride
        } else {
            0.0
        };
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        let (window, effective_scroll_x) = compute_strip_window_for_adjustment(
            hadj.value(),
            page,
            hadj.upper(),
            f64::from(metrics.padding),
            f64::from(metrics.card_size),
            stride,
            total,
            extra_trailing_width,
            overscan_cards,
            use_unallocated_fallback,
            is_rtl,
        );
        (window, effective_scroll_x, page, is_rtl)
    }

    fn logical_visible_range(
        &self,
        total: usize,
        use_unallocated_fallback: bool,
    ) -> (usize, usize) {
        let (window, _, _, _) = self.compute_strip_window(
            total,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            use_unallocated_fallback,
        );
        (window.visible_start as usize, window.visible_end as usize)
    }

    /// Defers a virtual window reconciliation onto the GLib main loop (used after inline title
    /// editing ends so any temporarily retained off-screen edit card is reclaimed safely).
    pub fn schedule_virtual_window_sync(self: &Rc<Self>) {
        let strip_weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(strip) = strip_weak.upgrade() {
                strip.sync_virtual_window();
                strip.sync_viewport_activity();
                strip.sync_prefetch_range();
            }
        });
    }

    /// Returns the `[start, end)` card index window around the current viewport that should have
    /// media pre-decoded (viewport + 8 cards buffer on each side).
    pub fn current_prefetch_range(&self, total: usize) -> (usize, usize) {
        if total == 0 {
            return (0, 0);
        }
        let (first_visible, last_visible) = self.logical_visible_range(total, true);
        let start = first_visible.saturating_sub(8).min(total);
        let end = last_visible.saturating_add(8).min(total);
        (start, end)
    }

    /// Returns `Some(existing_len)` when `next_items` matches all currently rendered cards by
    /// value and only appends new items at the tail (pagination), allowing append-only DOM updates
    /// without rebuilding existing cards or interrupting kinetic scroll.
    pub fn can_append_prefix(&self, next_items: &[PasteCardViewModel]) -> Option<usize> {
        if self.virtual_mode.get() {
            let items = self.items.borrow();
            let cur_len = items.len();
            if cur_len == 0 || next_items.len() < cur_len {
                return None;
            }
            if items.iter().zip(next_items.iter()).all(|(a, b)| a == b) {
                return Some(cur_len);
            }
            return None;
        }
        let handles = self.handles.borrow();
        let cur_len = handles.len();
        if cur_len == 0 || next_items.len() < cur_len {
            return None;
        }
        for (handle, next_card) in handles.iter().zip(next_items.iter()) {
            if handle.card != *next_card {
                return None;
            }
        }
        Some(cur_len)
    }

    /// Appends newly paginated items in virtualized mode without rebuilding mounted widgets or
    /// interrupting active kinetic scroll. Only cards intersecting the overscanned viewport are
    /// materialized; off-screen tail items are accounted for by `trailing_spacer`.
    pub fn append_virtual_items(
        &self,
        extra_items: Vec<PasteCardViewModel>,
        card_builder: CardBuilderFn,
        card_callbacks: CardCallbacks,
    ) {
        self.virtual_mode.set(true);
        *self.card_builder.borrow_mut() = Some(card_builder);
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);
        if !extra_items.is_empty() {
            self.items.borrow_mut().extend(extra_items);
        }
        self.sync_virtual_window();
        self.sync_viewport_activity();
        self.sync_trailing_spinner_state();
    }

    /// Replaces the virtualized history dataset and materializes strictly the O(visible + overscan)
    /// cards intersecting the current viewport.
    pub fn set_virtual_items(
        self: &Rc<Self>,
        next_items: Vec<PasteCardViewModel>,
        card_builder: CardBuilderFn,
        card_callbacks: CardCallbacks,
    ) {
        let suppress_anim = self.suppress_next_removal_animation.replace(false);
        let prev_ids: Vec<i64> = if self.virtual_mode.get() {
            self.items.borrow().iter().map(|c| c.id).collect()
        } else {
            self.handles.borrow().iter().map(|h| h.paste_id).collect()
        };
        let next_ids: Vec<i64> = next_items.iter().map(|c| c.id).collect();
        let removal_slide = if suppress_anim {
            None
        } else {
            compute_removal_slide_target(&prev_ids, &next_ids)
        };

        self.smooth_wheel.cancel();
        self.removal_anim_epoch
            .set(self.removal_anim_epoch.get().wrapping_add(1));
        self.clear_dragging_visual();
        self.pending_drag.borrow_mut().take();
        self.virtual_mode.set(true);
        *self.card_builder.borrow_mut() = Some(card_builder);
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);

        {
            let mut handles = self.handles.borrow_mut();
            for handle in handles.drain(..) {
                handle.set_viewport_active(false);
                self.cards_row.remove(&handle.root);
            }
        }
        while let Some(child) = self.cards_row.first_child() {
            self.cards_row.remove(&child);
        }

        *self.items.borrow_mut() = next_items;
        self.mounted_start.set(0);
        self.last_active_range.set((0, 0));
        self.last_prefetch_range.set((0, 0));
        self.last_mounted_range.set((0, 0));

        self.sync_virtual_window();

        if let Some((target_idx, removed_slots)) = removal_slide {
            self.animate_removal_slide(target_idx, removed_slots);
        }
        self.schedule_scroll_anchor_restore();
        self.on_scroll_changed();
    }

    /// Incrementally reconciles the mounted widget slice `[mounted_start, mounted_end)` in
    /// `cards_row` against the current horizontal viewport, preserving overlapping widgets and
    /// unmounting off-screen cards so GTK widget and GPU texture counts stay strictly O(visible).
    fn sync_virtual_window(&self) {
        if !self.virtual_mode.get() {
            return;
        }
        let total = self.items.borrow().len();
        if total == 0 {
            let mut handles = self.handles.borrow_mut();
            for handle in handles.drain(..) {
                handle.set_viewport_active(false);
                self.cards_row.remove(&handle.root);
            }
            self.mounted_start.set(0);
            self.apply_virtual_spacers(0, 0, 0);
            return;
        }

        let Some(builder) = self.card_builder.borrow().clone() else {
            return;
        };
        let (window, _, _, _) =
            self.compute_strip_window(total, VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS, true);
        let cur_start = self.mounted_start.get();
        let cur_len = self.handles.borrow().len();
        let cur_end = cur_start.saturating_add(cur_len);

        // Preserve any card currently being inline-edited across scroll updates (matching macOS/Windows).
        let editing_idx = {
            let handles = self.handles.borrow();
            handles
                .iter()
                .position(|h| h.is_editing_title())
                .map(|local_idx| cur_start + local_idx)
        };
        let (target_start, target_end) = preserve_editing_index_in_window(
            window.mounted_start as usize,
            window.mounted_end as usize,
            editing_idx,
            total,
        );

        if cur_len > 0 && cur_start == target_start && cur_end == target_end {
            self.apply_virtual_spacers(target_start, target_end, total);
            return;
        }

        // Compute the surviving overlap [keep_start, keep_end) and clone only the newly entering
        // ViewModels before dropping all RefCell borrows so `builder` cannot re-entrantly panic.
        let (keep_start, keep_end) =
            if cur_len == 0 || target_end <= cur_start || target_start >= cur_end {
                (target_start, target_start)
            } else {
                (cur_start.max(target_start), cur_end.min(target_end))
            };

        let (prepend_models, append_models) = {
            let items = self.items.borrow();
            if keep_start == keep_end {
                let all: Vec<(usize, PasteCardViewModel)> = (target_start..target_end)
                    .map(|idx| (idx, items[idx].clone()))
                    .collect();
                (Vec::new(), all)
            } else {
                let pre: Vec<(usize, PasteCardViewModel)> = (target_start..keep_start)
                    .map(|idx| (idx, items[idx].clone()))
                    .collect();
                let app: Vec<(usize, PasteCardViewModel)> = (keep_end..target_end)
                    .map(|idx| (idx, items[idx].clone()))
                    .collect();
                (pre, app)
            }
        };

        // Build newly entering cards outside any RefCell borrow.
        let built_prepend: Vec<RenderedCardHandle> = prepend_models
            .iter()
            .map(|(idx, model)| builder(*idx, model))
            .collect();
        let built_append: Vec<RenderedCardHandle> = append_models
            .iter()
            .map(|(idx, model)| builder(*idx, model))
            .collect();

        {
            let mut handles = self.handles.borrow_mut();
            if keep_start == keep_end {
                for handle in handles.drain(..) {
                    handle.set_viewport_active(false);
                    self.cards_row.remove(&handle.root);
                }
                while let Some(child) = self.cards_row.first_child() {
                    self.cards_row.remove(&child);
                }
                for handle in built_append {
                    self.cards_row.append(&handle.root);
                    handles.push_back(handle);
                }
            } else {
                let drop_front = keep_start.saturating_sub(cur_start);
                for _ in 0..drop_front {
                    if let Some(old) = handles.pop_front() {
                        old.set_viewport_active(false);
                        self.cards_row.remove(&old.root);
                    }
                }
                let drop_back = cur_end.saturating_sub(keep_end);
                for _ in 0..drop_back {
                    if let Some(old) = handles.pop_back() {
                        old.set_viewport_active(false);
                        self.cards_row.remove(&old.root);
                    }
                }
                for handle in built_prepend.into_iter().rev() {
                    self.cards_row.prepend(&handle.root);
                    handles.push_front(handle);
                }
                for handle in built_append {
                    self.cards_row.append(&handle.root);
                    handles.push_back(handle);
                }
            }
        }

        self.mounted_start.set(target_start);
        self.apply_virtual_spacers(target_start, target_end, total);
        self.last_active_range.set((0, 0));
    }

    /// Appends newly paginated cards to the tail of `cards_row` without touching existing widgets
    /// or resetting the horizontal adjustment (preserving active GTK4 kinetic scroll momentum).
    pub fn append_cards(
        &self,
        extra_handles: Vec<RenderedCardHandle>,
        card_callbacks: CardCallbacks,
    ) {
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);
        if !extra_handles.is_empty() {
            let mut handles = self.handles.borrow_mut();
            for handle in extra_handles {
                self.cards_row.append(&handle.root);
                handles.push_back(handle);
            }
        }
        self.sync_viewport_activity();
        self.sync_trailing_spinner_state();
    }

    /// Patches the header color & source icon on any rendered card matching `path` in-place.
    pub fn apply_source_icon(&self, path: &str, icon: &CachedSourceIcon, palette: ThemePalette) {
        let metrics = self.metrics.get();
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            if handle.source_icon_path.as_deref() == Some(path) {
                handle.update_source_icon(icon, metrics, palette);
            }
        }
    }

    /// Patches a newly decoded card image (Image, URL OG preview, or File video thumbnail) in-place.
    pub fn apply_card_image(
        &self,
        path: &str,
        cached: Option<&CachedCardImage>,
        media_cache: &MediaCache,
        palette: ThemePalette,
    ) {
        let Some(cbs) = self.card_callbacks.borrow().clone() else {
            return;
        };
        let metrics = self.metrics.get();
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            if handle.thumbnail_path.as_deref() == Some(path) || handle.matches_video_thumb(path) {
                let file_meta = media_cache.get_file_meta(handle.paste_id);
                handle.update_card_image(cached, file_meta, metrics, palette, &cbs);
            }
        }
    }

    /// Patches newly probed file metadata (and optional cached video thumbnail) on a File card
    /// in-place without rebuilding the card strip.
    pub fn apply_file_meta(
        &self,
        paste_id: i64,
        meta: &FileCardMeta,
        cached_video_thumb: Option<Option<&CachedCardImage>>,
        palette: ThemePalette,
    ) {
        let Some(cbs) = self.card_callbacks.borrow().clone() else {
            return;
        };
        let metrics = self.metrics.get();
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            if handle.paste_id == paste_id {
                handle.update_file_meta(meta, cached_video_thumb, metrics, palette, &cbs);
            }
        }
    }

    pub fn clear_scroll_anchor(&self) {
        self.pending_scroll_anchor.borrow_mut().take();
        self.suppress_next_removal_animation.set(true);
    }

    /// Captures the currently anchored card `(paste_id, offset_within_card)` and raw scroll offset
    /// when scrolled away from index 0, so prepending a newly copied item keeps the viewport steady
    /// AND deleting even the leftmost visible card preserves the scroll offset instead of jumping
    /// back to index 0.
    pub fn capture_scroll_anchor_if_scrolled(&self) {
        if self.pending_scroll_anchor.borrow().is_some() {
            return;
        }
        let hadj = self.scrolled.hadjustment();
        let view_left = hadj.value();
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        if is_at_logical_start(view_left, hadj.upper(), hadj.page_size(), is_rtl) {
            return;
        }
        let handles = self.handles.borrow();
        let mut anchor = ScrollAnchor {
            anchor_id: None,
            offset_within_card: 0.0,
            fallback_view_left: view_left,
        };
        for handle in handles.iter() {
            if let Some(bounds) = handle.root.compute_bounds(&self.strip_inner) {
                let card_right = f64::from(bounds.x() + bounds.width());
                if card_right > view_left {
                    anchor.anchor_id = Some(handle.paste_id);
                    anchor.offset_within_card = view_left - f64::from(bounds.x());
                    break;
                }
            }
        }
        *self.pending_scroll_anchor.borrow_mut() = Some(anchor);
    }

    /// Replaces the rendered card widgets in the horizontal row and schedules scroll-anchor restore.
    pub fn set_cards(
        self: &Rc<Self>,
        new_handles: Vec<RenderedCardHandle>,
        card_callbacks: CardCallbacks,
    ) {
        let suppress_anim = self.suppress_next_removal_animation.replace(false);
        let prev_ids: Vec<i64> = self.handles.borrow().iter().map(|h| h.paste_id).collect();
        let next_ids: Vec<i64> = new_handles.iter().map(|h| h.paste_id).collect();
        let removal_slide = if suppress_anim {
            None
        } else {
            compute_removal_slide_target(&prev_ids, &next_ids)
        };

        self.smooth_wheel.cancel();
        self.removal_anim_epoch
            .set(self.removal_anim_epoch.get().wrapping_add(1));
        self.clear_dragging_visual();
        self.pending_drag.borrow_mut().take();
        self.virtual_mode.set(false);
        *self.items.borrow_mut() = Vec::new();
        *self.card_builder.borrow_mut() = None;
        self.mounted_start.set(0);
        self.apply_virtual_spacers(0, 0, 0);
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);
        while let Some(child) = self.cards_row.first_child() {
            self.cards_row.remove(&child);
        }
        for handle in &new_handles {
            self.cards_row.append(&handle.root);
        }
        *self.handles.borrow_mut() = VecDeque::from(new_handles);
        // Force fresh viewport-active & prefetch diff on the newly mounted cards.
        self.last_active_range.set((0, 0));
        self.last_prefetch_range.set((0, 0));
        self.last_mounted_range.set((0, 0));
        if let Some((target_idx, removed_slots)) = removal_slide {
            self.animate_removal_slide(target_idx, removed_slots);
        }
        self.schedule_scroll_anchor_restore();
        self.on_scroll_changed();
    }

    /// Smoothly slides cards after a deleted slot left by `removed_slots * card_stride` using an
    /// ease-out cubic margin animation on the first surviving card after the deletion point.
    fn animate_removal_slide(self: &Rc<Self>, target_idx: usize, removed_slots: usize) {
        let animations_enabled =
            gtk4::Settings::default().is_none_or(|settings| settings.is_gtk_enable_animations());
        if !animations_enabled {
            return;
        }
        let target_widget = {
            let local_idx = target_idx.checked_sub(self.mounted_start.get());
            let handles = self.handles.borrow();
            local_idx
                .and_then(|idx| handles.get(idx))
                .map(|h| h.root.clone())
        };
        let Some(target_widget) = target_widget else {
            return;
        };
        let stride = i64::from(self.metrics.get().card_stride().max(1));
        let start_margin =
            (stride.saturating_mul(removed_slots as i64)).min(i64::from(i32::MAX)) as i32;
        if start_margin <= 0 {
            return;
        }
        let epoch = self.removal_anim_epoch.get();
        let start_time = glib::monotonic_time();
        target_widget.set_margin_start(start_margin);
        let strip_weak = Rc::downgrade(self);
        target_widget.add_tick_callback(move |widget, _| {
            let Some(strip) = strip_weak.upgrade() else {
                widget.set_margin_start(0);
                return glib::ControlFlow::Break;
            };
            if strip.removal_anim_epoch.get() != epoch {
                widget.set_margin_start(0);
                return glib::ControlFlow::Break;
            }
            let elapsed = (glib::monotonic_time() - start_time).max(0);
            if elapsed >= REMOVAL_SLIDE_DURATION_US {
                widget.set_margin_start(0);
                return glib::ControlFlow::Break;
            }
            let t = (elapsed as f64 / REMOVAL_SLIDE_DURATION_US as f64).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            let current_margin = ((1.0 - eased) * f64::from(start_margin)).round() as i32;
            widget.set_margin_start(current_margin.max(0));
            glib::ControlFlow::Continue
        });
    }

    /// Finds the card in `cards_row` whose allocated bounds contain `(x, y)` and returns
    /// `(index, local_x, local_y)` relative to `handle.root`.
    ///
    /// Hit-testing at the `cards_row` container level makes clicks and drags immune to GTK4
    /// Wayland's post-DND stale implicit-grab bug where the next button press is delivered to the
    /// previously dragged child widget with out-of-bounds `(x, y)` coordinates.
    fn hit_test_card(&self, x: f64, y: f64) -> Option<(usize, f64, f64)> {
        let handles = self.handles.borrow();
        for (idx, handle) in handles.iter().enumerate() {
            if let Some(bounds) = handle.root.compute_bounds(&self.cards_row) {
                let left = f64::from(bounds.x());
                let top = f64::from(bounds.y());
                let right = left + f64::from(bounds.width());
                let bottom = top + f64::from(bounds.height());
                if x >= left && x <= right && y >= top && y <= bottom {
                    return Some((idx, x - left, y - top));
                }
            }
        }
        None
    }

    /// Returns `true` when `(x, y)` in `cards_row` coordinates lies inside an inline title `Entry`
    /// so card drag does not hijack text selection during inline renaming.
    fn is_text_entry_at(&self, x: f64, y: f64) -> bool {
        let Some(mut widget) = self.cards_row.pick(x, y, gtk4::PickFlags::DEFAULT) else {
            return false;
        };
        loop {
            if widget.is::<gtk4::Entry>() || widget.is::<gtk4::Text>() {
                return true;
            }
            if widget == self.cards_row {
                return false;
            }
            match widget.parent() {
                Some(parent) => widget = parent,
                None => return false,
            }
        }
    }

    pub fn is_drag_active(&self) -> bool {
        self.active_drag_widget.borrow().is_some()
    }

    pub fn has_open_popover(&self) -> bool {
        self.open_context_popover
            .borrow()
            .as_ref()
            .and_then(glib::WeakRef::upgrade)
            .is_some_and(|p| p.is_visible())
    }

    pub fn close_context_menu(&self) {
        // Release the `RefMut` borrow BEFORE calling `popdown()`, which synchronously emits
        // `closed` and re-borrows `open_context_popover`.
        let pop = self
            .open_context_popover
            .borrow_mut()
            .take()
            .and_then(|w| w.upgrade());
        if let Some(pop) = pop {
            pop.popdown();
        }
    }

    fn clear_dragging_visual(&self) {
        if let Some(weak) = self.active_drag_widget.borrow_mut().take()
            && let Some(widget) = weak.upgrade()
        {
            widget.remove_css_class("cp-dragging");
        }
    }

    fn open_card_context_menu_for_index(self: &Rc<Self>, idx: usize, local_x: f64, local_y: f64) {
        let Some(cbs) = self.card_callbacks.borrow().clone() else {
            return;
        };
        let (anchor, card) = {
            let handles = self.handles.borrow();
            let Some(handle) = handles.get(idx) else {
                return;
            };
            (handle.root.clone(), handle.card.clone())
        };
        (cbs.on_press)(card.id, false);
        self.close_context_menu();
        let popover = show_paste_context_menu(
            &anchor,
            local_x,
            local_y,
            card.id,
            card.kind,
            card.is_loading,
            card.is_ref_files,
            card.is_remote,
            card.primary_file_path.as_deref(),
            &cbs,
        );
        let pop_weak = popover.downgrade();
        *self.open_context_popover.borrow_mut() = Some(pop_weak);
        let strip_closed = Rc::downgrade(self);
        popover.connect_closed(move |p| {
            if let Some(s) = strip_closed.upgrade() {
                let should_clear = s
                    .open_context_popover
                    .borrow()
                    .as_ref()
                    .and_then(glib::WeakRef::upgrade)
                    .is_none_or(|cur| cur == *p);
                if should_clear {
                    s.open_context_popover.borrow_mut().take();
                }
                (s.callbacks.on_popover_closed)();
            }
        });
    }

    fn wire_card_strip_interactions(self: &Rc<Self>) {
        // Primary button press / double-tap, hit-tested in `cards_row` space.
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        {
            let strip_weak = Rc::downgrade(self);
            click.connect_pressed(move |gesture, n_press, x, y| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.clear_dragging_visual();
                let Some((idx, _, _)) = strip.hit_test_card(x, y) else {
                    strip.last_click_paste_id.set(None);
                    return;
                };
                let Some(cbs) = strip.card_callbacks.borrow().clone() else {
                    return;
                };
                let paste_id = {
                    let handles = strip.handles.borrow();
                    let Some(handle) = handles.get(idx) else {
                        return;
                    };
                    handle.paste_id
                };
                let state = gesture.current_event_state();
                let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
                if n_press == 1 {
                    strip.last_click_paste_id.set(Some(paste_id));
                    (cbs.on_press)(paste_id, shift);
                } else if n_press == 2 && !shift {
                    let same_card = strip.last_click_paste_id.get() == Some(paste_id);
                    strip.last_click_paste_id.set(Some(paste_id));
                    if same_card {
                        (cbs.on_double_tap)(paste_id, false);
                    } else {
                        (cbs.on_press)(paste_id, false);
                    }
                }
            });
        }
        self.cards_row.add_controller(click.clone());

        // Secondary button (right-click) context menu, hit-tested in `cards_row` space.
        {
            let strip_weak = Rc::downgrade(self);
            let rclick = gtk4::GestureClick::new();
            rclick.set_button(3);
            rclick.connect_pressed(move |_, _, x, y| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.clear_dragging_visual();
                let Some((idx, local_x, local_y)) = strip.hit_test_card(x, y) else {
                    return;
                };
                strip.open_card_context_menu_for_index(idx, local_x, local_y);
            });
            self.cards_row.add_controller(rclick);
        }

        // Single strip-level Drag & Drop source, hit-tested in `cards_row` space.
        let drag_source = gtk4::DragSource::new();
        drag_source.set_actions(gdk::DragAction::COPY);
        {
            let strip_weak = Rc::downgrade(self);
            let click_weak = click.downgrade();
            drag_source.connect_prepare(move |_, x, y| {
                let strip = strip_weak.upgrade()?;
                strip.clear_dragging_visual();
                strip.pending_drag.borrow_mut().take();
                if strip.is_text_entry_at(x, y) {
                    return None;
                }
                let (idx, local_x, local_y) = strip.hit_test_card(x, y)?;
                let cbs = strip.card_callbacks.borrow().clone()?;
                let (card, outer, inner_card) = {
                    let handles = strip.handles.borrow();
                    let handle = handles.get(idx)?;
                    if handle.card.is_loading {
                        return None;
                    }
                    (
                        handle.card.clone(),
                        handle.root.clone(),
                        handle.inner_card.clone(),
                    )
                };
                if let Some(click_ctrl) = click_weak.upgrade() {
                    click_ctrl.reset();
                }
                // Ensure the dragged card is selected even if GTK4 Wayland skipped `GestureClick`
                // on a post-DND press, without collapsing an active Shift multi-selection.
                if !outer.has_css_class("cp-selected") {
                    (cbs.on_press)(card.id, false);
                }
                let detail = (cbs.get_paste_detail)(card.id);
                let provider = build_drag_content_provider(&card, detail.as_ref())?;
                *strip.pending_drag.borrow_mut() = Some(PendingCardDrag {
                    outer: outer.downgrade(),
                    inner_card: inner_card.downgrade(),
                    local_x,
                    local_y,
                });
                Some(provider)
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            drag_source.connect_drag_begin(move |source, drag| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.clear_dragging_visual();
                let Some(pending) = strip.pending_drag.borrow_mut().take() else {
                    return;
                };
                let Some(outer) = pending.outer.upgrade() else {
                    return;
                };
                // Snapshot `inner_card` (without `.cp-selected` 3px border on `outer`),
                // matching Kotlin `SidePasteItemView`, macOS `dragSnapshotView`, and Windows `_cardContainer`.
                let preview_target: gtk4::Widget = pending
                    .inner_card
                    .upgrade()
                    .map(|w| w.upcast())
                    .unwrap_or_else(|| outer.clone().upcast());
                let card_w = preview_target.width();
                let card_h = preview_target.height();
                if let Some((preview_w, preview_h)) = compute_card_drag_preview_size(card_w, card_h)
                {
                    let (grab_x, grab_y) = outer
                        .translate_coordinates(&preview_target, pending.local_x, pending.local_y)
                        .map(|(ix, iy)| (Some(ix), Some(iy)))
                        .unwrap_or((Some(pending.local_x), Some(pending.local_y)));
                    let (hot_x, hot_y) = compute_card_drag_hotspot(
                        grab_x, grab_y, card_w, card_h, preview_w, preview_h,
                    );
                    // Capture static snapshot before dimming the source card so the ghost
                    // stays at full preview opacity rather than inheriting `.cp-dragging`.
                    let preview = build_card_drag_preview_paintable(
                        &preview_target,
                        preview_w,
                        preview_h,
                        CARD_DRAG_PREVIEW_OPACITY,
                    );
                    source.set_icon(Some(&preview), hot_x, hot_y);
                }

                outer.add_css_class("cp-dragging");
                let outer_weak = outer.downgrade();
                *strip.active_drag_widget.borrow_mut() = Some(outer_weak.clone());

                // Wayland / XWayland drop targets often emit `drop-performed` without ever
                // sending `dnd-finished`, in which case GTK4 never emits `GtkDragSource::drag-end`.
                // Restore `.cp-dragging` on every drag termination signal so the card never sticks dimmed.
                let restore_outer = {
                    let strip_weak = Rc::downgrade(&strip);
                    let outer_weak = outer_weak.clone();
                    Rc::new(move || {
                        if let Some(w) = outer_weak.upgrade() {
                            w.remove_css_class("cp-dragging");
                        }
                        if let Some(s) = strip_weak.upgrade() {
                            let mut slot = s.active_drag_widget.borrow_mut();
                            if slot.as_ref().and_then(glib::WeakRef::upgrade)
                                == outer_weak.upgrade()
                            {
                                *slot = None;
                            }
                        }
                    })
                };
                {
                    let restore = restore_outer.clone();
                    drag.connect_drop_performed(move |_| restore());
                }
                {
                    let restore = restore_outer.clone();
                    drag.connect_dnd_finished(move |_| restore());
                }
                {
                    let restore = restore_outer;
                    drag.connect_cancel(move |_, _| restore());
                }
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            drag_source.connect_drag_end(move |source, _, _| {
                source.set_icon(None::<&gdk::Paintable>, 0, 0);
                if let Some(strip) = strip_weak.upgrade() {
                    strip.pending_drag.borrow_mut().take();
                    strip.clear_dragging_visual();
                }
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_motion(move |ctrl, _, _| {
                if !ctrl
                    .current_event_state()
                    .contains(gdk::ModifierType::BUTTON1_MASK)
                    && let Some(strip) = strip_weak.upgrade()
                {
                    strip.clear_dragging_visual();
                }
            });
            self.cards_row.add_controller(motion);
        }
        {
            let strip_weak = Rc::downgrade(self);
            self.cards_row.connect_unmap(move |_| {
                if let Some(strip) = strip_weak.upgrade() {
                    strip.pending_drag.borrow_mut().take();
                    strip.clear_dragging_visual();
                }
            });
        }
        self.cards_row.add_controller(drag_source);
    }

    /// Updates selection borders across rendered cards and optionally scrolls the primary selected
    /// card into view (supporting both mounted and off-screen virtualized targets).
    pub fn sync_selection(&self, selected_ids: &[i64], scroll_target: Option<i64>) {
        let mounted_widget = {
            let handles = self.handles.borrow();
            for handle in handles.iter() {
                handle.set_selected(selected_ids.contains(&handle.paste_id));
            }
            scroll_target.and_then(|target_id| {
                handles
                    .iter()
                    .find(|h| h.paste_id == target_id)
                    .map(|h| h.root.clone())
            })
        };
        if let Some(widget) = mounted_widget {
            self.scroll_card_into_view(&widget);
        } else if let Some(target_id) = scroll_target
            && self.virtual_mode.get()
        {
            let logical = {
                let items = self.items.borrow();
                items
                    .iter()
                    .position(|c| c.id == target_id)
                    .map(|idx| (idx, items.len()))
            };
            if let Some((idx, total)) = logical {
                self.scroll_logical_index_into_view(idx, total);
            }
        }
    }

    /// Toggles Top-9 `#1..#9` badge visibility while `Ctrl` is held/released.
    pub fn set_top9_visible(&self, visible: bool) {
        for handle in self.handles.borrow().iter() {
            handle.set_top9_visible(visible);
        }
    }

    /// Updates live sync transfer progress bars on any visible `LOADING` cards without rebuilding.
    pub fn update_sync_progress(&self, progress_map: &HashMap<i64, f32>) {
        for handle in self.handles.borrow().iter() {
            if handle.progress_track.is_some() {
                handle.update_sync_progress(progress_map.get(&handle.paste_id).copied());
            }
        }
    }

    /// Returns the horizontal center X coordinate (in logical pixels relative to the Search Window
    /// viewport) of the card matching `paste_id` when it is at least partially visible, or `None`
    /// if scrolled completely out of view or absent.
    pub fn card_center_x_in_viewport(&self, paste_id: i64) -> Option<i32> {
        let hadj = self.scrolled.hadjustment();
        let view_left = hadj.value();
        let page = hadj.page_size();
        let bounds_opt = {
            let handles = self.handles.borrow();
            handles
                .iter()
                .find(|h| h.paste_id == paste_id)
                .and_then(|h| h.root.compute_bounds(&self.strip_inner))
                .map(|b| (f64::from(b.x()), f64::from(b.x() + b.width())))
        };
        let (card_left, card_right) = if let Some(pair) = bounds_opt {
            pair
        } else if self.virtual_mode.get() {
            let items = self.items.borrow();
            let idx = items.iter().position(|c| c.id == paste_id)?;
            let metrics = self.metrics.get();
            let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
            compute_card_physical_x_bounds(
                idx,
                items.len(),
                hadj.upper(),
                page,
                f64::from(metrics.padding),
                f64::from(metrics.card_size),
                f64::from(metrics.card_stride().max(1)),
                is_rtl,
            )
        } else {
            return None;
        };
        if page > 0.0 && (card_right <= view_left || card_left >= view_left + page) {
            return None;
        }
        let center_in_view = (card_left + card_right) / 2.0 - view_left;
        Some(center_in_view.round() as i32)
    }

    fn scroll_bounds_into_view(&self, card_left: f64, card_right: f64) {
        self.smooth_wheel.cancel();
        self.pending_scroll_anchor.borrow_mut().take();
        let hadj = self.scrolled.hadjustment();
        let view_left = hadj.value();
        let page = hadj.page_size();
        let view_right = view_left + page;
        let margin = f64::from(self.metrics.get().padding);
        if card_left < view_left + margin {
            hadj.set_value((card_left - margin).max(0.0));
        } else if card_right + margin > view_right && page > 0.0 {
            let max_val = (hadj.upper() - page).max(0.0);
            hadj.set_value((card_right + margin - page).clamp(0.0, max_val));
        }
    }

    fn scroll_card_into_view(&self, widget: &gtk4::Box) {
        if let Some(bounds) = widget.compute_bounds(&self.strip_inner) {
            self.scroll_bounds_into_view(
                f64::from(bounds.x()),
                f64::from(bounds.x() + bounds.width()),
            );
        }
    }

    fn scroll_logical_index_into_view(&self, logical_idx: usize, total: usize) {
        let hadj = self.scrolled.hadjustment();
        let metrics = self.metrics.get();
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        let (card_left, card_right) = compute_card_physical_x_bounds(
            logical_idx,
            total,
            hadj.upper(),
            hadj.page_size(),
            f64::from(metrics.padding),
            f64::from(metrics.card_size),
            f64::from(metrics.card_stride().max(1)),
            is_rtl,
        );
        self.scroll_bounds_into_view(card_left, card_right);
    }

    fn schedule_scroll_anchor_restore(self: &Rc<Self>) {
        if self.pending_scroll_anchor.borrow().is_none() || self.scroll_restore_scheduled.get() {
            return;
        }
        self.scroll_restore_scheduled.set(true);
        let strip = self.clone();
        glib::idle_add_local_once(move || {
            strip.scroll_restore_scheduled.set(false);
            let Some(anchor) = strip.pending_scroll_anchor.borrow_mut().take() else {
                return;
            };
            let hadj = strip.scrolled.hadjustment();
            let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
            let target = anchor
                .anchor_id
                .and_then(|anchor_id| {
                    let mounted_x = {
                        let handles = strip.handles.borrow();
                        handles
                            .iter()
                            .find(|h| h.paste_id == anchor_id)
                            .and_then(|h| h.root.compute_bounds(&strip.strip_inner))
                            .map(|bounds| f64::from(bounds.x()))
                    };
                    if let Some(x) = mounted_x {
                        return Some(x + anchor.offset_within_card);
                    }
                    if strip.virtual_mode.get() {
                        let items = strip.items.borrow();
                        let idx = items.iter().position(|c| c.id == anchor_id)?;
                        let metrics = strip.metrics.get();
                        let is_rtl = strip.cards_row.direction() == gtk4::TextDirection::Rtl;
                        let (left, _) = compute_card_physical_x_bounds(
                            idx,
                            items.len(),
                            hadj.upper(),
                            hadj.page_size(),
                            f64::from(metrics.padding),
                            f64::from(metrics.card_size),
                            f64::from(metrics.card_stride().max(1)),
                            is_rtl,
                        );
                        return Some(left + anchor.offset_within_card);
                    }
                    None
                })
                .unwrap_or(anchor.fallback_view_left);
            hadj.set_value(target.clamp(0.0, max_val));
        });
    }

    fn sync_viewport_activity(&self) {
        let total = self.total_item_count();
        let handles = self.handles.borrow();
        let mounted_start = self.mounted_start.get();
        if total == 0 || !self.window_visible.get() {
            self.last_active_range.set((0, 0));
            for handle in handles.iter() {
                handle.set_viewport_active(false);
            }
            return;
        }
        let (first_visible, last_visible) = self.logical_visible_range(total, true);

        let next_start = first_visible.saturating_sub(1).min(total);
        let next_end = last_visible.saturating_add(2).min(total);
        let (prev_start, prev_end) = self.last_active_range.replace((next_start, next_end));

        if self.virtual_mode.get() || (prev_start == 0 && prev_end == 0) {
            for (local_idx, handle) in handles.iter().enumerate() {
                let logical_idx = mounted_start + local_idx;
                handle.set_viewport_active(logical_idx >= next_start && logical_idx < next_end);
            }
            return;
        }

        // Delta-diff for non-virtual mode: pause only cards that left `[prev_start, prev_end)`
        // and resume only cards that newly entered `[next_start, next_end)`.
        for (idx, handle) in handles
            .iter()
            .enumerate()
            .take(prev_end.min(handles.len()))
            .skip(prev_start.min(handles.len()))
        {
            if idx < next_start || idx >= next_end {
                handle.set_viewport_active(false);
            }
        }
        for (idx, handle) in handles
            .iter()
            .enumerate()
            .take(next_end.min(handles.len()))
            .skip(next_start.min(handles.len()))
        {
            if idx < prev_start || idx >= prev_end {
                handle.set_viewport_active(true);
            }
        }
    }

    fn sync_trailing_spinner_state(&self) {
        if !self.trailing_spinner_slot.is_visible() || !self.window_visible.get() {
            self.trailing_spinner.stop();
            return;
        }
        let hadj = self.scrolled.hadjustment();
        let page = hadj.page_size();
        if page <= 0.0 {
            self.trailing_spinner.stop();
            return;
        }
        // Compute intersection directly from `hadjustment`'s current `(value, page_size, upper)`
        // rather than `compute_bounds(&self.scrolled)`, which lags by one layout pass inside
        // `value-changed` because `GtkViewport` only queues allocation on adjustment changes.
        let total = self.total_item_count();
        let metrics = self.metrics.get();
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        let in_viewport =
            is_trailing_slot_in_viewport(hadj.value(), page, hadj.upper(), metrics, total, is_rtl);
        if in_viewport {
            self.trailing_spinner.start();
        } else {
            self.trailing_spinner.stop();
        }
    }

    fn sync_prefetch_range(&self) {
        if !self.window_visible.get() {
            return;
        }
        let total = self.total_item_count();
        if total > 0 {
            let prefetch = self.current_prefetch_range(total);
            let mounted = self.mounted_range();
            let prefetch_changed = self.last_prefetch_range.replace(prefetch) != prefetch;
            let mounted_changed = self.last_mounted_range.replace(mounted) != mounted;
            if prefetch_changed || mounted_changed {
                (self.callbacks.on_viewport_range_changed)(prefetch.0, prefetch.1);
            }
        }
    }

    fn on_scroll_changed(&self) {
        self.sync_virtual_window();

        let metrics = self.metrics.get();
        let total = self.total_item_count();
        let (window, effective_scroll_x, page, is_rtl) =
            self.compute_strip_window(total, VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS, false);

        let visible_count = metrics.visible_card_count(page as i32);
        let first_visible = window.visible_start as usize;

        // `ToStartView` appears when scrolled past 3 screens (`firstVisibleItemIndex >= visibleSize * 3`).
        let show_to_start = visible_count > 0 && first_visible >= visible_count * 3;
        if self.to_start_button.is_visible() != show_to_start {
            self.to_start_button.set_visible(show_to_start);
        }

        self.sync_viewport_activity();
        self.sync_trailing_spinner_state();
        self.sync_prefetch_range();

        // Unified auto-pagination policy: load next page within 1 viewport width of logical end.
        let has_more = total > 0 && self.trailing_spinner_slot.is_visible();
        if should_trigger_virtual_pagination(
            effective_scroll_x,
            page,
            window.content_width,
            has_more,
            is_rtl,
        ) {
            (self.callbacks.on_need_load_more)();
        }

        (self.callbacks.on_scrolled)();
    }
}

/// Validates under live Xvfb GTK4 that the Search Window matches macOS/Windows geometry 1:1:
/// - Top bar measures and allocates exact `64 px` height
/// - Card strip fills the remaining `card_size + 16` height flush to the window bottom
/// - Selected and unselected paste cards allocate strictly `card_size x card_size` (`252 x 252`)
/// - Card bottom sits `16 px` above the window bottom, with `16 px` leading & inter-card gaps
/// - Custom horizontal scrollbar docks flush to the window bottom (`10 px` hit area) inside the
///   `16 px` bottom padding strip and reveals on scroll
/// - `ToStart` button is `36 x 36`, inset `32 px` from trailing edge and `48 px` from bottom
#[cfg(test)]
pub(super) fn assert_xvfb_search_window_layout_and_scrollbar() {
    use std::time::Duration;

    use crosspaste_ui_core::{PasteCardViewModel, PasteKind, theme_palette};

    use crate::layout_metrics::{
        TAG_ADD_CHIP_MIN_WIDTH, TAG_CHIP_HEIGHT, default_tag_color_for_next_sort_order,
    };
    use crate::ui::search::horizontal_scrollbar::HorizontalScrollbarMetrics;
    use crate::ui::search::paste_card::{CardCallbacks, CardRenderContext, build_paste_card};
    use crate::ui::search::top_bar::{SearchTopBar, TopBarCallbacks};
    use crate::ui::theme_css::build_search_window_css;
    use crosspaste_ui_core::PasteTagViewModel;

    let palette = theme_palette(false);
    let metrics = SearchWindowMetrics::default();
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(&build_search_window_css(&palette, metrics, ""));
    let display = gdk::Display::default().expect("default display");
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let created_tags: Rc<RefCell<Vec<(String, i64)>>> = Rc::new(RefCell::new(Vec::new()));
    let created_tags_cb = created_tags.clone();
    let translate: Rc<dyn Fn(&str) -> String> = Rc::new(|k| k.to_owned());
    let top_bar = SearchTopBar::new(
        palette,
        TopBarCallbacks {
            on_quick_paste: Rc::new(|| {}),
            on_tutorial_click: Rc::new(|| {}),
            on_search_changed: Rc::new(|_| {}),
            on_search_committed: Rc::new(|_| {}),
            on_search_activate: Rc::new(|| {}),
            on_select_type: Rc::new(|_| {}),
            on_toggle_tag: Rc::new(|_| {}),
            on_create_tag: Rc::new(move |name, color| {
                created_tags_cb.borrow_mut().push((name, color));
            }),
            on_rename_tag: Rc::new(|_, _| {}),
            on_update_tag_color: Rc::new(|_, _| {}),
            on_delete_tag: Rc::new(|_| {}),
            on_reorder_tags: Rc::new(|_| {}),
            on_cancel_cut: Rc::new(|| {}),
            on_open_settings: Rc::new(|| {}),
            on_focus_zone_changed: Rc::new(|_| {}),
            on_popover_closed: Rc::new(|| {}),
            translate: translate.clone(),
        },
    );
    let strip = HorizontalCardStrip::new(
        metrics,
        CardStripCallbacks {
            on_need_load_more: Rc::new(|| {}),
            on_scrolled: Rc::new(|| {}),
            on_viewport_range_changed: Rc::new(|_, _| {}),
            on_clear_filters: Rc::new(|| {}),
            on_popover_closed: Rc::new(|| {}),
            translate: translate.clone(),
        },
    );
    top_bar.set_cancel_cut_visible(true);

    let card_callbacks = CardCallbacks {
        on_press: Rc::new(|_, _| {}),
        on_double_tap: Rc::new(|_, _| {}),
        on_copy: Rc::new(|_| {}),
        on_cut: Rc::new(|_| {}),
        on_edit: Rc::new(|_| {}),
        on_open: Rc::new(|_| {}),
        on_extract_text: Rc::new(|_| {}),
        on_run_plugin: Rc::new(|_, _, _| {}),
        on_delete: Rc::new(|_| {}),
        on_rename_title: Rc::new(|_, _| {}),
        on_title_edit_ended: Rc::new(|| {}),
        on_toggle_paste_tag: Rc::new(|_, _| {}),
        on_sync_to_device: Rc::new(|_, _| {}),
        get_paste_detail: Rc::new(|_| None),
        get_paste_tags: Rc::new(|_| Vec::new()),
        get_all_tags: Rc::new(Vec::new),
        get_connected_devices: Rc::new(Vec::new),
        get_runnable_plugins: Rc::new(|_| Vec::new()),
        translate: translate.clone(),
        translate_arg: Rc::new(|k, _, _| k.to_owned()),
    };

    let visible_flag = Rc::new(Cell::new(true));
    let mut handles = Vec::new();
    for i in 0..8i64 {
        let card = PasteCardViewModel {
            id: i + 1,
            created_at_ms: 1_700_000_000_000,
            kind: PasteKind::Text,
            preview: format!("Sample clipboard card #{i}"),
            title: Some(format!("Card {}", i + 1)),
            source_app: None,
            source_icon_path: None,
            thumbnail_path: None,
            color_argb: None,
            file_count: None,
            char_count: Some(24),
            url_title: None,
            url_raw: None,
            primary_file_name: None,
            primary_file_path: None,
            external_folder_name: None,
            is_ref_files: false,
            image_width: None,
            image_height: None,
            rich_background_argb: None,
            rich_preview_html: None,
            rich_preview_rtf: None,
            size_bytes: 24,
            favorite: false,
            is_remote: false,
            is_loading: false,
        };
        let render_ctx = CardRenderContext {
            card: &card,
            index: i as usize,
            is_selected: i == 0,
            show_top9: false,
            window_visible: visible_flag.clone(),
            metrics,
            palette,
            relative_time_text: Some("just now"),
            sync_progress: None,
            cached_image: None,
            cached_source_icon: None,
            cached_file_meta: None,
            cached_video_thumb: None,
            callbacks: &card_callbacks,
        };
        handles.push(build_paste_card(&render_ctx));
    }
    strip.set_cards(handles, card_callbacks);
    strip.to_start_button.set_visible(true);

    let content_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content_col.append(&top_bar.root);
    content_col.append(&strip.root);

    let window = gtk4::Window::builder()
        .title("CrossPaste Search Layout Test")
        .default_width(1280)
        .default_height(metrics.window_height)
        .decorated(false)
        .resizable(false)
        .child(&content_col)
        .build();
    window.add_css_class("cp-search-window");
    window.present();

    let ctx = glib::MainContext::default();
    for _ in 0..50 {
        while ctx.iteration(false) {}
        if window.height() == metrics.window_height
            && strip.scrollbar.widget.width() >= 1200
            && strip.scrolled.hadjustment().upper() > strip.scrolled.hadjustment().page_size()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // 1. Window & top bar exact heights (332px window = 64px top bar + 268px card strip),
    //    plus exact top bar button allocations (32x32 icon triggers and 20px Cancel Cut pill).
    let (win_min_h, _, _, _) = window.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(win_min_h, metrics.window_height);
    assert_eq!(window.height(), metrics.window_height);
    assert_eq!(top_bar.root.height(), metrics.top_bar_height);
    let (type_filter_btn, cancel_cut_btn, settings_btn) = top_bar.test_buttons();
    let tf_bounds = type_filter_btn
        .compute_bounds(&content_col)
        .expect("type filter button bounds");
    assert_eq!(tf_bounds.width().round() as i32, 32);
    assert_eq!(tf_bounds.height().round() as i32, 32);
    let cc_bounds = cancel_cut_btn
        .compute_bounds(&content_col)
        .expect("cancel cut button bounds");
    assert_eq!(cc_bounds.height().round() as i32, 20);
    let st_bounds = settings_btn
        .compute_bounds(&content_col)
        .expect("settings button bounds");
    assert_eq!(st_bounds.width().round() as i32, 32);
    assert_eq!(st_bounds.height().round() as i32, 32);

    // 1b. Tag chips & inline tag editor match macOS/Windows/Kotlin dimensions, compact initial
    //     width, actual allocated growth in a crowded 1280px tag bar, trailing close icon button,
    //     and draft/cursor/selection preservation across live theme switches.
    top_bar.set_tags(
        vec![
            PasteTagViewModel {
                id: 1,
                name: "Work".to_owned(),
                color: 0xFF00_7AFF,
                sort_order: 1,
            },
            PasteTagViewModel {
                id: 2,
                name: "Design".to_owned(),
                color: 0xFFFF_9500,
                sort_order: 2,
            },
            PasteTagViewModel {
                id: 3,
                name: "Snippets".to_owned(),
                color: 0xFF4C_D964,
                sort_order: 3,
            },
            PasteTagViewModel {
                id: 4,
                name: "Release".to_owned(),
                color: 0xFFAF_52DE,
                sort_order: 4,
            },
        ],
        Some(1),
    );
    top_bar.start_create_tag();
    let pump_layout = || {
        for _ in 0..20 {
            while ctx.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    pump_layout();

    let tags_box = top_bar.test_tags_box();
    let tag_chip_widget = tags_box.first_child().expect("first tag chip");
    let find_inline_chip = || -> (gtk4::Box, gtk4::Text, gtk4::Button) {
        let mut cur = tags_box.first_child();
        while let Some(w) = cur {
            if w.has_css_class("cp-tag-editing") {
                let inline_box = w.downcast::<gtk4::Box>().expect("inline tag chip is a Box");
                let dot_child = inline_box.first_child().expect("leading dot");
                let overlay_child = dot_child
                    .next_sibling()
                    .expect("input overlay")
                    .downcast::<gtk4::Overlay>()
                    .expect("input host is an Overlay");
                let text_child = overlay_child
                    .first_child()
                    .and_then(|c| c.next_sibling())
                    .expect("overlay text widget")
                    .downcast::<gtk4::Text>()
                    .expect("overlay child is a Text");
                let close_btn_child = overlay_child
                    .next_sibling()
                    .expect("trailing close button")
                    .downcast::<gtk4::Button>()
                    .expect("trailing close widget is a Button");
                return (inline_box, text_child, close_btn_child);
            }
            cur = w.next_sibling();
        }
        panic!("expected active inline tag editor chip in tags_box");
    };

    let (inline_box, text_child, close_btn_initial) = find_inline_chip();
    let add_btn_widget = inline_box.next_sibling().expect("trailing add tag button");
    let tags_scrolled = top_bar.test_tags_scrolled();
    let scrolled_w = tags_scrolled.width() as f32;
    assert!(scrolled_w > 100.0);

    let (_, chip_nat_h, _, _) = tag_chip_widget.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(chip_nat_h, TAG_CHIP_HEIGHT);

    let (_, add_nat_w, _, _) = add_btn_widget.measure(gtk4::Orientation::Horizontal, -1);
    let (_, add_nat_h, _, _) = add_btn_widget.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(add_nat_w, TAG_ADD_CHIP_MIN_WIDTH);
    assert_eq!(add_nat_h, TAG_CHIP_HEIGHT);

    let (_, inline_nat_w, _, _) = inline_box.measure(gtk4::Orientation::Horizontal, -1);
    let (_, inline_nat_h, _, _) = inline_box.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(inline_nat_h, TAG_CHIP_HEIGHT);
    assert!(
        inline_nat_w < 130,
        "initial inline tag chip for 'unnamed' must stay compact (< 130px), got {inline_nat_w}px"
    );

    // Even in a crowded 1280px tag bar with 4 existing tags, the mounted GtkText must receive
    // its natural width (not collapse to 30px), grow in actual allocated width when progressively
    // typing a longer name, and auto-scroll the viewport so the caret and close icon stay visible.
    top_bar.set_cancel_cut_visible(false);
    pump_layout();
    let scrolled_w = tags_scrolled.width() as f32;
    assert!(scrolled_w >= 180.0);
    let initial_alloc_w = text_child.width();
    let initial_scroll_x = tags_scrolled.hadjustment().value();
    assert!(
        initial_alloc_w > 45,
        "crowded tag bar must not crush initial GtkText allocation to ~30px, got {initial_alloc_w}px"
    );
    for prefix in ["T", "Team", "Team Release", "Team Release Planning"] {
        text_child.set_text(prefix);
        text_child.set_position(-1);
        pump_layout();
    }
    let (_, long_nat_w, _, _) = inline_box.measure(gtk4::Orientation::Horizontal, -1);
    let long_alloc_w = text_child.width();
    let final_scroll_x = tags_scrolled.hadjustment().value();
    let text_bounds = text_child
        .compute_bounds(tags_scrolled)
        .expect("inline GtkText bounds in tags_scrolled");
    let close_bounds = close_btn_initial
        .compute_bounds(tags_scrolled)
        .expect("inline close button bounds in tags_scrolled");
    assert!(
        long_nat_w > inline_nat_w && long_nat_w < 240,
        "long inline tag width should grow smoothly and stay capped: initial={inline_nat_w}px, long={long_nat_w}px"
    );
    assert!(
        long_alloc_w > initial_alloc_w + 40 && long_alloc_w < 200,
        "actual allocated GtkText width must grow smoothly in crowded bar and stay capped: initial={initial_alloc_w}px, long={long_alloc_w}px"
    );
    assert!(
        final_scroll_x > initial_scroll_x + 20.0,
        "horizontal scroll offset must advance as the inline chip grows: initial={initial_scroll_x}, final={final_scroll_x}"
    );
    assert!(
        text_bounds.x() >= 0.0 && text_bounds.x() + text_bounds.width() <= scrolled_w + 1.0,
        "grown GtkText must stay inside the visible viewport ({scrolled_w}px), got x={}..{}",
        text_bounds.x(),
        text_bounds.x() + text_bounds.width()
    );
    assert!(
        close_bounds.x() + close_bounds.width() <= scrolled_w + 1.0,
        "trailing close button must stay inside the visible viewport ({scrolled_w}px), got right={}",
        close_bounds.x() + close_bounds.width()
    );
    top_bar.set_cancel_cut_visible(true);
    pump_layout();
    // Narrow viewport (Cancel Cut visible -> ~131px < 206px chip width): continuing to type past
    // the max chip width must keep the rendered caret inside the viewport with zero scroll
    // oscillation between the chip's left and right edges.
    let narrow_w = tags_scrolled.width() as f32;
    assert!(
        narrow_w < inline_box.width() as f32,
        "expected narrow viewport ({narrow_w}px) smaller than grown inline chip ({}px)",
        inline_box.width()
    );
    let mut stable_scroll: Option<f64> = None;
    for extended in [
        "Team Release Planning Q",
        "Team Release Planning Q4",
        "Team Release Planning Q4 ",
        "Team Release Planning Q4 2",
        "Team Release Planning Q4 2026",
    ] {
        text_child.set_text(extended);
        text_child.set_position(-1);
        pump_layout();

        let cur_scroll = tags_scrolled.hadjustment().value();
        let tb = text_child
            .compute_bounds(tags_scrolled)
            .expect("narrow-viewport GtkText bounds");
        let pos = text_child.position().max(0) as usize;
        let (strong, _) = text_child.compute_cursor_extents(pos);
        let caret_vp_x = tb.x() + strong.x().clamp(0.0, tb.width());
        assert!(
            caret_vp_x >= 0.0 && caret_vp_x <= narrow_w + 1.0,
            "caret must stay visible in narrow viewport ({narrow_w}px) for '{extended}', got x={caret_vp_x}"
        );
        if let Some(prev) = stable_scroll {
            assert!(
                (cur_scroll - prev).abs() < 1.0,
                "narrow viewport must not oscillate on continued typing '{extended}': prev={prev}, cur={cur_scroll}"
            );
        } else {
            stable_scroll = Some(cur_scroll);
        }
    }
    assert_eq!(
        window.width(),
        1280,
        "natural hscroll viewport must not stretch the search window width"
    );

    // Live theme switch while editing must preserve typed text, selection, and cursor position.
    text_child.set_text("Custom Draft");
    text_child.select_region(2, 7);
    top_bar.update_palette(theme_palette(true));
    pump_layout();
    let (_, text_after_dark, _) = find_inline_chip();
    assert_eq!(text_after_dark.text().as_str(), "Custom Draft");
    assert_eq!(text_after_dark.selection_bounds(), Some((2, 7)));

    text_after_dark.select_region(5, 5);
    text_after_dark.set_position(5);
    top_bar.update_palette(palette);
    pump_layout();
    let (_, text_after_light, close_btn_after_light) = find_inline_chip();
    assert_eq!(text_after_light.text().as_str(), "Custom Draft");
    assert_eq!(text_after_light.selection_bounds(), None);
    assert_eq!(text_after_light.position(), 5);

    let (_, close_nat_w, _, _) = close_btn_after_light.measure(gtk4::Orientation::Horizontal, -1);
    let (_, close_nat_h, _, _) = close_btn_after_light.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(close_nat_w, 16);
    assert_eq!(close_nat_h, 16);
    assert!(close_btn_after_light.has_css_class("cp-tag-inline-close"));
    assert!(!close_btn_after_light.is_focusable());
    close_btn_after_light.emit_clicked();
    while ctx.iteration(false) {}
    assert!(!top_bar.is_tag_inline_editing());
    assert_eq!(
        created_tags.borrow().as_slice(),
        &[(
            "Custom Draft".to_owned(),
            default_tag_color_for_next_sort_order(4)
        )]
    );
    assert_eq!(
        strip.root.height(),
        metrics.card_size + metrics.padding,
        "card strip root must span full remaining height down to window bottom"
    );
    assert_eq!(strip.root.margin_bottom(), 0);

    // 2. Both selected (index 0) and unselected (index 1) cards are strictly card_size x card_size,
    //    flush below the 64px top bar, with exact 16px leading, inter-card, and bottom padding.
    let handles = strip.handles.borrow();
    let b0 = handles[0]
        .root
        .compute_bounds(&content_col)
        .expect("card 0 bounds");
    let b1 = handles[1]
        .root
        .compute_bounds(&content_col)
        .expect("card 1 bounds");
    assert_eq!(b0.width().round() as i32, metrics.card_size);
    assert_eq!(b0.height().round() as i32, metrics.card_size);
    assert_eq!(b1.width().round() as i32, metrics.card_size);
    assert_eq!(b1.height().round() as i32, metrics.card_size);
    assert_eq!(b0.x().round() as i32, metrics.padding);
    assert_eq!(b0.y().round() as i32, metrics.top_bar_height);
    assert_eq!(b1.y().round() as i32, metrics.top_bar_height);
    assert_eq!(
        (b1.x() - (b0.x() + b0.width())).round() as i32,
        metrics.padding,
        "inter-card horizontal gap must be exact 16px"
    );
    assert_eq!(
        metrics.window_height - (b0.y() + b0.height()).round() as i32,
        metrics.padding,
        "selected card bottom padding must be exact 16px"
    );
    assert_eq!(
        metrics.window_height - (b1.y() + b1.height()).round() as i32,
        metrics.padding,
        "unselected card bottom padding must be exact 16px"
    );

    // 3. Bottom horizontal scrollbar is a native GtkScrollbar (preserving AccessibleRole::Scrollbar
    //    and GTK 4.14 GtkAccessibleRange), docks flush to window bottom inside the 16px bottom
    //    strip, never overlaps cards, starts hidden at rest, and reveals when scrolled.
    assert_eq!(
        strip.scrollbar.widget.accessible_role(),
        gtk4::AccessibleRole::Scrollbar
    );
    let sb_bounds = strip
        .scrollbar
        .widget
        .compute_bounds(&content_col)
        .expect("scrollbar bounds");
    assert_eq!(
        sb_bounds.height().round() as i32,
        HorizontalScrollbarMetrics::HIT_AREA_HEIGHT
    );
    assert_eq!(
        (sb_bounds.y() + sb_bounds.height()).round() as i32,
        metrics.window_height,
        "scrollbar hit strip must sit flush against window bottom"
    );
    assert!(
        sb_bounds.y() >= b0.y() + b0.height(),
        "scrollbar must sit strictly below cards inside the 16px bottom padding"
    );
    assert!(!strip.scrollbar.widget.has_css_class("cp-visible"));
    assert!(strip.scrollbar.widget.is_visible());
    assert!(strip.scrollbar.widget.can_target());

    // 3b. Inject real X11 vertical (button 5) and horizontal (button 7) wheel events directly
    //     onto the bottom 10px scrollbar strip to ensure neither scroll axis is swallowed.
    if let Some(win_bounds) = crate::platform::x11_window::query_x11_window_bounds(
        "CrossPaste Search Layout Test",
        std::process::id(),
    ) && let Ok((conn, screen_num)) = x11rb::connect(None)
    {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{
            BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
        };
        use x11rb::protocol::xtest::fake_input;

        let root_win = conn.setup().roots[screen_num].root;
        let target_x =
            (win_bounds.x + (sb_bounds.x() + sb_bounds.width() / 2.0).round() as i32) as i16;
        let target_y =
            (win_bounds.y + (sb_bounds.y() + sb_bounds.height() / 2.0).round() as i32) as i16;
        let _ = fake_input(
            &conn,
            MOTION_NOTIFY_EVENT,
            0,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = conn.flush();
        for _ in 0..10 {
            while ctx.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }

        let before_vert = strip.scrolled.hadjustment().value();
        let _ = fake_input(
            &conn,
            BUTTON_PRESS_EVENT,
            5,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = fake_input(
            &conn,
            BUTTON_RELEASE_EVENT,
            5,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = conn.flush();
        for _ in 0..20 {
            while ctx.iteration(false) {}
            if strip.scrolled.hadjustment().value() > before_vert + 10.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let after_vert = strip.scrolled.hadjustment().value();
        assert!(
            after_vert > before_vert + 10.0,
            "vertical wheel over bottom scrollbar strip must scroll horizontally (before={before_vert}, after={after_vert})"
        );
        assert!(
            strip.scrollbar.widget.has_css_class("cp-visible"),
            "scrollbar should reveal on wheel scroll"
        );

        let _ = fake_input(
            &conn,
            BUTTON_PRESS_EVENT,
            7,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = fake_input(
            &conn,
            BUTTON_RELEASE_EVENT,
            7,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = conn.flush();
        for _ in 0..20 {
            while ctx.iteration(false) {}
            if strip.scrolled.hadjustment().value() > after_vert + 10.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let after_horiz = strip.scrolled.hadjustment().value();
        assert!(
            after_horiz > after_vert + 10.0,
            "horizontal wheel over bottom scrollbar strip must scroll horizontally (before={after_vert}, after={after_horiz})"
        );
    } else {
        panic!("expected live X11 window bounds and XTEST connection under Xvfb");
    }

    // 3c. Verify GTK 4.8+ resolves `gdk_scroll_event_get_unit` at runtime, and continuous smooth
    //     horizontal scroll (dx = 4.0 without a discrete wheel event) moves by pixel scale (~4 px),
    //     never amplified by discrete wheel step (~472 px).
    if gtk4::minor_version() >= 8 {
        assert!(
            crate::ui::search::horizontal_scrollbar::has_runtime_scroll_unit_symbol(),
            "GTK 4.8+ must resolve gdk_scroll_event_get_unit via RTLD_DEFAULT"
        );
    }
    let before_smooth = strip.scrolled.hadjustment().value();
    let scroll_ctrl = strip
        .scrollbar
        .scroll_ctrl
        .borrow()
        .clone()
        .expect("scrollbar scroll controller");
    let handled = scroll_ctrl.emit_by_name::<bool>("scroll", &[&4.0_f64, &0.0_f64]);
    while ctx.iteration(false) {}
    let after_smooth = strip.scrolled.hadjustment().value();
    assert!(handled, "continuous horizontal scroll should be handled");
    assert!(
        (after_smooth - before_smooth - 4.0).abs() < 0.5,
        "continuous dx=4.0 should scroll ~4px, got delta={}",
        after_smooth - before_smooth
    );

    strip.scrolled.hadjustment().set_value(120.0);
    while ctx.iteration(false) {}
    assert!(
        strip.scrollbar.widget.has_css_class("cp-visible"),
        "scrollbar should reveal when horizontal scroll offset changes"
    );

    // 4. ToStart button is 36x36, 32px from trailing edge and 48px (32+16) from window bottom.
    // (`set_value(120.0)` above triggered `on_scroll_changed`, which hid `to_start_button` since
    // offset 120px is less than 3 screens; re-show it and flush one layout pass to measure.)
    strip.to_start_button.set_visible(true);
    for _ in 0..20 {
        while ctx.iteration(false) {}
        if strip.to_start_button.width() > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let ts_bounds = strip
        .to_start_button
        .compute_bounds(&content_col)
        .expect("to_start bounds");
    assert_eq!(ts_bounds.width().round() as i32, 36);
    assert_eq!(ts_bounds.height().round() as i32, 36);
    assert_eq!(
        content_col.width() - (ts_bounds.x() + ts_bounds.width()).round() as i32,
        32
    );
    assert_eq!(
        metrics.window_height - (ts_bounds.y() + ts_bounds.height()).round() as i32,
        32 + metrics.padding
    );

    // 5. Verify shrinking to minimum height (250px) and growing to maximum height (420px)
    //    keep exact window min heights without inflation.
    for target_h in [250u32, 420u32] {
        let m = SearchWindowMetrics::from_height(target_h);
        provider.load_from_data(&build_search_window_css(&palette, m, ""));
        strip.update_metrics(m);
        for handle in handles.iter() {
            handle.root.set_size_request(m.card_size, m.card_size);
        }
        while ctx.iteration(false) {}
        let (min_h, _, _, _) = window.measure(gtk4::Orientation::Vertical, -1);
        assert_eq!(
            min_h, m.window_height,
            "window minimum height should match configured height {target_h}"
        );
    }

    // 6. Regression: closing or replacing open card/tag context popovers must not re-entrantly
    //    panic on `RefCell` when GTK synchronously emits `closed` during `popdown()`.
    strip.open_card_context_menu_for_index(0, 12.0, 12.0);
    while ctx.iteration(false) {}
    assert!(
        strip.has_open_popover(),
        "card context popover should be tracked as open"
    );
    // Replace open card popover via a second right-click, then close explicitly (present/hide path).
    strip.open_card_context_menu_for_index(0, 20.0, 20.0);
    while ctx.iteration(false) {}
    assert!(strip.has_open_popover());
    strip.close_context_menu();
    while ctx.iteration(false) {}
    assert!(
        !strip.has_open_popover(),
        "card context popover should close cleanly without RefCell panic"
    );

    assert!(
        top_bar.test_open_tag_context_menu(1),
        "tag chip 1 should be present for context menu regression test"
    );
    while ctx.iteration(false) {}
    assert!(
        top_bar.has_open_popover(),
        "tag context popover should be tracked as open"
    );
    // Replace open tag popover, then close all top-bar popovers explicitly.
    assert!(top_bar.test_open_tag_context_menu(2));
    while ctx.iteration(false) {}
    assert!(top_bar.has_open_popover());
    top_bar.close_popovers();
    while ctx.iteration(false) {}
    assert!(
        !top_bar.has_open_popover(),
        "tag context popover should close cleanly without RefCell panic"
    );

    // 7. Regression: `clear_dragging_visual()` called at the start of `drag-begin` must clear
    //    only the stale `active_drag_widget` visual state and preserve `pending_drag` set by
    //    `prepare` so preview snapshots and `is_drag_active()` focus-loss protection stay intact.
    {
        let card0 = &handles[0];
        let card1 = &handles[1];
        card0.root.add_css_class("cp-dragging");
        *strip.active_drag_widget.borrow_mut() = Some(card0.root.downgrade());
        *strip.pending_drag.borrow_mut() = Some(PendingCardDrag {
            outer: card1.root.downgrade(),
            inner_card: card1.inner_card.downgrade(),
            local_x: 24.0,
            local_y: 24.0,
        });
        assert!(strip.is_drag_active());
        strip.clear_dragging_visual();
        assert!(!card0.root.has_css_class("cp-dragging"));
        assert!(!strip.is_drag_active());
        assert!(
            strip.pending_drag.borrow().is_some(),
            "clear_dragging_visual must preserve pending_drag for drag-begin"
        );
        strip.pending_drag.borrow_mut().take();
    }

    // 8. Regression: pagination append preserves existing card widgets & scroll offset,
    //    `can_append_prefix` rejects mutated existing cards, and offscreen `trailing_spinner`
    //    stays stopped when scrolled at offset 0.
    {
        let existing_first_root = handles[0].root.clone();
        let existing_cards: Vec<PasteCardViewModel> =
            handles.iter().map(|h| h.card.clone()).collect();
        drop(handles);

        strip.scrolled.hadjustment().set_value(0.0);
        pump_layout();
        strip.set_trailing_loading(true);
        assert!(
            !strip.trailing_spinner.is_spinning(),
            "offscreen trailing spinner must stay stopped at scroll offset 0"
        );

        let mut next_cards = existing_cards.clone();
        let mut extra_card = existing_cards[0].clone();
        extra_card.id = 999;
        extra_card.kind = PasteKind::Image;
        extra_card.title = Some("Paginated Card".into());
        next_cards.push(extra_card.clone());
        assert_eq!(strip.can_append_prefix(&next_cards), Some(8));

        let mut mutated = next_cards.clone();
        mutated[0].is_loading = true;
        assert_eq!(
            strip.can_append_prefix(&mutated),
            None,
            "mutating an existing card must force full rebuild instead of append-only"
        );

        let cbs = strip
            .card_callbacks
            .borrow()
            .clone()
            .expect("card callbacks");
        let extra_ctx = CardRenderContext {
            card: &extra_card,
            index: 8,
            is_selected: false,
            show_top9: false,
            window_visible: visible_flag.clone(),
            metrics,
            palette,
            relative_time_text: Some("just now"),
            sync_progress: None,
            cached_image: None,
            cached_source_icon: None,
            cached_file_meta: None,
            cached_video_thumb: None,
            callbacks: &cbs,
        };
        let extra_handle = build_paste_card(&extra_ctx);
        strip.scrolled.hadjustment().set_value(120.0);
        pump_layout();
        strip.append_cards(vec![extra_handle], cbs);
        pump_layout();
        assert_eq!(strip.handles.borrow().len(), 9);
        assert!(
            !strip.handles.borrow()[8].is_loading_spinner_spinning(),
            "appended offscreen image card must not leave its loading spinner running"
        );
        assert_eq!(
            strip.cards_row.first_child(),
            Some(existing_first_root.upcast()),
            "append_cards must preserve existing card widgets without tearing down the strip"
        );
        assert!(
            (strip.scrolled.hadjustment().value() - 120.0).abs() < 1.0,
            "append_cards must not reset active scroll offset"
        );

        strip.set_window_visible(false);
        assert!(!strip.trailing_spinner.is_spinning());
        strip.set_window_visible(true);

        // Immediately starts/stops trailing spinner synchronously on scroll without 1-frame lag.
        let hadj = strip.scrolled.hadjustment();
        let end_val = (hadj.upper() - hadj.page_size()).max(0.0);
        hadj.set_value(end_val);
        assert!(
            strip.trailing_spinner.is_spinning(),
            "trailing spinner must start immediately when scrolled into viewport"
        );
        hadj.set_value(0.0);
        assert!(
            !strip.trailing_spinner.is_spinning(),
            "trailing spinner must stop immediately when scrolled back offscreen"
        );
    }

    window.close();
    gtk4::style_context_remove_provider_for_display(&display, &provider);
    while ctx.iteration(false) {}
}

#[cfg(test)]
mod removal_slide_tests {
    use crosspaste_ui_core::VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS;

    use super::{
        MAX_INLINE_EDIT_PRESERVE_SPAN, compute_card_physical_x_bounds,
        compute_removal_slide_target, compute_start_scroll_offset,
        compute_strip_window_for_adjustment, compute_virtual_spacer_widths, is_at_logical_start,
        is_trailing_slot_in_viewport, preserve_editing_index_in_window,
    };

    #[test]
    fn start_scroll_offset_targets_logical_index_zero_in_ltr_and_rtl() {
        assert_eq!(compute_start_scroll_offset(13_416.0, 1280.0, false), 0.0);
        assert_eq!(
            compute_start_scroll_offset(13_416.0, 1280.0, true),
            12_136.0
        );
        // Narrow content fitting inside viewport clamps cleanly to 0.0 in RTL too.
        assert_eq!(compute_start_scroll_offset(800.0, 1280.0, true), 0.0);

        // Logical start detection prevents capturing a stale scroll anchor in RTL after reset.
        assert!(is_at_logical_start(0.5, 13_416.0, 1280.0, false));
        assert!(!is_at_logical_start(120.0, 13_416.0, 1280.0, false));
        assert!(is_at_logical_start(12_136.0, 13_416.0, 1280.0, true));
        assert!(!is_at_logical_start(8_384.0, 13_416.0, 1280.0, true));
    }

    #[test]
    fn trailing_spinner_only_activates_when_slot_intersects_measured_viewport() {
        let metrics = crate::layout_metrics::SearchWindowMetrics::default();
        let padding = f64::from(metrics.padding);
        let stride = f64::from(metrics.card_stride());
        let total = 50usize;
        let upper = padding + (total as f64) * stride + stride;

        // 640 px LTR window at offset 12,000: slot starts at 13,416 (offscreen) -> must stay stopped.
        assert!(!is_trailing_slot_in_viewport(
            12_000.0, 640.0, upper, metrics, total, false
        ));
        // Once viewport right edge crosses 13,416 (e.g. offset 12,800 -> right 13,440) -> starts.
        assert!(is_trailing_slot_in_viewport(
            12_800.0, 640.0, upper, metrics, total, false
        ));
        // RTL at physical right edge (logical start) -> slot on physical left is offscreen -> stopped.
        assert!(!is_trailing_slot_in_viewport(
            upper - 1280.0,
            1280.0,
            upper,
            metrics,
            total,
            true
        ));
        // RTL scrolled to physical left edge (offset 0) -> slot intersects viewport -> starts.
        assert!(is_trailing_slot_in_viewport(
            0.0, 1280.0, upper, metrics, total, true
        ));
    }

    #[test]
    fn logical_visible_indices_handle_ltr_and_rtl_layouts() {
        let card_size = 252.0;
        let stride = 268.0;
        let padding = 16.0;
        let total = 50usize;
        let upper = padding + (total as f64) * stride;
        let page = 1280.0;

        let visible_of = |view_left: f64, page: f64, upper: f64, is_rtl: bool| {
            let (win, _) = compute_strip_window_for_adjustment(
                view_left,
                page,
                upper,
                padding,
                card_size,
                stride,
                total,
                0.0,
                VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
                false,
                is_rtl,
            );
            (win.visible_start as usize, win.visible_end as usize)
        };

        // LTR at offset 0 -> shows cards 0..5.
        assert_eq!(visible_of(0.0, page, upper, false), (0, 5));
        // Narrow 640 px LTR window at offset 11,780 -> measured exclusive end is 47 (not inflated to 48),
        // keeping the offscreen trailing spinner stopped (`47 + 2 < 50`) and pagination idle.
        assert_eq!(visible_of(11_780.0, 640.0, upper, false), (43, 47));
        // RTL at physical right edge (view_left = upper - page) -> shows logical cards 0..5, NOT tail!
        assert_eq!(visible_of(upper - page, page, upper, true), (0, 5));
        // RTL scrolled to physical left edge (view_left = 0.0) -> shows oldest cards 45..50.
        assert_eq!(visible_of(0.0, page, upper, true), (45, 50));
        // RTL before initial layout allocates upper (upper == 0.0) -> defaults safely to start 0..5.
        assert_eq!(visible_of(0.0, page, 0.0, true), (0, 5));
        // RTL before either page or upper is allocated with fallback enabled -> mounts leading cards 0..12.
        let (rtl_unmeasured, _) = compute_strip_window_for_adjustment(
            0.0,
            0.0,
            0.0,
            padding,
            card_size,
            stride,
            total,
            0.0,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            true,
            true,
        );
        assert_eq!(
            (rtl_unmeasured.visible_start, rtl_unmeasured.visible_end),
            (0, 10)
        );
        assert_eq!(
            (rtl_unmeasured.mounted_start, rtl_unmeasured.mounted_end),
            (0, 12)
        );
        // RTL pagination append while GTK's `hadjustment` still carries the pre-append `upper`
        // and `view_left = 0.0` (viewing logical cards 45..50): translating via distance from
        // the right edge (`upper - (view_left + page)`) keeps 43..52 mounted instead of jumping
        // to 93..100 and tearing down visible cards / an open inline title editor.
        let (rtl_stale_append, _) = compute_strip_window_for_adjustment(
            0.0,
            page,
            upper,
            padding,
            card_size,
            stride,
            100,
            0.0,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            true,
            true,
        );
        assert_eq!(
            (rtl_stale_append.visible_start, rtl_stale_append.visible_end),
            (45, 50)
        );
        assert_eq!(
            (rtl_stale_append.mounted_start, rtl_stale_append.mounted_end),
            (43, 52)
        );
    }

    #[test]
    fn detects_only_in_place_removals_with_trailing_cards() {
        // Middle card (30 at index 2) removed -> card 40 now at index 2 slides 1 slot.
        assert_eq!(
            compute_removal_slide_target(&[10, 20, 30, 40, 50], &[10, 20, 40, 50]),
            Some((2, 1))
        );
        // First card (10) removed -> card 20 now at index 0 slides 1 slot.
        assert_eq!(
            compute_removal_slide_target(&[10, 20, 30], &[20, 30]),
            Some((0, 1))
        );
        // Trailing card removed -> no cards after it to slide.
        assert_eq!(compute_removal_slide_target(&[10, 20, 30], &[10, 20]), None);
        // Middle card removed with trailing refill -> card 30 at index 1 slides 1 slot.
        assert_eq!(
            compute_removal_slide_target(&[10, 20, 30], &[10, 30, 40]),
            Some((1, 1))
        );
        // Live prepend at index 0 is not an in-place removal.
        assert_eq!(compute_removal_slide_target(&[10, 20], &[99, 10, 20]), None);
        // Unchanged list produces no slide.
        assert_eq!(compute_removal_slide_target(&[10, 20], &[10, 20]), None);
    }

    #[test]
    fn virtual_mount_window_and_spacers_preserve_total_strip_width_invariant() {
        let total = 250usize;
        let card_size = 252i32;
        let stride = 268i32;
        let padding = 16i32;
        let expected_total_width = padding + (total as i32) * stride;
        let upper = f64::from(expected_total_width);
        let page = 1280.0;

        for first_visible in [0usize, 1, 5, 42, 120, 245, 249] {
            let view_left = f64::from(padding) + (first_visible as f64) * f64::from(stride);
            let (win, _) = compute_strip_window_for_adjustment(
                view_left,
                page,
                upper,
                f64::from(padding),
                f64::from(card_size),
                f64::from(stride),
                total,
                0.0,
                VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
                true,
                false,
            );
            let start = win.mounted_start as usize;
            let end = win.mounted_end as usize;
            assert!(start < end && end <= total);
            let mounted = end - start;
            assert!(
                mounted <= 6 + 2 * (VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS as usize),
                "mounted window must stay O(visible), got {mounted}"
            );
            let (leading, trailing) = compute_virtual_spacer_widths(start, end, total, stride);
            assert_eq!(leading as f64, win.leading_spacer_width);
            assert_eq!(trailing as f64, win.trailing_spacer_width);
            let cards_row_with_margins = padding + (mounted as i32) * stride;
            assert_eq!(
                leading + cards_row_with_margins + trailing,
                expected_total_width
            );
        }

        let (empty_win, _) = compute_strip_window_for_adjustment(
            0.0,
            page,
            0.0,
            f64::from(padding),
            f64::from(card_size),
            f64::from(stride),
            0,
            0.0,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            true,
            false,
        );
        assert_eq!((empty_win.mounted_start, empty_win.mounted_end), (0, 0));
        assert_eq!(compute_virtual_spacer_widths(0, 0, 0, stride), (0, 0));
    }

    #[test]
    fn inline_edit_preserve_keeps_editing_card_mounted_within_span_cap() {
        // Already inside target window -> unchanged.
        assert_eq!(
            preserve_editing_index_in_window(10, 19, Some(12), 100),
            (10, 19)
        );
        // Nearby off-screen editing card on leading side -> expanded to preserve editor widget.
        assert_eq!(
            preserve_editing_index_in_window(10, 19, Some(4), 100),
            (4, 19)
        );
        // Nearby off-screen editing card on trailing side -> expanded to preserve editor widget.
        assert_eq!(
            preserve_editing_index_in_window(10, 19, Some(25), 100),
            (10, 26)
        );
        // Far away editing card exceeding span cap -> falls back to bounded target window.
        assert_eq!(
            preserve_editing_index_in_window(50, 59, Some(50 - MAX_INLINE_EDIT_PRESERVE_SPAN), 100),
            (50, 59)
        );
        // None -> unchanged.
        assert_eq!(
            preserve_editing_index_in_window(10, 19, None, 100),
            (10, 19)
        );
    }

    #[test]
    fn physical_card_x_bounds_match_ltr_and_rtl_strip_geometry() {
        let total = 50usize;
        let padding = 16.0;
        let card_size = 252.0;
        let stride = 268.0;
        let upper = padding + (total as f64) * stride;
        let page = 1280.0;

        // LTR index 0 -> [16, 268], index 10 -> [2696, 2948].
        assert_eq!(
            compute_card_physical_x_bounds(
                0, total, upper, page, padding, card_size, stride, false
            ),
            (16.0, 268.0)
        );
        assert_eq!(
            compute_card_physical_x_bounds(
                10, total, upper, page, padding, card_size, stride, false
            ),
            (2696.0, 2948.0)
        );
        // RTL index 0 sits at the physical right edge: [upper - 16 - 252, upper - 16].
        assert_eq!(
            compute_card_physical_x_bounds(0, total, upper, page, padding, card_size, stride, true),
            (upper - 268.0, upper - 16.0)
        );
    }
}
