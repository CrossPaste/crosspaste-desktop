//! Main Window sidebar, top decoration bar, route content, modal dialogs, and token overlay rendering.

use std::rc::Rc;

use crosspaste_ui_core::{DeviceConnectState, NearbyDeviceViewModel, PairedDeviceViewModel};
use gtk4::glib;
use gtk4::prelude::*;

use super::*;

impl MainWindowController {
    // ========================================================================
    // Rendering: Sidebar, Decoration Bar, Content, Devices Modal, Token Overlay
    // ========================================================================

    pub fn render_all(self: &Rc<Self>) {
        self.has_rendered_ui.set(true);
        let active_sidebar_btn = self.render_sidebar();
        self.render_decoration_bar();
        self.render_content();
        self.rebuild_devices_modal_for_appearance();
        self.render_token_overlay();
        self.render_crossmouse_notice();
        if self
            .active_token_popup
            .borrow()
            .as_ref()
            .is_some_and(devices_pages::ActiveTokenPopupStack::has_any_active_pin)
        {
            self.ensure_pairing_countdown_timer();
        }
        // When entering/rendering Share without an open modal, keep initial window focus on the
        // active sidebar navigation button so GTK4 never auto-focuses and highlights the entire
        // selectable preview label on open, while keeping the label focusable for mouse drag + Ctrl+C.
        if self.router.borrow().current_route() == MainWindowRoute::Share
            && !self.devices_modal_open.get()
            && let Some(btn) = active_sidebar_btn
        {
            let current_focus = gtk4::prelude::GtkWindowExt::focus(&self.window);
            let focus_is_preview = current_focus
                .as_ref()
                .is_some_and(|w| w.has_css_class("cp-share-preview-text"));
            if current_focus.is_none() || focus_is_preview {
                gtk4::prelude::GtkWindowExt::set_focus(&self.window, Some(&btn));
            }
        }
    }

    pub(super) fn render_sidebar(self: &Rc<Self>) -> Option<gtk4::Button> {
        if self.should_skip_background_render() {
            return None;
        }
        clear_box(&self.sidebar_box);
        let mut active_sidebar_btn: Option<gtk4::Button> = None;

        let active_root = self.router.borrow().highlighted_sidebar_root();
        let (show_changelog_badge, show_tutorial) = {
            let store = self.stores.settings.borrow();
            let settings = store.snapshot();
            (
                settings.is_some_and(|s| s.show_changelog_badge),
                self.first_launch_completed.get() && settings.is_some_and(|s| s.show_tutorial),
            )
        };

        // Top primary group (Devices, PairingCode, Settings, Extension)
        let top_group = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        top_group.set_margin_start(8);
        top_group.set_margin_end(8);

        let primary_items = [
            ("devices", MainWindowRoute::Devices, CrossPasteIcon::Devices),
            (
                "pairing_code",
                MainWindowRoute::PairingCode,
                CrossPasteIcon::VpnKey,
            ),
            (
                "settings",
                MainWindowRoute::Settings,
                CrossPasteIcon::Settings,
            ),
            (
                "extension",
                MainWindowRoute::Extension,
                CrossPasteIcon::Extension,
            ),
        ];

        let show_extensions_badge = self
            .stores
            .plugins
            .borrow()
            .crossmouse_promo()
            .show_extensions_badge;
        for (key, route, icon) in primary_items {
            let ctrl = self.clone();
            let btn = build_sidebar_button(
                &self.translate(key),
                icon,
                active_root == route,
                false,
                route == MainWindowRoute::Extension && show_extensions_badge,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(route, None)),
            );
            top_group.append(&btn);
        }

        // Expanding middle spacer (SpaceBetween parity)
        let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        spacer.set_vexpand(true);

        // Bottom secondary group
        let bottom_group = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        bottom_group.set_margin_start(8);
        bottom_group.set_margin_end(8);
        bottom_group.set_margin_bottom(16);

        let sep = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        sep.add_css_class("cp-sidebar-divider");
        bottom_group.append(&sep);

