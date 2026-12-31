//! Floating Edge Button (`PastePanelButtonWindow.kt`): creation, hover hold, cross-display drag,
//! right-click menu trigger, dynamic sizing, and brand gradient rendering.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::PastePanelButtonSize;
use gtk4::cairo;
use gtk4::glib;
use gtk4::prelude::*;

use crate::controllers::session::DisplayServer;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::WindowBounds;
use crate::platform::wayland_layer_shell;
use crate::platform::x11_window;
use crate::stores::paste_panel_store::{
    BRAND_GRADIENT_BOTTOM_RGB, BRAND_GRADIENT_MID_RGB, BRAND_GRADIENT_TOP_RGB, BUTTON_DRAG_SLOP_PX,
    BUTTON_GLYPH_FRACTION, BUTTON_IDLE_ALPHA, BUTTON_WINDOW_TITLE, LINUX_HOVER_HOLD_MS,
    button_size_px, resized_button_bounds,
};
use crate::ui::icons::icon_image;

use super::PastePanelController;

impl PastePanelController {
    pub(super) fn ensure_button_window(self: &Rc<Self>) {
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

    pub(super) fn resize_button(&self, size: PastePanelButtonSize) {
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

    pub(super) fn update_button_opacity(&self) {
        if let Some(win) = self.button_window.borrow().as_ref() {
            let alpha = if self.button_hovered.get() || self.store.borrow().panel_open() {
                1.0
            } else {
                BUTTON_IDLE_ALPHA
            };
            win.set_opacity(alpha);
        }
    }

    pub(super) fn sync_button_visibility(&self) {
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
