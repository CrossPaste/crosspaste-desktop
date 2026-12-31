//! Linux Button Context Menu Window (`PastePanelMenuWindow.kt`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::controllers::session::DisplayServer;
use crate::layout_metrics::WindowBounds;
use crate::platform::wayland_layer_shell;
use crate::platform::x11_window;
use crate::stores::paste_panel_store::{
    MENU_GAP, MENU_WINDOW_TITLE, PastePanelButtonMenuEntry, button_size_px, menu_position_beside,
};
use crate::ui::main_window::MainWindowRoute;

use super::PastePanelController;

impl PastePanelController {
    pub(super) fn toggle_menu(self: &Rc<Self>) {
        if self.menu_window.borrow().is_some() {
            self.hide_menu();
        } else {
            self.show_menu();
        }
    }

    pub(super) fn hide_menu(&self) {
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
}
