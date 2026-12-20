//! 1:1 GTK4 port of Kotlin `PastePanelButtonWindow.kt`, `PastePanelWindow.kt`,
//! `PastePanelMenuWindow.kt`, `PastePanelButtonContent.kt`, and `PastePanelContent.kt`.
//!
//! Provides:
//! - Floating circular edge button (`48×48` or `36×36`, CrossPaste brand gradient + white glyph,
//!   800 ms Linux hover hold, cross-display dragging, 500 ms X11 fullscreen auto-suppression)
//! - Separate focus-dismissed Linux context menu window (`Show Main`, `Settings`, `Shortcut Keys`,
//!   `Hide Paste Panel Button`, `Quit`)
//! - Floating `300×420` opaque square Quick Paste Panel (`44 px` rows, source/type icon,
//!   live `subscribe_history` + tail pagination, 500 ms repeat-press guard, 1000 ms lingering
//!   scrollbar, embedded toast overlay).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crosspaste_ui_core::{
    FullscreenState, NotificationMessageType, PasteCardViewModel, PasteKind, PastePanelButtonSize,
    PasteWriteMode, ThemePalette, UiError,
};
use gtk4::cairo;
use gtk4::gdk;
use gtk4::gdk_pixbuf;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

/// Maximum source-app icon textures cached for Quick Paste Panel rows (48×48 downscaled).
const MAX_PASTE_PANEL_ICON_CACHE: usize = 64;
/// Target decode dimension (2× Retina for 24×24 panel row icons).
const PASTE_PANEL_ICON_DECODE_PX: i32 = 48;

use crate::color::ArgbColor;
use crate::controllers::app_shell::AppShellCoordinator;
use crate::controllers::paste_action::{
    PasteActionController, PasteDispatchResult, PasteExecutionPlan,
};
use crate::controllers::session::DisplayServer;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{MonitorGeometry, WindowBounds};
use crate::platform::sound::SoundEffect;
use crate::platform::wayland_layer_shell;
use crate::platform::x11_window;
use crate::stores::history_store::{LoadMoreAction, TailFetchRequest, TailFetchResult};
use crate::stores::paste_panel_store::{
    BRAND_GRADIENT_BOTTOM_RGB, BRAND_GRADIENT_MID_RGB, BRAND_GRADIENT_TOP_RGB, BUTTON_DRAG_SLOP_PX,
    BUTTON_GLYPH_FRACTION, BUTTON_IDLE_ALPHA, BUTTON_WINDOW_TITLE, FULLSCREEN_POLL_INTERVAL_MS,
    LINUX_HOVER_HOLD_MS, MENU_GAP, MENU_WINDOW_TITLE, PANEL_HEIGHT, PANEL_ROW_HEIGHT, PANEL_WIDTH,
    PANEL_WINDOW_TITLE, PASTE_PANEL_LOAD_MORE_THRESHOLD, PastePanelButtonMenuEntry,
    PastePanelStore, SCROLLBAR_LINGER_MS, button_size_px, default_button_bounds,
    format_paste_panel_row_title, is_bounds_on_any_display, menu_position_beside,
    panel_bounds_beside, resized_button_bounds,
};
use crate::ui::icons::icon_image;
use crate::ui::main_window::MainWindowRoute;
use crate::ui::search::paste_card::{
    MAX_GTK_LABEL_DISPLAY_CHARS, sanitize_bounded_gtk_label, sanitize_for_gtk_label,
};
use crate::ui::search::top_bar::apply_inline_css;

enum PanelAsyncEvent {
    TailFetched {
        request_id: u64,
        generation: u64,
        result: Result<TailFetchResult, UiError>,
    },
    PasteFinished(PasteDispatchResult),
    FullscreenChecked(FullscreenState),
}

struct PanelEventQueue {
    events: Mutex<VecDeque<PanelAsyncEvent>>,
}

impl PanelEventQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(VecDeque::new()),
        })
    }

    fn push(&self, event: PanelAsyncEvent) {
        self.events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(event);
    }

    fn drain(&self) -> Vec<PanelAsyncEvent> {
        self.events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect()
    }
}

pub type TranslateWithArgFn = Rc<dyn Fn(&str, &str, &str) -> String>;
pub type PasteShortcutProviderFn = Rc<dyn Fn() -> (Vec<u8>, String)>;

/// Callbacks connecting the Floating Paste Panel subsystem back to [`ShellController`].
#[derive(Clone)]
pub struct PastePanelCallbacks {
    pub shell: Arc<AppShellCoordinator>,
    pub on_open_main_route: Rc<dyn Fn(MainWindowRoute)>,
    pub on_hide_button_setting: Rc<dyn Fn()>,
    pub on_quit: Rc<dyn Fn()>,
    pub get_paste_shortcut: PasteShortcutProviderFn,
    pub on_play_sound: Rc<dyn Fn(SoundEffect)>,
    pub translate: Rc<dyn Fn(&str) -> String>,
    pub translate_with_arg: TranslateWithArgFn,
}

thread_local! {
    static ACTIVE_PASTE_PANEL: RefCell<Option<Rc<PastePanelController>>> = const { RefCell::new(None) };
}

fn drain_paste_panel_events_on_main_thread() {
    ACTIVE_PASTE_PANEL.with(|slot| {
        if let Some(ctrl) = slot.borrow().as_ref().cloned() {
            ctrl.drain_async_events();
        }
    });
}

fn drain_paste_panel_history_on_main_thread() {
    ACTIVE_PASTE_PANEL.with(|slot| {
        if let Some(ctrl) = slot.borrow().as_ref().cloned() {
            ctrl.drain_history_mailbox();
        }
    });
}

/// Coordinates the Floating Edge Button, Quick Paste Panel, and Linux Context Menu Window.
pub struct PastePanelController {
    app: gtk4::Application,
    display_server: DisplayServer,
    callbacks: PastePanelCallbacks,
    paste_controller: Arc<PasteActionController>,

    // View theme & text direction
    palette: Cell<ThemePalette>,
    rtl: Cell<bool>,

    // Floating windows (created lazily when enabled)
    button_window: RefCell<Option<gtk4::Window>>,
    button_glyph: RefCell<Option<gtk4::Image>>,
    button_canvas: RefCell<Option<gtk4::DrawingArea>>,
    button_bounds: Cell<Option<WindowBounds>>,
    button_hovered: Cell<bool>,
    hover_reset_source: RefCell<Option<glib::SourceId>>,

    panel_window: RefCell<Option<gtk4::Window>>,
    panel_scrolled: RefCell<Option<gtk4::ScrolledWindow>>,
    panel_list_box: RefCell<Option<gtk4::Box>>,
    panel_empty_label: RefCell<Option<gtk4::Label>>,
    panel_toast_stack: RefCell<Option<gtk4::Box>>,
    scrollbar_linger_source: RefCell<Option<glib::SourceId>>,

    menu_window: RefCell<Option<gtk4::Window>>,

    // L2 GTK-free presentation store (live history, repeat guard, visibility & fullscreen state)
    store: RefCell<PastePanelStore>,
    queue: Arc<PanelEventQueue>,
    highlighted_id: Cell<Option<i64>>,
    rendered_rows: RefCell<Vec<(i64, gtk4::Button)>>,
    source_icon_cache: RefCell<HashMap<String, Option<gdk::Texture>>>,
    source_icon_order: RefCell<VecDeque<String>>,

    // Fullscreen suppression polling timer (X11 `_NET_WM_STATE_FULLSCREEN` + Wayland toplevel/IPC, 500 ms)
    fullscreen_poll_source: RefCell<Option<glib::SourceId>>,
    fullscreen_check_in_flight: Arc<AtomicBool>,
    wayland_fullscreen_unsupported: Cell<bool>,
}