        if show_tutorial {
            let tut_btn = gtk4::Button::new();
            tut_btn.add_css_class("cp-tutorial-btn");
            tut_btn.set_margin_top(4);
            tut_btn.set_margin_bottom(4);
            let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            inner.set_halign(gtk4::Align::Center);
            inner.append(&icon_image(CrossPasteIcon::School, 14));
            let lbl = gtk4::Label::new(Some(&self.translate("getting_started")));
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            inner.append(&lbl);
            tut_btn.set_child(Some(&inner));
            let ctrl = self.clone();
            tut_btn.connect_clicked(move |_| {
                let url = CrossPasteWebUrl::tutorial_url(ctrl.stores.locale.borrow().locale_code());
                (ctrl.callbacks.on_open_external)(&url);
                ctrl.update_settings_patch(SettingsPatch {
                    show_tutorial: Some(false),
                    ..Default::default()
                });
            });
            bottom_group.append(&tut_btn);
        }

        let secondary_items = [
            (
                "import",
                MainWindowRoute::ImportData,
                CrossPasteIcon::Download,
            ),
            (
                "export",
                MainWindowRoute::ExportData,
                CrossPasteIcon::Upload,
            ),
            (
                "shortcut_keys",
                MainWindowRoute::ShortcutKeys,
                CrossPasteIcon::Keyboard,
            ),
            ("share", MainWindowRoute::Share, CrossPasteIcon::Share),
            ("about", MainWindowRoute::About, CrossPasteIcon::Info),
        ];

