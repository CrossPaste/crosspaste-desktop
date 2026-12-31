//! Multi-monitor geometry resolution, X11 non-activating placement, and Wayland layer-shell
//! positioning helpers for the Quick Paste Panel subsystem.

use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::controllers::session::DisplayServer;
use crate::layout_metrics::{MonitorGeometry, WindowBounds};
use crate::platform::wayland_layer_shell;
use crate::platform::x11_window;
use crate::stores::paste_panel_store::{
    BUTTON_WINDOW_TITLE, button_size_px, default_button_bounds, is_bounds_on_any_display,
};

use super::PastePanelController;

impl PastePanelController {
    /// Realizes a floating window, applies ICCCM No-Input / utility / above hints BEFORE X11 maps
    /// it, and maps it via `set_visible(true)` (never `present()`) so the currently active target
    /// application keeps keyboard focus.
    pub(super) fn show_non_activating_window(
        &self,
        win: &gtk4::Window,
        title: &str,
        logical: WindowBounds,
    ) {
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

    pub(super) fn apply_layer_top_left_bounds(&self, win: &gtk4::Window, logical: WindowBounds) {
        let (usable, monitor) = self.monitor_for_bounds(logical);
        self.apply_layer_top_left_bounds_on(win, logical, usable, monitor.as_ref());
    }

    pub(super) fn apply_layer_top_left_bounds_on(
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

    pub(super) fn apply_button_x11_bounds(&self, logical: WindowBounds) {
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

    pub(super) fn handle_monitors_changed(&self) {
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
    pub(super) fn ensure_button_bounds_on_display(&self) -> bool {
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

    pub(super) fn resolve_button_bounds(&self, size: i32) -> WindowBounds {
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

    pub(super) fn monitor_for_bounds(
        &self,
        bounds: WindowBounds,
    ) -> (WindowBounds, Option<gdk::Monitor>) {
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

    pub(super) fn usable_screen_for_bounds(&self, bounds: WindowBounds) -> WindowBounds {
        self.monitor_for_bounds(bounds).0
    }

    pub(super) fn scale_factor_for_bounds(&self, bounds: WindowBounds) -> i32 {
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
