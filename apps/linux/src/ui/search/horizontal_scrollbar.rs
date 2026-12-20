//! Bottom-docked overlay horizontal scrollbar for the Linux Search Window card strip.
//!
//! Uses a standalone native `gtk4::Scrollbar` bound to `scrolled.hadjustment()` and styled to
//! match macOS `HorizontalStripScrollbar.swift`, Windows `HorizontalStripScrollbar.cs`, and
//! Kotlin `SidePasteboardContentView.kt` 1:1 (`6 px` thick thumb, `3 px` corner radius, `2 px`
//! bottom inset, `4 px` horizontal inset, `10 px` hit strip, `0.36` idle / `0.62` active alpha,
//! hidden at rest and auto-hiding `1000 ms` after inactivity).
//!
//! Using a real `gtk4::Scrollbar` instead of a bare `DrawingArea` preserves native GTK4
//! accessibility (`AccessibleRole::Scrollbar` + GTK 4.14 `GtkAccessibleRange` AT-SPI value
//! adjustment), native track-click / thumb-drag / RTL / horizontal scroll handling, while an
//! attached capture-phase scroll controller translates vertical mouse wheel events identically
//! to the card strip.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use gtk4::gdk;
use gtk4::glib;
use gtk4::glib::translate::ToGlibPtr;
use gtk4::prelude::*;

/// Idle scrollbar thumb opacity matching macOS `HorizontalStripScrollbar.swift` and Windows
/// `HorizontalStripScrollbar.cs`.
pub const IDLE_THUMB_ALPHA: f64 = crosspaste_ui_core::SCROLLBAR_IDLE_THUMB_ALPHA;
/// Hovered / actively dragged scrollbar thumb opacity matching macOS and Windows.
pub const ACTIVE_THUMB_ALPHA: f64 = crosspaste_ui_core::SCROLLBAR_ACTIVE_THUMB_ALPHA;
/// Inactivity auto-hide delay matching Kotlin `SidePasteboardContentView.kt` (`1000 ms`).
const AUTO_HIDE_DELAY_MS: u64 = crosspaste_ui_core::SCROLLBAR_AUTO_HIDE_DELAY_MS;
/// Vertical mouse wheel -> horizontal scroll delta multiplier matching Kotlin & `card_strip.rs`.
pub const VERTICAL_WHEEL_SCROLL_STEP_PX: f64 = 50.0;
/// Gesture axis-lock timeout for continuous touchpad/wheel streams (`120 ms`).
const GESTURE_AXIS_LOCK_TIMEOUT_US: i64 = 120_000;
/// Exponential smoothing time constant (`55 ms`) for discrete mouse-wheel horizontal easing.
const SMOOTH_WHEEL_TAU_SECS: f64 = 0.055;
/// Snap threshold (in logical pixels) to finish discrete wheel easing cleanly.
const SMOOTH_WHEEL_SNAP_EPSILON_PX: f64 = 0.5;
/// Threshold (in logical pixels) to detect external scroll movement (keyboard/scrollbar/touchpad)
/// so the smooth wheel animator yields immediately without fighting user input.
const EXTERNAL_SCROLL_YIELD_EPSILON_PX: f64 = 1.5;

/// Geometry constants for the bottom-docked horizontal card-strip scrollbar, matching macOS
/// `HorizontalScrollbarMetrics` and Windows `HorizontalScrollbarMetrics`.
pub struct HorizontalScrollbarMetrics;

impl HorizontalScrollbarMetrics {
    pub const THICKNESS: i32 = crosspaste_ui_core::HORIZONTAL_SCROLLBAR_THICKNESS as i32;
    pub const CORNER_RADIUS: i32 = crosspaste_ui_core::HORIZONTAL_SCROLLBAR_CORNER_RADIUS as i32;
    pub const MIN_THUMB_WIDTH: i32 =
        crosspaste_ui_core::HORIZONTAL_SCROLLBAR_MIN_THUMB_WIDTH as i32;
    pub const HIT_AREA_HEIGHT: i32 =
        crosspaste_ui_core::HORIZONTAL_SCROLLBAR_HIT_AREA_HEIGHT as i32;
    pub const BOTTOM_INSET: i32 = crosspaste_ui_core::HORIZONTAL_SCROLLBAR_BOTTOM_INSET as i32;
    pub const HORIZONTAL_INSET: i32 =
        crosspaste_ui_core::HORIZONTAL_SCROLLBAR_HORIZONTAL_INSET as i32;

    /// Returns whether `content_width` meaningfully overflows `viewport_width`.
    pub fn is_scrollable(viewport_width: f64, content_width: f64) -> bool {
        crosspaste_ui_core::compute_scrollbar_metrics(
            0.0,
            viewport_width,
            content_width,
            viewport_width.max(1.0),
            crosspaste_ui_core::HORIZONTAL_SCROLLBAR_MIN_THUMB_WIDTH,
        )
        .is_scrollable
    }
}

const GDK_SCROLL_UNIT_WHEEL: libc::c_int = 0;
const GDK_SCROLL_UNIT_SURFACE: libc::c_int = 1;

