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
    PasteCardViewModel, RichTextDocument, ThemePalette, VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
    VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS, VirtualStripMetrics, VirtualStripWindow,
    compute_virtual_card_origin_x, compute_virtual_strip_content_width,
    compute_virtual_strip_window, should_trigger_virtual_pagination,
};

use crate::card_helpers::{
    CARD_DRAG_PREVIEW_OPACITY, compute_card_drag_hotspot, compute_card_drag_preview_size,
};
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::SearchWindowMetrics;
use crate::platform::x11_window::{X11_XDND_HEARTBEAT_INTERVAL, X11XdndHeartbeat};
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

mod geometry;
mod interactions;
#[cfg(test)]
mod tests;
mod virtualization;

#[cfg(test)]
pub(super) use tests::assert_xvfb_search_window_layout_and_scrollbar;

pub use geometry::CardBuilderFn;
use geometry::*;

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
    xdnd_heartbeat_source: RefCell<Option<glib::SourceId>>,
    xdnd_heartbeat_epoch: Cell<u64>,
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
            xdnd_heartbeat_source: RefCell::new(None),
            xdnd_heartbeat_epoch: Cell::new(0),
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
        self.stop_xdnd_heartbeat();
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
}

impl Drop for HorizontalCardStrip {
    fn drop(&mut self) {
        self.stop_xdnd_heartbeat();
    }
}
