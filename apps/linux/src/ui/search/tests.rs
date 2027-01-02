use std::borrow::Cow;

use super::*;

#[test]
fn sanitize_for_gtk_label_replaces_embedded_nuls_and_borrows_clean_text() {
    let clean = sanitize_for_gtk_label("hello world");
    assert!(matches!(clean, Cow::Borrowed("hello world")));

    let with_nul = sanitize_for_gtk_label("abc\0def\0");
    assert_eq!(with_nul.as_ref(), "abc\u{FFFD}def\u{FFFD}");
    assert!(!with_nul.contains('\0'));
}

#[test]
fn sanitize_bounded_gtk_label_truncates_utf8_and_replaces_nuls() {
    use crate::ui::search::paste_card::sanitize_bounded_gtk_label;

    let clean = sanitize_bounded_gtk_label("hello", 10);
    assert!(matches!(clean, Cow::Borrowed("hello")));

    let exact = sanitize_bounded_gtk_label("你好世界", 4);
    assert!(matches!(exact, Cow::Borrowed("你好世界")));

    let trunc = sanitize_bounded_gtk_label("你好世界!", 4);
    assert_eq!(trunc.as_ref(), "你好世界…");

    let nul_and_trunc = sanitize_bounded_gtk_label("a\0b\0cdef", 4);
    assert_eq!(nul_and_trunc.as_ref(), "a\u{FFFD}b\u{FFFD}…");
    assert!(!nul_and_trunc.contains('\0'));

    let nul_within_limit = sanitize_bounded_gtk_label("a\0b", 10);
    assert_eq!(nul_within_limit.as_ref(), "a\u{FFFD}b");
}

#[test]
#[ignore = "requires live GTK4 display (run under Xvfb)"]
fn xvfb_gtk4_menus_css_and_submenus() {
    use crosspaste_ui_core::theme_palette;

    use crate::ui::search::paste_card::ContextMenuCoordinator;

    gtk4::init().expect("GTK4 should initialize under Xvfb");

    // 1. Validate light & dark CSS parse cleanly with zero GTK4 CSS errors.
    for is_dark in [false, true] {
        let css = build_search_window_css(
            &theme_palette(is_dark),
            SearchWindowMetrics::default(),
            "Inter",
        );
        let errors = Rc::new(RefCell::new(Vec::<String>::new()));
        let errors_cb = errors.clone();
        let provider = gtk4::CssProvider::new();
        provider.connect_parsing_error(move |_, section, err| {
            errors_cb
                .borrow_mut()
                .push(format!("{}: {}", section.to_str(), err.message()));
        });
        provider.load_from_data(&css);
        assert!(
            errors.borrow().is_empty(),
            "GTK4 CSS parse errors (is_dark={is_dark}): {:?}",
            errors.borrow()
        );
    }

    // 2. Validate cascading submenu coordinator transitions and idempotent teardown.
    let win = gtk4::Window::new();
    let root_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    win.set_child(Some(&root_box));

    let coord = Rc::new(ContextMenuCoordinator::new());
    let make_sub = |label: &str| {
        let trigger = gtk4::Button::with_label(label);
        let sub = gtk4::Popover::new();
        sub.set_has_arrow(false);
        sub.set_autohide(false);
        sub.set_parent(&trigger);
        root_box.append(&trigger);
        let idx = coord.register_submenu(trigger.clone(), sub.clone());
        (idx, trigger, sub)
    };

    let (idx_tags, tags_btn, tags_pop) = make_sub("Tags");
    let (idx_sync, sync_btn, sync_pop) = make_sub("Sync to");

    // Initial hover opens immediately when no submenu is active.
    coord.hover_enter_submenu(idx_tags);
    assert_eq!(coord.active_index.get(), Some(idx_tags));
    assert_eq!(coord.pending_target.get(), None);
    assert!(tags_btn.has_css_class("cp-submenu-open"));
    assert!(!sync_btn.has_css_class("cp-submenu-open"));

    // Diagonal hover across a sibling submenu row keeps Tags open during the grace window,
    // and entering the Tags submenu surface cancels the pending switch.
    coord.hover_leave_submenu(idx_tags);
    coord.hover_enter_submenu(idx_sync);
    assert_eq!(coord.active_index.get(), Some(idx_tags));
    assert_eq!(coord.pending_target.get(), Some(Some(idx_sync)));
    assert!(tags_btn.has_css_class("cp-submenu-open"));
    assert!(!sync_btn.has_css_class("cp-submenu-open"));

    coord.hover_leave_submenu(idx_sync);
    assert_eq!(coord.pending_target.get(), Some(None));
    coord.hover_enter_submenu_surface(idx_tags);
    assert_eq!(coord.active_index.get(), Some(idx_tags));
    assert_eq!(coord.pending_target.get(), None);

    // Hovering a non-submenu row also preserves the grace window rather than closing immediately.
    coord.hover_enter_non_submenu();
    assert_eq!(coord.active_index.get(), Some(idx_tags));
    assert_eq!(coord.pending_target.get(), Some(None));
    coord.hover_enter_submenu_surface(idx_tags);
    assert_eq!(coord.pending_target.get(), None);

    // Immediate open (click / keyboard / timer fire) switches directly.
    coord.open_submenu(idx_sync);
    assert_eq!(coord.active_index.get(), Some(idx_sync));
    assert!(!tags_btn.has_css_class("cp-submenu-open"));
    assert!(sync_btn.has_css_class("cp-submenu-open"));

    coord.close_active_submenu();
    assert_eq!(coord.active_index.get(), None);
    assert!(!sync_btn.has_css_class("cp-submenu-open"));

    coord.dispose();
    coord.dispose();
    assert!(tags_pop.parent().is_none());
    assert!(sync_pop.parent().is_none());

    // 3. Validate flush full-height cropped source icon canvas geometry inside GTK4 header.
    crate::ui::search::paste_card::assert_xvfb_source_icon_canvas_layout();

    // 4. Validate scaled, translucent, static clipboard card drag preview paintable.
    crate::ui::search::paste_card::assert_xvfb_card_drag_preview_paintable();

    // 5. Validate Search Window layout geometry: 64px top bar, exact card_size square cards,
    //    16px bottom padding, bottom-docked overlay scrollbar, and 48px ToStart bottom offset.
    crate::ui::search::card_strip::assert_xvfb_search_window_layout_and_scrollbar();

    // 6. Validate GTK4 focus-loss dismissal signals and popover guard on a live Xvfb display.
    assert_xvfb_search_window_focus_loss_and_popover_guard();

    // 7. Validate Main Window settings counter drafting/drop safety and in-place refreshes
    //    on the same GTK4 initialization thread.
    crate::ui::main_window::widgets::tests::assert_xvfb_setting_counter_control_behavior();
    crate::ui::main_window::tests::assert_xvfb_main_window_in_place_updates();

    // 8. Validate `glib::idle_add_once` defers synchronous initial-snapshot callbacks without
    //    re-entering `RefCell::borrow_mut()` on the GTK/GLib main thread.
    assert_xvfb_glib_idle_add_once_defers_sync_plugins_attach_drain();

    // 9. Validate Bubble Editor sets GTK4 window focus on `EditorTextView` upon opening.
    crate::ui::bubble_editor::tests::assert_xvfb_bubble_editor_initial_focus();
}