type GdkScrollEventGetUnitFn = unsafe extern "C" fn(*const libc::c_void) -> libc::c_int;

/// Resolves GTK 4.8+'s `gdk_scroll_event_get_unit` at runtime so `apps/linux` keeps its
/// `gdk4` `v4_6` link baseline while still accurately distinguishing `GDK_SCROLL_UNIT_WHEEL`
/// (X11 XInput2 touchpads & high-res wheels) from `GDK_SCROLL_UNIT_SURFACE` (Wayland touchpads)
/// on GTK 4.8+.
fn resolve_gdk_scroll_event_get_unit() -> Option<GdkScrollEventGetUnitFn> {
    static SYMBOL: OnceLock<Option<GdkScrollEventGetUnitFn>> = OnceLock::new();
    *SYMBOL.get_or_init(|| unsafe {
        let ptr = libc::dlsym(libc::RTLD_DEFAULT, c"gdk_scroll_event_get_unit".as_ptr());
        if ptr.is_null() {
            None
        } else {
            Some(std::mem::transmute::<
                *mut libc::c_void,
                GdkScrollEventGetUnitFn,
            >(ptr))
        }
    })
}

#[cfg(test)]
pub(crate) fn has_runtime_scroll_unit_symbol() -> bool {
    resolve_gdk_scroll_event_get_unit().is_some()
}

fn scroll_event_unit(scroll: &gdk::ScrollEvent) -> Option<libc::c_int> {
    let get_unit = resolve_gdk_scroll_event_get_unit()?;
    let raw_ptr: *mut gdk::ffi::GdkScrollEvent = scroll.to_glib_none().0;
    // SAFETY: `raw_ptr` is a live `GdkScrollEvent*` (`GdkEvent*`) for the duration of this call,
    // and `get_unit` was resolved from `libgtk-4`'s `gdk_scroll_event_get_unit` symbol.
    Some(unsafe { get_unit(raw_ptr.cast()) })
}

/// Distinguishes wheel-unit scroll events from surface-pixel scroll events so X11 XInput2
/// `Smooth + WHEEL` events keep full wheel-step scaling while Wayland `Smooth + SURFACE` touchpad
/// pixel deltas are never amplified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDeltaKind {
    /// Wheel-notch units (`GDK_SCROLL_UNIT_WHEEL` or discrete `Up`/`Down`/`Left`/`Right` clicks).
    Wheel,
    /// Continuous surface-pixel displacement (`GDK_SCROLL_UNIT_SURFACE` or synthetic `scroll`
    /// signal without a backing `GdkEvent`).
    Surface,
}

fn classify_scroll_event_from_parts(
    direction: gdk::ScrollDirection,
    unit: Option<libc::c_int>,
) -> ScrollDeltaKind {
    match direction {
        gdk::ScrollDirection::Up
        | gdk::ScrollDirection::Down
        | gdk::ScrollDirection::Left
        | gdk::ScrollDirection::Right => ScrollDeltaKind::Wheel,
        gdk::ScrollDirection::Smooth => match unit {
            Some(GDK_SCROLL_UNIT_SURFACE) => ScrollDeltaKind::Surface,
            // `GDK_SCROLL_UNIT_WHEEL` on GTK 4.8+ (X11 XInput2 touchpads & high-res wheels) and
            // GTK < 4.8 fallback (`None`, before `GDK_SCROLL_UNIT_SURFACE` existed).
            Some(GDK_SCROLL_UNIT_WHEEL) | None => ScrollDeltaKind::Wheel,
            _ => ScrollDeltaKind::Surface,
        },
        _ => ScrollDeltaKind::Surface,
    }
}

fn classify_scroll_event(ctrl: &gtk4::EventControllerScroll) -> ScrollDeltaKind {
    let Some(event) = ctrl.current_event() else {
        return ScrollDeltaKind::Surface;
    };
    let Ok(scroll) = event.downcast::<gdk::ScrollEvent>() else {
        return ScrollDeltaKind::Surface;
    };
    classify_scroll_event_from_parts(scroll.direction(), scroll_event_unit(&scroll))
}

/// Computes the horizontal adjustment delta for a scroll event on the bottom overlay scrollbar:
///
/// - Wheel-unit vertical scroll (`Wheel`, `dy != 0`, `dx ≈ 0`): `dy * 50.0` (matching `card_strip.rs`).
/// - Wheel-unit horizontal scroll (`Wheel`, `dx != 0`): `dx * page_size^(2/3)` (matching GTK4's
///   `_gtk_scrolled_window_get_wheel_delta`).
/// - Surface-pixel input (`Surface`, e.g. Wayland touchpad or synthetic smooth scroll): applies
///   the delta directly in pixel units (`1.0x`) so small gestures never jump across multiple cards.
pub fn compute_scrollbar_scroll_delta(
    kind: ScrollDeltaKind,
    page_size: f64,
    dx: f64,
    dy: f64,
) -> Option<f64> {
    match kind {
        ScrollDeltaKind::Wheel => {
            if dy.abs() > 0.0 && dx.abs() < 0.01 {
                Some(dy * VERTICAL_WHEEL_SCROLL_STEP_PX)
            } else if dx.abs() > 0.0 {
                let step = page_size.max(1.0).powf(2.0 / 3.0);
                Some(dx * step)
            } else {
                None
            }
        }
        ScrollDeltaKind::Surface => {
            if dx.abs() > 0.0 {
                Some(dx)
            } else if dy.abs() > 0.0 {
                Some(dy)
            } else {
                None
            }
        }
    }
}

