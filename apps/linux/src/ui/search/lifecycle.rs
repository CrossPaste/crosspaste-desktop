//! Window visibility, focus-loss grace timer, X11/Wayland geometry and docking,
//! dialog/bubble window management, tray labels, update checks, and shutdown for [`ShellController`].

use super::*;

impl ShellController {
    fn begin_focus_session(&self) -> u64 {
        if let Some(src) = self.focus_grace_source.borrow_mut().take() {
            src.remove();
        }
        let next_id = self.focus_session_id.get().wrapping_add(1).max(1);
        self.focus_session_id.set(next_id);
        self.ignore_focus_loss.set(true);
        self.gained_focus_in_session.set(false);
        self.focus_loss_check_scheduled.set(false);
        self.last_focus_loss_hide_at.set(None);
        next_id
    }

    pub(super) fn reset_focus_session(&self) {
        if let Some(src) = self.focus_grace_source.borrow_mut().take() {
            src.remove();
        }
        let next_id = self.focus_session_id.get().wrapping_add(1).max(1);
        self.focus_session_id.set(next_id);
        self.ignore_focus_loss.set(false);
        self.gained_focus_in_session.set(false);
        self.focus_loss_check_scheduled.set(false);
        self.last_focus_loss_hide_at.set(None);
    }

    fn arm_focus_grace_timer(self: &Rc<Self>, session_id: u64) {
        if self.window.is_active() {
            self.on_search_window_focus_gained();
            return;
        }
        let shell_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local_once(
            Duration::from_millis(SEARCH_FOCUS_STARTUP_GRACE_MS),
            move || {
                let Some(shell) = shell_weak.upgrade() else {
                    return;
                };
                if shell.focus_session_id.get() != session_id {
                    return;
                }
                shell.focus_grace_source.borrow_mut().take();
                shell.ignore_focus_loss.set(false);
                if shell.gained_focus_in_session.get() && !shell.window.is_active() {
                    shell.schedule_focus_loss_check(session_id);
                }
            },
        );
        *self.focus_grace_source.borrow_mut() = Some(src);
    }

    pub(super) fn on_search_window_focus_gained(&self) {
        if !self.window_visible.get() || self.height_preview_override.get().is_some() {
            return;
        }
        self.gained_focus_in_session.set(true);
        self.ignore_focus_loss.set(false);
        if let Some(src) = self.focus_grace_source.borrow_mut().take() {
            src.remove();
        }
    }

    pub(super) fn on_search_window_focus_lost(self: &Rc<Self>) {
        if !self.window_visible.get() || self.ignore_focus_loss.get() {
            return;
        }
        let session_id = self.focus_session_id.get();
        self.schedule_focus_loss_check(session_id);
    }

    fn schedule_focus_loss_check(self: &Rc<Self>, session_id: u64) {
        if self.focus_loss_check_scheduled.replace(true) {
            return;
        }
        let shell_weak = Rc::downgrade(self);
        // Defer one main-loop turn so queued GTK/GDK focus transitions (e.g. opening a child
        // dialog, popover, or transient WM focus bounce) settle before deciding to hide.
        glib::idle_add_local_once(move || {
            let Some(shell) = shell_weak.upgrade() else {
                return;
            };
            shell.focus_loss_check_scheduled.set(false);
            let ctx = SearchFocusLossContext {
                session_matches: shell.focus_session_id.get() == session_id,
                window_visible: shell.window_visible.get() && shell.window.is_visible(),
                window_is_active: shell.window.is_active(),
                ignore_focus_loss: shell.ignore_focus_loss.get(),
                is_height_preview: shell.height_preview_override.get().is_some(),
                keep_alive_when_hidden: shell.should_keep_alive_when_search_hides(),
                has_detail_dialog: shell.detail_dialog.borrow().is_some(),
                has_bubble_editor: shell.bubble_editor.borrow().is_some(),
                has_open_popover: shell.top_bar.has_open_popover()
                    || shell.card_strip.has_open_popover(),
                is_card_drag_active: shell.card_strip.is_drag_active(),
                is_tag_drag_active: shell.top_bar.is_tag_drag_active(),
            };
            let should_dismiss = should_dismiss_search_window_on_focus_loss(ctx);
            debug!(
                ?ctx,
                should_dismiss, "Evaluated Search Window focus-loss auto-hide"
            );
            if should_dismiss {
                shell.close_or_hide_window();
                shell.last_focus_loss_hide_at.set(Some(Instant::now()));
            }
        });
    }

