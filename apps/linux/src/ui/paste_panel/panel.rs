//! Quick Paste Panel window (`PastePanelWindow.kt`, `PastePanelContent.kt`): window creation,
//! show/hide lifecycle, idle memory cleanup, repositioning beside the floating button, and
//! 1000 ms scrollbar linger.

use std::rc::Rc;
use std::time::Duration;

use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::controllers::session::DisplayServer;
use crate::platform::wayland_layer_shell;
use crate::platform::x11_window;
use crate::stores::paste_panel_store::{
    PANEL_HEIGHT, PANEL_ROW_HEIGHT, PANEL_WIDTH, PANEL_WINDOW_TITLE,
    PASTE_PANEL_LOAD_MORE_THRESHOLD, SCROLLBAR_LINGER_MS, button_size_px, panel_bounds_beside,
};

use super::PastePanelController;

impl PastePanelController {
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

    pub(super) fn show_panel(self: &Rc<Self>) {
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

    pub(super) fn hide_panel(&self) {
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

    pub(super) fn reposition_panel(&self) {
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
}