impl PastePanelController {
    pub fn new(
        app: &gtk4::Application,
        display_server: DisplayServer,
        palette: ThemePalette,
        paste_controller: Arc<PasteActionController>,
        callbacks: PastePanelCallbacks,
    ) -> Rc<Self> {
        let ctrl = Rc::new(Self {
            app: app.clone(),
            display_server,
            callbacks,
            paste_controller,
            palette: Cell::new(palette),
            rtl: Cell::new(false),
            button_window: RefCell::new(None),
            button_glyph: RefCell::new(None),
            button_canvas: RefCell::new(None),
            button_bounds: Cell::new(None),
            button_hovered: Cell::new(false),
            hover_reset_source: RefCell::new(None),
            panel_window: RefCell::new(None),
            panel_scrolled: RefCell::new(None),
            panel_list_box: RefCell::new(None),
            panel_empty_label: RefCell::new(None),
            panel_toast_stack: RefCell::new(None),
            scrollbar_linger_source: RefCell::new(None),
            menu_window: RefCell::new(None),
            store: RefCell::new(PastePanelStore::new()),
            queue: PanelEventQueue::new(),
            highlighted_id: Cell::new(None),
            rendered_rows: RefCell::new(Vec::new()),
            source_icon_cache: RefCell::new(HashMap::new()),
            source_icon_order: RefCell::new(VecDeque::new()),
            fullscreen_poll_source: RefCell::new(None),
            fullscreen_check_in_flight: Arc::new(AtomicBool::new(false)),
            wayland_fullscreen_unsupported: Cell::new(false),
        });

        // Watch monitor topology changes so unplugging an external display resets off-screen
        // floating button coordinates back onto an active monitor.
        if let Some(display) = gdk::Display::default() {
            let monitors = display.monitors();
            let weak = Rc::downgrade(&ctrl);
            monitors.connect_items_changed(move |_, _, _, _| {
                if let Some(c) = weak.upgrade() {
                    c.handle_monitors_changed();
                }
            });
        }

        ACTIVE_PASTE_PANEL.with(|slot| {
            *slot.borrow_mut() = Some(ctrl.clone());
        });

        ctrl
    }

    /// Synchronizes floating button visibility and size with `SettingsSnapshot`.
    pub fn apply_settings(self: &Rc<Self>, show_button: bool, size: PastePanelButtonSize) {
        let (size_changed, enabled_changed) = {
            let mut store = self.store.borrow_mut();
            let size_changed = store.button_size() != size;
            let enabled_changed = store.button_enabled() != show_button;
            store.set_button_size(size);
            store.set_button_enabled(show_button);
            if !show_button {
                store.set_fullscreen_suppressed(false);
                store.set_fullscreen_override_revealed(false);
            }
            (size_changed, enabled_changed)
        };

        if !show_button {
            self.stop_fullscreen_polling();
            self.hide_menu();
            self.hide_panel();
            if let Some(btn) = self.button_window.borrow().as_ref() {
                btn.set_visible(false);
            }
            return;
        }

        self.ensure_button_window();
        if size_changed {
            self.resize_button(size);
        }
        if enabled_changed {
            self.ensure_button_bounds_on_display();
            self.start_fullscreen_polling();
        }
        self.sync_button_visibility();
    }

    /// If the floating button is enabled but currently hidden because a fullscreen app covers its
    /// display, temporarily reveals it above the fullscreen app and returns `true` (matches Kotlin
    /// `DesktopShortKeysAction.switchPastePanelButton` → `revealPastePanelButton()`).
    pub fn reveal_if_fullscreen_suppressed(&self) -> bool {
        let revealed = {
            let mut store = self.store.borrow_mut();
            if store.button_enabled()
                && store.fullscreen_suppressed()
                && !store.fullscreen_override_revealed()
            {
                store.set_fullscreen_override_revealed(true);
                true
            } else {
                false
            }
        };
        if revealed {
            self.sync_button_visibility();
            return true;
        }
        false
    }

    /// Toggles the Quick Paste Panel open/closed (used by button click).
    pub fn toggle_panel(self: &Rc<Self>) {
        if self.store.borrow().panel_open() {
            self.hide_panel();
        } else {
            self.show_panel();
        }
    }

    /// Updates theme colors and re-renders visible rows.
    pub fn update_theme(self: &Rc<Self>, palette: ThemePalette) {
        self.palette.set(palette);
        if self.store.borrow().panel_open() {
            self.render_panel_rows();
        }
    }

    /// Updates locale strings and text direction across the panel and button.
    pub fn update_locale(self: &Rc<Self>, is_rtl: bool) {
        self.rtl.set(is_rtl);
        let dir = if is_rtl {
            gtk4::TextDirection::Rtl
        } else {
            gtk4::TextDirection::Ltr
        };
        if let Some(panel) = self.panel_window.borrow().as_ref() {
            panel.set_direction(dir);
        }
        if let Some(lbl) = self.panel_empty_label.borrow().as_ref() {
            lbl.set_text(&(self.callbacks.translate)(
                "no_pasteboard_activity_detected_yet",
            ));
        }
        if let Some(btn) = self.button_window.borrow().as_ref() {
            btn.set_tooltip_text(Some(&(self.callbacks.translate)("paste_panel")));
        }
        if self.store.borrow().panel_open() {
            self.render_panel_rows();
        }
    }