fn assert_xvfb_search_window_focus_loss_and_popover_guard() {
    let pump = |ms: u64| {
        let ctx = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            while ctx.pending() {
                ctx.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        while ctx.pending() {
            ctx.iteration(false);
        }
    };

    let search_win = gtk4::Window::builder()
        .title("CrossPaste Focus Test Search")
        .default_width(320)
        .default_height(160)
        .build();
    let anchor_btn = gtk4::Button::with_label("Filter");
    let popover = gtk4::Popover::new();
    popover.set_autohide(true);
    popover.set_parent(&anchor_btn);
    popover.set_child(Some(&gtk4::Label::new(Some("Option"))));
    search_win.set_child(Some(&anchor_btn));

    let ignore_focus_loss = Rc::new(Cell::new(true));
    let dismissed = Rc::new(Cell::new(false));
    {
        let ignore = ignore_focus_loss.clone();
        let dismissed_cb = dismissed.clone();
        let pop_weak = popover.downgrade();
        search_win.connect_is_active_notify(move |w| {
            if w.is_active() {
                ignore.set(false);
                return;
            }
            if ignore.get() {
                return;
            }
            let w_weak = w.downgrade();
            let ignore_idle = ignore.clone();
            let dismissed_idle = dismissed_cb.clone();
            let pop_idle = pop_weak.clone();
            glib::idle_add_local_once(move || {
                let Some(win) = w_weak.upgrade() else {
                    return;
                };
                let ctx = SearchFocusLossContext {
                    session_matches: true,
                    window_visible: win.is_visible(),
                    window_is_active: win.is_active(),
                    ignore_focus_loss: ignore_idle.get(),
                    is_height_preview: false,
                    keep_alive_when_hidden: true,
                    has_detail_dialog: false,
                    has_bubble_editor: false,
                    has_open_popover: pop_idle.upgrade().is_some_and(|p| p.is_visible()),
                    is_card_drag_active: false,
                    is_tag_drag_active: false,
                };
                if should_dismiss_search_window_on_focus_loss(ctx) {
                    dismissed_idle.set(true);
                    win.set_visible(false);
                }
            });
        });
    }

    search_win.present();
    pump(150);

    // Opening a child popover inside the Search Window must never trigger focus-loss dismiss.
    popover.popup();
    pump(100);
    assert!(popover.is_visible(), "popover should be visible");
    assert!(
        !dismissed.get() && search_win.is_visible(),
        "opening a child popover must not dismiss the Search Window"
    );
    popover.popdown();
    pump(100);
    assert!(!popover.is_visible(), "popover should close cleanly");

    // Under bare Xvfb (without a WM), verify the external-window activation path if the
    // display granted initial activation; otherwise ensure the window stayed visible.
    if !ignore_focus_loss.get() {
        let other_win = gtk4::Window::builder()
            .title("External Browser")
            .default_width(320)
            .default_height(160)
            .build();
        other_win.present();
        pump(150);
        if !search_win.is_active() {
            assert!(
                dismissed.get() && !search_win.is_visible(),
                "losing active focus to another window must auto-hide the Search Window"
            );
        }
        other_win.close();
    }

    popover.unparent();
    search_win.close();
    pump(50);
}

#[test]
fn extracts_activation_token_with_xdg_precedence_over_legacy_startup_id() {
    let dict = glib::VariantDict::new(None);
    dict.insert("desktop-startup-id", "startup-123");
    let variant = dict.end();
    assert_eq!(
        extract_activation_token_from_sources(Some(&variant), None, None),
        Some("startup-123".to_owned())
    );

    // Wayland `XDG_ACTIVATION_TOKEN` from SEND_ENVIRONMENT takes precedence over legacy
    // `desktop-startup-id` in platform_data.
    assert_eq!(
        extract_activation_token_from_sources(Some(&variant), Some("wl-env-789"), None),
        Some("wl-env-789".to_owned())
    );

    let dict2 = glib::VariantDict::new(None);
    dict2.insert("activation-token", "xdg-token-456");
    dict2.insert("desktop-startup-id", "fallback-789");
    let variant2 = dict2.end();
    assert_eq!(
        extract_activation_token_from_sources(Some(&variant2), Some("wl-env-789"), None),
        Some("xdg-token-456".to_owned())
    );

    assert_eq!(
        extract_activation_token_from_sources(None, None, Some("legacy-env-000")),
        Some("legacy-env-000".to_owned())
    );
    assert_eq!(
        extract_activation_token_from_sources(None, None, None),
        None
    );
}

#[test]
fn focus_loss_dismiss_policy_enforces_all_guards() {
    let base = SearchFocusLossContext {
        session_matches: true,
        window_visible: true,
        window_is_active: false,
        ignore_focus_loss: false,
        is_height_preview: false,
        keep_alive_when_hidden: true,
        has_detail_dialog: false,
        has_bubble_editor: false,
        has_open_popover: false,
        is_card_drag_active: false,
        is_tag_drag_active: false,
    };
    assert!(should_dismiss_search_window_on_focus_loss(base));

    // Each guard independently suppresses auto-hide.
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            session_matches: false,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            window_visible: false,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            window_is_active: true,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            ignore_focus_loss: true,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            is_height_preview: true,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            keep_alive_when_hidden: false,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            has_detail_dialog: true,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            has_bubble_editor: true,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            has_open_popover: true,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            is_card_drag_active: true,
            ..base
        }
    ));
    assert!(!should_dismiss_search_window_on_focus_loss(
        SearchFocusLossContext {
            is_tag_drag_active: true,
            ..base
        }
    ));
}