        for (key, route, icon) in secondary_items {
            let ctrl = self.clone();
            let is_active = active_root == route;
            let btn = build_sidebar_button(
                &self.translate(key),
                icon,
                is_active,
                true,
                false,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(route, None)),
            );
            if is_active {
                active_sidebar_btn = Some(btn.clone());
            }
            bottom_group.append(&btn);
        }

        // Change log with unread badge dot
        {
            let ctrl = self.clone();
            let btn = build_sidebar_button(
                &self.translate("change_log"),
                CrossPasteIcon::AutoAwesome,
                active_root == MainWindowRoute::ChangeLog,
                true,
                show_changelog_badge,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(MainWindowRoute::ChangeLog, None)),
            );
            bottom_group.append(&btn);
        }

        // Check for updates (red badge dot when a newer release is known)
        {
            let show_update_badge = self
                .stores
                .update_check
                .borrow()
                .latest_update()
                .is_some_and(|e| e.has_update);
            let cb = self.callbacks.on_check_for_updates.clone();
            let btn = build_sidebar_button(
                &self.translate("check_for_updates"),
                CrossPasteIcon::Refresh,
                false,
                true,
                show_update_badge,
                false,
                Box::new(move || cb()),
            );
            bottom_group.append(&btn);
        }

        // Quit (error tint; disabled while storage migration is in progress)
        {
            let cb = self.callbacks.on_quit.clone();
            let btn = build_sidebar_button(
                &self.translate("quit"),
                CrossPasteIcon::ExitToApp,
                false,
                true,
                false,
                true,
                Box::new(move || cb()),
            );
            btn.set_sensitive(!self.stores.storage.borrow().is_migrating());
            bottom_group.append(&btn);
        }

        self.sidebar_box.append(&top_group);
        self.sidebar_box.append(&spacer);
        self.sidebar_box.append(&bottom_group);
        active_sidebar_btn
    }

    pub(super) fn render_decoration_bar(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        clear_box(&self.decoration_bar);

        let route = self.router.borrow().current_route();
        let can_back = self.router.borrow().can_navigate_back();
        let title_text = self.translate(route.title_key());

        if can_back {
            let back_btn = gtk4::Button::new();
            back_btn.add_css_class("cp-main-back-btn");
            back_btn.set_valign(gtk4::Align::Center);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            row.set_valign(gtk4::Align::Center);
            row.append(&icon_image(CrossPasteIcon::ChevronLeft, 22));
            let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&title_text)));
            lbl.add_css_class("cp-main-title");
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            row.append(&lbl);
            back_btn.set_child(Some(&row));
            let ctrl = self.clone();
            back_btn.connect_clicked(move |_| ctrl.navigate_back());
            self.decoration_bar.append(&back_btn);
        } else {
            let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&title_text)));
            lbl.add_css_class("cp-main-title");
            lbl.set_xalign(0.0);
            lbl.set_valign(gtk4::Align::Center);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            self.decoration_bar.append(&lbl);
        }

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        self.decoration_bar.append(&spacer);

        // Account sign-in / profile avatar button immediately left of the notification bell.
        let (account_attached, account_signed_in, account_email, account_initial) = {
            let store = self.stores.account.borrow();
            let snap = store.snapshot();
            (
                store.is_attached(),
                snap.signed_in,
                snap.email.clone(),
                snap.avatar_initial.clone(),
            )
        };
        let account_open = route == MainWindowRoute::Account;
        let account_btn = gtk4::Button::new();
        account_btn.add_css_class("cp-main-icon-btn");
        account_btn.set_valign(gtk4::Align::Start);
        account_btn.set_margin_top(16);
        account_btn.set_margin_end(4);
        if account_signed_in {
            account_btn.set_sensitive(!account_open);
            let tooltip = account_email
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| self.translate("account"));
            account_btn.set_tooltip_text(Some(&sanitize_for_gtk_label(&tooltip)));

            let avatar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            avatar.add_css_class("cp-account-avatar-circle");
            if account_open {
                avatar.add_css_class("cp-active");
            }
            avatar.set_size_request(26, 26);
            avatar.set_halign(gtk4::Align::Center);
            avatar.set_valign(gtk4::Align::Center);
            if let Some(initial) = account_initial.filter(|s| !s.is_empty()) {
                let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&initial)));
                lbl.add_css_class("cp-account-avatar-lbl");
                lbl.set_hexpand(true);
                lbl.set_halign(gtk4::Align::Center);
                lbl.set_valign(gtk4::Align::Center);
                avatar.append(&lbl);
            } else {
                let icon = icon_image(CrossPasteIcon::Person, 15);
                icon.set_hexpand(true);
                icon.set_halign(gtk4::Align::Center);
                icon.set_valign(gtk4::Align::Center);
                avatar.append(&icon);
            }
            account_btn.set_child(Some(&avatar));
            let ctrl = self.clone();
            account_btn.connect_clicked(move |_| {
                if ctrl.router.borrow().current_route() != MainWindowRoute::Account {
                    ctrl.navigate(MainWindowRoute::Account, None);
                }
            });
        } else {
            account_btn.set_sensitive(account_attached);
            account_btn.set_tooltip_text(Some(&self.translate("account_sign_in")));
            let icon = icon_image(CrossPasteIcon::AccountCircle, 20);
            icon.set_halign(gtk4::Align::Center);
            icon.set_valign(gtk4::Align::Center);
            account_btn.set_child(Some(&icon));
            let ctrl = self.clone();
            account_btn.connect_clicked(move |_| {
                ctrl.open_account_sign_in_modal();
            });
        }
        self.decoration_bar.append(&account_btn);

        // Notification Center bell button (matches Kotlin `MainWindow.kt`: disabled & hides dot
        // while Notification Center is open; primary-colored unread indicator dot).
        let has_saved = self
            .stores
            .notifications
            .borrow()
            .saved_notifications()
            .is_some_and(|s| s.has_saved_notifications);
        let notif_open = route == MainWindowRoute::NotificationCenter;

        let bell_btn = gtk4::Button::new();
        bell_btn.add_css_class("cp-main-icon-btn");
        bell_btn.set_valign(gtk4::Align::Start);
        bell_btn.set_margin_top(16);
        bell_btn.set_margin_end(4);
        bell_btn.set_sensitive(!notif_open);
        bell_btn.set_tooltip_text(Some(&self.translate("notification_center")));

        let bell_overlay = gtk4::Overlay::new();
        let bell_icon = icon_image(CrossPasteIcon::Notifications, 20);
        bell_icon.set_halign(gtk4::Align::Center);
        bell_icon.set_valign(gtk4::Align::Center);
        bell_overlay.set_child(Some(&bell_icon));
        if has_saved && !notif_open {
            let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            dot.add_css_class("cp-notif-badge-dot");
            dot.set_halign(gtk4::Align::End);
            dot.set_valign(gtk4::Align::Start);
            dot.set_margin_top(2);
            dot.set_margin_end(2);
            bell_overlay.add_overlay(&dot);
        }
        bell_btn.set_child(Some(&bell_overlay));
        {
            let ctrl = self.clone();
            bell_btn.connect_clicked(move |_| {
                if ctrl.router.borrow().current_route() != MainWindowRoute::NotificationCenter {
                    ctrl.navigate(MainWindowRoute::NotificationCenter, None);
                }
            });
        }
        self.decoration_bar.append(&bell_btn);

        // Always-on-top pin toggle button (`pinEndPadding = 8`)
        let pinned = self.always_on_top.get();
        let pin_btn = gtk4::Button::new();
        pin_btn.add_css_class("cp-main-icon-btn");
        if pinned {
            pin_btn.add_css_class("cp-pin-active");
        }
        pin_btn.set_valign(gtk4::Align::Start);
        pin_btn.set_margin_top(16);
        pin_btn.set_margin_end(8);
        pin_btn.set_tooltip_text(Some(&self.translate("always_on_top")));
        pin_btn.set_child(Some(&icon_image(
            if pinned {
                CrossPasteIcon::PushPinFilled
            } else {
                CrossPasteIcon::PushPin
            },
            20,
        )));
        {
            let ctrl = self.clone();
            pin_btn.connect_clicked(move |_| {
                let next = !ctrl.always_on_top.get();
                ctrl.always_on_top.set(next);
                ctrl.apply_x11_always_on_top();
                ctrl.render_decoration_bar();
            });
        }
        self.decoration_bar.append(&pin_btn);

        // Undecorated full-height close (hide) button (`48 × 64`, matches Kotlin `TitleBarCloseButton`)
        let close_btn = gtk4::Button::new();
        close_btn.add_css_class("cp-main-close-btn");
        close_btn.set_size_request(48, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        close_btn.set_valign(gtk4::Align::Fill);
        close_btn.set_tooltip_text(Some(&self.translate("hide_window")));
        close_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 20)));
        {
            let ctrl = self.clone();
            close_btn.connect_clicked(move |_| {
                ctrl.hide_window();
            });
        }
        self.decoration_bar.append(&close_btn);
    }

    pub(super) fn apply_x11_always_on_top(&self) {
        if self.display_server != DisplayServer::X11 {
            return;
        }
        let pid = std::process::id();
        let pinned = self.always_on_top.get();
        glib::idle_add_local_once(move || {
            x11_window::set_x11_always_on_top(MAIN_WINDOW_TITLE, pid, pinned);
        });
    }

    pub fn render_content(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.active_storage_stats_table.borrow_mut().take();
        self.active_storage_counters.borrow_mut().take();
        self.active_network_counters.borrow_mut().take();
        self.active_mcp_page.borrow_mut().take();
        self.extension_plugins_badge.borrow_mut().take();
        self.active_notification_center.borrow_mut().take();
        self.active_pairing_code_view.borrow_mut().take();
        self.active_transfer_bottom_bar.borrow_mut().take();
        self.active_export_chips.borrow_mut().take();
        clear_box(&self.content_container);
        clear_box(&self.content_bottom_bar_host);
        self.content_bottom_bar_host.set_visible(false);

        let route = self.router.borrow().current_route();
        let param = self
            .router
            .borrow()
            .current_parameter()
            .map(ToOwned::to_owned);

        let page: gtk4::Widget = match route {
            MainWindowRoute::Devices => devices_pages::build_devices_page(self),
            MainWindowRoute::DeviceDetail => {
                devices_pages::build_device_detail_page(self, param.as_deref().unwrap_or(""))
            }
            MainWindowRoute::NearbyDeviceDetail => {
                devices_pages::build_nearby_device_detail_page(self, param.as_deref().unwrap_or(""))
            }
            MainWindowRoute::PairingCode => devices_pages::build_pairing_code_page(self),
            MainWindowRoute::Settings => settings_pages::build_settings_overview_page(self),
            MainWindowRoute::AppearanceSettings => {
                settings_pages::build_appearance_settings_page(self)
            }
            MainWindowRoute::PasteboardSettings => {
                settings_pages::build_pasteboard_settings_page(self)
            }
            MainWindowRoute::SourceControl => settings_pages::build_source_control_page(self),
            MainWindowRoute::NetworkSettings => settings_pages::build_network_settings_page(self),
            MainWindowRoute::StorageSettings => settings_pages::build_storage_settings_page(self),
            MainWindowRoute::ShortcutKeys => secondary_pages::build_shortcuts_page(self),
            MainWindowRoute::Extension => secondary_pages::build_extension_overview_page(self),
            MainWindowRoute::McpSettings => {
                let (widget, handle) = secondary_pages::build_mcp_settings_page(self);
                *self.active_mcp_page.borrow_mut() = handle;
                widget
            }
            MainWindowRoute::OcrSettings => secondary_pages::build_ocr_settings_page(self),
            MainWindowRoute::CliTool => secondary_pages::build_cli_tool_page(self),
            MainWindowRoute::Plugins => secondary_pages::build_plugins_page(self),
            MainWindowRoute::ImportData => {
                let (body, bottom_bar, handle) = transfer_pages::build_import_page(self);
                self.content_bottom_bar_host.append(&bottom_bar);
                self.content_bottom_bar_host.set_visible(true);
                *self.active_transfer_bottom_bar.borrow_mut() = Some(handle);
                body
            }
            MainWindowRoute::ExportData => {
                let (body, bottom_bar, handle, chips_handle) =
                    transfer_pages::build_export_page(self);
                self.content_bottom_bar_host.append(&bottom_bar);
                self.content_bottom_bar_host.set_visible(true);
                *self.active_transfer_bottom_bar.borrow_mut() = Some(handle);
                *self.active_export_chips.borrow_mut() = Some(chips_handle);
                body
            }
            MainWindowRoute::NotificationCenter => {
                let (widget, handle) = secondary_pages::build_notification_center_page(self);
                *self.active_notification_center.borrow_mut() = handle;
                widget
            }
            MainWindowRoute::Account => secondary_pages::build_account_page(self),
            MainWindowRoute::ChangeLog => secondary_pages::build_changelog_page(self),
            MainWindowRoute::About => secondary_pages::build_about_page(self),
            MainWindowRoute::Share => secondary_pages::build_share_page(self),
        };

        self.content_container.append(&page);

        // Floating `+ Add Device Manually` button is pinned bottom-right only on Devices root page.
        clear_box(&self.content_fab_host);
        if route == MainWindowRoute::Devices && self.stores.devices.borrow().snapshot().is_some() {
            self.content_fab_host
                .append(&devices_pages::build_add_device_fab(self));
            self.content_fab_host.set_visible(true);
        } else {
            self.content_fab_host.set_visible(false);
        }
    }

    pub fn paired_device(&self, app_instance_id: &str) -> Option<PairedDeviceViewModel> {
        self.stores.devices.borrow().paired_device(app_instance_id)
    }

    pub fn nearby_device(&self, app_instance_id: &str) -> Option<NearbyDeviceViewModel> {
        self.stores.devices.borrow().nearby_device(app_instance_id)
    }

    pub fn is_device_connecting_visual(&self, dev: &PairedDeviceViewModel) -> bool {
        dev.connect_state == DeviceConnectState::Connecting
            || self
                .stores
                .devices
                .borrow()
                .is_manual_refreshing(&dev.app_instance_id)
    }

    pub fn is_add_device_busy(&self) -> bool {
        self.in_flight_add_device_seq.get() == Some(self.add_device_dialog_seq.get())
            && self.active_devices_dialog.borrow().as_ref() == Some(&ActiveDevicesDialog::AddDevice)
    }

    pub fn open_devices_dialog(self: &Rc<Self>, dialog: ActiveDevicesDialog) {
        if matches!(dialog, ActiveDevicesDialog::AddDevice) {
            self.add_device_dialog_seq
                .set(self.add_device_dialog_seq.get().wrapping_add(1));
            self.in_flight_add_device_seq.set(None);
        }
        *self.active_devices_dialog.borrow_mut() = Some(dialog);
        self.render_devices_modal();
    }

    pub fn close_devices_dialog(self: &Rc<Self>) {
        *self.active_devices_dialog.borrow_mut() = None;
        self.render_devices_modal();
    }

    pub(super) fn set_devices_modal_visible(self: &Rc<Self>, is_open: bool) {
        let was_open = self.devices_modal_open.replace(is_open);
        if is_open && !was_open {
            if let Some(focused) = gtk4::prelude::RootExt::focus(&self.window)
                && !focused.is_ancestor(&self.devices_modal_host)
            {
                *self.previously_focused_widget.borrow_mut() = Some(focused.downgrade());
            } else {
                *self.previously_focused_widget.borrow_mut() = None;
            }
            self.main_row.set_can_focus(false);
            self.main_row.set_can_target(false);
            self.devices_modal_host.set_visible(true);
        } else if !is_open && was_open {
            self.devices_modal_host.set_visible(false);
            self.main_row.set_can_focus(true);
            self.main_row.set_can_target(true);
            if let Some(prev_weak) = self.previously_focused_widget.borrow_mut().take() {
                let ctrl_weak = Rc::downgrade(self);
                glib::idle_add_local_once(move || {
                    if let Some(ctrl) = ctrl_weak.upgrade()
                        && !ctrl.devices_modal_open.get()
                        && let Some(prev) = prev_weak.upgrade()
                        && prev.is_visible()
                        && prev.is_sensitive()
                        && prev.is_focusable()
                    {
                        prev.grab_focus();
                    }
                });
            }
        } else {
            self.devices_modal_host.set_visible(is_open);
        }
    }

    pub fn open_app_modal(self: &Rc<Self>, modal: ActiveAppModal) {
        self.run_app_modal_cleanup();
        self.app_modal_seq
            .set(self.app_modal_seq.get().wrapping_add(1));
        *self.active_app_modal.borrow_mut() = Some(modal);
        self.render_devices_modal();
    }

    pub fn close_app_modal(self: &Rc<Self>) {
        self.run_app_modal_cleanup();
        self.active_set_shortcut_modal.borrow_mut().take();
        self.active_account_sign_in_modal.borrow_mut().take();
        *self.active_app_modal.borrow_mut() = None;
        self.rendered_app_modal_seq.set(None);
        self.render_devices_modal();
    }

    pub fn open_confirm_modal(
        self: &Rc<Self>,
        title: String,
        body: String,
        cancel_label: String,
        confirm_label: String,
        destructive: bool,
        on_confirm: Rc<dyn Fn()>,
    ) {
        self.open_app_modal(ActiveAppModal::Confirm(PendingConfirmModal {
            title,
            body,
            cancel_label,
            confirm_label,
            destructive,
            on_confirm,
        }));
    }

    pub(super) fn set_app_modal_cleanup(&self, cleanup: Option<Rc<dyn Fn()>>) {
        *self.app_modal_cleanup.borrow_mut() = cleanup;
    }

    pub(super) fn run_app_modal_cleanup(&self) {
        if let Some(cb) = self.app_modal_cleanup.borrow_mut().take() {
            cb();
        }
    }

    pub(super) fn handle_devices_modal_backdrop_click(self: &Rc<Self>) {
        if let Some(modal) = self.active_pairing_modal.borrow().clone() {
            modal.cancel_pairing(self);
            return;
        }
        if !self.is_add_device_busy() && self.active_devices_dialog.borrow().is_some() {
            self.close_devices_dialog();
            return;
        }
        let app_modal = self.active_app_modal.borrow().clone();
        if let Some(modal) = app_modal {
            match modal {
                ActiveAppModal::AccountSignIn => self.close_account_sign_in_modal(),
                ActiveAppModal::AccountRemovedNotice => self.dismiss_account_removed_notice(),
                _ => self.close_app_modal(),
            }
        }
    }

    pub(super) fn teardown_pairing_modal(&self, cancel_active: bool) {
        if let Some(modal) = self.active_pairing_modal.borrow_mut().take() {
            modal.dispose(self, cancel_active);
        }
    }

    pub(super) fn rebuild_devices_modal_for_appearance(self: &Rc<Self>) {
        // Never tear down an open Pairing v3 input, SetShortcut capture modal, or busy AddDevice dialog.
        // Still reconcile an existing pairing modal against the latest snapshot so an obsolete
        // modal whose device is no longer unverified is torn down on reopen.
        if let Some(modal) = self.active_pairing_modal.borrow().clone() {
            let matching_unverified = self
                .stores
                .devices
                .borrow()
                .snapshot()
                .and_then(|s| s.unverified_device.clone())
                .filter(|dev| dev.app_instance_id == modal.peer_app_instance_id);
            if let Some(unverified) = matching_unverified {
                modal.update_from_snapshot(self, unverified);
                return;
            }
        }
        if self.is_add_device_busy() {
            return;
        }
        if matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::SetShortcut { .. })
        ) {
            return;
        }
        *self.rendered_devices_dialog.borrow_mut() = None;
        self.rendered_app_modal_seq.set(None);
        self.render_devices_modal();
    }

    pub fn render_devices_modal(self: &Rc<Self>) {
        let unverified = self
            .stores
            .devices
            .borrow()
            .snapshot()
            .and_then(|s| s.unverified_device.clone());

        if let Some(dev) = unverified {
            // Preserve `active_devices_dialog` behind unverified overlay so an in-flight AddDevice
            // completion can still cleanly dismiss itself.
            *self.rendered_devices_dialog.borrow_mut() = None;
            self.rendered_app_modal_seq.set(None);
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            *self.active_add_device_modal.borrow_mut() = None;

            let existing = self.active_pairing_modal.borrow().clone();
            if let Some(modal) = existing
                && modal.peer_app_instance_id == dev.app_instance_id
            {
                modal.update_from_snapshot(self, dev);
                self.set_devices_modal_visible(true);
                self.render_crossmouse_notice();
                return;
            }

            self.teardown_pairing_modal(true);
            clear_box(&self.devices_modal_host);
            let (widget, modal) = devices_pages::build_pairing_v3_trust_modal(self, &dev);
            self.devices_modal_host.append(&widget);
            *self.active_pairing_modal.borrow_mut() = Some(modal);
            self.set_devices_modal_visible(true);
            self.render_crossmouse_notice();
            return;
        }

        // Unverified device cleared: tear down pairing modal cleanly.
        self.teardown_pairing_modal(true);

        if let Some(dialog) = self.active_devices_dialog.borrow().clone() {
            self.rendered_app_modal_seq.set(None);
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            if self.rendered_devices_dialog.borrow().as_ref() == Some(&dialog)
                && self.devices_modal_host.first_child().is_some()
            {
                self.set_devices_modal_visible(true);
                self.render_crossmouse_notice();
                return;
            }

            *self.rendered_devices_dialog.borrow_mut() = Some(dialog.clone());
            *self.active_add_device_modal.borrow_mut() = None;
            clear_box(&self.devices_modal_host);

            let card_widget = match dialog {
                ActiveDevicesDialog::CurrentDevice => {
                    let Some(local) = self
                        .stores
                        .devices
                        .borrow()
                        .snapshot()
                        .map(|s| s.local_device.clone())
                    else {
                        self.set_devices_modal_visible(false);
                        self.render_crossmouse_notice();
                        return;
                    };
                    devices_pages::build_current_device_modal(self, &local)
                }
                ActiveDevicesDialog::AddDevice => {
                    let (w, handle) = devices_pages::build_add_device_modal(self);
                    *self.active_add_device_modal.borrow_mut() = Some(handle);
                    w
                }
                ActiveDevicesDialog::EditNote(ref dev) => {
                    devices_pages::build_edit_note_modal(self, dev)
                }
                ActiveDevicesDialog::RemoveDevice(ref dev) => {
                    devices_pages::build_remove_device_modal(self, dev)
                }
            };

            self.devices_modal_host.append(&card_widget);
            self.set_devices_modal_visible(true);
            self.render_crossmouse_notice();
            return;
        }

        *self.rendered_devices_dialog.borrow_mut() = None;
        *self.active_add_device_modal.borrow_mut() = None;

        let app_modal = self.active_app_modal.borrow().clone();
        if let Some(app_modal) = app_modal {
            let seq = self.app_modal_seq.get();
            if self.rendered_app_modal_seq.get() == Some(seq)
                && self.devices_modal_host.first_child().is_some()
            {
                self.set_devices_modal_visible(true);
                self.render_crossmouse_notice();
                return;
            }

            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            self.active_account_sign_in_modal.borrow_mut().take();
            self.rendered_app_modal_seq.set(Some(seq));
            clear_box(&self.devices_modal_host);

            let (card_widget, cleanup): (gtk4::Widget, Option<Rc<dyn Fn()>>) = match app_modal {
                ActiveAppModal::EnablePlugin(plugin) => (
                    secondary_pages::build_enable_plugin_consent_modal(self, &plugin),
                    None,
                ),
                ActiveAppModal::UninstallOfficialPlugin(official) => (
                    secondary_pages::build_uninstall_official_plugin_modal(self, &official),
                    None,
                ),
                ActiveAppModal::ClearSavedNotifications => {
                    (secondary_pages::build_clear_notifications_modal(self), None)
                }
                ActiveAppModal::SetShortcut { action } => {
                    let (widget, cleanup, handle) =
                        secondary_pages::build_set_shortcut_modal(self, action, seq);
                    *self.active_set_shortcut_modal.borrow_mut() = Some(handle);
                    (widget, Some(cleanup))
                }
                ActiveAppModal::WaylandCliShortcut {
                    action,
                    portal_active,
                } => (
                    secondary_pages::build_wayland_cli_shortcut_modal(self, action, portal_active),
                    None,
                ),
                ActiveAppModal::ExcludeAppPicker => {
                    (settings_pages::build_exclude_app_picker_modal(self), None)
                }
                ActiveAppModal::AccountSignIn => {
                    let (widget, handle) = secondary_pages::build_account_sign_in_modal(self);
                    *self.active_account_sign_in_modal.borrow_mut() = Some(handle);
                    (widget, None)
                }
                ActiveAppModal::AccountRemovedNotice => (
                    secondary_pages::build_account_removed_notice_modal(self),
                    None,
                ),
                ActiveAppModal::Confirm(pending) => {
                    (widgets::build_in_window_confirm_modal(self, pending), None)
                }
            };
            self.set_app_modal_cleanup(cleanup);
            self.devices_modal_host.append(&card_widget);
            self.set_devices_modal_visible(true);
            self.render_crossmouse_notice();
            return;
        }

        self.run_app_modal_cleanup();
        self.active_set_shortcut_modal.borrow_mut().take();
        self.active_account_sign_in_modal.borrow_mut().take();
        self.rendered_app_modal_seq.set(None);

        clear_box(&self.devices_modal_host);
        self.set_devices_modal_visible(false);
        self.render_crossmouse_notice();
    }

    pub fn render_crossmouse_notice(self: &Rc<Self>) {
        use crosspaste_ui_core::CrossMousePromoKind;
        let deferred = !self.window.is_visible()
            || self.devices_modal_open.get()
            || self.token_overlay_host.is_visible()
            || self.toast_stack.first_child().is_some();
        let promo = self.stores.plugins.borrow().crossmouse_promo().clone();
        let should_show = !deferred
            && promo.show_main_window_notice
            && promo.notice_kind != CrossMousePromoKind::None;

        clear_box(&self.crossmouse_notice_host);
        if should_show {
            let card = secondary_pages::build_crossmouse_top_notice(
                self,
                promo.notice_kind,
                promo.crossmouse_bundled,
            );
            self.crossmouse_notice_host.append(&card);
            self.crossmouse_notice_host.set_visible(true);
        } else {
            self.crossmouse_notice_host.set_visible(false);
        }
    }

    pub fn render_token_overlay(self: &Rc<Self>) {
        let locale = self.stores.locale.borrow().locale_code().to_owned();
        let visible = self
            .stores
            .devices
            .borrow()
            .snapshot()
            .map(|s| PairingTokenCardLogic::visible_token_card_sessions(&s.pairing_sessions))
            .unwrap_or_default();

        if visible.is_empty() {
            clear_box(&self.token_overlay_host);
            *self.active_token_popup.borrow_mut() = None;
            self.token_overlay_host.set_visible(false);
            self.render_crossmouse_notice();
            return;
        }

        let signature = devices_pages::token_popup_signature(&visible, &locale);
        if let Some(active) = self.active_token_popup.borrow().as_ref()
            && active.signature == signature
        {
            active.update_countdowns(self);
            self.token_overlay_host.set_visible(true);
            self.render_crossmouse_notice();
            return;
        }

        clear_box(&self.token_overlay_host);
        let (widget, active) = devices_pages::build_token_popup_stack(self, &visible, signature);
        let has_pin = active.has_any_active_pin();
        self.token_overlay_host.append(&widget);
        *self.active_token_popup.borrow_mut() = Some(active);
        self.token_overlay_host.set_visible(true);
        self.render_crossmouse_notice();
        if has_pin {
            self.ensure_pairing_countdown_timer();
        }
    }

    pub(super) fn refresh_token_overlay_countdown(&self) {
        if let Some(active) = self.active_token_popup.borrow().as_ref() {
            active.update_countdowns(self);
        }
    }
}

fn build_sidebar_button(
    label: &str,
    icon: CrossPasteIcon,
    selected: bool,
    compact: bool,
    show_badge: bool,
    is_quit: bool,
    on_click: Box<dyn Fn()>,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-sidebar-item");
    if compact {
        btn.add_css_class("cp-compact");
    }
    if selected {
        btn.add_css_class("cp-active");
    }
    if is_quit {
        btn.add_css_class("cp-quit");
    }

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.set_valign(gtk4::Align::Center);

    let icon_px = if compact { 16 } else { 18 };
    let img = icon_image(icon, icon_px);
    if show_badge {
        let ov = gtk4::Overlay::new();
        ov.set_halign(gtk4::Align::Center);
        ov.set_valign(gtk4::Align::Center);
        ov.set_child(Some(&img));
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.add_css_class("cp-badge-dot");
        dot.add_css_class("cp-sidebar-badge-dot");
        dot.set_halign(gtk4::Align::End);
        dot.set_valign(gtk4::Align::Start);
        dot.set_can_target(false);
        ov.add_overlay(&dot);
        row.append(&ov);
    } else {
        row.append(&img);
    }

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    row.append(&lbl);

    btn.set_child(Some(&row));
    btn.connect_clicked(move |_| on_click());
    btn
}
