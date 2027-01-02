//! Construction and controller wiring for [`ShellController`], including Paste Panel,
//! Main Window, and Search Window GTK4 event controller setup.

use super::*;

pub(super) fn sync_composited_window_class(window: &gtk4::ApplicationWindow) -> bool {
    let display = WidgetExt::display(window);
    let supports_transparent = display.is_composited() && display.is_rgba();
    if supports_transparent {
        window.add_css_class("cp-search-window-composited");
    } else {
        window.remove_css_class("cp-search-window-composited");
    }
    supports_transparent
}

impl ShellController {
    pub(super) fn new(
        app: &gtk4::Application,
        capabilities: SessionCapabilities,
        shell_coordinator: Arc<AppShellCoordinator>,
        hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
        allow_first_launch_main_window: bool,
    ) -> Rc<Self> {
        let is_system_dark = detect_gtk_dark_preference();
        let theme_mode = ThemeMode::System;
        let palette = resolve_theme_palette(theme_mode, is_system_dark);
        let startup_prefs = load_search_window_startup_prefs();
        let metrics = SearchWindowMetrics::from_height(startup_prefs.search_window_height);

        let css_provider = gtk4::CssProvider::new();
        css_provider.load_from_data(&build_search_window_css(&palette, metrics, ""));
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let mon = active_monitor_geometry(capabilities.display_server);
        let bounds = metrics.bottom_docked_bounds(mon.x, mon.y, mon.width, mon.height);

        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("CrossPaste Search")
            .icon_name(APPLICATION_ID)
            .default_width(bounds.width)
            .default_height(bounds.height)
            .decorated(false)
            .resizable(false)
            .build();
        window.add_css_class("cp-search-window");
        sync_composited_window_class(&window);
        let layer_shell_active = wayland_layer_shell::configure_bottom_docked_search_window(
            &window,
            capabilities.display_server,
        );
        if capabilities.display_server == DisplayServer::Wayland {
            info!(
                layer_shell_active,
                protocol_version = wayland_layer_shell::protocol_version(),
                "Configured Wayland Search Window surface"
            );
        }

        // Outer Overlay hosts [Column(TopBar, CardStrip)] + NotificationHost toast stack.
        let window_overlay = gtk4::Overlay::new();
        window_overlay.add_css_class("cp-search-root");
        window_overlay.set_hexpand(true);
        window_overlay.set_vexpand(true);

        let content_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_col.set_hexpand(true);
        content_col.set_vexpand(true);

        let toast_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        toast_stack.set_halign(gtk4::Align::Center);
        toast_stack.set_valign(gtk4::Align::Start);
        toast_stack.set_margin_top(12);
        toast_stack.set_can_target(false);

        let events = EventBridge::new();
        let events_for_media = events.clone();
        let media_worker = MediaWorker::spawn(move |res| {
            events_for_media.post(UiEvent::Media(res));
        });

        let events_for_tray = events.clone();
        let tray_handle = tray::spawn_tray(
            tray::TrayLabels::default(),
            Arc::new(move |action| {
                events_for_tray.post(UiEvent::Tray(action));
            }),
        );
        if tray_handle.is_some() && hold_guard.borrow().is_none() {
            *hold_guard.borrow_mut() = Some(app.hold());
        }

        // Deferred self-reference slot for child widget callbacks.
        let shell_weak: Rc<RefCell<Option<std::rc::Weak<Self>>>> = Rc::new(RefCell::new(None));

        let translate_fn: Rc<dyn Fn(&str) -> String> = {
            let w = shell_weak.clone();
            Rc::new(move |key: &str| {
                if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    shell.translate(key)
                } else {
                    translate_for_locale("en", key, &[])
                }
            })
        };