#[test]
fn tray_toggle_suppression_prevents_immediate_reopen_after_blur_hide() {
    let hidden_at = Instant::now();
    assert!(!should_suppress_tray_toggle_after_focus_loss(
        None, hidden_at
    ));
    assert!(should_suppress_tray_toggle_after_focus_loss(
        Some(hidden_at),
        hidden_at + Duration::from_millis(50),
    ));
    assert!(should_suppress_tray_toggle_after_focus_loss(
        Some(hidden_at),
        hidden_at + Duration::from_millis(TRAY_TOGGLE_SUPPRESS_AFTER_BLUR_MS),
    ));
    assert!(!should_suppress_tray_toggle_after_focus_loss(
        Some(hidden_at),
        hidden_at + Duration::from_millis(TRAY_TOGGLE_SUPPRESS_AFTER_BLUR_MS + 1),
    ));
}

#[test]
fn cold_start_trigger_plan_keeps_search_hidden_unless_explicitly_triggered() {
    assert_eq!(
        plan_cold_start_trigger(None, false),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: true,
            deferred_action: None,
        }
    );
    assert_eq!(
        plan_cold_start_trigger(None, true),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: None,
        }
    );
    assert_eq!(
        plan_cold_start_trigger(Some(ShortcutAction::ToggleEncrypt), false),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: Some(ShortcutAction::ToggleEncrypt),
        }
    );
    assert_eq!(
        plan_cold_start_trigger(Some(ShortcutAction::TogglePasteboardMonitoring), false),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: Some(ShortcutAction::TogglePasteboardMonitoring),
        }
    );
    assert_eq!(
        plan_cold_start_trigger(Some(ShortcutAction::ShowPastePanel), false),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: Some(ShortcutAction::ShowPastePanel),
        }
    );
    assert_eq!(
        plan_cold_start_trigger(Some(ShortcutAction::PastePlainText), false),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: Some(ShortcutAction::PastePlainText),
        }
    );
    assert_eq!(
        plan_cold_start_trigger(Some(ShortcutAction::ShowMain), false),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: true,
            allow_first_launch_main_window: false,
            deferred_action: None,
        }
    );
    assert_eq!(
        plan_cold_start_trigger(Some(ShortcutAction::HideWindow), false),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: None,
        }
    );
    assert_eq!(
        plan_cold_start_trigger(Some(ShortcutAction::ShowSearch), false),
        ColdStartTriggerPlan {
            present_search_window: true,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: None,
        }
    );
    assert_eq!(
        plan_cold_start_trigger(Some(ShortcutAction::ShowSearch), true),
        ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: None,
        }
    );
}