    /// Returns `true` when the floating button or panel is currently visible (used for keep-alive).
    pub fn is_any_window_visible(&self) -> bool {
        self.button_window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.is_visible())
            || self
                .panel_window
                .borrow()
                .as_ref()
                .is_some_and(|w| w.is_visible())
    }

    /// Cancels timers, detaches subscriptions, and destroys all floating windows on shutdown.
    pub fn shutdown(&self) {
        {
            let mut store = self.store.borrow_mut();
            store.set_button_enabled(false);
            store.set_panel_open(false);
        }
        self.stop_fullscreen_polling();
        if let Some(src) = self.hover_reset_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.scrollbar_linger_source.borrow_mut().take() {
            src.remove();
        }
        self.detach_history();
        self.hide_menu();
        // Release `RefMut` guards BEFORE calling `Window::close()`, because GTK synchronously
        // dispatches `close-request` handlers that may borrow these slots.
        let panel = self.panel_window.borrow_mut().take();
        if let Some(w) = panel {
            w.close();
        }
        let btn = self.button_window.borrow_mut().take();
        if let Some(w) = btn {
            w.close();
        }
        ACTIVE_PASTE_PANEL.with(|slot| {
            slot.borrow_mut().take();
        });
    }

    // ========================================================================
    // Floating Edge Button (`PastePanelButtonWindow.kt`)
    // ========================================================================

    fn ensure_button_window(self: &Rc<Self>) {
        if self.button_window.borrow().is_some() {
            return;
        }
        let size = button_size_px(self.store.borrow().button_size());
        let bounds = self.resolve_button_bounds(size);

        let win = gtk4::Window::builder()
            .application(&self.app)
            .decorated(false)
            .resizable(false)
            .focusable(false)
            .can_focus(false)
            .title(BUTTON_WINDOW_TITLE)
            .default_width(size)
            .default_height(size)
            .build();
        win.add_css_class("cp-paste-panel-button-window");
        win.set_size_request(size, size);
        let (usable, monitor) = self.monitor_for_bounds(bounds);
        let (init_left, init_top) = wayland_layer_shell::clamp_top_left_margins(bounds, usable);
        wayland_layer_shell::configure_top_left_floating_window(
            &win,
            self.display_server,
            wayland_layer_shell::Layer::Top,
            "crosspaste-paste-button",
            wayland_layer_shell::KeyboardMode::None,
            monitor.as_ref(),
            init_left,
            init_top,
        );
        win.set_tooltip_text(Some(&(self.callbacks.translate)("paste_panel")));
        win.set_opacity(BUTTON_IDLE_ALPHA);

        // Do not fix a minimum size on `Overlay` so runtime Normal -> Small resizing shrinks cleanly.
        let overlay = gtk4::Overlay::new();

        // Circular brand gradient background (`CrossPasteBrand.gradient`).
        let canvas = gtk4::DrawingArea::new();
        canvas.set_content_width(size);
        canvas.set_content_height(size);
        canvas.set_draw_func(move |_, cr, w, h| {
            draw_button_circle(cr, f64::from(w), f64::from(h));
        });
        overlay.set_child(Some(&canvas));

        // Centered white CrossPaste glyph (`55%` of button size).
        let glyph_px = ((f64::from(size) * BUTTON_GLYPH_FRACTION).round() as i32).max(16);
        let glyph = icon_image(CrossPasteIcon::AppLogo, glyph_px);
        glyph.add_css_class("cp-paste-panel-button-glyph");
        glyph.set_halign(gtk4::Align::Center);
        glyph.set_valign(gtk4::Align::Center);
        glyph.set_can_target(false);
        overlay.add_overlay(&glyph);

        win.set_child(Some(&overlay));

        // Linux pointer hover hold (`800 ms`, cleared immediately on Leave).
        {
            let ctrl = self.clone();
            let motion = gtk4::EventControllerMotion::new();
            let ctrl_enter = ctrl.clone();
            motion.connect_enter(move |_, _, _| {
                ctrl_enter.record_button_pointer_activity();
            });
            let ctrl_move = ctrl.clone();
            motion.connect_motion(move |_, _, _| {
                ctrl_move.record_button_pointer_activity();
            });
            motion.connect_leave(move |_| {
                ctrl.clear_button_hover();
            });
            win.add_controller(motion);
        }

        // Primary press: drag past 4 px moves the button across displays; shorter press toggles panel.
        {
            let ctrl = self.clone();
            let drag = gtk4::GestureDrag::new();
            drag.set_button(1);
            let drag_start_ptr: Rc<Cell<Option<(i32, i32)>>> = Rc::new(Cell::new(None));
            let drag_start_bounds: Rc<Cell<Option<WindowBounds>>> = Rc::new(Cell::new(None));
            let is_dragging = Rc::new(Cell::new(false));

            {
                let ctrl_b = ctrl.clone();
                let start_ptr = drag_start_ptr.clone();
                let start_bounds = drag_start_bounds.clone();
                let dragging = is_dragging.clone();
                drag.connect_drag_begin(move |_, _, _| {
                    dragging.set(false);
                    ctrl_b.record_button_pointer_activity();
                    let ptr = if ctrl_b.display_server == DisplayServer::X11 {
                        x11_window::query_x11_pointer_position()
                    } else {
                        None
                    };
                    start_ptr.set(ptr);
                    start_bounds.set(Some(ctrl_b.resolve_button_bounds(button_size_px(
                        ctrl_b.store.borrow().button_size(),
                    ))));
                });
            }

            {
                let ctrl_u = ctrl.clone();
                let start_ptr = drag_start_ptr.clone();
                let start_bounds = drag_start_bounds.clone();
                let dragging = is_dragging.clone();
                drag.connect_drag_update(move |_, dx, dy| {
                    ctrl_u.record_button_pointer_activity();
                    let moved_enough = if let (Some((sx, sy)), Some((px, py))) = (
                        start_ptr.get(),
                        if ctrl_u.display_server == DisplayServer::X11 {
                            x11_window::query_x11_pointer_position()
                        } else {
                            None
                        },
                    ) {
                        let ddx = f64::from(px - sx);
                        let ddy = f64::from(py - sy);
                        (ddx * ddx + ddy * ddy).sqrt() > BUTTON_DRAG_SLOP_PX
                    } else {
                        (dx * dx + dy * dy).sqrt() > BUTTON_DRAG_SLOP_PX
                    };

                    if !dragging.get() && moved_enough {
                        dragging.set(true);
                        ctrl_u.hide_menu();
                    }

                    if dragging.get()
                        && ctrl_u.display_server == DisplayServer::X11
                        && let (Some((sx, sy)), Some(orig), Some((px, py))) = (
                            start_ptr.get(),
                            start_bounds.get(),
                            x11_window::query_x11_pointer_position(),
                        )
                    {
                        let scale = ctrl_u.scale_factor_for_bounds(orig);
                        let delta_x = (px - sx) / scale;
                        let delta_y = (py - sy) / scale;
                        let next = WindowBounds {
                            x: orig.x + delta_x,
                            y: orig.y + delta_y,
                            width: orig.width,
                            height: orig.height,
                        };
                        ctrl_u.button_bounds.set(Some(next));
                        ctrl_u.apply_button_x11_bounds(next);
                        if ctrl_u.store.borrow().panel_open() {
                            ctrl_u.reposition_panel();
                        }
                    } else if dragging.get()
                        && ctrl_u.display_server == DisplayServer::Wayland
                        && let Some(btn_win) = ctrl_u.button_window.borrow().clone()
                        && wayland_layer_shell::is_layer_window(&btn_win)
                    {
                        let delta_x = dx.round() as i32;
                        let delta_y = dy.round() as i32;
                        if delta_x != 0 || delta_y != 0 {
                            let cur = ctrl_u.resolve_button_bounds(button_size_px(
                                ctrl_u.store.borrow().button_size(),
                            ));
                            let (usable, monitor) = ctrl_u.monitor_for_bounds(cur);
                            let (left, top) = wayland_layer_shell::clamp_top_left_margins(
                                WindowBounds {
                                    x: cur.x + delta_x,
                                    y: cur.y + delta_y,
                                    width: cur.width,
                                    height: cur.height,
                                },
                                usable,
                            );
                            let next = WindowBounds {
                                x: usable.x + left,
                                y: usable.y + top,
                                width: cur.width,
                                height: cur.height,
                            };
                            ctrl_u.button_bounds.set(Some(next));
                            wayland_layer_shell::position_top_left_layer_window(
                                &btn_win,
                                monitor.as_ref(),
                                left,
                                top,
                            );
                            if ctrl_u.store.borrow().panel_open() {
                                ctrl_u.reposition_panel();
                            }
                        }
                    }
                });
            }

            {
                let ctrl_e = ctrl.clone();
                let dragging = is_dragging;
                drag.connect_drag_end(move |_, _, _| {
                    if !dragging.replace(false) {
                        ctrl_e.hide_menu();
                        ctrl_e.toggle_panel();
                    }
                });
            }

            win.add_controller(drag);
        }

        // Secondary click (right-click): closes panel and toggles the Linux context menu window.
        {
            let ctrl = self.clone();
            let right_click = gtk4::GestureClick::new();
            right_click.set_button(3);
            right_click.connect_released(move |gesture, _, _, _| {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                ctrl.hide_panel();
                ctrl.toggle_menu();
            });
            win.add_controller(right_click);
        }

        // Position on X11 when mapped.
        {
            let ctrl = self.clone();
            win.connect_map(move |_| {
                let b =
                    ctrl.resolve_button_bounds(button_size_px(ctrl.store.borrow().button_size()));
                ctrl.apply_button_x11_bounds(b);
            });
        }

        // Prevent user Alt+F4 from permanently destroying the floating button; hide via setting.
        {
            let ctrl = self.clone();
            win.connect_close_request(move |w| {
                if ctrl.store.borrow().button_enabled() {
                    w.set_visible(false);
                    ctrl.hide_panel();
                    ctrl.hide_menu();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }

        *self.button_window.borrow_mut() = Some(win);
        *self.button_glyph.borrow_mut() = Some(glyph);
        *self.button_canvas.borrow_mut() = Some(canvas);
        self.button_bounds.set(Some(bounds));
    }

    fn resize_button(&self, size: PastePanelButtonSize) {
        let px = button_size_px(size);
        let current = self.resolve_button_bounds(px);
        let next = resized_button_bounds(current, px);
        self.button_bounds.set(Some(next));

        if let Some(win) = self.button_window.borrow().as_ref() {
            win.set_default_size(px, px);
            win.set_size_request(px, px);
            win.queue_resize();
            self.apply_layer_top_left_bounds(win, next);
        }
        if let Some(canvas) = self.button_canvas.borrow().as_ref() {
            canvas.set_content_width(px);
            canvas.set_content_height(px);
            canvas.queue_draw();
        }
        if let Some(glyph) = self.button_glyph.borrow().as_ref() {
            let glyph_px = ((f64::from(px) * BUTTON_GLYPH_FRACTION).round() as i32).max(16);
            glyph.set_pixel_size(glyph_px);
        }
        self.apply_button_x11_bounds(next);
        if self.store.borrow().panel_open() {
            self.reposition_panel();
        }
    }

    fn record_button_pointer_activity(self: &Rc<Self>) {
        self.button_hovered.set(true);
        self.update_button_opacity();
        if let Some(prev) = self.hover_reset_source.borrow_mut().take() {
            prev.remove();
        }
        let weak = Rc::downgrade(self);
        let src =
            glib::timeout_add_local_once(Duration::from_millis(LINUX_HOVER_HOLD_MS), move || {
                if let Some(ctrl) = weak.upgrade() {
                    ctrl.hover_reset_source.borrow_mut().take();
                    ctrl.button_hovered.set(false);
                    ctrl.update_button_opacity();
                }
            });
        *self.hover_reset_source.borrow_mut() = Some(src);
    }

    fn clear_button_hover(&self) {
        if let Some(prev) = self.hover_reset_source.borrow_mut().take() {
            prev.remove();
        }
        self.button_hovered.set(false);
        self.update_button_opacity();
    }

    fn update_button_opacity(&self) {
        if let Some(win) = self.button_window.borrow().as_ref() {
            let alpha = if self.button_hovered.get() || self.store.borrow().panel_open() {
                1.0
            } else {
                BUTTON_IDLE_ALPHA
            };
            win.set_opacity(alpha);
        }
    }

    fn sync_button_visibility(&self) {
        let (should_show, button_size) = {
            let store = self.store.borrow();
            (store.should_show_button(), store.button_size())
        };
        let win = self.button_window.borrow().clone();
        if let Some(win) = win {
            if should_show {
                if !win.is_visible() {
                    let b = self.resolve_button_bounds(button_size_px(button_size));
                    self.show_non_activating_window(&win, BUTTON_WINDOW_TITLE, b);
                }
            } else {
                win.set_visible(false);
            }
        }
    }

    /// Realizes a floating window, applies ICCCM No-Input / utility / above hints BEFORE X11 maps
    /// it, and maps it via `set_visible(true)` (never `present()`) so the currently active target
    /// application keeps keyboard focus.
    fn show_non_activating_window(&self, win: &gtk4::Window, title: &str, logical: WindowBounds) {
        if self.display_server == DisplayServer::X11 {
            gtk4::prelude::WidgetExt::realize(win);
            if let Some(display) = gdk::Display::default() {
                display.sync();
            }
            let pid = std::process::id();
            let phys = logical.scaled(self.scale_factor_for_bounds(logical));
            x11_window::prepare_x11_non_activating_window(title, pid, phys);
        } else if wayland_layer_shell::is_layer_window(win) {
            self.apply_layer_top_left_bounds(win, logical);
        }
        win.set_visible(true);
    }

    fn apply_layer_top_left_bounds(&self, win: &gtk4::Window, logical: WindowBounds) {
        let (usable, monitor) = self.monitor_for_bounds(logical);
        self.apply_layer_top_left_bounds_on(win, logical, usable, monitor.as_ref());
    }

    fn apply_layer_top_left_bounds_on(
        &self,
        win: &gtk4::Window,
        logical: WindowBounds,
        usable: WindowBounds,
        monitor: Option<&gdk::Monitor>,
    ) {
        if !wayland_layer_shell::is_layer_window(win) {
            return;
        }
        let (left, top) = wayland_layer_shell::clamp_top_left_margins(logical, usable);
        wayland_layer_shell::position_top_left_layer_window(win, monitor, left, top);
    }

    fn apply_button_x11_bounds(&self, logical: WindowBounds) {
        if self.display_server != DisplayServer::X11 {
            return;
        }
        let pid = std::process::id();
        let phys = logical.scaled(self.scale_factor_for_bounds(logical));
        let apply = move || {
            x11_window::configure_x11_floating_window(BUTTON_WINDOW_TITLE, pid, phys, true);
        };
        apply();
        glib::idle_add_local_once(apply);
    }

    // ========================================================================
    // Fullscreen Suppression Polling (X11 + Wayland toplevel/IPC, 500 ms)
    // ========================================================================

    fn apply_fullscreen_state(&self, suppressed: bool) {
        let (changed, should_hide_overlays) = {
            let mut store = self.store.borrow_mut();
            if !suppressed {
                store.set_fullscreen_override_revealed(false);
            }
            let changed = store.fullscreen_suppressed() != suppressed;
            store.set_fullscreen_suppressed(suppressed);
            let hide = changed && suppressed && !store.fullscreen_override_revealed();
            (changed, hide)
        };
        if changed {
            if should_hide_overlays {
                self.hide_menu();
                self.hide_panel();
            }
            self.sync_button_visibility();
        }
    }

    fn start_fullscreen_polling(self: &Rc<Self>) {
        if !matches!(
            self.display_server,
            DisplayServer::X11 | DisplayServer::Wayland
        ) || self.fullscreen_poll_source.borrow().is_some()
        {
            return;
        }
        if self.display_server == DisplayServer::Wayland
            && self.wayland_fullscreen_unsupported.get()
        {
            return;
        }
        let weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(
            Duration::from_millis(FULLSCREEN_POLL_INTERVAL_MS),
            move || {
                let Some(ctrl) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if !ctrl.store.borrow().button_enabled() {
                    ctrl.fullscreen_poll_source.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                match ctrl.display_server {
                    DisplayServer::X11 => {
                        let size = button_size_px(ctrl.store.borrow().button_size());
                        let logical = ctrl.resolve_button_bounds(size);
                        let phys = logical.scaled(ctrl.scale_factor_for_bounds(logical));
                        let suppressed =
                            x11_window::is_x11_fullscreen_over(phys, std::process::id());
                        ctrl.apply_fullscreen_state(suppressed);
                    }
                    DisplayServer::Wayland => {
                        if ctrl.wayland_fullscreen_unsupported.get() {
                            ctrl.fullscreen_poll_source.borrow_mut().take();
                            return glib::ControlFlow::Break;
                        }
                        if ctrl.fullscreen_check_in_flight.swap(true, Ordering::AcqRel) {
                            return glib::ControlFlow::Continue;
                        }
                        if !ctrl.callbacks.shell.is_host_running() {
                            ctrl.fullscreen_check_in_flight
                                .store(false, Ordering::Release);
                            return glib::ControlFlow::Continue;
                        }
                        let shell = ctrl.callbacks.shell.clone();
                        let queue = ctrl.queue.clone();
                        let in_flight = ctrl.fullscreen_check_in_flight.clone();
                        std::thread::spawn(move || {
                            let result = shell
                                .platform_fullscreen_state()
                                .unwrap_or(FullscreenState::Unsupported);
                            in_flight.store(false, Ordering::Release);
                            queue.push(PanelAsyncEvent::FullscreenChecked(result));
                            glib::MainContext::default()
                                .invoke(drain_paste_panel_events_on_main_thread);
                        });
                    }
                    DisplayServer::Unknown => {
                        ctrl.fullscreen_poll_source.borrow_mut().take();
                        return glib::ControlFlow::Break;
                    }
                }
                glib::ControlFlow::Continue
            },
        );
        *self.fullscreen_poll_source.borrow_mut() = Some(src);
    }

    fn stop_fullscreen_polling(&self) {
        if let Some(src) = self.fullscreen_poll_source.borrow_mut().take() {
            src.remove();
        }
    }

    // ========================================================================
    // Linux Button Context Menu Window (`PastePanelMenuWindow.kt`)
    // ========================================================================

    fn toggle_menu(self: &Rc<Self>) {
        if self.menu_window.borrow().is_some() {
            self.hide_menu();
        } else {
            self.show_menu();
        }
    }

    fn hide_menu(&self) {
        let win = self.menu_window.borrow_mut().take();
        if let Some(w) = win {
            w.close();
        }
    }

    fn show_menu(self: &Rc<Self>) {
        self.hide_menu();
        let size = button_size_px(self.store.borrow().button_size());
        let anchor = self.resolve_button_bounds(size);
        let (usable, monitor) = self.monitor_for_bounds(anchor);
        let (init_x, init_y) = menu_position_beside(anchor, 190, 210, usable, MENU_GAP);

        let win = gtk4::Window::builder()
            .application(&self.app)
            .decorated(false)
            .resizable(false)
            .title(MENU_WINDOW_TITLE)
            .build();
        win.add_css_class("cp-paste-panel-menu-window");
        let (menu_left, menu_top) = wayland_layer_shell::clamp_top_left_margins(
            WindowBounds {
                x: init_x,
                y: init_y,
                width: 190,
                height: 210,
            },
            usable,
        );
        wayland_layer_shell::configure_top_left_floating_window(
            &win,
            self.display_server,
            wayland_layer_shell::Layer::Overlay,
            "crosspaste-paste-menu",
            wayland_layer_shell::interactive_keyboard_mode(),
            monitor.as_ref(),
            menu_left,
            menu_top,
        );
        if self.rtl.get() {
            win.set_direction(gtk4::TextDirection::Rtl);
        }

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        card.add_css_class("cp-paste-panel-menu-card");

        for &entry in PastePanelButtonMenuEntry::ORDERED {
            match entry {
                PastePanelButtonMenuEntry::Separator => {
                    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
                    sep.add_css_class("cp-paste-panel-menu-sep");
                    card.append(&sep);
                }
                _ => {
                    let key = entry.localization_key().unwrap_or("");
                    let label = (self.callbacks.translate)(key);
                    let btn = gtk4::Button::with_label(&label);
                    btn.add_css_class("cp-paste-panel-menu-item");
                    if let Some(child) = btn.child().and_then(|c| c.downcast::<gtk4::Label>().ok())
                    {
                        child.set_xalign(0.0);
                    }
                    let ctrl = self.clone();
                    btn.connect_clicked(move |_| {
                        ctrl.hide_menu();
                        match entry {
                            PastePanelButtonMenuEntry::ShowMain => {
                                (ctrl.callbacks.on_open_main_route)(MainWindowRoute::Devices);
                            }
                            PastePanelButtonMenuEntry::Settings => {
                                (ctrl.callbacks.on_open_main_route)(MainWindowRoute::Settings);
                            }
                            PastePanelButtonMenuEntry::ShortcutKeys => {
                                (ctrl.callbacks.on_open_main_route)(MainWindowRoute::ShortcutKeys);
                            }
                            PastePanelButtonMenuEntry::HidePastePanelButton => {
                                (ctrl.callbacks.on_hide_button_setting)();
                            }
                            PastePanelButtonMenuEntry::Quit => {
                                (ctrl.callbacks.on_quit)();
                            }
                            PastePanelButtonMenuEntry::Separator => {}
                        }
                    });
                    card.append(&btn);
                }
            }
        }

        win.set_child(Some(&card));

        // Esc dismisses menu.
        {
            let ctrl = self.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    ctrl.hide_menu();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            win.add_controller(key_ctrl);
        }

        // Focus-loss dismissal after 300 ms startup grace period (`PastePanelMenuWindow.kt`).
        let ignore_focus_loss = Rc::new(Cell::new(true));
        {
            let ctrl = self.clone();
            let ignore = ignore_focus_loss.clone();
            win.connect_is_active_notify(move |w| {
                if !w.is_active() && !ignore.get() {
                    ctrl.hide_menu();
                }
            });
        }
        {
            let ignore = ignore_focus_loss;
            let win_weak = win.downgrade();
            let ctrl_weak = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(300), move || {
                ignore.set(false);
                if let Some(w) = win_weak.upgrade()
                    && !w.is_active()
                    && let Some(ctrl) = ctrl_weak.upgrade()
                {
                    ctrl.hide_menu();
                }
            });
        }

        {
            let ctrl = self.clone();
            let scale = self.scale_factor_for_bounds(anchor);
            let menu_monitor = monitor.clone();
            win.connect_map(move |w| {
                let mw = w.width().max(180);
                let mh = w.height().max(160);
                let (mx, my) = menu_position_beside(anchor, mw, mh, usable, MENU_GAP);
                if ctrl.display_server == DisplayServer::X11 {
                    let phys = WindowBounds {
                        x: mx,
                        y: my,
                        width: mw,
                        height: mh,
                    }
                    .scaled(scale);
                    let pid = std::process::id();
                    x11_window::configure_x11_floating_window(MENU_WINDOW_TITLE, pid, phys, false);
                    x11_window::raise_x11_window(MENU_WINDOW_TITLE, pid, true);
                } else if wayland_layer_shell::is_layer_window(w) {
                    let (left, top) = wayland_layer_shell::clamp_top_left_margins(
                        WindowBounds {
                            x: mx,
                            y: my,
                            width: mw,
                            height: mh,
                        },
                        usable,
                    );
                    wayland_layer_shell::position_top_left_layer_window(
                        w,
                        menu_monitor.as_ref(),
                        left,
                        top,
                    );
                }
            });
        }

        *self.menu_window.borrow_mut() = Some(win.clone());
        win.present();
        if self.display_server == DisplayServer::X11 {
            let scale = self.scale_factor_for_bounds(anchor);
            let phys = WindowBounds {
                x: init_x,
                y: init_y,
                width: 190,
                height: 210,
            }
            .scaled(scale);
            let pid = std::process::id();
            x11_window::configure_x11_floating_window(MENU_WINDOW_TITLE, pid, phys, false);
            x11_window::raise_x11_window(MENU_WINDOW_TITLE, pid, true);
        }
    }

    // ========================================================================
    // Quick Paste Panel (`PastePanelWindow.kt`, `PastePanelContent.kt`)
    // ========================================================================

    fn ensure_panel_window(self: &Rc<Self>) {
        if self.panel_window.borrow().is_some() {
            return;
        }
        let win = gtk4::Window::builder()
            .application(&self.app)
            .decorated(false)
            .resizable(false)
            .focusable(false)
            .can_focus(false)
            .title(PANEL_WINDOW_TITLE)
            .default_width(PANEL_WIDTH)
            .default_height(PANEL_HEIGHT)
            .build();
        win.add_css_class("cp-paste-panel-window");
        win.set_size_request(PANEL_WIDTH, PANEL_HEIGHT);
        let btn_bounds =
            self.resolve_button_bounds(button_size_px(self.store.borrow().button_size()));
        let (usable, monitor) = self.monitor_for_bounds(btn_bounds);
        let init_panel = panel_bounds_beside(btn_bounds, usable);
        let (panel_left, panel_top) =
            wayland_layer_shell::clamp_top_left_margins(init_panel, usable);
        wayland_layer_shell::configure_top_left_floating_window(
            &win,
            self.display_server,
            wayland_layer_shell::Layer::Top,
            "crosspaste-paste-panel",
            wayland_layer_shell::KeyboardMode::None,
            monitor.as_ref(),
            panel_left,
            panel_top,
        );
        if self.rtl.get() {
            win.set_direction(gtk4::TextDirection::Rtl);
        }

        let overlay = gtk4::Overlay::new();
        overlay.set_size_request(PANEL_WIDTH, PANEL_HEIGHT);

        let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        list_box.set_hexpand(true);

        let scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .overlay_scrolling(true)
            .focusable(false)
            .hexpand(true)
            .vexpand(true)
            .child(&list_box)
            .build();
        scrolled.add_css_class("cp-paste-panel-scroll");
        overlay.set_child(Some(&scrolled));

        // Empty state label (`PasteEmptyScreenView`).
        let empty_lbl = gtk4::Label::new(Some(&(self.callbacks.translate)(
            "no_pasteboard_activity_detected_yet",
        )));
        empty_lbl.add_css_class("cp-empty-tips");
        empty_lbl.set_wrap(true);
        empty_lbl.set_justify(gtk4::Justification::Center);
        empty_lbl.set_halign(gtk4::Align::Center);
        empty_lbl.set_valign(gtk4::Align::Center);
        empty_lbl.set_margin_start(20);
        empty_lbl.set_margin_end(20);
        empty_lbl.set_can_target(false);
        empty_lbl.set_visible(false);
        overlay.add_overlay(&empty_lbl);

        // Embedded NotificationHost toast stack.
        let toast_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        toast_stack.set_halign(gtk4::Align::Center);
        toast_stack.set_valign(gtk4::Align::Start);
        toast_stack.set_margin_top(10);
        toast_stack.set_can_target(false);
        overlay.add_overlay(&toast_stack);

        win.set_child(Some(&overlay));

        // Scrollbar 1000 ms linger + tail auto-pagination (`last >= total - 5`).
        {
            let ctrl = self.clone();
            let vadj = scrolled.vadjustment();
            vadj.connect_value_changed(move |adj| {
                ctrl.mark_panel_scrolling();
                let remaining = adj.upper() - (adj.value() + adj.page_size());
                if remaining <= f64::from(PANEL_ROW_HEIGHT * PASTE_PANEL_LOAD_MORE_THRESHOLD as i32)
                {
                    ctrl.maybe_load_more();
                }
            });
        }

        // Esc closes panel if it ever receives focus.
        {
            let ctrl = self.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    ctrl.hide_panel();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            win.add_controller(key_ctrl);
        }

        // Position beside the floating button on X11 map.
        {
            let ctrl = self.clone();
            win.connect_map(move |_| {
                ctrl.reposition_panel();
            });
        }

        {
            let ctrl = self.clone();
            win.connect_close_request(move |_| {
                ctrl.hide_panel();
                glib::Propagation::Stop
            });
        }

        *self.panel_window.borrow_mut() = Some(win);
        *self.panel_scrolled.borrow_mut() = Some(scrolled);
        *self.panel_list_box.borrow_mut() = Some(list_box);
        *self.panel_empty_label.borrow_mut() = Some(empty_lbl);
        *self.panel_toast_stack.borrow_mut() = Some(toast_stack);
    }

    fn show_panel(self: &Rc<Self>) {
        self.ensure_panel_window();
        {
            let mut store = self.store.borrow_mut();
            store.set_panel_open(true);
            store.reset_repeat_guard();
        }
        self.highlighted_id.set(None);
        self.update_button_opacity();
        self.attach_history();

        let size = button_size_px(self.store.borrow().button_size());
        let btn_bounds = self.resolve_button_bounds(size);
        let usable = self.usable_screen_for_bounds(btn_bounds);
        let panel_bounds = panel_bounds_beside(btn_bounds, usable);

        let win = self.panel_window.borrow().clone();
        if let Some(win) = win {
            self.show_non_activating_window(&win, PANEL_WINDOW_TITLE, panel_bounds);
        }
        self.reposition_panel();
    }

    /// Hides the Quick Paste Panel (and button context menu) if open; returns `true` if anything
    /// was closed. Used by the global `HideWindow` shortcut.
    pub fn hide_panel_if_open(&self) -> bool {
        let was_open = self.store.borrow().panel_open();
        self.hide_menu();
        self.hide_panel();
        was_open
    }

    fn hide_panel(&self) {
        let was_open = {
            let mut store = self.store.borrow_mut();
            let was = store.panel_open();
            store.set_panel_open(false);
            was
        };
        if !was_open {
            return;
        }
        self.clear_hidden_panel_state();
        self.update_button_opacity();
        if let Some(win) = self.panel_window.borrow().as_ref() {
            win.set_visible(false);
        }
    }

    fn clear_hidden_panel_state(&self) {
        if let Some(src) = self.scrollbar_linger_source.borrow_mut().take() {
            src.remove();
        }
        self.highlighted_id.set(None);
        {
            let mut rows = self.rendered_rows.borrow_mut();
            rows.clear();
            rows.shrink_to_fit();
        }
        self.store.borrow_mut().detach_and_clear();
        if let Some(list_box) = self.panel_list_box.borrow().as_ref() {
            while let Some(child) = list_box.first_child() {
                list_box.remove(&child);
            }
        }
        {
            let mut cache = self.source_icon_cache.borrow_mut();
            cache.clear();
            cache.shrink_to_fit();
        }
        {
            let mut order = self.source_icon_order.borrow_mut();
            order.clear();
            order.shrink_to_fit();
        }
        self.callbacks.shell.reclaim_idle_memory();
    }

    fn reposition_panel(&self) {
        let size = button_size_px(self.store.borrow().button_size());
        let btn_bounds = self.resolve_button_bounds(size);
        let (usable, monitor) = self.monitor_for_bounds(btn_bounds);
        let logical = panel_bounds_beside(btn_bounds, usable);
        if self.display_server == DisplayServer::X11 {
            let phys = logical.scaled(self.scale_factor_for_bounds(btn_bounds));
            let pid = std::process::id();
            let apply = move || {
                x11_window::configure_x11_floating_window(PANEL_WINDOW_TITLE, pid, phys, true);
            };
            apply();
            glib::idle_add_local_once(apply);
        } else if let Some(win) = self.panel_window.borrow().as_ref() {
            self.apply_layer_top_left_bounds_on(win, logical, usable, monitor.as_ref());
        }
    }

    fn mark_panel_scrolling(self: &Rc<Self>) {
        if let Some(sc) = self.panel_scrolled.borrow().as_ref() {
            sc.add_css_class("scrolling");
        }
        if let Some(prev) = self.scrollbar_linger_source.borrow_mut().take() {
            prev.remove();
        }
        let weak = Rc::downgrade(self);
        let src =
            glib::timeout_add_local_once(Duration::from_millis(SCROLLBAR_LINGER_MS), move || {
                if let Some(ctrl) = weak.upgrade() {
                    ctrl.scrollbar_linger_source.borrow_mut().take();
                    if let Some(sc) = ctrl.panel_scrolled.borrow().as_ref() {
                        sc.remove_css_class("scrolling");
                    }
                }
            });
        *self.scrollbar_linger_source.borrow_mut() = Some(src);
    }

    // ========================================================================
    // History Subscription, Pagination & Row Rendering
    // ========================================================================

    fn attach_history(&self) {
        self.detach_history();
        if !self.callbacks.shell.is_host_running() {
            return;
        }
        self.store.borrow_mut().reset_for_window_open();
        let _ = self
            .callbacks
            .shell
            .attach_paste_panel_store(&mut self.store.borrow_mut(), || {
                glib::idle_add_once(drain_paste_panel_history_on_main_thread);
            });
    }

    fn detach_history(&self) {
        self.store.borrow_mut().detach();
    }

    fn drain_history_mailbox(self: &Rc<Self>) {
        let (changed, tail_fetch) = {
            let mut store = self.store.borrow_mut();
            let changed = store.drain_mailbox();
            let tail_fetch = store.take_tail_fetch_request();
            (changed, tail_fetch)
        };
        if let Some(req) = tail_fetch
            && self.callbacks.shell.is_host_running()
        {
            self.spawn_tail_fetch(req);
        }
        if changed && self.store.borrow().panel_open() {
            self.render_panel_rows();
        }
    }

    fn maybe_load_more(&self) {
        if !self.callbacks.shell.is_host_running() {
            return;
        }
        match self.store.borrow_mut().request_load_more() {
            LoadMoreAction::None
            | LoadMoreAction::SubscriptionExpanded
            | LoadMoreAction::QueuedForNextTailFetch => {}
            LoadMoreAction::FetchTail(req) => {
                self.spawn_tail_fetch(req);
            }
        }
    }

    fn spawn_tail_fetch(&self, req: TailFetchRequest) {
        let shell = self.callbacks.shell.clone();
        let queue = self.queue.clone();
        std::thread::Builder::new()
            .name("crosspaste-panel-tail".into())
            .spawn(move || {
                let result = shell.execute_tail_fetch(&req);
                queue.push(PanelAsyncEvent::TailFetched {
                    request_id: req.request_id,
                    generation: req.generation,
                    result,
                });
                glib::MainContext::default().invoke(drain_paste_panel_events_on_main_thread);
            })
            .ok();
    }

    fn drain_async_events(self: &Rc<Self>) {
        for event in self.queue.drain() {
            match event {
                PanelAsyncEvent::TailFetched {
                    request_id,
                    generation,
                    result,
                } => {
                    let (changed, follow_up) = {
                        let mut store = self.store.borrow_mut();
                        let changed = store.apply_tail_fetch(request_id, result, generation);
                        let follow_up = store.take_tail_fetch_request();
                        (changed, follow_up)
                    };
                    if let Some(req) = follow_up
                        && self.callbacks.shell.is_host_running()
                    {
                        self.spawn_tail_fetch(req);
                    }
                    if changed && self.store.borrow().panel_open() {
                        self.render_panel_rows();
                    }
                }
                PanelAsyncEvent::PasteFinished(result) => match result {
                    PasteDispatchResult::AutoPasted { .. }
                    | PasteDispatchResult::PartialAutoPastedFocusChanged { .. }
                    | PasteDispatchResult::NoTargetPaste => {}
                    PasteDispatchResult::CopiedManualPasteRequired { shortcut_label, .. } => {
                        let hint = (self.callbacks.translate_with_arg)(
                            "paste_manually_required",
                            "shortcut",
                            &shortcut_label,
                        );
                        self.show_panel_toast(
                            &(self.callbacks.translate)("copy_successful"),
                            Some(&hint),
                            NotificationMessageType::Info,
                            2_200,
                        );
                    }
                    PasteDispatchResult::PasteboardUnavailable { message }
                    | PasteDispatchResult::Failed { message } => {
                        (self.callbacks.on_play_sound)(SoundEffect::Error);
                        self.show_panel_toast(
                            &message,
                            None,
                            NotificationMessageType::Warning,
                            3_000,
                        );
                    }
                },
                PanelAsyncEvent::FullscreenChecked(FullscreenState::Active) => {
                    if self.store.borrow().button_enabled() {
                        self.apply_fullscreen_state(true);
                    }
                }
                PanelAsyncEvent::FullscreenChecked(FullscreenState::Inactive) => {
                    if self.store.borrow().button_enabled() {
                        self.apply_fullscreen_state(false);
                    }
                }
                PanelAsyncEvent::FullscreenChecked(FullscreenState::TransientError) => {
                    // Keep polling so temporary compositor IPC glitches recover automatically.
                }
                PanelAsyncEvent::FullscreenChecked(FullscreenState::Unsupported) => {
                    self.wayland_fullscreen_unsupported.set(true);
                    self.stop_fullscreen_polling();
                    self.apply_fullscreen_state(false);
                }
            }
        }
    }

    fn render_panel_rows(self: &Rc<Self>) {
        let Some(list_box) = self.panel_list_box.borrow().clone() else {
            return;
        };
        while let Some(child) = list_box.first_child() {
            list_box.remove(&child);
        }
        self.rendered_rows.borrow_mut().clear();

        let items = self.store.borrow().items().to_vec();
        if let Some(empty_lbl) = self.panel_empty_label.borrow().as_ref() {
            empty_lbl.set_visible(items.is_empty());
        }

        let palette = self.palette.get();
        let highlighted_id = self.highlighted_id.get();
        let mut active_icon_paths = HashSet::new();

        for card in items {
            if let Some(path) = card.source_icon_path.as_deref() {
                active_icon_paths.insert(path.to_owned());
            }
            let is_highlighted = highlighted_id == Some(card.id);
            let row_btn = gtk4::Button::new();
            row_btn.add_css_class("cp-paste-panel-row");
            if is_highlighted {
                row_btn.add_css_class("highlighted");
            }
            row_btn.set_focusable(false);
            row_btn.set_size_request(-1, PANEL_ROW_HEIGHT);

            let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            row_box.set_margin_start(16);
            row_box.set_margin_end(16);
            row_box.set_valign(gtk4::Align::Center);

            // Left 24×24 source app icon or typed fallback icon.
            let icon_widget = self.build_row_icon(&card, palette);
            row_box.append(&icon_widget);

            // Right single-line ellipsized title.
            let type_name = (self.callbacks.translate)(paste_kind_type_key(card.kind));
            let title = format_paste_panel_row_title(&card, &type_name);
            let lbl = gtk4::Label::new(Some(
                sanitize_bounded_gtk_label(&title, MAX_GTK_LABEL_DISPLAY_CHARS).as_ref(),
            ));
            lbl.add_css_class("cp-paste-panel-row-label");
            lbl.set_xalign(0.0);
            lbl.set_hexpand(true);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            lbl.set_single_line_mode(true);
            row_box.append(&lbl);

            row_btn.set_child(Some(&row_box));

            let ctrl_weak = Rc::downgrade(self);
            let paste_id = card.id;
            row_btn.connect_clicked(move |_| {
                if let Some(ctrl) = ctrl_weak.upgrade() {
                    ctrl.on_row_clicked(paste_id);
                }
            });

            self.rendered_rows
                .borrow_mut()
                .push((paste_id, row_btn.clone()));
            list_box.append(&row_btn);
        }
        self.trim_inactive_source_icons(&active_icon_paths);
    }

    fn sync_row_highlight(&self) {
        let highlighted_id = self.highlighted_id.get();
        for (paste_id, row_btn) in self.rendered_rows.borrow().iter() {
            if highlighted_id == Some(*paste_id) {
                row_btn.add_css_class("highlighted");
            } else {
                row_btn.remove_css_class("highlighted");
            }
        }
    }

    fn trim_inactive_source_icons(&self, active_paths: &HashSet<String>) {
        let mut cache = self.source_icon_cache.borrow_mut();
        let mut order = self.source_icon_order.borrow_mut();
        let mut inactive = cache
            .keys()
            .filter(|k| !active_paths.contains(k.as_str()))
            .count();
        if inactive <= MAX_PASTE_PANEL_ICON_CACHE {
            return;
        }
        let mut retained = VecDeque::with_capacity(order.len());
        while let Some(key) = order.pop_front() {
            if inactive > MAX_PASTE_PANEL_ICON_CACHE && !active_paths.contains(key.as_str()) {
                if cache.remove(&key).is_some() {
                    inactive -= 1;
                }
            } else if cache.contains_key(&key) {
                retained.push_back(key);
            }
        }
        *order = retained;
    }

    fn build_row_icon(&self, card: &PasteCardViewModel, palette: ThemePalette) -> gtk4::Widget {
        if let Some(path) = card.source_icon_path.as_deref()
            && let Some(tex) = self.load_cached_source_icon(path)
        {
            let pic = gtk4::Picture::for_paintable(&tex);
            pic.set_size_request(24, 24);
            pic.set_can_shrink(true);
            #[allow(deprecated)]
            pic.set_keep_aspect_ratio(true);
            return pic.upcast();
        }

        let icon = paste_kind_icon(card.kind);
        let pair = palette.type_icon_for_kind(card.kind);
        let img = icon_image(icon, 20);
        img.set_size_request(24, 24);
        apply_inline_css(
            &img,
            &format!(
                "image {{ color: {}; }}",
                ArgbColor::from_u32(pair.color).to_css_rgba()
            ),
        );
        img.upcast()
    }

    fn load_cached_source_icon(&self, path: &str) -> Option<gdk::Texture> {
        if let Some(cached) = self.source_icon_cache.borrow().get(path) {
            return cached.clone();
        }
        let loaded = gdk_pixbuf::Pixbuf::from_file_at_scale(
            path,
            PASTE_PANEL_ICON_DECODE_PX,
            PASTE_PANEL_ICON_DECODE_PX,
            true,
        )
        .ok()
        .map(|pixbuf| gdk::Texture::for_pixbuf(&pixbuf))
        .or_else(|| gdk::Texture::from_filename(path).ok());

        let mut cache = self.source_icon_cache.borrow_mut();
        let mut order = self.source_icon_order.borrow_mut();
        if !cache.contains_key(path) {
            order.push_back(path.to_owned());
        }
        cache.insert(path.to_owned(), loaded.clone());
        loaded
    }

    fn on_row_clicked(self: &Rc<Self>, paste_id: i64) {
        if !self
            .store
            .borrow_mut()
            .allow_paste(paste_id, Instant::now())
        {
            return;
        }
        self.highlighted_id.set(Some(paste_id));
        self.sync_row_highlight();

        if !self.callbacks.shell.is_host_running() {
            return;
        }
        let (paste_keycodes, paste_shortcut_label) = (self.callbacks.get_paste_shortcut)();
        let plan = PasteExecutionPlan {
            is_search_window: false,
            target_window: None,
            is_wayland_session: self.display_server == DisplayServer::Wayland,
            paste_keycodes,
            paste_shortcut_label,
            wait_release_keycodes: Vec::new(),
        };
        let queue = self.queue.clone();
        let started = self.paste_controller.perform_paste_with_plan(
            self.callbacks.shell.clone(),
            vec![paste_id],
            PasteWriteMode::Default,
            plan,
            || {},
            move |res| {
                queue.push(PanelAsyncEvent::PasteFinished(res));
                glib::MainContext::default().invoke(drain_paste_panel_events_on_main_thread);
            },
        );
        if !started {
            let msg = (self.callbacks.translate_with_arg)("paste_in_progress", "count", "1");
            self.show_panel_toast(&msg, None, NotificationMessageType::Info, 1_500);
        }
    }

    fn show_panel_toast(
        &self,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: u64,
    ) {
        let Some(stack) = self.panel_toast_stack.borrow().clone() else {
            return;
        };
        let toast = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let css_class = match kind {
            NotificationMessageType::Success => "cp-toast-success",
            NotificationMessageType::Warning => "cp-toast-warn",
            NotificationMessageType::Error => "cp-toast-error",
            NotificationMessageType::Info => "cp-toast-info",
        };
        toast.add_css_class(css_class);

        let title_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(title).as_ref()));
        title_lbl.set_xalign(0.0);
        title_lbl.set_wrap(true);
        title_lbl.set_max_width_chars(30);
        toast.append(&title_lbl);

        if let Some(msg) = message.filter(|m| !m.trim().is_empty()) {
            let msg_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(msg).as_ref()));
            msg_lbl.set_xalign(0.0);
            msg_lbl.set_wrap(true);
            msg_lbl.set_max_width_chars(30);
            msg_lbl.set_opacity(0.85);
            toast.append(&msg_lbl);
        }

        stack.append(&toast);
        let stack_weak = stack.downgrade();
        let toast_weak = toast.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(duration_ms.max(800)), move || {
            if let (Some(s), Some(node)) = (stack_weak.upgrade(), toast_weak.upgrade()) {
                s.remove(&node);
            }
        });
    }

    // ========================================================================
    // Multi-Monitor Geometry Helpers
    // ========================================================================

    fn list_gdk_monitors(&self) -> Vec<(MonitorGeometry, gdk::Monitor)> {
        let mut out = Vec::new();
        if let Some(display) = gdk::Display::default() {
            let monitors = display.monitors();
            for idx in 0..monitors.n_items() {
                if let Some(mon) = monitors
                    .item(idx)
                    .and_then(|o| o.downcast::<gdk::Monitor>().ok())
                {
                    let g = mon.geometry();
                    if g.width() > 0 && g.height() > 0 {
                        out.push((
                            MonitorGeometry {
                                x: g.x(),
                                y: g.y(),
                                width: g.width(),
                                height: g.height(),
                                scale_factor: mon.scale_factor().max(1),
                            },
                            mon,
                        ));
                    }
                }
            }
        }
        out
    }

    fn list_monitors(&self) -> Vec<MonitorGeometry> {
        let mut out: Vec<MonitorGeometry> = self
            .list_gdk_monitors()
            .into_iter()
            .map(|(geom, _)| geom)
            .collect();
        if out.is_empty() {
            out.push(MonitorGeometry {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
                scale_factor: 1,
            });
        }
        out
    }

    fn handle_monitors_changed(&self) {
        let bounds_changed = self.ensure_button_bounds_on_display();
        if bounds_changed || self.display_server == DisplayServer::Wayland {
            self.hide_menu();
            let (show_btn, btn_size, panel_open) = {
                let store = self.store.borrow();
                (
                    store.button_enabled() && !store.fullscreen_suppressed(),
                    store.button_size(),
                    store.panel_open(),
                )
            };
            if show_btn {
                let size = button_size_px(btn_size);
                let bounds = self.resolve_button_bounds(size);
                if bounds_changed {
                    self.apply_button_x11_bounds(bounds);
                }
                if let Some(win) = self.button_window.borrow().as_ref() {
                    self.apply_layer_top_left_bounds(win, bounds);
                }
            }
            if panel_open {
                self.reposition_panel();
            }
        }
    }

    /// Validates that cached button bounds still fall on an active display; resets to the primary
    /// monitor's default right-edge position if not. Returns `true` when the bounds changed.
    fn ensure_button_bounds_on_display(&self) -> bool {
        let monitors = self.list_monitors();
        let displays: Vec<WindowBounds> = monitors
            .iter()
            .map(|m| WindowBounds {
                x: m.x,
                y: m.y,
                width: m.width,
                height: m.height,
            })
            .collect();
        let size = button_size_px(self.store.borrow().button_size());
        if let Some(cur) = self.button_bounds.get()
            && is_bounds_on_any_display(cur, &displays)
        {
            return false;
        }
        let usable = displays[0];
        let next = default_button_bounds(usable, size);
        self.button_bounds.replace(Some(next)) != Some(next)
    }

    fn resolve_button_bounds(&self, size: i32) -> WindowBounds {
        self.ensure_button_bounds_on_display();
        if let Some(cur) = self.button_bounds.get() {
            return WindowBounds {
                x: cur.x,
                y: cur.y,
                width: size,
                height: size,
            };
        }
        default_button_bounds(
            WindowBounds {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
            },
            size,
        )
    }

    fn monitor_for_bounds(&self, bounds: WindowBounds) -> (WindowBounds, Option<gdk::Monitor>) {
        let monitors = self.list_gdk_monitors();
        if monitors.is_empty() {
            return (
                WindowBounds {
                    x: 0,
                    y: 0,
                    width: 1440,
                    height: 900,
                },
                None,
            );
        }
        let cx = bounds.x + bounds.width / 2;
        let cy = bounds.y + bounds.height / 2;
        let (geom, mon) = monitors
            .iter()
            .find(|(m, _)| cx >= m.x && cx < m.x + m.width && cy >= m.y && cy < m.y + m.height)
            .unwrap_or(&monitors[0]);
        let (mut width, mut height) = (geom.width, geom.height);
        if self.display_server == DisplayServer::Wayland
            && let Some((uw, uh)) = wayland_layer_shell::query_usable_size(Some(mon))
        {
            width = width.min(uw).max(1);
            height = height.min(uh).max(1);
        }
        (
            WindowBounds {
                x: geom.x,
                y: geom.y,
                width,
                height,
            },
            Some(mon.clone()),
        )
    }

    fn usable_screen_for_bounds(&self, bounds: WindowBounds) -> WindowBounds {
        self.monitor_for_bounds(bounds).0
    }

    fn scale_factor_for_bounds(&self, bounds: WindowBounds) -> i32 {
        let monitors = self.list_monitors();
        let cx = bounds.x + bounds.width / 2;
        let cy = bounds.y + bounds.height / 2;
        monitors
            .iter()
            .find(|m| cx >= m.x && cx < m.x + m.width && cy >= m.y && cy < m.y + m.height)
            .map(|m| m.scale_factor.max(1))
            .unwrap_or(1)
    }
}

