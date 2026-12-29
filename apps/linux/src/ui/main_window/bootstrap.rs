//! Main Window widget tree construction, event wiring, and drag-and-drop setup.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use crosspaste_ui_core::ThemePalette;
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;

use super::*;

impl MainWindowController {
    pub fn new(
        app: &gtk4::Application,
        display_server: DisplayServer,
        shell: Arc<AppShellCoordinator>,
        stores: Rc<AppStores>,
        initial_palette: ThemePalette,
        callbacks: MainWindowCallbacks,
    ) -> Rc<Self> {
        let usable_h = active_monitor_usable_height(display_server);
        let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);

        let window = gtk4::Window::builder()
            .application(app)
            .title(MAIN_WINDOW_TITLE)
            .default_width(win_w)
            .default_height(win_h)
            .resizable(false)
            .decorated(false)
            .hide_on_close(true)
            .build();
        window.add_css_class("cp-main-window");
        crate::platform::wayland_layer_shell::apply_borderless_window_chrome(
            &window,
            display_server,
        );
        window.set_size_request(win_w, win_h);

        let overlay = gtk4::Overlay::new();
        overlay.add_css_class("cp-main-surface");
        overlay.set_overflow(gtk4::Overflow::Hidden);
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);

        let main_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        main_row.set_hexpand(true);
        main_row.set_vexpand(true);

        // Left 160px sidebar column: 64px top drag strip + scrollable menu below
        let sidebar_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        sidebar_col.add_css_class("cp-main-sidebar");
        sidebar_col.set_width_request(MainWindowMetrics::SIDEBAR_WIDTH);
        sidebar_col.set_hexpand(false);
        sidebar_col.set_vexpand(true);

        let sidebar_drag_fill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        sidebar_drag_fill.set_size_request(
            MainWindowMetrics::SIDEBAR_WIDTH,
            MainWindowMetrics::WINDOW_DECORATION_HEIGHT,
        );
        sidebar_drag_fill.set_hexpand(true);
        let sidebar_drag_handle = gtk4::WindowHandle::new();
        sidebar_drag_handle.add_css_class("cp-main-sidebar-drag");
        sidebar_drag_handle.set_size_request(
            MainWindowMetrics::SIDEBAR_WIDTH,
            MainWindowMetrics::WINDOW_DECORATION_HEIGHT,
        );
        sidebar_drag_handle.set_child(Some(&sidebar_drag_fill));

        let sidebar_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .width_request(MainWindowMetrics::SIDEBAR_WIDTH)
            .hexpand(false)
            .vexpand(true)
            .build();
        sidebar_scroll.add_css_class("cp-main-sidebar-scroll");

        let sidebar_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        sidebar_box.set_vexpand(true);
        sidebar_box.set_width_request(MainWindowMetrics::SIDEBAR_WIDTH);
        sidebar_scroll.set_child(Some(&sidebar_box));

        sidebar_col.append(&sidebar_drag_handle);
        sidebar_col.append(&sidebar_scroll);

        // 1px vertical divider (spans full height including the 64px top bar)
        let divider = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        divider.add_css_class("cp-main-divider");
        divider.set_width_request(MainWindowMetrics::DIVIDER_WIDTH);
        divider.set_vexpand(true);

        // Right 439px content pane
        let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        right_col.add_css_class("cp-main-content-pane");
        right_col.set_hexpand(true);
        right_col.set_vexpand(true);
        right_col.set_width_request(MainWindowMetrics::CONTENT_WIDTH);

        let decoration_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        decoration_bar.add_css_class("cp-main-decoration");
        decoration_bar.set_size_request(-1, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        decoration_bar.set_hexpand(true);
        decoration_bar.set_valign(gtk4::Align::Fill);

        let decoration_handle = gtk4::WindowHandle::new();
        decoration_handle.set_hexpand(true);
        decoration_handle.set_size_request(-1, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        decoration_handle.set_child(Some(&decoration_bar));

        let content_overlay = gtk4::Overlay::new();
        content_overlay.set_hexpand(true);
        content_overlay.set_vexpand(true);

        let content_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .build();
        content_scroll.add_css_class("cp-main-content-scroll");

        let content_container = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_container.set_margin_start(16);
        content_container.set_margin_end(16);
        content_container.set_margin_bottom(16);
        content_container.set_hexpand(true);
        content_container.set_vexpand(true);
        content_scroll.set_child(Some(&content_container));

        content_overlay.set_child(Some(&content_scroll));

        let content_fab_host = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        content_fab_host.set_halign(gtk4::Align::End);
        content_fab_host.set_valign(gtk4::Align::End);
        content_fab_host.set_margin_end(16);
        content_fab_host.set_margin_bottom(16);
        content_fab_host.set_visible(false);
        content_overlay.add_overlay(&content_fab_host);

        let content_bottom_bar_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_bottom_bar_host.set_hexpand(true);
        content_bottom_bar_host.set_visible(false);

        right_col.append(&decoration_handle);
        right_col.append(&content_overlay);
        right_col.append(&content_bottom_bar_host);

        main_row.append(&sidebar_col);
        main_row.append(&divider);
        main_row.append(&right_col);
        overlay.set_child(Some(&main_row));

        // Main-window-only manual-close lightweight CrossMouse notice overlay
        // (anchored below 64px decoration bar, centered, strictly isolated from toast_stack)
        let crossmouse_notice_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        crossmouse_notice_host.set_halign(gtk4::Align::Center);
        crossmouse_notice_host.set_valign(gtk4::Align::Start);
        crossmouse_notice_host.set_margin_top(MainWindowMetrics::WINDOW_DECORATION_HEIGHT + 6);
        crossmouse_notice_host.set_visible(false);
        overlay.add_overlay(&crossmouse_notice_host);

        // Toast overlay (below 64px decoration bar, centered, 280..400px)
        let toast_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        toast_stack.set_halign(gtk4::Align::Center);
        toast_stack.set_valign(gtk4::Align::Start);
        toast_stack.set_margin_top(MainWindowMetrics::WINDOW_DECORATION_HEIGHT + 6);
        toast_stack.set_can_target(false);
        overlay.add_overlay(&toast_stack);

        // Drag-and-drop overlay
        let drop_overlay = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        drop_overlay.add_css_class("cp-drop-overlay");
        drop_overlay.set_halign(gtk4::Align::Fill);
        drop_overlay.set_valign(gtk4::Align::Fill);
        drop_overlay.set_visible(false);
        drop_overlay.set_can_target(false);
        let drop_inner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        drop_inner.set_halign(gtk4::Align::Center);
        drop_inner.set_valign(gtk4::Align::Center);
        drop_inner.set_vexpand(true);
        drop_inner.append(&icon_image(CrossPasteIcon::UploadFile, 36));
        let drop_overlay_label = gtk4::Label::new(None);
        drop_overlay_label.add_css_class("cp-row-title");
        drop_overlay_label.set_wrap(true);
        drop_overlay_label.set_justify(gtk4::Justification::Center);
        drop_inner.append(&drop_overlay_label);
        drop_overlay.append(&drop_inner);
        overlay.add_overlay(&drop_overlay);

        // Centered in-window Devices modal overlay (`DevicesModalOverlay`: scrim + 380px card)
        let devices_modal_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        devices_modal_host.add_css_class("cp-devices-modal-scrim");
        devices_modal_host.set_halign(gtk4::Align::Fill);
        devices_modal_host.set_valign(gtk4::Align::Fill);
        devices_modal_host.set_visible(false);
        overlay.add_overlay(&devices_modal_host);

        // Top-centered floating Acceptor PIN token card stack (`TokenPopupOverlay`, clicks outside pass through)
        let token_overlay_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        token_overlay_host.set_halign(gtk4::Align::Center);
        token_overlay_host.set_valign(gtk4::Align::Start);
        token_overlay_host.set_margin_top(TokenViewMetrics::TOP_OFFSET);
        token_overlay_host.set_visible(false);
        overlay.add_overlay(&token_overlay_host);

        // Linux undecorated window 1px outline matching Kotlin `MainWindow.kt#mainWindowOutline`.
        let outline_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        outline_frame.add_css_class("cp-main-outline");
        outline_frame.set_halign(gtk4::Align::Fill);
        outline_frame.set_valign(gtk4::Align::Fill);
        outline_frame.set_can_target(false);
        overlay.add_overlay(&outline_frame);

        window.set_child(Some(&overlay));

        let events = MainEventBridge::new();
        events.set_notifier(Box::new(|| {
            glib::MainContext::default().invoke(drain_main_events_on_main_thread);
        }));

        let controller = Rc::new(Self {
            window,
            main_row,
            sidebar_box,
            decoration_bar,
            content_container,
            content_bottom_bar_host,
            content_fab_host,
            crossmouse_notice_host,
            toast_stack,
            persistent_toast_count: Rc::new(Cell::new(0)),
            drop_overlay,
            drop_overlay_label,
            devices_modal_host,
            token_overlay_host,
            display_server,
            shell,
            stores,
            callbacks,
            events,
            router: RefCell::new(MainWindowRouter::new(MainWindowRoute::Devices)),
            palette: Cell::new(initial_palette),
            last_rendered_settings: RefCell::new(None),
            active_storage_stats_table: RefCell::new(None),
            active_storage_counters: RefCell::new(None),
            active_network_counters: RefCell::new(None),
            active_mcp_page: RefCell::new(None),
            extension_plugins_badge: RefCell::new(None),
            active_notification_center: RefCell::new(None),
            active_set_shortcut_modal: RefCell::new(None),
            active_account_sign_in_modal: RefCell::new(None),
            active_pairing_code_view: RefCell::new(None),
            active_transfer_bottom_bar: RefCell::new(None),
            active_export_chips: RefCell::new(None),
            cli_status: RefCell::new(None),
            ocr_env: RefCell::new(None),
            cli_installing: Cell::new(false),
            always_on_top: Cell::new(false),
            proxy_expanded: Cell::new(false),
            changelog_expanded: Cell::new(false),
            first_launch_completed: Cell::new(false),
            active_devices_dialog: RefCell::new(None),
            rendered_devices_dialog: RefCell::new(None),
            active_app_modal: RefCell::new(None),
            app_modal_seq: Cell::new(0),
            rendered_app_modal_seq: Cell::new(None),
            app_modal_cleanup: RefCell::new(None),
            active_add_device_modal: RefCell::new(None),
            add_device_dialog_seq: Cell::new(0),
            in_flight_add_device_seq: Cell::new(None),
            devices_modal_open: Cell::new(false),
            previously_focused_widget: RefCell::new(None),
            active_pairing_modal: RefCell::new(None),
            active_token_popup: RefCell::new(None),
            pairing_code_active: Cell::new(false),
            pairing_countdown_source: RefCell::new(None),
            acceptance_renew_source: RefCell::new(None),
            storage_stats_refresh_source: RefCell::new(None),
            notification_time_refresh_source: RefCell::new(None),
            account_resend_countdown_source: RefCell::new(None),
            share_pending_source: RefCell::new(None),
            height_preview_hide_source: RefCell::new(None),
            height_commit_debounce: RefCell::new(None),
            pending_search_height: Cell::new(None),
            previewing_search_height: Cell::new(false),
            has_rendered_ui: Cell::new(false),
        });

        ACTIVE_MAIN_WINDOW.with(|slot| {
            *slot.borrow_mut() = Some(Rc::downgrade(&controller));
        });

        controller.wire_window_events();
        controller.wire_drop_target();
        controller
    }

    pub(super) fn wire_window_events(self: &Rc<Self>) {
        // Hide cleanly on close and stop PairingCode/height-preview sessions.
        {
            let ctrl = self.clone();
            self.window.connect_close_request(move |_| {
                ctrl.hide_window();
                glib::Propagation::Stop
            });
        }

        // Backdrop scrim click dismisses open in-window Devices modal (1:1 Kotlin/macOS/Windows).
        // Hit-test via `pick()` rather than claiming `pressed` on the modal card, so child
        // GtkButtons, GtkEntries, and selectable labels receive uninterrupted pointer events.
        {
            let ctrl = self.clone();
            let scrim_click = gtk4::GestureClick::new();
            scrim_click.set_button(1);
            let pressed_on_scrim = Rc::new(Cell::new(false));
            let host_weak = self.devices_modal_host.downgrade();
            {
                let pressed = pressed_on_scrim.clone();
                let host_w = host_weak.clone();
                scrim_click.connect_pressed(move |_, _, x, y| {
                    let on_scrim = host_w.upgrade().is_some_and(|host| {
                        let picked = host.pick(x, y, gtk4::PickFlags::DEFAULT);
                        !is_inside_devices_modal_card(picked, host.upcast_ref())
                    });
                    pressed.set(on_scrim);
                });
            }
            scrim_click.connect_released(move |_, _, x, y| {
                if !pressed_on_scrim.replace(false) {
                    return;
                }
                let released_on_scrim = host_weak.upgrade().is_some_and(|host| {
                    let picked = host.pick(x, y, gtk4::PickFlags::DEFAULT);
                    !is_inside_devices_modal_card(picked, host.upcast_ref())
                });
                if released_on_scrim {
                    ctrl.handle_devices_modal_backdrop_click();
                }
            });
            self.devices_modal_host.add_controller(scrim_click);
        }

        // Esc closes modal overlay or navigates back when on a sub-page.
        {
            let ctrl = self.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, modifiers| {
                if key == gdk::Key::Escape {
                    if let Some(modal) = ctrl.active_pairing_modal.borrow().clone() {
                        modal.cancel_pairing(&ctrl);
                        return glib::Propagation::Stop;
                    }
                    if ctrl.active_devices_dialog.borrow().is_some() {
                        if !ctrl.is_add_device_busy() {
                            ctrl.close_devices_dialog();
                        }
                        return glib::Propagation::Stop;
                    }
                    let app_modal = ctrl.active_app_modal.borrow().clone();
                    if let Some(modal) = app_modal {
                        match modal {
                            ActiveAppModal::AccountSignIn => ctrl.close_account_sign_in_modal(),
                            ActiveAppModal::AccountRemovedNotice => {
                                ctrl.dismiss_account_removed_notice();
                            }
                            _ => ctrl.close_app_modal(),
                        }
                        return glib::Propagation::Stop;
                    }
                    if ctrl.router.borrow().can_navigate_back() {
                        ctrl.navigate_back();
                        return glib::Propagation::Stop;
                    }
                }
                if modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                    && matches!(key, gdk::Key::q | gdk::Key::Q)
                {
                    (ctrl.callbacks.on_quit)();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            self.window.add_controller(key_ctrl);
        }

        // Reapply X11 always-on-top when mapped.
        {
            let ctrl = self.clone();
            self.window.connect_map(move |_| {
                if ctrl.always_on_top.get() {
                    ctrl.apply_x11_always_on_top();
                }
            });
        }

        // Capture pointer/touch release at the window level so releasing a Scale drag (even when
        // the pointer moved outside the Scale widget) commits any pending Search Window height
        // immediately without fighting GtkScale's internal GestureDrag claim.
        {
            let ctrl = self.clone();
            let legacy = gtk4::EventControllerLegacy::new();
            legacy.set_propagation_phase(gtk4::PropagationPhase::Capture);
            legacy.connect_event(move |_, event| {
                if matches!(
                    event.event_type(),
                    gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd
                ) && let Some(h) = ctrl.pending_search_height.get()
                {
                    ctrl.commit_search_height(h);
                }
                glib::Propagation::Proceed
            });
            self.window.add_controller(legacy);
        }
    }

    pub(super) fn wire_drop_target(self: &Rc<Self>) {
        let drop_target = gtk4::DropTarget::builder()
            .actions(gdk::DragAction::COPY)
            .build();
        drop_target.set_types(&[gdk::FileList::static_type(), gio::File::static_type()]);
        {
            let ctrl = self.clone();
            drop_target.connect_enter(move |_, _, _| {
                let on_import = ctrl.router.borrow().current_route() == MainWindowRoute::ImportData;
                let key = if on_import {
                    "drop_to_import"
                } else {
                    "drop_to_clipboard_and_sync"
                };
                ctrl.drop_overlay_label.set_text(&ctrl.translate(key));
                ctrl.drop_overlay.set_visible(true);
                gdk::DragAction::COPY
            });
        }
        {
            let ctrl = self.clone();
            drop_target.connect_leave(move |_| {
                ctrl.drop_overlay.set_visible(false);
            });
        }
        {
            let ctrl = self.clone();
            drop_target.connect_drop(move |_, value, _, _| {
                ctrl.drop_overlay.set_visible(false);
                let paths: Vec<PathBuf> = if let Ok(list) = value.get::<gdk::FileList>() {
                    list.files().into_iter().filter_map(|f| f.path()).collect()
                } else if let Ok(file) = value.get::<gio::File>() {
                    file.path().into_iter().collect()
                } else {
                    return false;
                };
                let on_import = ctrl.router.borrow().current_route() == MainWindowRoute::ImportData;
                let Some(action) = classify_dropped_paths(paths, on_import) else {
                    return false;
                };
                match action {
                    MainWindowDropAction::ImportSingle(path) => {
                        ctrl.select_import_file(path);
                        ctrl.navigate_and_clear_stack(MainWindowRoute::ImportData, None);
                    }
                    MainWindowDropAction::RejectImport => {
                        ctrl.show_toast(
                            &ctrl.translate("import_fail"),
                            Some(&ctrl.translate("drop_import_hint")),
                            NotificationMessageType::Warning,
                            3_500,
                        );
                    }
                    MainWindowDropAction::SyncFiles(file_paths) => {
                        ctrl.spawn_consume_dropped_files(file_paths);
                    }
                }
                true
            });
        }
        self.window.add_controller(drop_target);
    }
}