    pub(super) fn restore_focus_after_child_dialog_closed(self: &Rc<Self>) {
        let shell_weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(shell) = shell_weak.upgrade() else {
                return;
            };
            if !shell.window_visible.get()
                || !shell.window.is_visible()
                || shell.height_preview_override.get().is_some()
                || shell.detail_dialog.borrow().is_some()
                || shell.bubble_editor.borrow().is_some()
            {
                return;
            }
            if !shell.window.is_active() {
                let session_id = shell.begin_focus_session();
                shell.window.present();
                if shell.capabilities.display_server == DisplayServer::X11 {
                    x11_window::raise_x11_window("CrossPaste Search", std::process::id(), true);
                }
                shell.arm_focus_grace_timer(session_id);
            }
        });
    }

    pub(super) fn set_window_visible(&self, visible: bool) {
        self.window_visible.set(visible);
        self.card_strip.set_window_visible(visible);
        if !visible && let Some(root) = self.window.child() {
            root.remove_css_class("cp-search-slide-in");
        }
    }

    pub(super) fn present(self: &Rc<Self>) {
        let was_visible = self.window.is_visible();
        let supports_transparent = bootstrap::sync_composited_window_class(&self.window);
        self.capture_prev_target_window();
        self.apply_window_size();
        self.set_window_visible(true);
        if let Some(root) = self.window.child() {
            root.remove_css_class("cp-search-slide-in");
            let enable_animation = self
                .stores
                .settings
                .borrow()
                .snapshot()
                .map_or(self.initial_enable_search_window_animation, |s| {
                    s.enable_search_window_animation
                });
            let system_animations =
                gtk4::Settings::default().is_none_or(|s| s.is_gtk_enable_animations());
            if !was_visible && supports_transparent && enable_animation && system_animations {
                root.add_css_class("cp-search-slide-in");
            }
        }
        self.render_epoch
            .set(self.render_epoch.get().wrapping_add(1));
        let focus_session_id = self.begin_focus_session();
        self.set_ctrl_held(false);

        // Kotlin parity: on window open, clear search query, reset scroll to index 0, select index 0.
        self.top_bar.reset_composing();
        self.top_bar.set_search_text_silently("");
        self.top_bar.close_popovers();
        self.card_strip.close_context_menu();
        self.top_bar.cancel_tag_editing();
        self.store.borrow_mut().reset_for_window_open();
        self.top_bar.set_active_kind(None);
        let tags = self.tags.borrow().clone();
        self.top_bar.set_tags(tags, None);
        self.card_strip.scroll_to_start();
        self.card_strip.reset_scrollbar_visibility();

        if wayland_layer_shell::is_layer_window(&self.window) {
            wayland_layer_shell::set_keyboard_mode(
                &self.window,
                wayland_layer_shell::interactive_keyboard_mode(),
            );
        }
        self.window.present();
        self.schedule_x11_bottom_dock();
        self.set_focus_zone(FocusZone::SearchInput, false);
        self.arm_focus_grace_timer(focus_session_id);

        if !self.capabilities.background_capture.is_available()
            && !self.shown_limited_capture_toast.replace(true)
        {
            self.show_toast(
                self.capabilities.background_capture.reason(),
                None,
                NotificationMessageType::Warning,
                5_000,
            );
        }

        // Refresh relative timestamps without republishing history.
        if !self.store.borrow().items().is_empty() {
            self.render_history();
        }
    }

    pub(super) fn apply_window_size(&self) {
        self.cached_search_geometry.set(None);
        let mon = active_monitor_geometry(self.capabilities.display_server);
        let bounds = self
            .metrics
            .get()
            .bottom_docked_bounds(mon.x, mon.y, mon.width, mon.height);
        if wayland_layer_shell::is_layer_window(&self.window) {
            // Left+Right anchors let the compositor stretch width across the active output;
            // setting default_height + min height controls the vertical dock height cleanly.
            self.window.set_default_size(0, bounds.height);
            self.window.set_size_request(-1, bounds.height);
        } else {
            self.window.set_default_size(bounds.width, bounds.height);
            self.window
                .set_size_request(bounds.width.min(840), bounds.height);
        }
        self.schedule_x11_bottom_dock();
    }

    pub(super) fn schedule_x11_bottom_dock(&self) {
        if self.capabilities.display_server != DisplayServer::X11 {
            return;
        }
        let mut mon = active_monitor_geometry(DisplayServer::X11);
        if let Some(workarea) = x11_window::query_x11_workarea() {
            mon = mon.intersect_x11_workarea(workarea);
        }
        let metrics = self.metrics.get();
        let pid = std::process::id();
        let dock_once = move |win_weak: &glib::WeakRef<gtk4::ApplicationWindow>| {
            let effective_min_h = win_weak
                .upgrade()
                .map(|w| {
                    let (min_h, nat_h, _, _) = w.measure(gtk4::Orientation::Vertical, -1);
                    let actual_h = w.height();
                    if actual_h > 0 && actual_h <= min_h.max(nat_h) {
                        min_h.max(actual_h)
                    } else {
                        min_h
                    }
                })
                .unwrap_or(0);
            let bounds = mon.bottom_docked_x11_bounds(metrics, effective_min_h);
            x11_window::dock_x11_window("CrossPaste Search", pid, bounds);
        };
        let win_idle = self.window.downgrade();
        let win_delay = self.window.downgrade();
        // Run once on idle after GTK submits map/resize, then once more after 30 ms to survive
        // reparenting window managers (e.g. Openbox/KWin) that reposition newly mapped windows.
        glib::idle_add_local_once(move || {
            dock_once(&win_idle);
        });
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            dock_once(&win_delay);
        });
    }

    pub(super) fn next_dialog_id(&self) -> u64 {
        self.bubble_editor_store.borrow_mut().allocate_dialog_id()
    }

    /// Closes any tracked detail dialog, color picker, or Bubble Editor safely: releases `RefCell`
    /// borrows BEFORE calling `Window::close()`, since GTK synchronously emits `close-request`.
    pub(super) fn close_detail_dialog(&self) -> bool {
        let prev_dlg = self.detail_dialog.borrow_mut().take();
        let prev_bubble = self.bubble_editor.borrow_mut().take();
        self.bubble_editor_store.borrow_mut().close();
        self.modal_barrier.set_visible(false);
        let mut closed_any = false;
        if let Some((_, dlg)) = prev_dlg {
            dlg.close();
            closed_any = true;
        }
        if let Some(bubble) = prev_bubble {
            bubble.close();
            closed_any = true;
        }
        closed_any
    }

    /// Closes the tracked detail/edit/color dialog or Bubble Editor only if it matches `dialog_id`.
    pub(super) fn close_detail_dialog_if_id(&self, dialog_id: u64) {
        let to_close_dlg = {
            let mut slot = self.detail_dialog.borrow_mut();
            if slot
                .as_ref()
                .is_some_and(|(cur_id, _)| *cur_id == dialog_id)
            {
                slot.take().map(|(_, dlg)| dlg)
            } else {
                None
            }
        };
        if let Some(dlg) = to_close_dlg {
            dlg.close();
        }
        let to_close_bubble = {
            let mut slot = self.bubble_editor.borrow_mut();
            if slot.as_ref().is_some_and(|b| b.dialog_id == dialog_id) {
                slot.take()
            } else {
                None
            }
        };
        self.bubble_editor_store
            .borrow_mut()
            .close_if_matches(dialog_id);
        if let Some(bubble) = to_close_bubble {
            self.modal_barrier.set_visible(false);
            bubble.close();
        }
    }

    pub(super) fn request_bubble_attention(&self) {
        if let Some(bubble) = self.bubble_editor.borrow().as_ref().cloned() {
            bubble.request_attention();
        }
    }

    pub(super) fn reposition_bubble_editor(&self) {
        let Some(bubble) = self.bubble_editor.borrow().as_ref().cloned() else {
            return;
        };
        let geom = self.current_search_window_geometry();
        self.cached_search_geometry.set(Some(geom));
        let (search_bounds, usable_top, _) = geom;
        let item_center_x = self.card_strip.card_center_x_in_viewport(bubble.paste_id);
        bubble.update_anchor(search_bounds, item_center_x, usable_top);
    }

    /// Lightweight scroll-time bubble repositioning reusing the cached Search Window geometry so
    /// horizontal scrolling never executes synchronous X11 round-trips per scroll frame.
    pub(super) fn reposition_bubble_editor_cached(&self) {
        let Some(bubble) = self.bubble_editor.borrow().as_ref().cloned() else {
            return;
        };
        let geom = self.cached_search_geometry.get().unwrap_or_else(|| {
            let fresh = self.current_search_window_geometry();
            self.cached_search_geometry.set(Some(fresh));
            fresh
        });
        let (search_bounds, usable_top, _) = geom;
        let item_center_x = self.card_strip.card_center_x_in_viewport(bubble.paste_id);
        bubble.update_anchor(search_bounds, item_center_x, usable_top);
    }

    pub(super) fn current_search_window_geometry(&self) -> (WindowBounds, Option<i32>, i32) {
        let mon = self
            .window
            .surface()
            .and_then(|s| gdk::Display::default()?.monitor_at_surface(&s))
            .and_then(|m| {
                let g = m.geometry();
                (g.width() > 0 && g.height() > 0).then_some(MonitorGeometry {
                    x: g.x(),
                    y: g.y(),
                    width: g.width(),
                    height: g.height(),
                    scale_factor: m.scale_factor().max(1),
                })
            })
            .unwrap_or_else(|| active_monitor_geometry(self.capabilities.display_server));
        let scale = mon.scale_factor.max(1);
        let fallback = self
            .metrics
            .get()
            .bottom_docked_bounds(mon.x, mon.y, mon.width, mon.height);
        let bounds = if self.capabilities.display_server == DisplayServer::X11 {
            x11_window::query_x11_window_bounds("CrossPaste Search", std::process::id())
                .map(|phys| WindowBounds {
                    x: phys.x / scale,
                    y: phys.y / scale,
                    width: (phys.width / scale).max(1),
                    height: (phys.height / scale).max(1),
                })
                .unwrap_or(fallback)
        } else {
            fallback
        };
        (bounds, Some(mon.y), scale)
    }

    pub(super) fn should_keep_alive_when_search_hides(&self) -> bool {
        self.hold_guard.borrow().is_some()
            || self
                .main_window
                .borrow()
                .as_ref()
                .is_some_and(|mw| mw.window.is_visible())
            || self
                .paste_panel
                .borrow()
                .as_ref()
                .is_some_and(|pp| pp.is_any_window_visible())
    }

    pub(super) fn shutdown_system_services(&self) {
        if let Some(svc) = self.hotkey_service.borrow_mut().take() {
            svc.shutdown();
        }
        if let Some(mut kde) = self.kde_shortcuts.borrow_mut().take() {
            kde.stop();
        }
        if let Some(mut ws) = self.wayland_shortcuts.borrow_mut().take() {
            ws.stop();
        }
        self.paste_controller.close_portal();
        if let Some(mon) = self.network_monitor.borrow_mut().take() {
            mon.stop();
        }
        if let Some(mut portal_theme) = self.portal_color_scheme.borrow_mut().take() {
            portal_theme.shutdown();
        }
        if let Some(src) = self.update_startup_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.update_periodic_source.borrow_mut().take() {
            src.remove();
        }
        self.reset_focus_session();
    }

    fn capture_prev_target_window(&self) {
        if self.window.is_visible() {
            return;
        }
        let require_x_focus = self.capabilities.display_server == DisplayServer::Wayland;
        let active = x11_window::query_active_x11_window(require_x_focus, std::process::id());
        let app_name = active.as_ref().map(|w| w.class_name.clone());
        *self.prev_target_window.borrow_mut() = active;
        self.top_bar.set_prev_app_name(app_name.as_deref());
    }

    pub(super) fn play_sound(&self, effect: SoundEffect) {
        let enabled = self
            .stores
            .settings
            .borrow()
            .snapshot()
            .is_some_and(|s| s.enable_sound_effect);
        play_sound_if_enabled(enabled, effect);
    }

    pub(super) fn shutdown_floating_windows(&self) {
        self.close_detail_dialog();
        if let Some(panel) = self.paste_panel.borrow_mut().take() {
            panel.shutdown();
        }
    }

    pub(super) fn reopen_window(self: &Rc<Self>) {
        self.present();
        if self.shell_coordinator.is_host_running() {
            if !self.store.borrow().is_attached() {
                self.attach_history();
            }
            self.spawn_refresh_tags();
        }
    }

    pub(super) fn reopen_window_with_token(self: &Rc<Self>, activation_token: Option<String>) {
        if let Some(token) = activation_token {
            self.window.set_startup_id(&token);
        }
        self.reopen_window();
        if self.capabilities.display_server == DisplayServer::X11 {
            let pid = std::process::id();
            glib::idle_add_local_once(move || {
                x11_window::raise_x11_window("CrossPaste Search", pid, true);
            });
        }
    }

    pub(super) fn toggle_window(self: &Rc<Self>, activation_token: Option<String>) {
        if self.window.is_visible() {
            self.close_or_hide_window_returning_focus(true);
        } else {
            self.reopen_window_with_token(activation_token);
        }
    }

    pub(super) fn shutdown_tray(&self) {
        if let Some(handle) = self.tray_handle.borrow_mut().take() {
            handle.shutdown();
        }
    }

    pub(super) fn teardown_hidden_search_state(&self) {
        self.media_worker.bump_generation();
        self.card_strip.clear_cards();
        self.store.borrow_mut().detach_and_clear();
        self.media_cache.borrow_mut().clear_transient();
        self.large_rtf_generation
            .set(self.large_rtf_generation.get().wrapping_add(1));
        self.large_rtf_in_flight.borrow_mut().clear();
        clear_rich_text_doc_cache();
        self.shell_coordinator.reclaim_idle_memory();
    }

    pub(super) fn close_or_hide_window(&self) {
        self.close_or_hide_window_returning_focus(false);
    }

    pub(super) fn close_or_hide_window_returning_focus(&self, return_focus: bool) {
        let prev = self.prev_target_window.borrow().clone();
        self.set_window_visible(false);
        self.reset_focus_session();
        self.set_ctrl_held(false);
        self.top_bar.reset_composing();
        self.top_bar.close_popovers();
        self.card_strip.close_context_menu();
        self.close_detail_dialog();
        self.teardown_hidden_search_state();
        let keep_alive = self.should_keep_alive_when_search_hides();
        if wayland_layer_shell::is_layer_window(&self.window) {
            wayland_layer_shell::set_keyboard_mode(
                &self.window,
                wayland_layer_shell::KeyboardMode::None,
            );
        }
        if keep_alive {
            self.window.set_visible(false);
        } else {
            self.window.close();
        }
        if return_focus
            && let Some(target) = prev
            && self.capabilities.display_server == DisplayServer::X11
        {
            x11_window::return_focus_to_x11_window(target.window);
        }
    }

    pub(super) fn open_main_window_from_search(&self, route: MainWindowRoute) {
        self.open_main_window(route, MainWindowTrigger::User, None);
        self.close_or_hide_window();
    }

    pub(super) fn open_main_window(
        &self,
        route: MainWindowRoute,
        trigger: MainWindowTrigger,
        activation_token: Option<String>,
    ) {
        if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
            mw.show_route(route, trigger, activation_token);
        }
    }

    pub(super) fn build_tray_labels(&self) -> tray::TrayLabels {
        tray::TrayLabels {
            open_search_window: self.translate("open_search_window"),
            devices: self.translate("devices"),
            settings: self.translate("settings"),
            extension: self.translate("extension"),
            shortcut_keys: self.translate("shortcut_keys"),
            about: self.translate("about"),
            check_for_updates: self.translate("check_for_updates"),
            faq: self.translate("faq"),
            quit: self.translate("quit"),
        }
    }

    pub(super) fn preview_search_window_height(self: &Rc<Self>, height: u32) {
        self.height_preview_override.set(Some(height));
        self.metrics.set(SearchWindowMetrics::from_height(height));
        // Only update Search Window sizing/CSS; never notify MainWindowController to re-render
        // AppearanceSettings while the user is actively dragging the height slider.
        self.reapply_theme_and_metrics_inner(false);
        if !self.window.is_visible() {
            self.set_window_visible(true);
            if self.shell_coordinator.is_host_running() && !self.store.borrow().is_attached() {
                self.attach_history();
            }
            if wayland_layer_shell::is_layer_window(&self.window) {
                // Keep slider focus in Settings while previewing Search Window height.
                wayland_layer_shell::set_keyboard_mode(
                    &self.window,
                    wayland_layer_shell::KeyboardMode::None,
                );
                self.window.set_visible(true);
            } else {
                self.window.present();
            }
            self.schedule_x11_bottom_dock();
        }
    }

    pub(super) fn end_preview_search_window_height(self: &Rc<Self>) {
        if self.height_preview_override.take().is_some() {
            let saved_height = self
                .stores
                .settings
                .borrow()
                .snapshot()
                .map(|s| s.search_window_height);
            if let Some(h) = saved_height {
                self.metrics.set(SearchWindowMetrics::from_height(h));
                self.reapply_theme_and_metrics_inner(false);
            }
            self.close_or_hide_window();
        }
    }

    pub(super) fn notify_visible_or_desktop(
        &self,
        desktop_id: &str,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: u64,
    ) {
        self.notify_visible_or_desktop_with_duration(
            desktop_id,
            title,
            message,
            kind,
            Some(duration_ms),
        );
    }

    pub(super) fn notify_visible_or_desktop_with_duration(
        &self,
        desktop_id: &str,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: Option<u64>,
    ) {
        let search_visible = self.window.is_visible();
        let main_visible = self
            .main_window
            .borrow()
            .as_ref()
            .is_some_and(|mw| mw.window.is_visible());

        if search_visible {
            self.show_toast_with_duration(title, message, kind, duration_ms);
        }
        if main_visible && let Some(mw) = self.main_window.borrow().as_ref() {
            mw.show_toast_with_duration(title, message, kind, duration_ms);
        }
        if !search_visible && !main_visible {
            let notif = gio::Notification::new(title);
            if let Some(body) = message
                && !body.is_empty()
            {
                notif.set_body(Some(body));
            }
            notif.set_icon(&gio::ThemedIcon::new(APPLICATION_ID));
            let priority = match kind {
                NotificationMessageType::Error => gio::NotificationPriority::Urgent,
                NotificationMessageType::Warning => gio::NotificationPriority::High,
                _ => gio::NotificationPriority::Normal,
            };
            notif.set_priority(priority);
            self.app.send_notification(Some(desktop_id), &notif);
        }
    }

    pub(super) fn start_periodic_update_checks(self: &Rc<Self>) {
        if self.update_periodic_source.borrow().is_some() {
            return;
        }
        let weak_startup = Rc::downgrade(self);
        let startup_src = glib::timeout_add_local_once(STARTUP_UPDATE_CHECK_DELAY, move || {
            if let Some(shell) = weak_startup.upgrade() {
                shell.update_startup_source.borrow_mut().take();
                shell.trigger_check_for_updates(UpdateCheckMode::Background);
            }
        });
        *self.update_startup_source.borrow_mut() = Some(startup_src);

        let weak_periodic = Rc::downgrade(self);
        let periodic_src = glib::timeout_add_local(PERIODIC_UPDATE_CHECK_INTERVAL, move || {
            let Some(shell) = weak_periodic.upgrade() else {
                return glib::ControlFlow::Break;
            };
            shell.trigger_check_for_updates(UpdateCheckMode::Background);
            glib::ControlFlow::Continue
        });
        *self.update_periodic_source.borrow_mut() = Some(periodic_src);
    }

    pub(super) fn trigger_check_for_updates(&self, mode: UpdateCheckMode) {
        // Fail closed until persisted settings have loaded so a slow or failed startup can never
        // bypass a saved manual proxy configuration, and reject malformed manual proxy settings
        // (matching macOS `UpdateCheckStore.hasValidManualProxy` and Windows `ResolveManualProxy`).
        let Some(settings) = self.stores.settings.borrow().snapshot().cloned() else {
            if mode == UpdateCheckMode::Manual {
                let msg = self.translate("loading");
                self.notify_visible_or_desktop(
                    "update-check",
                    &msg,
                    None,
                    NotificationMessageType::Info,
                    3_000,
                );
            }
            return;
        };

        let proxy_arg = match resolve_manual_proxy_url(
            settings.use_manual_proxy,
            &settings.proxy_type,
            &settings.proxy_host,
            &settings.proxy_port,
        ) {
            ManualProxyResolution::Disabled => None,
            ManualProxyResolution::Valid(url) => Some(url),
            ManualProxyResolution::Invalid => {
                if mode == UpdateCheckMode::Manual {
                    let msg = self.translate("add_device_check_address");
                    self.notify_visible_or_desktop(
                        "update-check",
                        &msg,
                        None,
                        NotificationMessageType::Error,
                        4_000,
                    );
                }
                return;
            }
        };

        let should_spawn = self.stores.update_check.borrow_mut().begin_check(mode);
        if mode == UpdateCheckMode::Manual {
            let checking = self.translate("update_checking");
            if self.window.is_visible() {
                self.show_toast(&checking, None, NotificationMessageType::Info, 2_500);
            }
            if let Some(mw) = self.main_window.borrow().as_ref()
                && mw.window.is_visible()
            {
                mw.show_toast(&checking, None, NotificationMessageType::Info, 2_500);
            }
        }
        if !should_spawn {
            return;
        }

        let current_version = if !settings.app_version.is_empty() {
            settings.app_version
        } else {
            self.shell_coordinator
                .app_version()
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
        };

        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = check_latest_release(&current_version, proxy_arg.as_deref());
            events.post(UiEvent::UpdateCheckFinished(result));
        });
    }

    pub(super) fn refresh_system_dark_preference(self: &Rc<Self>) {
        let next = self
            .portal_dark_override
            .get()
            .unwrap_or_else(detect_gtk_dark_preference);
        if self.is_system_dark.replace(next) != next {
            self.reapply_theme_and_metrics();
        }
    }

    fn is_storage_migrating(&self) -> bool {
        self.stores.storage.borrow().is_migrating()
    }

    /// Initiates clean application shutdown, returning `false` when blocked by an in-progress
    /// storage migration so callers (such as Unix signal handlers) remain armed.
    pub(super) fn quit_application(&self) -> bool {
        if self.is_storage_migrating() {
            let msg = self.translate("storage_migration_title");
            self.notify_visible_or_desktop(
                "storage-migration-guard",
                &msg,
                Some(&self.translate("loading")),
                NotificationMessageType::Warning,
                3_000,
            );
            return false;
        }
        self.set_window_visible(false);
        self.shutdown_system_services();
        self.shutdown_floating_windows();
        self.detach_all_subscriptions();
        self.hold_guard.borrow_mut().take();
        self.app.quit();
        true
    }
}