        let top_bar_callbacks = TopBarCallbacks {
            on_quick_paste: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.trigger_paste_selected(PasteWriteMode::Default);
                    }
                })
            },
            on_tutorial_click: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        let locale = shell.stores.locale.borrow().locale_code().to_owned();
                        shell.open_external_url(&CrossPasteWebUrl::tutorial_url(&locale));
                        shell.top_bar.set_tutorial_visible(false);
                        let _ = shell.shell_coordinator.update_settings(SettingsPatch {
                            show_tutorial: Some(false),
                            ..Default::default()
                        });
                    }
                })
            },
            on_search_changed: {
                let w = shell_weak.clone();
                Rc::new(move |text| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.store.borrow_mut().set_pending_search_text(text);
                    }
                })
            },
            on_search_committed: {
                let w = shell_weak.clone();
                Rc::new(move |text| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.card_strip.clear_scroll_anchor();
                        shell.store.borrow_mut().set_search_text(text);
                        shell.card_strip.scroll_to_start();
                        shell.refresh_empty_state();
                    }
                })
            },
            on_search_activate: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.trigger_paste_selected(PasteWriteMode::Default);
                    }
                })
            },
            on_select_type: {
                let w = shell_weak.clone();
                Rc::new(move |kind| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.card_strip.clear_scroll_anchor();
                        shell.store.borrow_mut().set_kind_filter(kind);
                        shell.card_strip.scroll_to_start();
                        shell.refresh_empty_state();
                    }
                })
            },
            on_toggle_tag: {
                let w = shell_weak.clone();
                Rc::new(move |tag_id| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.card_strip.clear_scroll_anchor();
                        shell.store.borrow_mut().toggle_tag_filter(tag_id);
                        let active = shell.store.borrow().tag_filter();
                        let tags = shell.tags.borrow().clone();
                        shell.top_bar.set_tags(tags, active);
                        shell.card_strip.scroll_to_start();
                        shell.refresh_empty_state();
                    }
                })
            },
            on_create_tag: {
                let w = shell_weak.clone();
                Rc::new(move |name, color| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_create_tag(name, color);
                    }
                })
            },
            on_rename_tag: {
                let w = shell_weak.clone();
                Rc::new(move |tag_id, name| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_rename_tag(tag_id, name);
                    }
                })
            },
            on_update_tag_color: {
                let w = shell_weak.clone();
                Rc::new(move |tag_id, color| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_update_tag_color(tag_id, color);
                    }
                })
            },
            on_delete_tag: {
                let w = shell_weak.clone();
                Rc::new(move |tag_id| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_delete_tag(tag_id);
                    }
                })
            },
            on_reorder_tags: {
                let w = shell_weak.clone();
                Rc::new(move |ordered_ids| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_reorder_tags(ordered_ids);
                    }
                })
            },
            on_cancel_cut: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.trigger_cancel_cut();
                    }
                })
            },
            on_open_settings: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.open_main_window_from_search(MainWindowRoute::Settings);
                    }
                })
            },
            on_focus_zone_changed: {
                let w = shell_weak.clone();
                Rc::new(move |zone| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.focused_zone.set(zone);
                    }
                })
            },
            on_popover_closed: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade)
                        && shell.window_visible.get()
                        && !shell.window.is_active()
                    {
                        shell.on_search_window_focus_lost();
                    }
                })
            },
            translate: translate_fn.clone(),
        };

        let top_bar = SearchTopBar::new(palette, top_bar_callbacks);
        top_bar.set_prev_app_name(None);

        let card_strip_callbacks = CardStripCallbacks {
            on_need_load_more: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.trigger_load_more();
                    }
                })
            },
            on_scrolled: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.reposition_bubble_editor_cached();
                    }
                })
            },
            on_viewport_range_changed: {
                let w = shell_weak.clone();
                Rc::new(move |start, end| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.prefetch_media_for_range(start, end);
                    }
                })
            },
            on_clear_filters: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.clear_all_search_filters();
                    }
                })
            },
            on_popover_closed: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade)
                        && shell.window_visible.get()
                        && !shell.window.is_active()
                    {
                        shell.on_search_window_focus_lost();
                    }
                })
            },
            translate: translate_fn,
        };
        let card_strip = HorizontalCardStrip::new(metrics, card_strip_callbacks);

        // Modal click barrier over the Search Window while the Bubble Editor is open:
        // clicking anywhere on the Search Window calls `request_attention()` on the bubble.
        let modal_barrier = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        modal_barrier.add_css_class("cp-modal-barrier");
        modal_barrier.set_hexpand(true);
        modal_barrier.set_vexpand(true);
        modal_barrier.set_visible(false);
        {
            let w = shell_weak.clone();
            let click = gtk4::GestureClick::new();
            click.set_button(0);
            click.connect_pressed(move |gesture, _, _, _| {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    shell.request_bubble_attention();
                }
            });
            modal_barrier.add_controller(click);
        }

        content_col.append(&top_bar.root);
        content_col.append(&card_strip.root);
        window_overlay.set_child(Some(&content_col));
        window_overlay.add_overlay(&modal_barrier);
        window_overlay.add_overlay(&toast_stack);
        window.set_child(Some(&window_overlay));

        let stores = Rc::new(AppStores::new("en"));
        let initial_shortcuts = stores.shortcuts.borrow().snapshot().clone();
        let events_for_hotkeys = events.clone();
        let events_for_conflicts = events.clone();
        let hotkey_service = if capabilities.display_server == DisplayServer::X11 {
            Some(X11HotkeyService::start(
                &initial_shortcuts,
                move |trigger| {
                    events_for_hotkeys.post(UiEvent::GlobalHotkey(trigger));
                },
                move |conflicts| {
                    events_for_conflicts.post(UiEvent::HotkeyConflicts(conflicts));
                },
            ))
        } else {
            None
        };
        let wayland_suppression = if capabilities.display_server == DisplayServer::Wayland {
            Some(Arc::new(HotkeySuppression::new()))
        } else {
            None
        };
        let paste_controller = match hotkey_service.as_ref() {
            Some(svc) => Arc::new(PasteActionController::with_suppression(svc.suppression())),
            None if capabilities.display_server == DisplayServer::Wayland => {
                let portal =
                    RemoteDesktopPortalKeyboard::new(shell_coordinator.clone()).map(Arc::new);
                Arc::new(PasteActionController::with_portal_and_suppression(
                    portal,
                    wayland_suppression.clone(),
                ))
            }
            None => Arc::new(PasteActionController::new()),
        };

        let events_for_portal_dark = events.clone();
        let portal_color_scheme = PortalColorSchemeHandle::start(Box::new(move |is_dark| {
            events_for_portal_dark.post(UiEvent::SystemDarkChanged(is_dark));
        }));

        let controller = Rc::new(Self {
            app: app.clone(),
            window: window.clone(),
            css_provider,
            top_bar,
            card_strip,
            modal_barrier,
            toast_stack,
            persistent_toast_count: Rc::new(Cell::new(0)),
            detail_dialog: RefCell::new(None),
            bubble_editor: RefCell::new(None),
            capabilities,
            shell_coordinator,
            hold_guard,
            tray_handle: RefCell::new(tray_handle),
            hotkey_service: RefCell::new(hotkey_service),
            kde_shortcuts: RefCell::new(None),
            wayland_shortcuts: RefCell::new(None),
            wayland_suppression,
            pending_cli_triggers: RefCell::new(VecDeque::new()),
            pending_setting_toggles: RefCell::new(VecDeque::new()),
            setting_toggle_in_flight: Cell::new(false),
            network_monitor: RefCell::new(None),
            portal_color_scheme: RefCell::new(Some(portal_color_scheme)),
            paste_panel: RefCell::new(None),
            paste_controller,
            events,
            media_worker,
            media_cache: RefCell::new(MediaCache::default()),
            large_rtf_in_flight: RefCell::new(HashSet::new()),
            large_rtf_generation: Cell::new(0),
            render_epoch: Cell::new(1),
            last_render_epoch: Cell::new(0),
            cached_search_geometry: Cell::new(None),
            stores,
            store: RefCell::new(HistoryStore::new(DEFAULT_HISTORY_LIMIT)),
            bubble_editor_store: RefCell::new(BubbleEditorStore::new()),
            tags: RefCell::new(Vec::new()),
            prev_target_window: RefCell::new(None),
            font_family: RefCell::new(String::new()),
            theme_mode: Cell::new(theme_mode),
            is_system_dark: Cell::new(is_system_dark),
            portal_dark_override: Cell::new(None),
            palette: Cell::new(palette),
            metrics: Cell::new(metrics),
            initial_enable_search_window_animation: startup_prefs.enable_search_window_animation,
            focused_zone: Cell::new(FocusZone::SearchInput),
            ctrl_held: Cell::new(false),
            pending_cut_paste_id: Cell::new(None),
            cut_expire_source: RefCell::new(None),
            window_visible: Rc::new(Cell::new(false)),
            focus_session_id: Cell::new(0),
            ignore_focus_loss: Cell::new(false),
            gained_focus_in_session: Cell::new(false),
            focus_loss_check_scheduled: Cell::new(false),
            focus_grace_source: RefCell::new(None),
            last_focus_loss_hide_at: Cell::new(None),
            shown_limited_capture_toast: Cell::new(false),
            allow_first_launch_main_window,
            main_window: RefCell::new(None),
            perf_scenario: RefCell::new(perf_scenario::PerfScenarioState::from_env()),
            height_preview_override: Cell::new(None),
            first_launch_completed: Cell::new(false),
            update_startup_source: RefCell::new(None),
            update_periodic_source: RefCell::new(None),
        });

        *shell_weak.borrow_mut() = Some(Rc::downgrade(&controller));
        controller.card_strip.set_window_visible(false);
        controller.init_main_window();
        controller.init_paste_panel();
        controller.wire_window_controllers();
        controller
    }

    fn init_paste_panel(self: &Rc<Self>) {
        let shell_route = Rc::downgrade(self);
        let shell_hide = Rc::downgrade(self);
        let shell_quit = Rc::downgrade(self);
        let shell_sc = Rc::downgrade(self);
        let shell_snd = Rc::downgrade(self);
        let shell_tr = Rc::downgrade(self);
        let shell_tr_arg = Rc::downgrade(self);

        let callbacks = PastePanelCallbacks {
            shell: self.shell_coordinator.clone(),
            on_open_main_route: Rc::new(move |route| {
                if let Some(shell) = shell_route.upgrade() {
                    shell.open_main_window(route, MainWindowTrigger::User, None);
                }
            }),
            on_hide_button_setting: Rc::new(move || {
                if let Some(shell) = shell_hide.upgrade()
                    && shell.shell_coordinator.is_host_running()
                {
                    let coordinator = shell.shell_coordinator.clone();
                    let events = shell.events.clone();
                    std::thread::spawn(move || {
                        let patch = SettingsPatch {
                            show_paste_panel_button: Some(false),
                            ..Default::default()
                        };
                        if let Err(err) = coordinator.update_settings(patch) {
                            events.post(UiEvent::SimpleError(format!(
                                "Failed to hide floating button: {err}"
                            )));
                        }
                    });
                }
            }),
            on_quit: Rc::new(move || {
                if let Some(shell) = shell_quit.upgrade() {
                    shell.quit_application();
                }
            }),
            get_paste_shortcut: Rc::new(move || {
                shell_sc
                    .upgrade()
                    .map(|s| extract_paste_shortcut(s.stores.shortcuts.borrow().snapshot()))
                    .unwrap_or_else(|| (vec![X11_KEYCODE_CTRL_L, 55], "Ctrl+V".to_owned()))
            }),
            on_play_sound: Rc::new(move |effect| {
                if let Some(shell) = shell_snd.upgrade() {
                    shell.play_sound(effect);
                }
            }),
            translate: Rc::new(move |key| {
                shell_tr
                    .upgrade()
                    .map(|s| s.translate(key))
                    .unwrap_or_else(|| translate_for_locale("en", key, &[]))
            }),
            translate_with_arg: Rc::new(move |key, arg, val| {
                shell_tr_arg
                    .upgrade()
                    .map(|s| s.translate_with_arg(key, arg, val))
                    .unwrap_or_else(|| translate_for_locale("en", key, &[TextArg::new(arg, val)]))
            }),
        };

        let panel = PastePanelController::new(
            &self.app,
            self.capabilities.display_server,
            self.palette.get(),
            self.paste_controller.clone(),
            callbacks,
        );
        *self.paste_panel.borrow_mut() = Some(panel);
    }

    fn init_main_window(self: &Rc<Self>) {
        let shell_quit = Rc::downgrade(self);
        let shell_hidden = Rc::downgrade(self);
        let shell_ext = Rc::downgrade(self);
        let shell_local = Rc::downgrade(self);
        let shell_prev = Rc::downgrade(self);
        let shell_end = Rc::downgrade(self);
        let shell_upd = Rc::downgrade(self);
        let shell_pause = Rc::downgrade(self);
        let shell_cfg_ws = Rc::downgrade(self);
        let shell_recover = Rc::downgrade(self);

        let callbacks = MainWindowCallbacks {
            on_quit: Rc::new(move || {
                if let Some(shell) = shell_quit.upgrade() {
                    shell.quit_application();
                }
            }),
            on_hidden: Rc::new(move || {
                if let Some(shell) = shell_hidden.upgrade()
                    && shell.hold_guard.borrow().is_none()
                    && !shell.window.is_visible()
                    && !shell
                        .paste_panel
                        .borrow()
                        .as_ref()
                        .is_some_and(|pp| pp.is_any_window_visible())
                {
                    shell.quit_application();
                }
            }),
            on_open_external: Rc::new(move |target| {
                if let Some(shell) = shell_ext.upgrade() {
                    shell.open_external_url(target);
                }
            }),
            on_open_local_path: Rc::new(move |path| {
                if let Some(shell) = shell_local.upgrade() {
                    shell.open_local_path(path);
                }
            }),
            on_preview_search_height: Rc::new(move |height| {
                if let Some(shell) = shell_prev.upgrade() {
                    shell.preview_search_window_height(height);
                }
            }),
            on_end_preview_search_height: Rc::new(move || {
                if let Some(shell) = shell_end.upgrade() {
                    shell.end_preview_search_window_height();
                }
            }),
            on_check_for_updates: Rc::new(move || {
                if let Some(shell) = shell_upd.upgrade() {
                    shell.trigger_check_for_updates(UpdateCheckMode::Manual);
                }
            }),
            on_set_hotkeys_paused: Rc::new(move |paused| {
                if let Some(shell) = shell_pause.upgrade() {
                    if let Some(svc) = shell.hotkey_service.borrow().as_ref() {
                        svc.set_paused(paused);
                    }
                    if let Some(kde) = shell.kde_shortcuts.borrow().as_ref() {
                        kde.set_paused(paused);
                    }
                }
            }),
            on_configure_wayland_shortcuts: Rc::new(move || {
                shell_cfg_ws
                    .upgrade()
                    .and_then(|shell| {
                        shell
                            .wayland_shortcuts
                            .borrow()
                            .as_ref()
                            .map(WaylandGlobalShortcutsListener::configure_shortcuts)
                    })
                    .unwrap_or(false)
            }),
            on_recover_after_migration_failure: Rc::new(move |message| {
                if let Some(shell) = shell_recover.upgrade() {
                    shell.recover_after_migration_failure(message);
                }
            }),
        };

        let mw = MainWindowController::new(
            &self.app,
            self.capabilities.display_server,
            self.shell_coordinator.clone(),
            self.stores.clone(),
            self.palette.get(),
            callbacks,
        );
        *self.main_window.borrow_mut() = Some(mw);
    }

    fn wire_window_controllers(self: &Rc<Self>) {
        // Preview (Capture) phase key router: runs before SearchEntry consumes arrows/Tab.
        {
            let shell = self.clone();
            let capture_key = gtk4::EventControllerKey::new();
            capture_key.set_propagation_phase(gtk4::PropagationPhase::Capture);
            capture_key.connect_key_pressed(move |_, key, keycode, modifiers| {
                shell.handle_key_event(KeyPhase::Preview, key, keycode, modifiers)
            });
            let shell_rel = self.clone();
            capture_key.connect_key_released(move |_, key, _, _| {
                if matches!(key, gdk::Key::Control_L | gdk::Key::Control_R) {
                    shell_rel.set_ctrl_held(false);
                }
            });
            self.window.add_controller(capture_key);
        }

        // Bubble phase key router: sees unconsumed Left/Right/Up/Enter/Ctrl+N/Ctrl+P.
        {
            let shell = self.clone();
            let bubble_key = gtk4::EventControllerKey::new();
            bubble_key.set_propagation_phase(gtk4::PropagationPhase::Bubble);
            bubble_key.connect_key_pressed(move |_, key, keycode, modifiers| {
                shell.handle_key_event(KeyPhase::Bubble, key, keycode, modifiers)
            });
            self.window.add_controller(bubble_key);
        }

        // System dark-theme change notification via GtkSettings (used whenever XDG portal has
        // no explicit dark/light preference).
        if let Some(gtk_settings) = gtk4::Settings::default() {
            let shell = self.clone();
            gtk_settings.connect_gtk_application_prefer_dark_theme_notify(move |_| {
                shell.refresh_system_dark_preference();
            });
            let shell_theme = self.clone();
            gtk_settings.connect_gtk_theme_name_notify(move |_| {
                shell_theme.refresh_system_dark_preference();
            });
        }

        // Dock to the active monitor bottom edge on X11 as soon as the window maps.
        {
            let shell = self.clone();
            self.window.connect_map(move |_| {
                shell.schedule_x11_bottom_dock();
            });
        }

        // Re-request HiDPI source icons whenever the window's monitor scale factor changes
        // while visible (e.g. moving between 1x/2x monitors, live display scale changes, or
        // initial Wayland surface enter on a HiDPI output).
        {
            let shell = self.clone();
            self.window.connect_scale_factor_notify(move |_| {
                shell.cached_search_geometry.set(None);
                if shell.window_visible.get() && !shell.store.borrow().items().is_empty() {
                    let total = shell.store.borrow().items().len();
                    let (start, end) = shell.card_strip.current_prefetch_range(total);
                    shell.prefetch_media_for_range(start, end);
                    shell.apply_cached_card_images_for_range(start, end);
                }
            });
        }

        // Auto-hide Search Window when keyboard/window focus leaves to another application or the
        // desktop (matches Kotlin `SearchWindow.kt`, macOS `FloatingPanelController.swift`, and
        // Windows `MainWindow.xaml.cs`).
        {
            let shell = self.clone();
            self.window.connect_is_active_notify(move |w| {
                let active = w.is_active();
                debug!(
                    active,
                    visible = shell.window_visible.get(),
                    "Search Window is-active changed"
                );
                if active {
                    shell.on_search_window_focus_gained();
                } else {
                    shell.set_ctrl_held(false);
                    shell.on_search_window_focus_lost();
                }
            });
        }

        // Window close request: detach live subscriptions, hide if tray/background-held or Main Window/Paste Panel is open, else quit.
        {
            let shell = self.clone();
            self.window.connect_close_request(move |_| {
                shell.set_window_visible(false);
                shell.reset_focus_session();
                shell.set_ctrl_held(false);
                shell.top_bar.close_popovers();
                shell.card_strip.close_context_menu();
                shell.close_detail_dialog();
                shell.teardown_hidden_search_state();
                let keep_alive = shell.should_keep_alive_when_search_hides();
                if keep_alive {
                    shell.window.set_visible(false);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }
    }
}