fn assert_xvfb_glib_idle_add_once_defers_sync_plugins_attach_drain() {
    use crate::stores::CancelableSubscription;
    use crate::stores::plugins_store::{PluginsHost, PluginsStore};
    use crosspaste_ui_core::{
        CrossMousePromoListener, CrossMousePromoSnapshot, OfficialPluginsListener,
        OfficialPluginsSnapshot, PluginListSnapshot, PluginsListener,
    };

    struct NoopSub;
    impl CancelableSubscription for NoopSub {
        fn cancel(&self) {}
    }

    struct SyncPluginsHost;
    impl PluginsHost for SyncPluginsHost {
        fn subscribe_plugins(
            &self,
            listener: Arc<dyn PluginsListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            listener.on_plugins_changed(PluginListSnapshot {
                revision: 1,
                plugins_directory: "/tmp/glib-sync-plugins".to_owned(),
                plugins: Vec::new(),
            });
            Ok(Box::new(NoopSub))
        }

        fn current_crossmouse_promo(&self) -> Result<CrossMousePromoSnapshot, UiError> {
            Ok(CrossMousePromoSnapshot::default())
        }

        fn subscribe_crossmouse_promo(
            &self,
            _listener: Arc<dyn CrossMousePromoListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            Ok(Box::new(NoopSub))
        }

        fn current_official_plugins(&self) -> Result<OfficialPluginsSnapshot, UiError> {
            Ok(OfficialPluginsSnapshot::default())
        }

        fn subscribe_official_plugins(
            &self,
            _listener: Arc<dyn OfficialPluginsListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            Ok(Box::new(NoopSub))
        }
    }

    thread_local! {
        static TEST_STORE: RefCell<Option<Rc<RefCell<PluginsStore>>>> =
            const { RefCell::new(None) };
    }

    let store = Rc::new(RefCell::new(PluginsStore::new()));
    TEST_STORE.with(|slot| {
        *slot.borrow_mut() = Some(store.clone());
    });

    let ctx = glib::MainContext::default();

    // Must NOT re-enter `store.borrow_mut()` synchronously during `subscribe_plugins`.
    store
        .borrow_mut()
        .attach(&SyncPluginsHost, || {
            glib::idle_add_once(|| {
                TEST_STORE.with(|slot| {
                    if let Some(s) = slot.borrow().as_ref().cloned() {
                        s.borrow_mut().drain_mailbox();
                    }
                });
            });
        })
        .expect("attach should succeed");

    assert!(
        store.borrow().snapshot().is_none(),
        "drain must be deferred until after attach releases RefMut"
    );

    while ctx.pending() {
        ctx.iteration(false);
    }

    assert_eq!(
        store
            .borrow()
            .snapshot()
            .map(|s| s.plugins_directory.as_str()),
        Some("/tmp/glib-sync-plugins")
    );

    TEST_STORE.with(|slot| {
        slot.borrow_mut().take();
    });
}