/// Translates scroll events on the standalone overlay scrollbar into `hadj` updates while
/// preserving separate scaling for discrete mouse wheel ticks vs. continuous touchpad input.
pub fn handle_scrollbar_scroll(
    ctrl: &gtk4::EventControllerScroll,
    hadj: &gtk4::Adjustment,
    dx: f64,
    dy: f64,
) -> glib::Propagation {
    let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
    if max_val <= 0.0 {
        return glib::Propagation::Proceed;
    }
    let kind = classify_scroll_event(ctrl);
    let Some(delta) = compute_scrollbar_scroll_delta(kind, hadj.page_size(), dx, dy) else {
        return glib::Propagation::Proceed;
    };
    let next = (hadj.value() + delta).clamp(0.0, max_val);
    hadj.set_value(next);
    glib::Propagation::Stop
}

/// Detailed classification of a GTK scroll event distinguishing wheel-notch units, Wayland
/// surface pixels, and discrete clicks vs. continuous smooth streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollEventClass {
    pub kind: ScrollDeltaKind,
    pub is_discrete_wheel: bool,
}

pub(crate) fn classify_scroll_event_detail_from_parts(
    direction: gdk::ScrollDirection,
    unit: Option<libc::c_int>,
    dy: f64,
    dx: f64,
) -> ScrollEventClass {
    let kind = classify_scroll_event_from_parts(direction, unit);
    let is_discrete_wheel = match (kind, direction) {
        (
            ScrollDeltaKind::Wheel,
            gdk::ScrollDirection::Up
            | gdk::ScrollDirection::Down
            | gdk::ScrollDirection::Left
            | gdk::ScrollDirection::Right,
        ) => true,
        // Standard stepped mouse wheels on Wayland/X11 often arrive as `Smooth + WHEEL` with
        // whole-detent deltas (`|dy| >= 0.99`, `dx ≈ 0`), whereas X11 XInput2 touchpads emit
        // fractional continuous deltas (`|dy| < 0.99`).
        (ScrollDeltaKind::Wheel, gdk::ScrollDirection::Smooth) => {
            dy.abs() >= 0.99 && dx.abs() < 0.01
        }
        _ => false,
    };
    ScrollEventClass {
        kind,
        is_discrete_wheel,
    }
}

pub fn classify_scroll_event_detail(
    ctrl: &gtk4::EventControllerScroll,
    dx: f64,
    dy: f64,
) -> ScrollEventClass {
    let Some(event) = ctrl.current_event() else {
        return ScrollEventClass {
            kind: ScrollDeltaKind::Surface,
            is_discrete_wheel: false,
        };
    };
    let Ok(scroll) = event.downcast::<gdk::ScrollEvent>() else {
        return ScrollEventClass {
            kind: ScrollDeltaKind::Surface,
            is_discrete_wheel: false,
        };
    };
    classify_scroll_event_detail_from_parts(scroll.direction(), scroll_event_unit(&scroll), dy, dx)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockedScrollAxis {
    Horizontal,
    Vertical,
}

/// Action returned by [`HorizontalWheelScrollTranslator::translate`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelScrollAction {
    /// Leave the event for GTK's native `ScrolledWindow` horizontal / kinetic scroll handling.
    PassThrough,
    /// Apply `delta_x` immediately to `hadjustment` (1:1 continuous touchpad tracking).
    ApplyImmediate(f64),
    /// Feed `delta_x` into [`SmoothHorizontalWheelAnimator`] for display-synced wheel easing.
    SmoothDelta(f64),
}

/// Stateful per-gesture horizontal/vertical scroll translator for horizontal strips.
///
/// Mirrors macOS `HorizontalWheelScrollTranslator`:
/// - Prevents Wayland `GDK_SCROLL_UNIT_SURFACE` touchpad pixel deltas from being multiplied by
///   `step_px` (50× / 36×).
/// - Locks a continuous two-finger gesture onto its dominant axis so slight diagonal finger drift
///   never stalls vertical-to-horizontal translation or fights native horizontal scrolling.
/// - Routes discrete vertical mouse-wheel detents into display-synced smooth easing.
#[derive(Debug, Clone)]
pub struct HorizontalWheelScrollTranslator {
    step_px: f64,
    locked_axis: Option<LockedScrollAxis>,
    last_event_us: i64,
}

impl HorizontalWheelScrollTranslator {
    pub fn new(step_px: f64) -> Self {
        Self {
            step_px,
            locked_axis: None,
            last_event_us: 0,
        }
    }