/// Paints the circular button with CrossPaste's vertical blue brand gradient (`CrossPasteBrand.kt`).
fn draw_button_circle(cr: &cairo::Context, w: f64, h: f64) {
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    let _ = cr.paint();
    cr.set_operator(cairo::Operator::Over);

    let r = (w.min(h) / 2.0 - 0.5).max(1.0);
    let cx = w / 2.0;
    let cy = h / 2.0;

    let grad = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    grad.add_color_stop_rgb(
        0.0,
        BRAND_GRADIENT_TOP_RGB.0,
        BRAND_GRADIENT_TOP_RGB.1,
        BRAND_GRADIENT_TOP_RGB.2,
    );
    grad.add_color_stop_rgb(
        0.5,
        BRAND_GRADIENT_MID_RGB.0,
        BRAND_GRADIENT_MID_RGB.1,
        BRAND_GRADIENT_MID_RGB.2,
    );
    grad.add_color_stop_rgb(
        1.0,
        BRAND_GRADIENT_BOTTOM_RGB.0,
        BRAND_GRADIENT_BOTTOM_RGB.1,
        BRAND_GRADIENT_BOTTOM_RGB.2,
    );

    cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
    let _ = cr.set_source(&grad);
    let _ = cr.fill();
}

fn paste_kind_icon(kind: PasteKind) -> CrossPasteIcon {
    match kind {
        PasteKind::Text => CrossPasteIcon::Title,
        PasteKind::Url => CrossPasteIcon::Link,
        PasteKind::Html => CrossPasteIcon::Code,
        PasteKind::Rtf => CrossPasteIcon::Article,
        PasteKind::Image => CrossPasteIcon::Image,
        PasteKind::File => CrossPasteIcon::Docs,
        PasteKind::Color => CrossPasteIcon::Palette,
        PasteKind::Unknown => CrossPasteIcon::Category,
    }
}

fn paste_kind_type_key(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text => "text",
        PasteKind::Url => "url",
        PasteKind::Html => "html",
        PasteKind::Rtf => "rtf",
        PasteKind::Image => "image",
        PasteKind::File => "file",
        PasteKind::Color => "color",
        PasteKind::Unknown => "text",
    }
}