    pub fn reset(&mut self) {
        self.locked_axis = None;
        self.last_event_us = 0;
    }

    pub fn translate(
        &mut self,
        class: ScrollEventClass,
        dx: f64,
        dy: f64,
        now_us: i64,
    ) -> WheelScrollAction {
        if self.last_event_us > 0
            && now_us.saturating_sub(self.last_event_us) > GESTURE_AXIS_LOCK_TIMEOUT_US
        {
            self.locked_axis = None;
        }
        self.last_event_us = now_us;

        match class.kind {
            ScrollDeltaKind::Surface => {
                let axis = match self.locked_axis {
                    Some(axis) => axis,
                    None => {
                        if dx.abs() <= f64::EPSILON && dy.abs() <= f64::EPSILON {
                            return WheelScrollAction::PassThrough;
                        }
                        let decided = if dx.abs() >= dy.abs() * 0.75 && dx.abs() > 0.0 {
                            LockedScrollAxis::Horizontal
                        } else {
                            LockedScrollAxis::Vertical
                        };
                        self.locked_axis = Some(decided);
                        decided
                    }
                };
                match axis {
                    LockedScrollAxis::Horizontal => WheelScrollAction::PassThrough,
                    LockedScrollAxis::Vertical => {
                        if dy.abs() > f64::EPSILON {
                            // Surface deltas are already in logical pixels (1.0x).
                            WheelScrollAction::ApplyImmediate(dy)
                        } else {
                            WheelScrollAction::PassThrough
                        }
                    }
                }
            }
            ScrollDeltaKind::Wheel => {
                if class.is_discrete_wheel {
                    self.locked_axis = None;
                    if dy.abs() > f64::EPSILON && dx.abs() < 0.01 {
                        WheelScrollAction::SmoothDelta(dy * self.step_px)
                    } else {
                        WheelScrollAction::PassThrough
                    }
                } else {
                    // Continuous wheel-unit stream (e.g. X11 XInput2 touchpad or high-res wheel).
                    let axis = match self.locked_axis {
                        Some(axis) => axis,
                        None => {
                            if dx.abs() <= f64::EPSILON && dy.abs() <= f64::EPSILON {
                                return WheelScrollAction::PassThrough;
                            }
                            let decided = if dx.abs() >= dy.abs() * 0.75 && dx.abs() > 0.0 {
                                LockedScrollAxis::Horizontal
                            } else {
                                LockedScrollAxis::Vertical
                            };
                            self.locked_axis = Some(decided);
                            decided
                        }
                    };
                    match axis {
                        LockedScrollAxis::Horizontal => WheelScrollAction::PassThrough,
                        LockedScrollAxis::Vertical => {
                            if dy.abs() > f64::EPSILON {
                                WheelScrollAction::ApplyImmediate(dy * self.step_px)
                            } else {
                                WheelScrollAction::PassThrough
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Pure exponential smoothing step used by [`SmoothHorizontalWheelAnimator`].
/// Returns `(next_value, reached_target)`.
pub(crate) fn step_smooth_scroll(current: f64, target: f64, dt_secs: f64) -> (f64, bool) {
    let diff = target - current;
    if diff.abs() <= SMOOTH_WHEEL_SNAP_EPSILON_PX {
        return (target, true);
    }
    let clamped_dt = dt_secs.clamp(0.001, 0.050);
    let alpha = 1.0 - (-clamped_dt / SMOOTH_WHEEL_TAU_SECS).exp();
    let next = current + diff * alpha;
    if (target - next).abs() <= SMOOTH_WHEEL_SNAP_EPSILON_PX {
        (target, true)
    } else {
        (next, false)
    }
}

/// Display-synced (`FrameClock`) smooth horizontal scroll animator for discrete mouse-wheel input.
///
/// Accumulates rapid wheel notches onto a clamped target offset and glides smoothly at native
/// monitor refresh rate, yielding immediately if the adjustment is moved externally (keyboard,
/// scrollbar drag, touchpad gesture, or programmatic jump) or when animations are disabled.
pub struct SmoothHorizontalWheelAnimator {
    scrolled: gtk4::ScrolledWindow,
    adjustment: gtk4::Adjustment,
    active: Cell<bool>,
    target_x: Cell<f64>,
    last_applied_x: Cell<f64>,
    last_frame_us: Cell<i64>,
    tick_id: RefCell<Option<gtk4::TickCallbackId>>,
}

impl SmoothHorizontalWheelAnimator {
    pub fn new(scrolled: &gtk4::ScrolledWindow) -> Rc<Self> {
        let adjustment = scrolled.hadjustment();
        Rc::new(Self {
            scrolled: scrolled.clone(),
            adjustment,
            active: Cell::new(false),
            target_x: Cell::new(0.0),
            last_applied_x: Cell::new(0.0),
            last_frame_us: Cell::new(0),
            tick_id: RefCell::new(None),
        })
    }

    pub fn add_delta(self: &Rc<Self>, delta_x: f64) {
        let max_val = (self.adjustment.upper() - self.adjustment.page_size()).max(0.0);
        if max_val <= 0.0 || delta_x.abs() <= f64::EPSILON {
            return;
        }
        let animations_enabled =
            gtk4::Settings::default().is_none_or(|s| s.is_gtk_enable_animations());
        if !animations_enabled || !self.scrolled.is_mapped() {
            self.cancel();
            let next = (self.adjustment.value() + delta_x).clamp(0.0, max_val);
            self.adjustment.set_value(next);
            return;
        }

        let current = self.adjustment.value();
        let base = if self.active.get()
            && (current - self.last_applied_x.get()).abs() <= EXTERNAL_SCROLL_YIELD_EPSILON_PX
        {
            self.target_x.get()
        } else {
            current
        };
        let next_target = (base + delta_x).clamp(0.0, max_val);
        self.target_x.set(next_target);
        self.last_applied_x.set(current);

        if (next_target - current).abs() <= SMOOTH_WHEEL_SNAP_EPSILON_PX {
            self.adjustment.set_value(next_target);
            self.cancel();
            return;
        }

        if !self.active.replace(true) {
            self.last_frame_us.set(0);
            self.start_tick();
        }
    }

    pub fn cancel(&self) {
        self.active.set(false);
        self.last_frame_us.set(0);
        if let Some(id) = self.tick_id.borrow_mut().take() {
            id.remove();
        }
    }

    fn start_tick(self: &Rc<Self>) {
        if self.tick_id.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = self.scrolled.add_tick_callback(move |_widget, clock| {
            let Some(anim) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !anim.active.get() {
                anim.tick_id.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            let current = anim.adjustment.value();
            if (current - anim.last_applied_x.get()).abs() > EXTERNAL_SCROLL_YIELD_EPSILON_PX {
                // External scroll (touchpad/keyboard/scrollbar drag/programmatic): yield cleanly.
                anim.active.set(false);
                anim.last_frame_us.set(0);
                anim.tick_id.borrow_mut().take();
                return glib::ControlFlow::Break;
            }

            let now_us = clock.frame_time();
            let prev_us = anim.last_frame_us.replace(now_us);
            let dt_secs = if prev_us > 0 && now_us > prev_us {
                (now_us - prev_us) as f64 / 1_000_000.0
            } else {
                1.0 / 60.0
            };

            let max_val = (anim.adjustment.upper() - anim.adjustment.page_size()).max(0.0);
            let target = anim.target_x.get().clamp(0.0, max_val);
            anim.target_x.set(target);

            let (next, done) = step_smooth_scroll(current, target, dt_secs);
            anim.last_applied_x.set(next);
            anim.adjustment.set_value(next);

            if done {
                anim.active.set(false);
                anim.last_frame_us.set(0);
                anim.tick_id.borrow_mut().take();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *self.tick_id.borrow_mut() = Some(id);
    }
}

impl Drop for SmoothHorizontalWheelAnimator {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Translates a vertical-only mouse wheel event `(dx, dy)` into horizontal scroll on `hadj`,
/// leaving horizontal scroll / trackpad gestures (`dx != 0`) for GTK's native `ScrolledWindow`
/// handler.
#[allow(dead_code)]
pub fn handle_vertical_wheel_as_horizontal(
    hadj: &gtk4::Adjustment,
    dx: f64,
    dy: f64,
) -> glib::Propagation {
    if dy.abs() > 0.0 && dx.abs() < 0.01 {
        let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
        let next = (hadj.value() + dy * VERTICAL_WHEEL_SCROLL_STEP_PX).clamp(0.0, max_val);
        hadj.set_value(next);
        glib::Propagation::Stop
    } else {
        glib::Propagation::Proceed
    }
}

/// Bottom-docked overlay horizontal scrollbar bound to a `gtk4::ScrolledWindow`'s `hadjustment`.
pub struct HorizontalStripScrollbar {
    pub widget: gtk4::Scrollbar,
    #[cfg(test)]
    pub(crate) scroll_ctrl: RefCell<Option<gtk4::EventControllerScroll>>,
    adjustment: gtk4::Adjustment,
    is_scrollable: Cell<bool>,
    last_content_offset_x: Cell<f64>,
    has_received_initial_metrics: Cell<bool>,
    is_visible: Cell<bool>,
    is_hovered: Cell<bool>,
    is_dragging: Cell<bool>,
    hide_timer: RefCell<Option<glib::SourceId>>,
    hide_deadline_us: Cell<i64>,
}

impl HorizontalStripScrollbar {
    pub fn new(scrolled: &gtk4::ScrolledWindow) -> Rc<Self> {
        let adjustment = scrolled.hadjustment();
        let widget = gtk4::Scrollbar::new(gtk4::Orientation::Horizontal, Some(&adjustment));
        widget.add_css_class("cp-strip-scrollbar");
        widget.set_size_request(-1, HorizontalScrollbarMetrics::HIT_AREA_HEIGHT);
        widget.set_hexpand(true);
        widget.set_vexpand(false);
        widget.set_halign(gtk4::Align::Fill);
        widget.set_valign(gtk4::Align::End);
        widget.set_focusable(false);
        widget.set_focus_on_click(false);
        widget.set_visible(false);

        let bar = Rc::new(Self {
            widget: widget.clone(),
            #[cfg(test)]
            scroll_ctrl: RefCell::new(None),
            adjustment,
            is_scrollable: Cell::new(false),
            last_content_offset_x: Cell::new(0.0),
            has_received_initial_metrics: Cell::new(false),
            is_visible: Cell::new(false),
            is_hovered: Cell::new(false),
            is_dragging: Cell::new(false),
            hide_timer: RefCell::new(None),
            hide_deadline_us: Cell::new(0),
        });

        bar.wire();
        bar.sync_from_adjustment(false);
        bar
    }

    pub fn reset_visibility(&self) {
        self.cancel_hide_timer();
        let viewport_width = self.adjustment.page_size().max(0.0);
        self.has_received_initial_metrics.set(viewport_width > 0.0);
        self.last_content_offset_x
            .set(self.adjustment.value().max(0.0));
        self.is_visible.set(false);
        self.is_hovered.set(false);
        self.is_dragging.set(false);
        self.update_visuals();
    }

    pub fn sync_from_adjustment(self: &Rc<Self>, reveal_if_offset_changed: bool) {
        let content_offset_x = self.adjustment.value().max(0.0);
        let viewport_width = self.adjustment.page_size().max(0.0);
        let content_width = self.adjustment.upper().max(0.0);

        let had_initial = self.has_received_initial_metrics.get();
        let offset_changed =
            had_initial && (content_offset_x - self.last_content_offset_x.get()).abs() > 0.5;
        self.last_content_offset_x.set(content_offset_x);
        if !had_initial && viewport_width > 0.0 {
            self.has_received_initial_metrics.set(true);
        }

        let scrollable = HorizontalScrollbarMetrics::is_scrollable(viewport_width, content_width);
        self.is_scrollable.set(scrollable);

        if !scrollable {
            self.cancel_hide_timer();
            self.is_visible.set(false);
            self.is_dragging.set(false);
            self.widget.set_visible(false);
            self.update_visuals();
            return;
        }

        self.widget.set_visible(true);
        if offset_changed && reveal_if_offset_changed {
            self.reveal_temporarily();
        } else {
            self.update_visuals();
        }
    }

    fn wire(self: &Rc<Self>) {
        // Translate both vertical and horizontal wheel/trackpad scroll events on the bottom 10 px
        // overlay scrollbar strip into `hadjustment` updates so neither scroll axis is swallowed,
        // while keeping continuous touchpad deltas in pixel units rather than wheel-notch steps.
        {
            let hadj = self.adjustment.clone();
            let scroll_ctrl = gtk4::EventControllerScroll::new(
                gtk4::EventControllerScrollFlags::VERTICAL
                    | gtk4::EventControllerScrollFlags::HORIZONTAL,
            );
            scroll_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            scroll_ctrl
                .connect_scroll(move |ctrl, dx, dy| handle_scrollbar_scroll(ctrl, &hadj, dx, dy));
            #[cfg(test)]
            {
                *self.scroll_ctrl.borrow_mut() = Some(scroll_ctrl.clone());
            }
            self.widget.add_controller(scroll_ctrl);
        }

        // Sync with `ScrolledWindow` horizontal adjustment value and extent changes.
        {
            let weak = Rc::downgrade(self);
            self.adjustment.connect_value_changed(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.sync_from_adjustment(true);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.adjustment.connect_changed(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.sync_from_adjustment(false);
                }
            });
        }

        // Hover tracking on the 10 px bottom strip.
        {
            let motion = gtk4::EventControllerMotion::new();
            let weak_enter = Rc::downgrade(self);
            motion.connect_enter(move |_, _, _| {
                if let Some(bar) = weak_enter.upgrade() {
                    bar.is_hovered.set(true);
                    if !bar.is_scrollable.get() {
                        bar.is_visible.set(false);
                        bar.update_visuals();
                        return;
                    }
                    bar.cancel_hide_timer();
                    bar.is_visible.set(true);
                    bar.update_visuals();
                }
            });
            let weak_leave = Rc::downgrade(self);
            motion.connect_leave(move |_| {
                if let Some(bar) = weak_leave.upgrade() {
                    bar.is_hovered.set(false);
                    if !bar.is_scrollable.get() {
                        bar.is_visible.set(false);
                        bar.update_visuals();
                        return;
                    }
                    if !bar.is_dragging.get() {
                        bar.schedule_hide();
                    }
                    bar.update_visuals();
                }
            });
            self.widget.add_controller(motion);
        }

        // Observe primary press/drag lifecycle without claiming the gesture so `GtkScrollbar`
        // keeps its native track-click and thumb-drag behavior while preventing auto-hide
        // mid-drag.
        {
            let drag = gtk4::GestureDrag::new();
            drag.set_button(1);
            drag.set_propagation_phase(gtk4::PropagationPhase::Capture);
            {
                let weak = Rc::downgrade(self);
                drag.connect_drag_begin(move |_, _, _| {
                    if let Some(bar) = weak.upgrade()
                        && bar.is_scrollable.get()
                    {
                        bar.is_dragging.set(true);
                        bar.is_visible.set(true);
                        bar.cancel_hide_timer();
                        bar.update_visuals();
                    }
                });
            }
            {
                let weak = Rc::downgrade(self);
                drag.connect_drag_end(move |_, _, _| {
                    if let Some(bar) = weak.upgrade() {
                        bar.end_drag();
                    }
                });
            }
            {
                let weak = Rc::downgrade(self);
                drag.connect_cancel(move |_, _| {
                    if let Some(bar) = weak.upgrade() {
                        bar.end_drag();
                    }
                });
            }
            self.widget.add_controller(drag);
        }

        // Clean up active hide timers and transient interaction flags when hidden/unmapped.
        {
            let weak = Rc::downgrade(self);
            self.widget.connect_unmap(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.cancel_hide_timer();
                    bar.is_hovered.set(false);
                    bar.is_dragging.set(false);
                    bar.is_visible.set(false);
                    bar.update_visuals();
                }
            });
        }
    }

    fn end_drag(self: &Rc<Self>) {
        if !self.is_dragging.replace(false) {
            return;
        }
        if !self.is_hovered.get() && self.is_scrollable.get() {
            self.schedule_hide();
        }
        self.update_visuals();
    }

    fn reveal_temporarily(self: &Rc<Self>) {
        self.is_visible.set(true);
        self.update_visuals();
        if !self.is_hovered.get() && !self.is_dragging.get() {
            self.schedule_hide();
        }
    }

    fn schedule_hide(self: &Rc<Self>) {
        // Coalesce rapid scroll frames onto a single GLib timer by extending the monotonic
        // deadline instead of tearing down and recreating a `GSource` on every scroll pixel.
        let delay_us = (AUTO_HIDE_DELAY_MS as i64) * 1_000;
        let now_us = glib::monotonic_time();
        self.hide_deadline_us.set(now_us.saturating_add(delay_us));
        if self.hide_timer.borrow().is_some() {
            return;
        }
        self.arm_hide_timer(Duration::from_millis(AUTO_HIDE_DELAY_MS));
    }

    fn arm_hide_timer(self: &Rc<Self>, duration: Duration) {
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(duration, move || {
            if let Some(bar) = weak.upgrade() {
                bar.hide_timer.borrow_mut().take();
                if bar.is_hovered.get() || bar.is_dragging.get() {
                    return;
                }
                let remaining_us = bar
                    .hide_deadline_us
                    .get()
                    .saturating_sub(glib::monotonic_time());
                if remaining_us > 16_000 {
                    bar.arm_hide_timer(Duration::from_micros(remaining_us as u64));
                    return;
                }
                bar.is_visible.set(false);
                bar.update_visuals();
            }
        });
        *self.hide_timer.borrow_mut() = Some(source);
    }

    fn cancel_hide_timer(&self) {
        self.hide_deadline_us.set(0);
        if let Some(source) = self.hide_timer.borrow_mut().take() {
            source.remove();
        }
    }

    fn update_visuals(&self) {
        let show = self.is_scrollable.get()
            && (self.is_visible.get() || self.is_hovered.get() || self.is_dragging.get());
        if show {
            self.widget.add_css_class("cp-visible");
        } else {
            self.widget.remove_css_class("cp-visible");
        }
    }
}

impl Drop for HorizontalStripScrollbar {
    fn drop(&mut self) {
        self.cancel_hide_timer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollability_requires_meaningful_overflow() {
        assert!(!HorizontalScrollbarMetrics::is_scrollable(1200.0, 1000.0));
        assert!(!HorizontalScrollbarMetrics::is_scrollable(1200.0, 1200.5));
        assert!(!HorizontalScrollbarMetrics::is_scrollable(0.0, 4000.0));
        assert!(HorizontalScrollbarMetrics::is_scrollable(1200.0, 4000.0));
    }

    #[test]
    fn geometry_constants_match_macos_and_windows_parity() {
        assert_eq!(HorizontalScrollbarMetrics::THICKNESS, 6);
        assert_eq!(HorizontalScrollbarMetrics::CORNER_RADIUS, 3);
        assert_eq!(HorizontalScrollbarMetrics::MIN_THUMB_WIDTH, 16);
        assert_eq!(HorizontalScrollbarMetrics::HIT_AREA_HEIGHT, 10);
        assert_eq!(HorizontalScrollbarMetrics::BOTTOM_INSET, 2);
        assert_eq!(HorizontalScrollbarMetrics::HORIZONTAL_INSET, 4);
    }

    #[test]
    fn wheel_and_surface_scroll_units_map_correctly_for_x11_xi2_and_wayland() {
        // Discrete directions always classify as wheel units.
        for dir in [
            gdk::ScrollDirection::Up,
            gdk::ScrollDirection::Down,
            gdk::ScrollDirection::Left,
            gdk::ScrollDirection::Right,
        ] {
            assert_eq!(
                classify_scroll_event_from_parts(dir, Some(GDK_SCROLL_UNIT_SURFACE)),
                ScrollDeltaKind::Wheel
            );
        }

        // Smooth + WHEEL (X11 XInput2 touchpad / Wayland high-res wheel) and GTK < 4.8 fallback
        // (`None`) keep wheel-step scaling.
        assert_eq!(
            classify_scroll_event_from_parts(
                gdk::ScrollDirection::Smooth,
                Some(GDK_SCROLL_UNIT_WHEEL),
            ),
            ScrollDeltaKind::Wheel
        );
        assert_eq!(
            classify_scroll_event_from_parts(gdk::ScrollDirection::Smooth, None),
            ScrollDeltaKind::Wheel
        );

        // Smooth + SURFACE (Wayland touchpad pixels) stays 1:1 pixel scaling.
        assert_eq!(
            classify_scroll_event_from_parts(
                gdk::ScrollDirection::Smooth,
                Some(GDK_SCROLL_UNIT_SURFACE),
            ),
            ScrollDeltaKind::Surface
        );

        // Wheel vertical tick uses 50 px step; wheel horizontal tick uses page_size^(2/3).
        assert_eq!(
            compute_scrollbar_scroll_delta(ScrollDeltaKind::Wheel, 1280.0, 0.0, 1.0),
            Some(50.0)
        );
        let horiz_wheel = compute_scrollbar_scroll_delta(ScrollDeltaKind::Wheel, 1280.0, 1.0, 0.0)
            .expect("wheel horizontal delta");
        assert!((horiz_wheel - 1280.0_f64.powf(2.0 / 3.0)).abs() < 1e-6);

        // Surface pixel delta of 4 px stays 4 px (never 4 * 118 = 472 px).
        assert_eq!(
            compute_scrollbar_scroll_delta(ScrollDeltaKind::Surface, 1280.0, 4.0, 0.0),
            Some(4.0)
        );
        assert_eq!(
            compute_scrollbar_scroll_delta(ScrollDeltaKind::Surface, 1280.0, 0.0, 4.0),
            Some(4.0)
        );
        assert_eq!(
            compute_scrollbar_scroll_delta(ScrollDeltaKind::Surface, 1280.0, 0.0, 0.0),
            None
        );
    }

    #[test]
    fn wheel_translator_prevents_wayland_surface_blast_and_locks_diagonal_axis() {
        let mut tr = HorizontalWheelScrollTranslator::new(VERTICAL_WHEEL_SCROLL_STEP_PX);
        let surface = ScrollEventClass {
            kind: ScrollDeltaKind::Surface,
            is_discrete_wheel: false,
        };

        // Vertical Wayland touchpad swipe stays 1.0x pixel delta (never 50x).
        assert_eq!(
            tr.translate(surface, 0.0, 6.0, 1_000),
            WheelScrollAction::ApplyImmediate(6.0)
        );
        // Subsequent diagonal finger drift stays locked to vertical instead of stalling/jumping.
        assert_eq!(
            tr.translate(surface, 1.5, 5.0, 17_000),
            WheelScrollAction::ApplyImmediate(5.0)
        );
        // After gesture pause (>120ms), horizontal swipe passes through natively.
        assert_eq!(
            tr.translate(surface, 8.0, 2.0, 200_000),
            WheelScrollAction::PassThrough
        );
        assert_eq!(
            tr.translate(surface, 2.0, 5.0, 216_000),
            WheelScrollAction::PassThrough
        );

        // Discrete mouse wheel routes into smooth display-synced delta.
        let discrete = ScrollEventClass {
            kind: ScrollDeltaKind::Wheel,
            is_discrete_wheel: true,
        };
        assert_eq!(
            tr.translate(discrete, 0.0, 1.0, 400_000),
            WheelScrollAction::SmoothDelta(VERTICAL_WHEEL_SCROLL_STEP_PX)
        );

        // X11 XI2 continuous sub-detent wheel stream stays immediate without lag.
        let xi2 = classify_scroll_event_detail_from_parts(
            gdk::ScrollDirection::Smooth,
            Some(GDK_SCROLL_UNIT_WHEEL),
            0.12,
            0.01,
        );
        assert!(!xi2.is_discrete_wheel);
        assert_eq!(
            tr.translate(xi2, 0.01, 0.12, 600_000),
            WheelScrollAction::ApplyImmediate(0.12 * VERTICAL_WHEEL_SCROLL_STEP_PX)
        );
    }

    #[test]
    fn smooth_scroll_step_converges_monotonically_and_snaps() {
        let mut pos = 0.0;
        let target = 150.0;
        let mut frames = 0;
        loop {
            let (next, done) = step_smooth_scroll(pos, target, 1.0 / 60.0);
            assert!(next > pos && next <= target);
            pos = next;
            frames += 1;
            if done {
                break;
            }
            assert!(frames < 120, "smooth scroll should converge well under 2s");
        }
        assert_eq!(pos, target);
    }
}
