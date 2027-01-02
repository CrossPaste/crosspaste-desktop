use super::*;
use crosspaste_ui_core::{
    DeviceConnectState, DeviceLanInfo, DeviceTransportChannel, DeviceUiModel,
};
use crosspaste_ui_core::{
    DevicePlatformKind, DevicesSnapshot, LocalDeviceViewModel, PastePanelButtonSize,
    SettingsSnapshot, ThemeMode, theme_palette,
};
use gtk4::gio;

fn dummy_settings_snapshot() -> SettingsSnapshot {
    SettingsSnapshot {
        revision: 1,
        app_version: "3.0.0".to_owned(),
        language_code: Some("en".to_owned()),
        font: String::new(),
        theme_mode: ThemeMode::System,
        enable_auto_start_up: false,
        auto_download_update: false,
        enable_debug_mode: false,
        search_window_height: 320,
        enable_search_window_animation: true,
        search_window_cover_taskbar: false,
        show_dock_icon: true,
        show_paste_panel_button: true,
        paste_panel_button_size: PastePanelButtonSize::Normal,
        enable_pasteboard_listening: true,
        paste_primary_type_only: false,
        legacy_software_compatibility: false,
        enable_url_preview: true,
        enable_sound_effect: true,
        source_exclusions: Vec::new(),
        source_exclusion_patterns: Vec::new(),
        enable_record_text: true,
        enable_record_url: true,
        enable_record_html: true,
        enable_record_rtf: true,
        enable_record_image: true,
        enable_record_file: true,
        enable_record_color: true,
        max_non_file_paste_size_mib: 16,
        max_backup_file_size_mib: 64,
        large_file_destination_path: String::new(),
        resolved_large_file_destination_path: "/tmp".to_owned(),
        port: 13135,
        enable_discovery: true,
        use_network_interfaces: Vec::new(),
        unresolved_legacy_network_interfaces: Vec::new(),
        enable_encrypt_sync: true,
        enable_clipboard_relay: false,
        enable_auto_paste_pull: true,
        enable_auto_pull_write_clipboard: false,
        enable_remote_show_pairing_code: true,
        enable_sync_text: true,
        enable_sync_url: true,
        enable_sync_html: true,
        enable_sync_rtf: true,
        enable_sync_image: true,
        enable_sync_file: true,
        enable_sync_color: true,
        enabled_sync_file_size_limit: true,
        max_sync_file_size_mib: 128,
        use_default_storage_path: true,
        storage_path: String::new(),
        effective_storage_path: "/tmp/crosspaste".to_owned(),
        enable_expiration_cleanup: true,
        image_clean_time_index: 0,
        file_clean_time_index: 0,
        text_retention_minutes: 0,
        clear_system_clipboard_on_expire: false,
        enable_threshold_cleanup: true,
        max_storage_mib: 1024,
        cleanup_percentage: 20,
        show_tutorial: false,
        last_seen_changelog_version: "3.0.0".to_owned(),
        show_changelog_badge: false,
        ocr_language: String::new(),
        use_manual_proxy: false,
        proxy_type: String::new(),
        proxy_host: String::new(),
        proxy_port: String::new(),
        show_grant_accessibility: false,
        show_install_cli_prompt: false,
        enable_mcp_server: false,
        mcp_server_port: 13130,
        linux_remote_desktop_restore_token: String::new(),
    }
}

fn dummy_devices_snapshot(qr_expires_at: i64, acceptance_open_until: i64) -> DevicesSnapshot {
    DevicesSnapshot {
        revision: 1,
        local_device: LocalDeviceViewModel {
            app_instance_id: "local".to_owned(),
            device_name: "Linux".to_owned(),
            user_name: "tester".to_owned(),
            app_version: "3.0.0".to_owned(),
            device_id: "dev-1".to_owned(),
            platform_kind: DevicePlatformKind::Linux,
            platform_display_name: "Linux".to_owned(),
            platform_version: "6.0".to_owned(),
            arch: "x86_64".to_owned(),
            port: 13135,
        },
        online_devices: Vec::new(),
        offline_devices: Vec::new(),
        nearby_devices: Vec::new(),
        blocked_devices: Vec::new(),
        searching_nearby: false,
        unverified_device: None,
        pairing_sessions: Vec::new(),
        acceptance_open_until,
        acceptance_locked: false,
        show_pairing_code_seq: 0,
        qr_code_payload: Some("crosspaste://test-payload".to_owned()),
        qr_code_expires_at: qr_expires_at,
    }
}

fn dummy_callbacks() -> MainWindowCallbacks {
    MainWindowCallbacks {
        on_quit: Rc::new(|| {}),
        on_hidden: Rc::new(|| {}),
        on_open_external: Rc::new(|_| {}),
        on_open_local_path: Rc::new(|_| {}),
        on_preview_search_height: Rc::new(|_| {}),
        on_end_preview_search_height: Rc::new(|| {}),
        on_check_for_updates: Rc::new(|| {}),
        on_set_hotkeys_paused: Rc::new(|_| {}),
        on_configure_wayland_shortcuts: Rc::new(|| false),
        on_recover_after_migration_failure: Rc::new(|_| {}),
    }
}

fn find_first_widget<T: IsA<gtk4::Widget>>(root: &gtk4::Widget) -> Option<T> {
    if let Ok(found) = root.clone().downcast::<T>() {
        return Some(found);
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find_first_widget::<T>(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn collect_widgets<T: IsA<gtk4::Widget>>(root: &gtk4::Widget, out: &mut Vec<T>) {
    if let Ok(found) = root.clone().downcast::<T>() {
        out.push(found);
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        collect_widgets(&c, out);
        child = c.next_sibling();
    }
}

fn collect_label_texts(root: &gtk4::Widget, out: &mut Vec<String>) {
    if let Ok(lbl) = root.clone().downcast::<gtk4::Label>() {
        out.push(lbl.text().to_string());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        collect_label_texts(&c, out);
        child = c.next_sibling();
    }
}

/// Invoked from the single GTK4 Xvfb test thread in `ui::tests::xvfb_gtk4_menus_css_and_submenus`.
pub(crate) fn assert_xvfb_main_window_in_place_updates() {
    let app = gtk4::Application::builder()
        .application_id("com.crosspaste.linux.test.mainwindow")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE)
        .expect("register test gtk4::Application");
    let shell = AppShellCoordinator::new();
    let ctrl = MainWindowController::new(
        &app,
        DisplayServer::X11,
        shell,
        Rc::new(AppStores::new("en")),
        theme_palette(false),
        dummy_callbacks(),
    );
    let initial_settings = dummy_settings_snapshot();
    ctrl.apply_settings_snapshot(initial_settings.clone());

    // --- StorageSettings: sibling counter draft preservation on blur writeback ---
    ctrl.navigate_and_clear_stack(MainWindowRoute::StorageSettings, None);
    let mut entries: Vec<gtk4::Entry> = Vec::new();
    collect_widgets(ctrl.content_container.upcast_ref(), &mut entries);
    assert!(entries.len() >= 2, "expected multiple storage counters");
    let first_entry = entries[0].clone();
    let second_entry = entries[1].clone();
    let first_weak = first_entry.downgrade();
    let second_weak = second_entry.downgrade();

    // Simulate editing counter 1 to 32, moving to counter 2 and typing draft "4", then
    // receiving the async SettingsSnapshot from counter 1's save.
    first_entry.set_text("32");
    second_entry.set_text("4");
    let mut after_first_save = initial_settings;
    after_first_save.max_non_file_paste_size_mib = 32;
    ctrl.stores
        .settings
        .borrow_mut()
        .apply_settings_snapshot(after_first_save.clone());
    ctrl.on_settings_updated(&after_first_save);

    assert!(
        first_weak.upgrade().is_some() && second_weak.upgrade().is_some(),
        "counter writeback must sync in place without destroying sibling entries"
    );
    assert_eq!(first_entry.text().as_str(), "32");
    assert_eq!(
        second_entry.text().as_str(),
        "4",
        "sibling counter draft must be preserved across first counter writeback"
    );

    // --- StorageSettings: in-place refresh, stale-filter guard & slow >5s query ---
    let stale_all_token = ctrl
        .stores
        .storage
        .borrow_mut()
        .stats_tracker_mut()
        .begin_request(false, false)
        .expect("stale All request token");

    // Switch to Tagged -> resets generation, animates sliding segmented control, and preserves mounted counter entries
    let storage_thumb: gtk4::DrawingArea = find_first_widget(ctrl.content_container.upcast_ref())
        .expect("Storage All/Tagged toggle must use AnimatedSegmentedControl thumb");
    assert!(storage_thumb.has_css_class("cp-animated-segmented-thumb"));
    ctrl.set_storage_stats_tagged_only(true);
    assert!(
        second_weak.upgrade().is_some(),
        "All/Tagged toggle must preserve counter entry in place"
    );
    let mut storage_btns: Vec<gtk4::Button> = Vec::new();
    collect_widgets(ctrl.content_container.upcast_ref(), &mut storage_btns);
    let seg_btns: Vec<&gtk4::Button> = storage_btns
        .iter()
        .filter(|b| b.has_css_class("cp-animated-segmented-item"))
        .collect();
    assert_eq!(seg_btns.len(), 2);
    assert!(!seg_btns[0].has_css_class("cp-active"));
    assert!(seg_btns[1].has_css_class("cp-active"));
    assert_eq!(second_entry.text().as_str(), "4");

    let slow_tagged_token = ctrl
        .stores
        .storage
        .borrow_mut()
        .stats_tracker_mut()
        .begin_request(true, false)
        .expect("Tagged request token");
    // Periodic 5s tick while slow Tagged query is still running must be skipped
    assert_eq!(
        ctrl.stores
            .storage
            .borrow_mut()
            .stats_tracker_mut()
            .begin_request(true, true),
        None,
        "periodic poll must skip while slow query is in flight"
    );

    // Stale All response arrives late -> must be ignored
    ctrl.events.post(MainEvent::StorageStats {
        token: stale_all_token,
        result: Box::new(Ok(StorageStatisticsViewModel {
            paste_count: 999,
            paste_size_formatted: "999 MB".to_owned(),
            ..Default::default()
        })),
    });
    ctrl.drain_events();
    assert!(
        ctrl.stores.storage.borrow().storage_stats().is_none(),
        "stale All response must be ignored"
    );

    // Slow Tagged query finally completes after skipped 5s tick -> must still update UI
    ctrl.events.post(MainEvent::StorageStats {
        token: slow_tagged_token,
        result: Box::new(Ok(StorageStatisticsViewModel {
            paste_count: 7,
            paste_size_formatted: "1.2 MB".to_owned(),
            ..Default::default()
        })),
    });
    ctrl.drain_events();

    assert!(
        second_weak.upgrade().is_some(),
        "StorageStats arrival must update table in place without destroying counter entry"
    );
    assert_eq!(second_entry.text().as_str(), "4");
    let mut labels = Vec::new();
    collect_label_texts(ctrl.content_container.upcast_ref(), &mut labels);
    assert!(labels.iter().any(|t| t == "7"));
    assert!(labels.iter().any(|t| t == "1.2 MB"));
    assert!(!labels.iter().any(|t| t == "999 MB"));

    // --- PairingCode: 1s countdown updates in place without rebuilding switch ---
    let now = now_epoch_ms();
    ctrl.stores
        .devices
        .borrow_mut()
        .set_snapshot_for_test(Some(dummy_devices_snapshot(now + 30_000, now + 60_000)));
    ctrl.navigate_and_clear_stack(MainWindowRoute::PairingCode, None);

    let switch_widget: gtk4::Switch =
        find_first_widget(ctrl.content_container.upcast_ref()).expect("remote pairing switch");
    let switch_weak = switch_widget.downgrade();

    // Advance expiry timestamps and trigger the 1s countdown refresh
    if let Some(snap) = ctrl.stores.devices.borrow_mut().snapshot_mut() {
        snap.qr_code_expires_at = now + 5_000;
        snap.acceptance_open_until = now + 10_000;
    }
    assert!(devices_pages::refresh_pairing_code_countdown(&ctrl));
    assert!(
        switch_weak.upgrade().is_some(),
        "1s countdown refresh must preserve remote pairing switch instance"
    );
    let mut pairing_labels = Vec::new();
    collect_label_texts(ctrl.content_container.upcast_ref(), &mut pairing_labels);
    assert!(
        pairing_labels
            .iter()
            .any(|t| t.contains('5') || t.contains('4')),
        "QR expiry label should reflect updated countdown: {pairing_labels:?}"
    );

    // --- About: animated brand logo, keyboard activation, social circles, heart icon,
    //            and zero vertical scroll range with real application CSS mounted ---
    let palette = theme_palette(false);
    let css_provider = gtk4::CssProvider::new();
    css_provider.load_from_data(&crate::ui::theme_css::build_search_window_css(
        &palette,
        crate::layout_metrics::SearchWindowMetrics::default(),
        "",
    ));
    let display = gdk::Display::default().expect("default display");
    gtk4::style_context_add_provider_for_display(
        &display,
        &css_provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    ctrl.navigate_and_clear_stack(MainWindowRoute::About, None);

    let mut all_buttons: Vec<gtk4::Button> = Vec::new();
    collect_widgets(ctrl.content_container.upcast_ref(), &mut all_buttons);
    let logo_btn = all_buttons
        .iter()
        .find(|b| b.has_css_class("cp-about-logo-btn"))
        .expect("About page must wrap animated logo in a focusable GtkButton");
    assert!(
        logo_btn.is_focusable(),
        "About logo button must remain keyboard focusable"
    );
    let logo_canvas: gtk4::DrawingArea = find_first_widget(logo_btn.upcast_ref())
        .expect("About logo button must contain animated brand logo DrawingArea");
    assert!(logo_canvas.has_css_class("cp-about-logo"));
    assert_eq!(logo_canvas.content_width(), 64);
    assert_eq!(logo_canvas.content_height(), 64);

    // Verify shared GtkButton::clicked activation path (mouse + keyboard Enter/Space).
    let debug_toggles = Rc::new(Cell::new(0_u8));
    let debug_toggles_cb = Rc::clone(&debug_toggles);
    let standalone_logo = crate::ui::animated_logo::build_animated_crosspaste_logo(
        palette.brand_gradient,
        64,
        Some(Rc::new(move || {
            debug_toggles_cb.set(debug_toggles_cb.get() + 1);
        })),
    );
    let standalone_btn: gtk4::Button = standalone_logo
        .downcast()
        .expect("debug-enabled animated logo must be a GtkButton");
    assert!(standalone_btn.is_focusable());
    for _ in 0..4 {
        standalone_btn.emit_clicked();
    }
    assert_eq!(debug_toggles.get(), 0);
    standalone_btn.emit_clicked();
    assert_eq!(debug_toggles.get(), 1);

    let social_count = all_buttons
        .iter()
        .filter(|b| b.has_css_class("cp-social-circle"))
        .count();
    assert_eq!(social_count, 3, "expected 3 About social circle buttons");
    let about_row_count = all_buttons
        .iter()
        .filter(|b| b.has_css_class("cp-about-row"))
        .count();
    assert_eq!(
        about_row_count, 5,
        "expected 5 compact About navigation rows"
    );

    let mut all_images: Vec<gtk4::Image> = Vec::new();
    collect_widgets(ctrl.content_container.upcast_ref(), &mut all_images);
    assert!(
        all_images
            .iter()
            .any(|img| img.has_css_class("cp-about-heart")),
        "expected red heart Favorite icon in About footer"
    );

    // Layout at the default 600x700 Main Window size with real application CSS active,
    // then assert zero vertical scroll range on the ScrolledWindow.
    ctrl.window.set_default_size(
        MainWindowMetrics::DEFAULT_WIDTH,
        MainWindowMetrics::DEFAULT_HEIGHT,
    );
    ctrl.window.set_size_request(
        MainWindowMetrics::DEFAULT_WIDTH,
        MainWindowMetrics::DEFAULT_HEIGHT,
    );
    ctrl.window.present();

    let scrolled: gtk4::ScrolledWindow = ctrl
        .content_container
        .ancestor(gtk4::ScrolledWindow::static_type())
        .and_downcast()
        .expect("content_container must live inside a ScrolledWindow");
    let content_pane_height =
        MainWindowMetrics::DEFAULT_HEIGHT - MainWindowMetrics::WINDOW_DECORATION_HEIGHT;

    let ctx = glib::MainContext::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
    while std::time::Instant::now() < deadline {
        while ctx.iteration(false) {}
        if scrolled.height() >= content_pane_height && scrolled.vadjustment().page_size() > 0.0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for _ in 0..5 {
        while ctx.iteration(false) {}
    }

    let (_min_h, nat_h, _, _) = ctrl.content_container.measure(
        gtk4::Orientation::Vertical,
        MainWindowMetrics::CONTENT_WIDTH,
    );
    assert!(
        nat_h <= content_pane_height,
        "About page natural height ({nat_h}px) with app CSS must fit in {content_pane_height}px content pane"
    );

    let vadj = scrolled.vadjustment();
    assert!(
        vadj.page_size() >= f64::from(content_pane_height) - 1.0,
        "expected default content pane page_size >= {} (got {})",
        content_pane_height,
        vadj.page_size()
    );
    assert!(
        vadj.upper() <= vadj.page_size() + 0.5,
        "About page must have zero vertical scroll range at default window size with app CSS (upper={}, page_size={}, nat_h={nat_h})",
        vadj.upper(),
        vadj.page_size()
    );

    // --- Devices page: 1:1 cards, FAB, in-window modals, Pairing v3 boxes & token popup ---
    {
        use crosspaste_ui_core::{DeviceVersionRelation, PairingRole, PairingSessionViewModel};

        let online_dev = DeviceUiModel {
            app_instance_id: "peer-online".to_owned(),
            device_id: "dev-online".to_owned(),
            device_name: "MacBook Pro".to_owned(),
            note_name: None,
            display_name: "MacBook Pro".to_owned(),
            platform_kind: DevicePlatformKind::Macos,
            platform_display_name: "macOS".to_owned(),
            platform_version: "15.0".to_owned(),
            arch: "aarch64".to_owned(),
            channel: DeviceTransportChannel::Lan,
            online: true,
            lan_online: true,
            cloud_online: false,
            allow_send: true,
            allow_receive: true,
            lan: Some(DeviceLanInfo {
                user_name: "alice".to_owned(),
                app_version: "3.0.0".to_owned(),
                connect_host_address: Some("192.168.1.20".to_owned()),
                port: 13135,
                connect_state: DeviceConnectState::Connected,
                allow_send: true,
                allow_receive: true,
                version_relation: DeviceVersionRelation::EqualTo,
                is_legacy_transport: false,
            }),
            cloud: None,
        };
        let offline_dev = DeviceUiModel {
            app_instance_id: "peer-offline".to_owned(),
            device_id: "dev-offline".to_owned(),
            device_name: "Win Desktop".to_owned(),
            note_name: None,
            display_name: "Win Desktop".to_owned(),
            platform_kind: DevicePlatformKind::Windows,
            platform_display_name: "Windows".to_owned(),
            platform_version: "11".to_owned(),
            arch: "x86_64".to_owned(),
            channel: DeviceTransportChannel::Lan,
            online: false,
            lan_online: false,
            cloud_online: false,
            allow_send: true,
            allow_receive: true,
            lan: Some(DeviceLanInfo {
                user_name: "bob".to_owned(),
                app_version: "3.0.0".to_owned(),
                connect_host_address: None,
                port: 13135,
                connect_state: DeviceConnectState::Disconnected,
                allow_send: true,
                allow_receive: true,
                version_relation: DeviceVersionRelation::EqualTo,
                is_legacy_transport: false,
            }),
            cloud: None,
        };
        let mut devices_snap = dummy_devices_snapshot(now + 30_000, now + 60_000);
        devices_snap.online_devices = vec![online_dev.clone()];
        devices_snap.offline_devices = vec![offline_dev];

        // First verify a connected legacy v3 peer renders the inline upgrade hint row,
        // and that upgrading to Protocol v4 (next snapshot revision) clears it.
        {
            let mut legacy_snap = devices_snap.clone();
            legacy_snap.online_devices[0]
                .lan
                .as_mut()
                .unwrap()
                .is_legacy_transport = true;
            ctrl.handle_devices_snapshot(legacy_snap);
            ctrl.navigate_and_clear_stack(MainWindowRoute::Devices, None);
            while ctx.iteration(false) {}
            let mut legacy_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut legacy_boxes);
            assert_eq!(
                legacy_boxes
                    .iter()
                    .filter(|b| b.has_css_class("cp-device-legacy-hint"))
                    .count(),
                1,
                "connected legacy v3 device card must render upgrade hint row"
            );
        }

        devices_snap.revision += 1;
        ctrl.handle_devices_snapshot(devices_snap.clone());
        ctrl.navigate_and_clear_stack(MainWindowRoute::Devices, None);

        // Individual device cards (Local + Online = 2) + NotFound card with StoreBadge
        let mut boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut boxes);
        let device_cards: Vec<&gtk4::Box> = boxes
            .iter()
            .filter(|b| b.has_css_class("cp-device-card"))
            .collect();
        assert_eq!(
            device_cards.len(),
            2,
            "expected 2 individual device cards (local + 1 online)"
        );
        // Protocol v4 online peer must not render the legacy transport upgrade hint.
        assert_eq!(
            boxes
                .iter()
                .filter(|b| b.has_css_class("cp-device-legacy-hint"))
                .count(),
            0,
            "v4 device card must not show legacy transport upgrade hint"
        );
        let mut local_main_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(device_cards[0].upcast_ref(), &mut local_main_btns);
        let local_main_btn = local_main_btns
            .into_iter()
            .find(|b| b.has_css_class("cp-device-card-main"))
            .expect("local device card must wrap its primary action in a GtkButton");
        let mut paired_card_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(device_cards[1].upcast_ref(), &mut paired_card_btns);
        let paired_main_btn = paired_card_btns
            .iter()
            .find(|b| b.has_css_class("cp-device-card-main"))
            .cloned()
            .expect("paired device card must expose its primary action as a GtkButton");
        let paired_trailing_btn = paired_card_btns
            .iter()
            .find(|b| b.has_css_class("cp-device-circle-btn"))
            .cloned()
            .expect("paired device card must keep trailing circular buttons as sibling GtkButtons");

        // Regression (P1): real GTK4 TabForward traversal across Devices page must visit
        // the local card button, the paired card primary button, AND its trailing button.
        // Also verify device cards never vertically expand to fill the viewport.
        let layout_deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while std::time::Instant::now() < layout_deadline {
            while ctx.iteration(false) {}
            if device_cards.iter().all(|c| c.height() > 0) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut initial_card_heights: Vec<i32> = Vec::new();
        for card in &device_cards {
            assert!(
                !card.vexpands(),
                "device cards must not propagate vexpand into the Devices list"
            );
            let h = card.height();
            assert!(
                (64..=96).contains(&h),
                "device card allocated height ({h}px) must stay at natural row height, not stretch"
            );
            initial_card_heights.push(h);
        }

        // Regression: clicking local device card opens CurrentDeviceDialog; the modal card
        // must NOT attach a GestureClick that steals presses from its close button.
        local_main_btn.emit_clicked();
        while ctx.iteration(false) {}
        assert!(
            ctrl.devices_modal_host.is_visible(),
            "clicking local device card must open CurrentDeviceDialog"
        );
        let mut current_modal_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(
            ctrl.devices_modal_host.upcast_ref(),
            &mut current_modal_boxes,
        );
        let modal_card = current_modal_boxes
            .iter()
            .find(|b| b.has_css_class("cp-devices-modal-card"))
            .expect("expected CurrentDeviceDialog modal card");
        let modal_card_controllers = modal_card.observe_controllers();
        for i in 0..modal_card_controllers.n_items() {
            if let Some(obj) = modal_card_controllers.item(i) {
                assert!(
                    !obj.is::<gtk4::GestureClick>(),
                    "modal card must not attach GestureClick that cancels child GtkButton clicks"
                );
            }
        }
        let mut current_modal_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(modal_card.upcast_ref(), &mut current_modal_btns);
        let close_btn = current_modal_btns
            .into_iter()
            .find(|b| b.has_css_class("cp-dialog-close-btn"))
            .expect("CurrentDeviceDialog must render a close button");
        assert!(is_inside_devices_modal_card(
            Some(close_btn.clone().upcast()),
            ctrl.devices_modal_host.upcast_ref()
        ));
        assert!(!is_inside_devices_modal_card(
            Some(ctrl.devices_modal_host.clone().upcast()),
            ctrl.devices_modal_host.upcast_ref()
        ));
        close_btn.emit_clicked();
        while ctx.iteration(false) {}
        assert!(
            !ctrl.devices_modal_host.is_visible(),
            "clicking CurrentDeviceDialog close button must dismiss the modal"
        );

        assert!(local_main_btn.grab_focus());
        let mut reached_paired_main = false;
        let mut reached_paired_trailing = false;
        for _ in 0..24 {
            ctrl.window.child_focus(gtk4::DirectionType::TabForward);
            if let Some(focused) = gtk4::prelude::RootExt::focus(&ctrl.window) {
                if focused == *paired_main_btn.upcast_ref::<gtk4::Widget>() {
                    reached_paired_main = true;
                }
                if focused == *paired_trailing_btn.upcast_ref::<gtk4::Widget>() {
                    reached_paired_trailing = true;
                }
            }
            if reached_paired_main && reached_paired_trailing {
                break;
            }
        }
        assert!(
            reached_paired_main,
            "TabForward traversal must reach the paired device card primary GtkButton"
        );
        assert!(
            reached_paired_trailing,
            "TabForward traversal must also reach the paired device card trailing action button"
        );
        assert!(
            boxes.iter().any(|b| b.has_css_class("cp-sync-tag-synced")),
            "expected synced state tag"
        );
        assert!(
            boxes
                .iter()
                .any(|b| b.has_css_class("cp-device-large-card")),
            "expected empty nearby card"
        );

        // Floating Add Device button pinned in content_fab_host
        assert!(ctrl.content_fab_host.is_visible());
        let fab: gtk4::Button = find_first_widget(ctrl.content_fab_host.upcast_ref())
            .expect("expected floating Add Device button");
        assert!(fab.has_css_class("cp-add-device-fab"));
        assert!(
            fab.grab_focus(),
            "FAB must accept focus before opening modal"
        );
        while ctx.iteration(false) {}

        // Open AddDeviceDialog -> focus traps strictly inside devices_modal_host
        fab.emit_clicked();
        while ctx.iteration(false) {}
        assert!(
            ctrl.devices_modal_host.is_visible(),
            "clicking FAB must open centered in-window AddDeviceDialog"
        );
        assert!(
            !ctrl.main_row.can_focus() && !ctrl.main_row.can_target(),
            "background main_row must be excluded from focus and pointer targeting while modal is open"
        );
        let initial_focus = gtk4::prelude::RootExt::focus(&ctrl.window)
            .expect("opening AddDeviceDialog must move focus into the modal");
        assert!(
            initial_focus.is_ancestor(&ctrl.devices_modal_host),
            "initial modal focus must be inside devices_modal_host"
        );
        for _ in 0..8 {
            ctrl.window.child_focus(gtk4::DirectionType::TabForward);
            let focused = gtk4::prelude::RootExt::focus(&ctrl.window)
                .expect("TabForward inside modal must retain focus");
            assert!(
                focused.is_ancestor(&ctrl.devices_modal_host),
                "TabForward must not escape open devices modal into background widgets"
            );
        }
        for _ in 0..4 {
            ctrl.window.child_focus(gtk4::DirectionType::TabBackward);
            let focused = gtk4::prelude::RootExt::focus(&ctrl.window)
                .expect("TabBackward inside modal must retain focus");
            assert!(
                focused.is_ancestor(&ctrl.devices_modal_host),
                "TabBackward must not escape open devices modal into background widgets"
            );
        }

        // Regression (P0): AddDeviceFinished(Added) while AddDeviceDialog is mounted must
        // close cleanly without panicking on a double RefCell borrow, and restore main_row focus.
        let seq_direct = ctrl.add_device_dialog_seq.get();
        ctrl.in_flight_add_device_seq.set(Some(seq_direct));
        ctrl.events.post(MainEvent::AddDeviceFinished {
            dialog_seq: seq_direct,
            ip: "192.168.1.99".to_owned(),
            port: 13135,
            result: Ok(AddDeviceOutcome::Added),
        });
        ctrl.drain_events();
        while ctx.iteration(false) {}
        assert!(
            !ctrl.devices_modal_host.is_visible(),
            "AddDeviceFinished(Added) must close the AddDevice modal"
        );
        assert!(ctrl.active_devices_dialog.borrow().is_none());
        assert!(ctrl.active_add_device_modal.borrow().is_none());
        assert!(!ctrl.is_add_device_busy());
        assert!(
            ctrl.main_row.can_focus() && ctrl.main_row.can_target(),
            "closing modal must restore main_row focusability and pointer targeting"
        );
        let restored_focus = gtk4::prelude::RootExt::focus(&ctrl.window)
            .expect("closing modal must restore focus to previously focused control");
        assert!(
            restored_focus.is_ancestor(&ctrl.main_row),
            "restored focus must return inside main_row"
        );

        // Regression (P1): unverified_device arriving before AddDeviceFinished(Added) must
        // still dismiss the underlying AddDevice dialog so it does not reappear after pairing.
        fab.emit_clicked();
        while ctx.iteration(false) {}
        let seq_raced = ctrl.add_device_dialog_seq.get();
        ctrl.in_flight_add_device_seq.set(Some(seq_raced));

        // Unverified device auto-opens PairingV3TrustDeviceDialog with 6 PIN boxes in place
        let mut unverified_dev = online_dev.clone();
        unverified_dev.app_instance_id = "peer-unverified".to_owned();
        unverified_dev.online = false;
        unverified_dev.lan_online = false;
        unverified_dev.lan.as_mut().unwrap().connect_state = DeviceConnectState::Unverified;
        let mut snap_unverified = devices_snap.clone();
        snap_unverified.unverified_device = Some(unverified_dev.clone());
        ctrl.handle_devices_snapshot(snap_unverified.clone());
        assert!(ctrl.devices_modal_host.is_visible());
        assert!(ctrl.active_add_device_modal.borrow().is_none());
        assert!(ctrl.active_pairing_modal.borrow().is_some());

        // In-flight AddDeviceFinished(Added) completes while pairing modal is on top
        ctrl.events.post(MainEvent::AddDeviceFinished {
            dialog_seq: seq_raced,
            ip: "192.168.1.100".to_owned(),
            port: 13135,
            result: Ok(AddDeviceOutcome::Added),
        });
        ctrl.drain_events();
        assert!(
            ctrl.active_devices_dialog.borrow().is_none(),
            "AddDeviceFinished(Added) must clear underlying AddDevice dialog even while pairing modal is active"
        );
        assert!(
            ctrl.active_pairing_modal.borrow().is_some() && ctrl.devices_modal_host.is_visible(),
            "closing underlying AddDevice dialog must keep active pairing modal undisturbed"
        );

        let mut modal_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut modal_boxes);
        let pairing_card = modal_boxes
            .iter()
            .find(|b| b.has_css_class("cp-pairing-modal-card"))
            .expect("expected PairingV3 modal card with cp-pairing-modal-card");
        let pairing_frame = pairing_card
            .parent()
            .expect("expected fixed-width frame around PairingV3 modal card");
        let (frame_min_w, frame_nat_w, _, _) =
            pairing_frame.measure(gtk4::Orientation::Horizontal, -1);
        assert_eq!(
            (frame_min_w, frame_nat_w),
            (360, 360),
            "PairingV3 modal frame must clamp outer width to Kotlin dialogWidth = 360px"
        );
        let pin_row = modal_boxes
            .iter()
            .find(|b| b.has_css_class("cp-pin-row"))
            .expect("expected .cp-pin-row in PairingV3 modal")
            .clone();
        let pin_boxes: Vec<gtk4::Box> = modal_boxes
            .iter()
            .filter(|b| b.has_css_class("cp-pin-digit-box"))
            .cloned()
            .collect();
        let pin_carets: Vec<gtk4::Box> = modal_boxes
            .into_iter()
            .filter(|b| b.has_css_class("cp-pin-caret"))
            .collect();
        assert_eq!(pin_boxes.len(), 6, "expected 6 PIN input boxes");
        assert_eq!(pin_carets.len(), 6, "expected 6 PIN box carets");
        let first_pin_weak = pin_boxes[0].downgrade();

        // Background snapshot update preserves the Pairing v3 modal widgets in place, and once
        // the initiator session is ready + unlocked the PIN row automatically grabs focus.
        snap_unverified.revision += 1;
        snap_unverified.pairing_sessions = vec![PairingSessionViewModel {
            session_id: "init-1".to_owned(),
            role: PairingRole::Initiator,
            peer_display_name: unverified_dev.display_name.clone(),
            peer_app_instance_id: unverified_dev.app_instance_id.clone(),
            peer_key_fingerprint_display: "3d3efb8f".to_owned(),
            pin: None,
            pin_expires_at: now + 30_000,
            token_generation: 1,
            state: PairingSessionState::PinAvailable,
            created_at: now,
        }];
        ctrl.handle_devices_snapshot(snap_unverified);
        ctrl.events.post(MainEvent::PairingStartFinished {
            peer_app_instance_id: unverified_dev.app_instance_id.clone(),
            result: Ok(PairingV3UiResult::SessionReady {
                session_id: "init-1".to_owned(),
                token_generation: 1,
                pin_expires_at: now + 30_000,
                peer_key_fingerprint_display: "3d3efb8f".to_owned(),
            }),
        });
        ctrl.drain_events();
        while ctx.iteration(false) {}
        assert!(
            first_pin_weak.upgrade().is_some(),
            "DevicesSnapshot update must update Pairing v3 modal in place"
        );
        if pin_row.is_mapped() {
            assert!(
                pin_row.is_focus(),
                "PIN row must automatically grab focus once session is unlocked"
            );
        }

        // Clearing unverified_device must close the modal overlay completely (no stale AddDevice form).
        // Also verify remote `show_pairing_code_seq` + incoming acceptor token keeps the current
        // route (even a non-Devices page such as Settings) instead of jumping to PairingCode,
        // while displaying TokenPopupOverlay over it (1:1 macOS/Windows).
        ctrl.navigate_and_clear_stack(MainWindowRoute::Settings, None);
        assert_eq!(
            ctrl.router.borrow().current_route(),
            MainWindowRoute::Settings
        );
        let mut snap_token = devices_snap.clone();
        snap_token.revision += 2;
        snap_token.show_pairing_code_seq += 1;
        snap_token.pairing_sessions = vec![PairingSessionViewModel {
            session_id: "acc-1".to_owned(),
            role: PairingRole::Acceptor,
            peer_display_name: "iPhone".to_owned(),
            peer_app_instance_id: "iphone-1".to_owned(),
            peer_key_fingerprint_display: "11:22:33:44".to_owned(),
            pin: Some("654321".to_owned()),
            pin_expires_at: now + 25_000,
            token_generation: 1,
            state: PairingSessionState::PinAvailable,
            created_at: now,
        }];
        ctrl.handle_devices_snapshot(snap_token);
        assert_eq!(
            ctrl.router.borrow().current_route(),
            MainWindowRoute::Settings,
            "remote showPairingCode + incoming acceptor token must keep current route instead of jumping to PairingCode"
        );
        assert!(
            !ctrl.devices_modal_host.is_visible(),
            "clearing unverified_device must not resurface a stale AddDevice form"
        );
        assert!(ctrl.active_add_device_modal.borrow().is_none());
        assert!(ctrl.token_overlay_host.is_visible());
        let mut token_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.token_overlay_host.upcast_ref(), &mut token_boxes);
        assert_eq!(
            token_boxes
                .iter()
                .filter(|b| b.has_css_class("cp-token-display"))
                .count(),
            6,
            "expected 6 OTP display boxes in TokenPopupOverlay"
        );
        assert!(
            token_boxes
                .iter()
                .any(|b| b.has_css_class("cp-token-progress-fill")),
            "expected draining progress bar in TokenPopupOverlay"
        );
        ctrl.navigate_and_clear_stack(MainWindowRoute::Devices, None);

        // Regression (P1): Tab traversal + keyboard activation (GtkWidget::activate, bound to
        // Return/Space on GtkButton) opens NearbyDeviceDetail and DeviceDetail cleanly.
        let nearby_dev = crosspaste_ui_core::NearbyDeviceViewModel {
            app_instance_id: "nearby-1".to_owned(),
            device_id: "dev-nearby-1".to_owned(),
            device_name: "Pixel Phone".to_owned(),
            user_name: "carol".to_owned(),
            app_version: "3.0.0".to_owned(),
            platform_kind: DevicePlatformKind::Android,
            platform_display_name: "Android".to_owned(),
            platform_version: "15".to_owned(),
            arch: "arm64".to_owned(),
            host_addresses: vec!["192.168.1.55".to_owned()],
            port: 13135,
        };
        let mut snap_with_nearby = devices_snap.clone();
        snap_with_nearby.revision += 3;
        snap_with_nearby.nearby_devices = vec![nearby_dev];
        ctrl.handle_devices_snapshot(snap_with_nearby.clone());
        while ctx.iteration(false) {}

        let mut all_card_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut all_card_boxes);
        let all_cards: Vec<&gtk4::Box> = all_card_boxes
            .iter()
            .filter(|b| b.has_css_class("cp-device-card"))
            .collect();
        assert_eq!(all_cards.len(), 3, "expected local + online + nearby cards");
        let layout_deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while std::time::Instant::now() < layout_deadline {
            while ctx.iteration(false) {}
            if all_cards.iter().all(|c| c.height() > 0) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            all_cards[0].height(),
            initial_card_heights[0],
            "local device card height must stay constant when nearby devices appear"
        );
        assert_eq!(
            all_cards[1].height(),
            initial_card_heights[1],
            "paired device card height must stay constant when nearby devices appear"
        );
        assert!(
            !all_cards[2].vexpands() && (64..=96).contains(&all_cards[2].height()),
            "nearby device card must stay at natural row height (got {}px)",
            all_cards[2].height()
        );

        let mut nearby_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(all_cards[2].upcast_ref(), &mut nearby_btns);
        let nearby_main_btn = nearby_btns
            .iter()
            .find(|b| b.has_css_class("cp-device-card-main"))
            .cloned()
            .expect("nearby device card must expose primary GtkButton");
        let nearby_trailing_count = nearby_btns
            .iter()
            .filter(|b| b.has_css_class("cp-device-circle-btn"))
            .count();
        assert_eq!(
            nearby_trailing_count, 2,
            "nearby card must have Block + Pair buttons"
        );

        let mut online_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(all_cards[1].upcast_ref(), &mut online_btns);
        let online_main_btn = online_btns
            .iter()
            .find(|b| b.has_css_class("cp-device-card-main"))
            .cloned()
            .expect("online device card must expose primary GtkButton");

        assert!(online_main_btn.grab_focus());
        let mut reached_nearby_main = false;
        for _ in 0..24 {
            ctrl.window.child_focus(gtk4::DirectionType::TabForward);
            if gtk4::prelude::RootExt::focus(&ctrl.window)
                .is_some_and(|w| w == *nearby_main_btn.upcast_ref::<gtk4::Widget>())
            {
                reached_nearby_main = true;
                break;
            }
        }
        assert!(
            reached_nearby_main,
            "TabForward traversal must reach nearby device card primary GtkButton"
        );
        assert!(
            nearby_main_btn.activate(),
            "activating focused nearby card button (Enter/Space) must trigger primary action"
        );
        let activate_deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
        while ctrl.router.borrow().current_route() != MainWindowRoute::NearbyDeviceDetail
            && std::time::Instant::now() < activate_deadline
        {
            while ctx.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            ctrl.router.borrow().current_route(),
            MainWindowRoute::NearbyDeviceDetail
        );
        ctrl.navigate_back();
        assert_eq!(
            ctrl.router.borrow().current_route(),
            MainWindowRoute::Devices
        );
        while ctx.iteration(false) {}

        // Re-locate paired card primary button after returning to Devices, Tab to it, and activate
        let mut back_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut back_boxes);
        let back_cards: Vec<&gtk4::Box> = back_boxes
            .iter()
            .filter(|b| b.has_css_class("cp-device-card"))
            .collect();
        let mut back_local_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(back_cards[0].upcast_ref(), &mut back_local_btns);
        let back_local_main = back_local_btns
            .into_iter()
            .find(|b| b.has_css_class("cp-device-card-main"))
            .expect("local card main button");
        let mut back_paired_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(back_cards[1].upcast_ref(), &mut back_paired_btns);
        let back_paired_main = back_paired_btns
            .into_iter()
            .find(|b| b.has_css_class("cp-device-card-main"))
            .expect("paired card main button");

        assert!(back_local_main.grab_focus());
        let mut tabbed_to_paired_main = false;
        for _ in 0..16 {
            ctrl.window.child_focus(gtk4::DirectionType::TabForward);
            if gtk4::prelude::RootExt::focus(&ctrl.window)
                .is_some_and(|w| w == *back_paired_main.upcast_ref::<gtk4::Widget>())
            {
                tabbed_to_paired_main = true;
                break;
            }
        }
        assert!(
            tabbed_to_paired_main,
            "TabForward from local card must focus paired card primary GtkButton"
        );
        assert!(
            back_paired_main.activate(),
            "activating focused paired card button (Enter/Space) must open DeviceDetail"
        );
        let activate_deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
        while ctrl.router.borrow().current_route() != MainWindowRoute::DeviceDetail
            && std::time::Instant::now() < activate_deadline
        {
            while ctx.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            ctrl.router.borrow().current_route(),
            MainWindowRoute::DeviceDetail
        );
        assert!(!ctrl.content_fab_host.is_visible());
        let mut detail_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut detail_boxes);
        let detail_header = detail_boxes
            .iter()
            .find(|b| b.has_css_class("cp-device-card"))
            .expect("expected non-clickable device header card on DeviceDetail");
        assert!(
            !detail_header.is_focusable(),
            "non-clickable DeviceDetail header card must not be keyboard-focusable"
        );
        let mut detail_header_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(detail_header.upcast_ref(), &mut detail_header_btns);
        assert!(
            !detail_header_btns
                .iter()
                .any(|b| b.has_css_class("cp-device-card-main")),
            "non-clickable DeviceDetail header card must not wrap primary content in a GtkButton"
        );
        let mut snap_removed = snap_with_nearby;
        snap_removed.revision += 1;
        snap_removed.online_devices.clear();
        ctrl.handle_devices_snapshot(snap_removed);
        assert_eq!(
            ctrl.router.borrow().current_route(),
            MainWindowRoute::Devices,
            "removing the inspected device must return to Devices root"
        );
    }

    // --- PairingCode: white rounded QR card must stay 1:1 square (240x240 content + 1px border)
    //     with symmetric horizontal and vertical padding at default Main Window width ---
    {
        let now = now_epoch_ms();
        ctrl.stores
            .devices
            .borrow_mut()
            .set_snapshot_for_test(Some(dummy_devices_snapshot(now + 30_000, now + 60_000)));
        ctrl.navigate_and_clear_stack(MainWindowRoute::PairingCode, None);

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        let mut qr_box_size = (0, 0);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            let mut boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut boxes);
            if let Some(qr_box) = boxes.iter().find(|b| b.has_css_class("cp-pairing-qr-box"))
                && qr_box.width() > 0
                && qr_box.height() > 0
            {
                qr_box_size = (qr_box.width(), qr_box.height());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for _ in 0..5 {
            while ctx.iteration(false) {}
        }

        let mut boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut boxes);
        let qr_box = boxes
            .iter()
            .find(|b| b.has_css_class("cp-pairing-qr-box"))
            .expect("expected .cp-pairing-qr-box on PairingCode page");
        let (qr_w, qr_h) = (qr_box.width(), qr_box.height());
        assert!(
            qr_w > 0 && qr_h > 0,
            "QR card must be laid out (initial={qr_box_size:?}, final=({qr_w}, {qr_h}))"
        );
        assert_eq!(
            qr_w, qr_h,
            "QR white rounded card must be strictly square so left/right padding matches top/bottom (got {qr_w}x{qr_h})"
        );
        assert_eq!(
            qr_w, 240,
            "QR white rounded card content box must be 240x240, got {qr_w}x{qr_h}"
        );
        let qr_canvas: gtk4::DrawingArea = find_first_widget(qr_box.upcast_ref())
            .expect("QR card should render via fixed-size DrawingArea");
        assert_eq!(qr_canvas.width(), 240);
        assert_eq!(qr_canvas.height(), 240);
    }

    // --- Extension Proxy section: macOS/Windows parity (no redundant header, radio rows,
    //     HTTP/SOCKS AnimatedSegmentedControl, labeled Host/Port entries, full-width Save pill) ---
    {
        ctrl.proxy_expanded.set(false);
        ctrl.stores
            .settings
            .borrow_mut()
            .set_snapshot_for_test(Some(dummy_settings_snapshot()));
        ctrl.navigate_and_clear_stack(MainWindowRoute::Extension, None);
        while ctx.iteration(false) {}

        // Only one section header (`extension`) should appear — no extra header above Proxy card.
        let mut ext_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut ext_labels);
        let section_headers: Vec<&gtk4::Label> = ext_labels
            .iter()
            .filter(|l| l.has_css_class("cp-section-header"))
            .collect();
        assert_eq!(
            section_headers.len(),
            1,
            "Extension hub should not render a separate Proxy section header above the card"
        );

        let mut boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut boxes);
        let proxy_card = boxes
            .iter()
            .find(|b| b.has_css_class("cp-proxy-card"))
            .expect("expected .cp-proxy-card on Extension page");

        let revealer: gtk4::Revealer = find_first_widget(proxy_card.upcast_ref())
            .expect("Proxy card must use a Revealer for collapsible content");
        assert!(!revealer.reveals_child());

        let mut proxy_images: Vec<gtk4::Image> = Vec::new();
        collect_widgets(proxy_card.upcast_ref(), &mut proxy_images);
        let chevron = proxy_images
            .iter()
            .find(|img| img.has_css_class("cp-proxy-chevron"))
            .expect("expected ExpandMore .cp-proxy-chevron on Proxy header");
        assert!(!chevron.has_css_class("cp-expanded"));

        let mut proxy_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(proxy_card.upcast_ref(), &mut proxy_btns);
        let header_btn = proxy_btns
            .iter()
            .find(|b| b.has_css_class("cp-setting-row"))
            .expect("expected clickable Proxy header row");
        header_btn.emit_clicked();
        while ctx.iteration(false) {}

        assert!(ctrl.proxy_expanded.get());
        assert!(revealer.reveals_child());
        assert!(chevron.has_css_class("cp-expanded"));

        let radio_btns: Vec<&gtk4::Button> = proxy_btns
            .iter()
            .filter(|b| b.has_css_class("cp-proxy-radio-row"))
            .collect();
        assert_eq!(
            radio_btns.len(),
            2,
            "expected No proxy + Manual proxy radio rows"
        );

        let mut proxy_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(proxy_card.upcast_ref(), &mut proxy_boxes);
        let radio_rings: Vec<&gtk4::Box> = proxy_boxes
            .iter()
            .filter(|b| b.has_css_class("cp-proxy-radio-ring"))
            .collect();
        assert_eq!(radio_rings.len(), 2);
        assert!(radio_rings[0].has_css_class("cp-selected"));
        assert!(!radio_rings[1].has_css_class("cp-selected"));

        let save_btn = proxy_btns
            .iter()
            .find(|b| b.has_css_class("cp-proxy-save-btn"))
            .expect("expected full-width .cp-proxy-save-btn");
        assert!(
            !save_btn.is_visible(),
            "manual proxy fields must remain hidden while No proxy is selected"
        );

        // Switch to Manual proxy configuration
        radio_btns[1].emit_clicked();
        while ctx.iteration(false) {}
        assert!(!radio_rings[0].has_css_class("cp-selected"));
        assert!(radio_rings[1].has_css_class("cp-selected"));
        assert!(save_btn.is_visible());

        // Verify HTTP / SOCKS AnimatedSegmentedControl has sliding thumb canvas & updates active class
        let thumb_canvas: gtk4::DrawingArea = find_first_widget(proxy_card.upcast_ref())
            .expect("expected sliding thumb DrawingArea in AnimatedSegmentedControl");
        assert!(thumb_canvas.has_css_class("cp-animated-segmented-thumb"));

        let proto_btns: Vec<&gtk4::Button> = proxy_btns
            .iter()
            .filter(|b| b.has_css_class("cp-animated-segmented-item"))
            .collect();
        assert_eq!(proto_btns.len(), 2);
        assert!(proto_btns[0].has_css_class("cp-active"));
        assert!(!proto_btns[1].has_css_class("cp-active"));

        // Wait for layout so thumb canvas has real dimensions before toggling SOCKS/HTTP
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            if thumb_canvas.width() > 0 && thumb_canvas.height() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(thumb_canvas.width() > 0 && thumb_canvas.height() > 0);

        proto_btns[1].emit_clicked();
        while ctx.iteration(false) {}
        assert!(!proto_btns[0].has_css_class("cp-active"));
        assert!(proto_btns[1].has_css_class("cp-active"));
        // Toggle back to HTTP so tick callback is actively mid-flight before page teardown check
        proto_btns[0].emit_clicked();
        while ctx.iteration(false) {}
        assert!(proto_btns[0].has_css_class("cp-active"));
        assert!(!proto_btns[1].has_css_class("cp-active"));

        // Verify labeled Host and Port dialog entries and centered radio indicator geometry
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            if radio_rings[1].width() > 0 && save_btn.width() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for _ in 0..5 {
            while ctx.iteration(false) {}
        }
        // GTK4 `width()`/`height()` report the content box (`14x14` + `2px` border = `18x18` outer ring).
        assert_eq!(radio_rings[1].width(), 14);
        assert_eq!(radio_rings[1].height(), 14);
        let manual_dot: gtk4::Box = radio_rings[1]
            .first_child()
            .and_downcast()
            .expect("radio ring must contain centered inner dot");
        assert_eq!(manual_dot.width(), 10);
        assert_eq!(manual_dot.height(), 10);
        let dot_bounds = manual_dot
            .compute_bounds(radio_rings[1])
            .expect("dot bounds relative to ring");
        assert!(
            (dot_bounds.x() - 2.0).abs() <= 0.5 && (dot_bounds.y() - 2.0).abs() <= 0.5,
            "radio dot must be centered inside 14x14 ring content box (got x={}, y={})",
            dot_bounds.x(),
            dot_bounds.y()
        );

        let mut proxy_entries: Vec<gtk4::Entry> = Vec::new();
        collect_widgets(proxy_card.upcast_ref(), &mut proxy_entries);
        assert_eq!(proxy_entries.len(), 2);
        assert!(proxy_entries[0].has_css_class("cp-dialog-entry"));
        assert!(proxy_entries[1].has_css_class("cp-dialog-entry"));
        assert!(
            proxy_entries[0].width() > proxy_entries[1].width(),
            "Host entry ({}) should be wider than Port entry ({})",
            proxy_entries[0].width(),
            proxy_entries[1].width()
        );
        assert!(
            proxy_entries[1].width() <= 120,
            "Port entry width ({}) should stay compact (~110px)",
            proxy_entries[1].width()
        );

        // Switch back to No proxy
        radio_btns[0].emit_clicked();
        while ctx.iteration(false) {}
        assert!(radio_rings[0].has_css_class("cp-selected"));
        assert!(!radio_rings[1].has_css_class("cp-selected"));
        assert!(!save_btn.is_visible());

        // Verify navigating away releases the Proxy card, sliding thumb, protocol buttons, and Host/Port entries
        let proxy_card_weak = proxy_card.downgrade();
        let thumb_weak = thumb_canvas.downgrade();
        let http_btn_weak = proto_btns[0].downgrade();
        let socks_btn_weak = proto_btns[1].downgrade();
        let host_entry_weak = proxy_entries[0].downgrade();
        let port_entry_weak = proxy_entries[1].downgrade();
        drop(thumb_canvas);
        drop(manual_dot);
        drop(proxy_entries);
        drop(proxy_boxes);
        drop(proxy_btns);
        drop(proxy_images);
        drop(revealer);
        drop(boxes);
        drop(ext_labels);

        ctrl.navigate_and_clear_stack(MainWindowRoute::About, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            if proxy_card_weak.upgrade().is_none()
                && thumb_weak.upgrade().is_none()
                && http_btn_weak.upgrade().is_none()
                && socks_btn_weak.upgrade().is_none()
                && host_entry_weak.upgrade().is_none()
                && port_entry_weak.upgrade().is_none()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            proxy_card_weak.upgrade().is_none(),
            "Proxy card must be dropped after leaving Extension page"
        );
        assert!(
            thumb_weak.upgrade().is_none(),
            "AnimatedSegmentedControl sliding thumb must not leak via tick/draw closures"
        );
        assert!(
            http_btn_weak.upgrade().is_none() && socks_btn_weak.upgrade().is_none(),
            "Proxy protocol buttons must not leak via signal reference cycles"
        );
        assert!(
            host_entry_weak.upgrade().is_none() && port_entry_weak.upgrade().is_none(),
            "Proxy Host/Port entries must not leak via save closure reference cycles"
        );
    }

    // Verify Export & Import UI parity: WrapFlowBox multi-row chips, advanced filtering
    // counter toggle, fixed bottom bar with in-place progress updates, selected file row,
    // persistent cross-route state, dismissible outcome banner, and clean widget teardown.
    {
        // 1. Export page
        ctrl.navigate_and_clear_stack(MainWindowRoute::ExportData, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            if ctrl.content_bottom_bar_host.is_visible() && ctrl.content_container.width() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            ctrl.content_bottom_bar_host.is_visible(),
            "ExportData must mount fixed bottom bar"
        );

        let mut export_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut export_btns);
        let chips: Vec<gtk4::Button> = export_btns
            .iter()
            .filter(|b| b.has_css_class("cp-export-type-chip"))
            .cloned()
            .collect();
        assert_eq!(chips.len(), 7, "Export page must render all 7 type chips");
        assert!(
            chips.iter().all(|c| c.has_css_class("cp-selected")),
            "All 7 export type chips start selected"
        );

        // Wait until chips receive layout allocations and verify wrapping onto >= 2 rows.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            if chips.iter().all(|c| c.width() > 0 && c.height() > 0) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let flow_parent = chips[0]
            .parent()
            .expect("Export chips must sit inside WrapFlowBox");
        let mut row_ys: Vec<i32> = chips
            .iter()
            .filter_map(|c| c.compute_bounds(&flow_parent).map(|r| r.y().round() as i32))
            .collect();
        row_ys.sort_unstable();
        row_ys.dedup();
        assert!(
            row_ys.len() >= 2,
            "7 export chips should wrap across at least 2 rows inside 439px pane (got y={row_ys:?})"
        );

        // Verify selected chip icon & label inherit the paste type's foreground color,
        // and unselected chip reverts to generic muted/onSurface foregrounds.
        let url_chip = &chips[1];
        assert!(url_chip.has_css_class("cp-export-kind-url"));
        let url_pair = palette.paste_type_icons.for_kind(PasteKind::Url);
        let expected_url_fg = crate::color::ArgbColor::from_u32(url_pair.color);
        let mut url_icons: Vec<gtk4::Image> = Vec::new();
        collect_widgets(url_chip.upcast_ref(), &mut url_icons);
        let mut url_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(url_chip.upcast_ref(), &mut url_labels);
        assert_eq!(url_icons.len(), 1);
        assert_eq!(url_labels.len(), 1);
        let rgba_close = |actual: gdk::RGBA, exp: crate::color::ArgbColor| {
            let (er, eg, eb, ea) = (
                f32::from(exp.r) / 255.0,
                f32::from(exp.g) / 255.0,
                f32::from(exp.b) / 255.0,
                f32::from(exp.a) / 255.0,
            );
            (actual.red() - er).abs() < 0.02
                && (actual.green() - eg).abs() < 0.02
                && (actual.blue() - eb).abs() < 0.02
                && (actual.alpha() - ea).abs() < 0.02
        };
        #[allow(deprecated)]
        let sel_icon_color = url_icons[0].style_context().color();
        #[allow(deprecated)]
        let sel_label_color = url_labels[0].style_context().color();
        assert!(
            rgba_close(sel_icon_color, expected_url_fg),
            "Selected Url chip icon must inherit type color {expected_url_fg:?}, got {sel_icon_color:?}"
        );
        assert!(
            rgba_close(sel_label_color, expected_url_fg),
            "Selected Url chip label must inherit type color {expected_url_fg:?}, got {sel_label_color:?}"
        );

        // Focus Url chip and toggle it via click (keyboard Space equivalent):
        // must update in place without rebuilding widgets or losing keyboard focus.
        assert!(
            url_chip.grab_focus(),
            "Url export chip should accept keyboard focus"
        );
        while ctx.iteration(false) {}
        assert_eq!(
            gtk4::prelude::GtkWindowExt::focus(&ctrl.window).as_ref(),
            Some(url_chip.upcast_ref::<gtk4::Widget>()),
            "Window focus must be on Url export chip before toggle"
        );
        url_chip.emit_clicked();
        while ctx.iteration(false) {}
        assert!(
            !url_chip.has_css_class("cp-selected"),
            "Clicking focused Url chip must deselect it in place"
        );
        assert_eq!(
            gtk4::prelude::GtkWindowExt::focus(&ctrl.window).as_ref(),
            Some(url_chip.upcast_ref::<gtk4::Widget>()),
            "Toggling an export chip must preserve keyboard focus on the same button"
        );
        #[allow(deprecated)]
        let unsel_icon_color = url_icons[0].style_context().color();
        #[allow(deprecated)]
        let unsel_label_color = url_labels[0].style_context().color();
        assert!(
            rgba_close(
                unsel_icon_color,
                crate::color::ArgbColor::from_u32(palette.scheme.on_surface_variant)
            ),
            "Unselected Url chip icon must revert to on_surface_variant, got {unsel_icon_color:?}"
        );
        assert!(
            rgba_close(
                unsel_label_color,
                crate::color::ArgbColor::from_u32(palette.scheme.on_surface)
            ),
            "Unselected Url chip label must revert to on_surface, got {unsel_label_color:?}"
        );
        // Toggle Url chip back to selected and confirm focus still stays on it.
        url_chip.emit_clicked();
        while ctx.iteration(false) {}
        assert!(url_chip.has_css_class("cp-selected"));
        assert_eq!(
            gtk4::prelude::GtkWindowExt::focus(&ctrl.window).as_ref(),
            Some(url_chip.upcast_ref::<gtk4::Widget>())
        );
        drop((url_icons, url_labels));

        // Toggle Max backup file size switch to reveal counter row.
        assert!(
            !ctrl
                .stores
                .storage
                .borrow()
                .export_state()
                .size_filter_enabled,
            "size filter starts disabled"
        );
        ctrl.set_export_size_filter_enabled(true);
        while ctx.iteration(false) {}
        let mut counters: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut counters);
        assert!(
            counters.iter().any(|b| b.has_css_class("cp-counter")),
            "Enabling size filter must reveal MB counter row"
        );

        // Deselecting all kinds disables the bottom Export action button.
        for kind in crate::stores::storage_store::EXPORTABLE_PASTE_KINDS {
            ctrl.toggle_export_kind(kind);
        }
        while ctx.iteration(false) {}
        let mut bottom_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_bottom_bar_host.upcast_ref(), &mut bottom_btns);
        let export_action_btn = bottom_btns
            .iter()
            .find(|b| b.has_css_class("cp-transfer-action-btn"))
            .cloned()
            .expect("Export fixed bottom bar must contain action button");
        assert!(
            !export_action_btn.is_sensitive(),
            "Export button must disable when zero types are selected"
        );

        // Re-select Text, verify button re-enables, and verify in-place progress update.
        ctrl.toggle_export_kind(PasteKind::Text);
        while ctx.iteration(false) {}
        let mut bottom_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_bottom_bar_host.upcast_ref(), &mut bottom_btns);
        let export_action_btn = bottom_btns
            .iter()
            .find(|b| b.has_css_class("cp-transfer-action-btn"))
            .cloned()
            .expect("Export bottom action button");
        assert!(export_action_btn.is_sensitive());

        let export_listener = {
            let mut st = ctrl.stores.storage.borrow_mut();
            st.export_state_mut().begin_export();
            st.begin_export_progress_listener(|| {})
        };
        ctrl.render_content();
        while ctx.iteration(false) {}
        let mut bottom_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_bottom_bar_host.upcast_ref(), &mut bottom_btns);
        let active_export_btn = bottom_btns
            .iter()
            .find(|b| b.has_css_class("cp-transfer-action-btn"))
            .cloned()
            .expect("Export action button during progress");
        let active_export_btn_weak = active_export_btn.downgrade();
        export_listener.on_progress(0.45);
        ctrl.drain_storage_progress_mailboxes();
        while ctx.iteration(false) {}
        assert!(
            active_export_btn_weak.upgrade().is_some(),
            "ExportProgress must update bottom bar in place without rebuilding widgets"
        );
        let export_lbl_text = active_export_btn
            .child()
            .and_downcast::<gtk4::Label>()
            .map(|l| l.text().to_string())
            .unwrap_or_default();
        assert_eq!(export_lbl_text, "45%");
        ctrl.events.post(MainEvent::ExportFinished(Ok(
            crosspaste_ui_core::ExportResult::Empty,
        )));
        ctrl.drain_events();
        while ctx.iteration(false) {}

        // Capture WeakRef before leaving ExportData to confirm clean teardown.
        let flow_weak = flow_parent.downgrade();
        drop(flow_parent);
        drop(chips);
        drop(export_btns);
        drop(counters);
        drop(bottom_btns);
        drop(export_action_btn);
        drop(active_export_btn);

        // 2. Import page: empty picker -> selected file row -> route persistence ->
        //    in-place progress -> dismissible outcome banner -> clean teardown.
        ctrl.navigate_and_clear_stack(MainWindowRoute::ImportData, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            if flow_weak.upgrade().is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            flow_weak.upgrade().is_none(),
            "WrapFlowBox must drop cleanly when leaving ExportData"
        );
        assert!(ctrl.content_bottom_bar_host.is_visible());

        let mut import_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut import_boxes);
        let hero_badge = import_boxes
            .iter()
            .find(|b| b.has_css_class("cp-import-hero-badge"))
            .cloned()
            .expect("Empty import state must render hero UploadFile badge");
        let empty_card = import_boxes
            .iter()
            .find(|b| b.has_css_class("cp-setting-card"))
            .cloned()
            .expect("Empty import state must render setting card");
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            if hero_badge.height() > 0 && empty_card.height() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(hero_badge.width(), 64, "Hero badge must be 64px wide");
        assert_eq!(hero_badge.height(), 64, "Hero badge must be 64px tall");
        assert!(
            empty_card.height() > 160 && empty_card.height() <= 290,
            "Empty import card must stay compact instead of vertically stretching (got {}px)",
            empty_card.height()
        );
        drop((hero_badge, empty_card));
        assert!(
            import_boxes
                .iter()
                .any(|b| b.has_css_class("cp-inline-alert-info")),
            "Import page must render merge notice info banner"
        );
        let mut import_bottom_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(
            ctrl.content_bottom_bar_host.upcast_ref(),
            &mut import_bottom_btns,
        );
        let import_btn = import_bottom_btns
            .iter()
            .find(|b| b.has_css_class("cp-transfer-action-btn"))
            .cloned()
            .expect("Import bottom action button");
        assert!(
            !import_btn.is_sensitive(),
            "Import button must stay disabled before a .data file is chosen"
        );

        // Select a real temp .data file and verify SelectedFileRow + persistence across routes.
        let tmp_archive = std::env::temp_dir().join("crosspaste_xvfb_test_backup.data");
        let _ = std::fs::write(&tmp_archive, vec![0u8; 2048]);
        ctrl.select_import_file(tmp_archive.clone());
        while ctx.iteration(false) {}

        let mut selected_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut selected_btns);
        assert!(
            selected_btns
                .iter()
                .any(|b| b.has_css_class("cp-import-remove-btn")),
            "Selected file row must include remove icon button"
        );
        let mut selected_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut selected_labels);
        assert!(
            selected_labels
                .iter()
                .any(|l| l.text() == "crosspaste_xvfb_test_backup.data"),
            "Selected file row must display chosen filename"
        );

        // Navigate away and back; selected archive must persist.
        ctrl.navigate_and_clear_stack(MainWindowRoute::About, None);
        while ctx.iteration(false) {}
        assert!(
            !ctrl.content_bottom_bar_host.is_visible(),
            "Leaving ImportData must hide fixed bottom bar"
        );
        ctrl.navigate_and_clear_stack(MainWindowRoute::ImportData, None);
        while ctx.iteration(false) {}
        assert_eq!(
            ctrl.stores
                .storage
                .borrow()
                .import_state()
                .selected_path
                .as_deref(),
            Some(tmp_archive.as_path())
        );

        // Simulate importing + in-place progress + partial outcome dismissal.
        let import_listener = {
            let mut st = ctrl.stores.storage.borrow_mut();
            let _ = st.import_state_mut().begin_import();
            st.begin_import_progress_listener(|| {})
        };
        ctrl.render_content();
        while ctx.iteration(false) {}
        let mut active_imp_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(
            ctrl.content_bottom_bar_host.upcast_ref(),
            &mut active_imp_btns,
        );
        let active_imp_btn = active_imp_btns
            .iter()
            .find(|b| b.has_css_class("cp-transfer-action-btn"))
            .cloned()
            .expect("Import action button during progress");
        let active_imp_weak = active_imp_btn.downgrade();
        import_listener.on_progress(0.62);
        ctrl.drain_storage_progress_mailboxes();
        while ctx.iteration(false) {}
        assert!(
            active_imp_weak.upgrade().is_some(),
            "ImportProgress must update bottom bar in place"
        );
        let imp_lbl_text = active_imp_btn
            .child()
            .and_downcast::<gtk4::Label>()
            .map(|l| l.text().to_string())
            .unwrap_or_default();
        assert!(
            imp_lbl_text.contains("62%"),
            "Import button label should show 62% progress, got {imp_lbl_text:?}"
        );

        ctrl.events.post(MainEvent::ImportFinished {
            file_name: "crosspaste_xvfb_test_backup.data".into(),
            result: Ok(ImportResult::Completed {
                success_count: 3,
                total_count: 5,
            }),
        });
        ctrl.drain_events();
        while ctx.iteration(false) {}
        let mut outcome_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut outcome_boxes);
        assert!(
            outcome_boxes
                .iter()
                .any(|b| b.has_css_class("cp-inline-alert-warn")),
            "Partial import must render warning outcome alert card"
        );
        let mut dismiss_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut dismiss_btns);
        let dismiss_btn = dismiss_btns
            .iter()
            .find(|b| b.has_css_class("cp-inline-alert-dismiss"))
            .cloned()
            .expect("Outcome alert card must have dismiss button");
        dismiss_btn.emit_clicked();
        while ctx.iteration(false) {}
        assert!(
            ctrl.stores
                .storage
                .borrow()
                .import_state()
                .outcome
                .is_none(),
            "Clicking outcome dismiss button must clear outcome card"
        );

        let _ = std::fs::remove_file(&tmp_archive);
        drop((
            import_boxes,
            import_bottom_btns,
            import_btn,
            selected_btns,
            selected_labels,
            active_imp_btns,
            active_imp_btn,
            outcome_boxes,
            dismiss_btns,
            dismiss_btn,
        ));

        ctrl.navigate_and_clear_stack(MainWindowRoute::About, None);
        while ctx.iteration(false) {}
        assert!(!ctrl.content_bottom_bar_host.is_visible());
    }

    // Verify Secondary Settings Sub-Pages parity (MCP, OCR, CLI Tool, Plugins + consent modal
    // & drift guard, Notification Center + clear modal, ChangeLog, Share, Shortcuts + modal).
    {
        // 1. MCP Settings (including in-place state sync without destroying sibling buttons)
        ctrl.navigate_and_clear_stack(MainWindowRoute::McpSettings, None);
        while ctx.iteration(false) {}
        let mut mcp_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut mcp_boxes);
        assert!(
            mcp_boxes.iter().any(|b| b.has_css_class("cp-counter")),
            "MCP Settings must use unified numeric counter control for port"
        );
        let mut mcp_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut mcp_labels);
        let mcp_cmd_lbl = mcp_labels
            .iter()
            .find(|l| l.has_css_class("cp-code-text") && l.text().contains("claude mcp add"))
            .cloned()
            .expect("MCP Settings must render selectable monospace Claude CLI command");
        let mut mcp_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut mcp_btns);
        let mcp_copy_btn = mcp_btns
            .iter()
            .find(|b| b.has_css_class("cp-dialog-filled-btn"))
            .cloned()
            .expect("MCP Settings must render Copy button");
        let mut updated_mcp_settings = ctrl.stores.settings.borrow().snapshot().cloned().unwrap();
        updated_mcp_settings.revision = updated_mcp_settings.revision.saturating_add(1);
        updated_mcp_settings.mcp_server_port = 9123;
        ctrl.stores.settings.borrow_mut().set_mcp_updating(true);
        assert!(
            ctrl.sync_mcp_page_in_place(&updated_mcp_settings, false),
            "MCP page must update in place while saving"
        );
        mcp_copy_btn.emit_clicked();
        while ctx.iteration(false) {}
        assert!(
            ctrl.stores.settings.borrow().pending_mcp_copy(),
            "Clicking Copy while MCP port save is in flight must queue copy instead of dropping"
        );
        ctrl.events
            .post(MainEvent::McpSettingsUpdateFinished(Ok(Box::new(
                updated_mcp_settings.clone(),
            ))));
        ctrl.drain_events();
        assert!(
            mcp_copy_btn.parent().is_some(),
            "MCP in-place update must keep sibling Copy button mounted without rebuilding"
        );
        assert!(
            mcp_cmd_lbl.text().contains("9123"),
            "MCP command label must update in place to the newly saved port"
        );
        assert!(!ctrl.stores.settings.borrow().pending_mcp_copy());

        // Queued MCP copy must be cancelled on window hide and must not clobber clipboard.
        ctrl.stores.settings.borrow_mut().set_mcp_updating(true);
        mcp_copy_btn.emit_clicked();
        assert!(ctrl.stores.settings.borrow().pending_mcp_copy());
        ctrl.on_window_hidden();
        assert!(
            !ctrl.stores.settings.borrow().pending_mcp_copy(),
            "Hiding the window must cancel any queued MCP copy action"
        );
        ctrl.stores.settings.borrow_mut().set_mcp_updating(false);

        // Toggling MCP switch twice while an enable save is in flight must reverse to false.
        let mcp_switch_row = mcp_btns
            .iter()
            .find(|b| b.has_css_class("cp-setting-row"))
            .cloned()
            .expect("MCP Settings must render clickable switch row button");
        {
            let mut st = ctrl.stores.settings.borrow_mut();
            st.set_mcp_updating(true);
            st.set_in_flight_mcp_toggle(Some(true));
        }
        assert!(
            ctrl.sync_mcp_page_in_place(&updated_mcp_settings, false),
            "In-flight MCP toggle must reflect optimistic target state"
        );
        mcp_switch_row.emit_clicked();
        while ctx.iteration(false) {}
        assert_eq!(
            ctrl.stores.settings.borrow().pending_mcp_toggle(),
            Some(false),
            "Second click while enable toggle is in flight must queue disabling (false)"
        );
        {
            let mut st = ctrl.stores.settings.borrow_mut();
            st.set_mcp_updating(false);
            st.set_in_flight_mcp_toggle(None);
            st.set_pending_mcp_toggle(None);
        }

        // Stale older-revision MCP/OCR save completions must not overwrite newer settings.
        let mut stale_settings = updated_mcp_settings.clone();
        stale_settings.revision = updated_mcp_settings.revision.saturating_sub(1);
        stale_settings.mcp_server_port = 13130;
        stale_settings.ocr_language = "stale_lang".into();
        ctrl.events
            .post(MainEvent::McpSettingsUpdateFinished(Ok(Box::new(
                stale_settings.clone(),
            ))));
        ctrl.events
            .post(MainEvent::OcrLanguageSaveFinished(Ok(Box::new(
                stale_settings,
            ))));
        ctrl.drain_events();
        assert_eq!(
            ctrl.stores
                .settings
                .borrow()
                .snapshot()
                .map(|s| (s.revision, s.mcp_server_port)),
            Some((updated_mcp_settings.revision, 9123)),
            "Stale older-revision save results must not regress cached settings"
        );

        // 2. OCR Settings + queued sequential edits
        if let Some(s) = ctrl.stores.settings.borrow_mut().snapshot_mut() {
            s.ocr_language = "chi_sim+eng".into();
        }
        ctrl.navigate_and_clear_stack(MainWindowRoute::OcrSettings, None);
        while ctx.iteration(false) {}
        *ctrl.ocr_env.borrow_mut() = Some(crate::platform::ocr::LinuxOcrEnvironment {
            binary_path: Some(PathBuf::from("/usr/bin/tesseract")),
            version_line: Some("tesseract 5.3.0".into()),
            installed_languages: vec!["eng".into(), "chi_sim".into(), "jpn".into()],
            custom_tessdata_dir: None,
        });
        ctrl.render_content();
        let mut ocr_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut ocr_btns);
        assert!(
            ocr_btns.iter().any(|b| b.has_css_class("cp-ocr-move-btn")),
            "OCR Settings with 2+ languages must render reorder arrow buttons"
        );
        assert!(
            ocr_btns
                .iter()
                .any(|b| b.has_css_class("cp-ocr-pill-remove")),
            "OCR Settings must render Remove pills for loaded languages"
        );
        assert!(
            ocr_btns.iter().any(|b| b.has_css_class("cp-ocr-pill-add")),
            "OCR Settings must render Add pills for installed available languages"
        );
        // Simulate an in-flight OCR save and verify rapid consecutive mutations compose
        let _ = ctrl
            .stores
            .settings
            .borrow_mut()
            .ocr_save_queue_mut()
            .enqueue("eng+chi_sim".into(), "chi_sim+eng");
        ctrl.mutate_ocr_languages(|langs| {
            let mut next = langs.to_vec();
            next.push("jpn".into());
            next
        });
        assert_eq!(
            ctrl.effective_ocr_language(),
            "eng+chi_sim+jpn",
            "Subsequent OCR edit during an in-flight save must build on the latest draft"
        );
        ctrl.stores
            .settings
            .borrow_mut()
            .ocr_save_queue_mut()
            .finish(false);

        // 3. CLI Tool
        ctrl.navigate_and_clear_stack(MainWindowRoute::CliTool, None);
        while ctx.iteration(false) {}
        *ctrl.cli_status.borrow_mut() = Some(CliToolStatus {
            state: crosspaste_ui_core::CliSymlinkState::NotInstalled,
            command_name: "crosspaste".into(),
            binary_path: Some("/usr/lib/crosspaste/crosspaste-cli".into()),
            link_path: "/usr/local/bin/crosspaste".into(),
            shells: vec![crosspaste_ui_core::ShellAvailability {
                shell: "zsh".into(),
                available: true,
                resolved_path: Some("/usr/local/bin/crosspaste".into()),
            }],
        });
        ctrl.render_content();
        let mut cli_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut cli_btns);
        assert!(
            cli_btns
                .iter()
                .any(|b| b.has_css_class("cp-cli-action-btn")),
            "CLI Tool NotInstalled state must render inline action button inside status card"
        );
        let mut cli_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut cli_labels);
        assert!(
            cli_labels.iter().any(|l| {
                l.has_css_class("cp-code-text") && l.text() == "/usr/lib/crosspaste/crosspaste-cli"
            }),
            "CLI Tool must render monospace executable path card"
        );
        assert!(
            cli_labels
                .iter()
                .any(|l| l.has_css_class("cp-cli-shell-name") && l.text() == "zsh"),
            "CLI Tool must render shell availability row"
        );

        // 4. Plugins + EnablePlugin in-window consent modal + manifest drift guard
        let sample_plugin = PluginItemViewModel {
            id: Some("com.crosspaste.translate".into()),
            directory_name: "translate".into(),
            directory_path: "/tmp/plugins/translate".into(),
            is_app_bundled: false,
            runtime: "process".into(),
            is_service: false,
            display_name: "Translate".into(),
            version: Some("1.0.0".into()),
            paste_types: vec!["text".into()],
            supported_kinds: vec![PasteKind::Text],
            hosts: vec!["api.example.com".into()],
            capabilities: Vec::new(),
            capability_labels: Vec::new(),
            license_notice: None,
            actions: Vec::new(),
            enabled: false,
            toggleable: true,
            runnable: false,
            status_text: "Ready".into(),
            has_error_status: false,
            service_status: None,
            has_settings_ui: false,
            can_restart: false,
        };
        ctrl.stores.plugins.borrow_mut().set_snapshot(Some(
            crosspaste_ui_core::PluginListSnapshot {
                revision: 1,
                plugins_directory: "/tmp/plugins".into(),
                plugins: vec![sample_plugin.clone()],
            },
        ));
        ctrl.on_plugins_updated();
        ctrl.navigate_and_clear_stack(MainWindowRoute::Plugins, None);
        while ctx.iteration(false) {}
        let mut plg_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut plg_btns);
        let plg_row = plg_btns
            .iter()
            .find(|b| b.has_css_class("cp-plugin-row"))
            .cloned()
            .expect("Toggleable plugin must render clickable cp-plugin-row");
        plg_row.emit_clicked();
        while ctx.iteration(false) {}
        assert!(
            ctrl.devices_modal_host.is_visible(),
            "Clicking disabled plugin row must open centered in-window consent modal"
        );
        let mut modal_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut modal_labels);
        assert!(
            modal_labels
                .iter()
                .any(|l| l.text().contains("com.crosspaste.translate 1.0.0")),
            "EnablePlugin modal must display plugin metadata line"
        );
        // Trigger manifest drift -> modal must auto-dismiss
        let mut drifted = sample_plugin;
        drifted.hosts.push("changed.example.com".into());
        ctrl.stores.plugins.borrow_mut().set_snapshot(Some(
            crosspaste_ui_core::PluginListSnapshot {
                revision: 2,
                plugins_directory: "/tmp/plugins".into(),
                plugins: vec![drifted],
            },
        ));
        ctrl.on_plugins_updated();
        while ctx.iteration(false) {}
        assert!(
            !ctrl.devices_modal_host.is_visible(),
            "Manifest drift must auto-dismiss open EnablePlugin consent modal"
        );

        // 4b. Service plugin consent modal displays capabilities, capability drift dismisses,
        // and service row renders action buttons without nesting buttons.
        let service_plugin = PluginItemViewModel {
            id: Some("com.crosspaste.daemon".into()),
            directory_name: "daemon".into(),
            directory_path: "/tmp/plugins/daemon".into(),
            is_app_bundled: false,
            runtime: "service".into(),
            is_service: true,
            display_name: "Daemon".into(),
            version: Some("1.0.0".into()),
            paste_types: Vec::new(),
            supported_kinds: Vec::new(),
            hosts: Vec::new(),
            capabilities: vec!["devices.read".into()],
            capability_labels: vec!["Read paired devices and online status".into()],
            license_notice: None,
            actions: Vec::new(),
            enabled: false,
            toggleable: true,
            runnable: false,
            status_text: "1.0.0 · Background service".into(),
            has_error_status: false,
            service_status: Some(crosspaste_ui_core::ServicePluginStatus::Stopped),
            has_settings_ui: true,
            can_restart: true,
        };
        ctrl.stores.plugins.borrow_mut().set_snapshot(Some(
            crosspaste_ui_core::PluginListSnapshot {
                revision: 3,
                plugins_directory: "/tmp/plugins".into(),
                plugins: vec![service_plugin.clone()],
            },
        ));
        ctrl.on_plugins_updated();
        while ctx.iteration(false) {}
        let mut svc_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut svc_btns);
        assert_eq!(
            svc_btns
                .iter()
                .filter(|b| b.has_css_class("cp-plugin-action-btn"))
                .count(),
            2,
            "Service plugin with settings UI and restart enabled must show two sibling action buttons"
        );
        let svc_row = svc_btns
            .iter()
            .find(|b| b.has_css_class("cp-plugin-row"))
            .cloned()
            .expect("Toggleable service plugin must render clickable cp-plugin-row");
        svc_row.emit_clicked();
        while ctx.iteration(false) {}
        assert!(ctrl.devices_modal_host.is_visible());
        let mut svc_modal_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut svc_modal_labels);
        assert!(
            svc_modal_labels
                .iter()
                .any(|l| l.text().contains("Read paired devices and online status")),
            "Service plugin consent modal must list requested capabilities"
        );
        let mut cap_drifted = service_plugin;
        cap_drifted.capabilities.push("peer.psk".into());
        ctrl.stores.plugins.borrow_mut().set_snapshot(Some(
            crosspaste_ui_core::PluginListSnapshot {
                revision: 4,
                plugins_directory: "/tmp/plugins".into(),
                plugins: vec![cap_drifted],
            },
        ));
        ctrl.on_plugins_updated();
        while ctx.iteration(false) {}
        assert!(
            !ctrl.devices_modal_host.is_visible(),
            "Capability drift must auto-dismiss open EnablePlugin consent modal"
        );

        // 5. Notification Center + Clear All modal
        if ctrl.apply_saved_notifications_snapshot(NotificationCenterSnapshot {
            revision: 1,
            loaded: true,
            has_saved_notifications: true,
            entries: vec![crosspaste_ui_core::SavedNotificationViewModel {
                id: "n1".into(),
                title_key: "sync_warning".into(),
                title: "Sync warning".into(),
                message: Some("File skipped".into()),
                message_type: NotificationMessageType::Warning,
                created_at_ms: now_epoch_ms(),
                relative_time: "Just now".into(),
            }],
        }) {
            ctrl.on_saved_notifications_updated();
        }
        ctrl.navigate_and_clear_stack(MainWindowRoute::NotificationCenter, None);
        while ctx.iteration(false) {}
        let mut notif_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut notif_boxes);
        assert!(
            notif_boxes
                .iter()
                .any(|b| b.has_css_class("cp-notif-entry-card")),
            "Notification Center must render card-based entry rows"
        );
        let mut notif_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut notif_labels);
        assert!(
            notif_labels
                .iter()
                .any(|l| l.has_css_class("cp-notif-time-lbl") && l.text() == "Just now"),
            "Notification Center must render relative time label above each card"
        );
        let mut notif_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut notif_btns);
        let clear_notif_btn = notif_btns
            .iter()
            .find(|b| b.has_css_class("cp-notif-header-btn"))
            .cloned()
            .expect("Notification Center must render Clear all header button");
        let time_lbl = notif_labels
            .iter()
            .find(|l| l.has_css_class("cp-notif-time-lbl"))
            .cloned()
            .expect("Notification Center must have relative time label");
        // In-place relative-time update must preserve mounted header button & update label text.
        if ctrl.apply_saved_notifications_snapshot(NotificationCenterSnapshot {
            revision: 2,
            loaded: true,
            has_saved_notifications: true,
            entries: vec![crosspaste_ui_core::SavedNotificationViewModel {
                id: "n1".into(),
                title_key: "sync_warning".into(),
                title: "Sync warning".into(),
                message: Some("File skipped".into()),
                message_type: NotificationMessageType::Warning,
                created_at_ms: now_epoch_ms().saturating_sub(30_000),
                relative_time: "30s ago".into(),
            }],
        }) {
            ctrl.on_saved_notifications_updated();
        }
        assert!(
            clear_notif_btn.parent().is_some(),
            "Relative-time update must not destroy/rebuild Clear all button"
        );
        assert_eq!(time_lbl.text().as_str(), "30s ago");
        // Re-localized snapshot with same entry IDs must rebuild cards with updated title/message.
        if ctrl.apply_saved_notifications_snapshot(NotificationCenterSnapshot {
            revision: 2,
            loaded: true,
            has_saved_notifications: true,
            entries: vec![crosspaste_ui_core::SavedNotificationViewModel {
                id: "n1".into(),
                title_key: "sync_warning".into(),
                title: "同步警告".into(),
                message: Some("文件已跳过".into()),
                message_type: NotificationMessageType::Warning,
                created_at_ms: now_epoch_ms().saturating_sub(30_000),
                relative_time: "30 秒前".into(),
            }],
        }) {
            ctrl.on_saved_notifications_updated();
        }
        let mut relocalized_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut relocalized_labels);
        assert!(
            relocalized_labels.iter().any(|l| l.text() == "同步警告"),
            "Re-localized notification title with unchanged entry ID must refresh in UI"
        );
        assert!(
            relocalized_labels.iter().any(|l| l.text() == "文件已跳过"),
            "Re-localized notification message with unchanged entry ID must refresh in UI"
        );
        // Stale older-revision clear result must not overwrite newer snapshot (rev 2).
        ctrl.events
            .post(MainEvent::SavedNotificationsClearResult(Ok(
                NotificationCenterSnapshot {
                    revision: 1,
                    loaded: true,
                    has_saved_notifications: false,
                    entries: Vec::new(),
                },
            )));
        ctrl.drain_events();
        assert_eq!(
            ctrl.stores
                .notifications
                .borrow()
                .saved_notifications()
                .map(|s| (s.revision, s.entries.len())),
            Some((2, 1)),
            "Stale older-revision clear result must not regress newer notification snapshot"
        );
        // Re-collect Clear all button after clear-result render and open confirm modal.
        let mut notif_btns_after: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut notif_btns_after);
        let clear_notif_btn_after = notif_btns_after
            .iter()
            .find(|b| b.has_css_class("cp-notif-header-btn"))
            .cloned()
            .expect("Clear all button must remain visible for retained rev 2 notification");
        clear_notif_btn_after.emit_clicked();
        while ctx.iteration(false) {}
        assert!(
            ctrl.devices_modal_host.is_visible(),
            "Clear all button must open centered in-window confirmation modal"
        );
        ctrl.close_app_modal();
        while ctx.iteration(false) {}
        assert!(!ctrl.devices_modal_host.is_visible());

        // 6. ChangeLog
        ctrl.navigate_and_clear_stack(MainWindowRoute::ChangeLog, None);
        while ctx.iteration(false) {}
        let mut cl_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut cl_labels);
        assert!(
            cl_labels
                .iter()
                .any(|l| l.has_css_class("cp-changelog-version")),
            "ChangeLog must render flat version header"
        );

        // 7. Share
        ctrl.navigate_and_clear_stack(MainWindowRoute::Share, None);
        while ctx.iteration(false) {}
        let mut share_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut share_btns);
        let tile_btns: Vec<&gtk4::Button> = share_btns
            .iter()
            .filter(|b| b.has_css_class("cp-share-tile-btn"))
            .collect();
        assert_eq!(
            tile_btns.len(),
            8,
            "Share page must render 8 platform tiles"
        );
        assert!(
            tile_btns.iter().all(|b| b.tooltip_text().is_none()),
            "Share tiles must not duplicate visible platform names as tooltips"
        );
        let mut share_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut share_boxes);
        let badge_boxes: Vec<&gtk4::Box> = share_boxes
            .iter()
            .filter(|b| b.has_css_class("cp-share-tile-badge"))
            .collect();
        assert_eq!(badge_boxes.len(), 8, "Share page must render 8 icon badges");
        assert!(
            badge_boxes.iter().all(|b| b.size_request() == (60, 60)),
            "Share icon badges must be 60x60 matching Kotlin/macOS/Windows"
        );
        assert!(
            badge_boxes.iter().all(|b| !b.vexpands()),
            "Share icon badges must not propagate vertical expansion to stretch the grid card"
        );
        let mut share_images: Vec<gtk4::Image> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut share_images);
        assert_eq!(
            share_images
                .iter()
                .filter(|img| img.pixel_size() == 32)
                .count(),
            8,
            "Share platform icons must render at 32px matching Kotlin/macOS/Windows"
        );
        let mut share_labels: Vec<gtk4::Label> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut share_labels);
        let preview_lbl = share_labels
            .iter()
            .find(|l| l.has_css_class("cp-share-preview-text"))
            .expect("Share page must render preview text label");
        assert!(
            preview_lbl.is_selectable(),
            "Share preview text must remain selectable"
        );
        assert!(
            preview_lbl.is_focusable(),
            "Share preview text must remain focusable so Ctrl+C copies selected text"
        );
        assert_eq!(
            preview_lbl.selection_bounds(),
            None,
            "Share preview text must not be auto-selected when opening Share page"
        );
        assert!(
            !gtk4::prelude::GtkWindowExt::focus(&ctrl.window)
                .is_some_and(|w| w.has_css_class("cp-share-preview-text")),
            "Initial Share page focus must stay on sidebar navigation rather than preview text"
        );
        // Selecting text in preview_lbl and invoking GTK's copy-clipboard signal (Ctrl+C)
        // must write the selected substring to the display clipboard.
        let expected_clip: String = preview_lbl.text().chars().take(10).collect();
        assert!(!expected_clip.is_empty());
        if let Some(display) = gdk::Display::default() {
            let clipboard = display.clipboard();
            clipboard.set_text("sentinel-before-share-copy");
            while ctx.iteration(false) {}
            assert!(
                preview_lbl.grab_focus(),
                "Share preview label must accept focus for keyboard Ctrl+C copy"
            );
            preview_lbl.select_region(0, 10);
            assert_eq!(preview_lbl.selection_bounds(), Some((0, 10)));
            preview_lbl.emit_by_name::<()>("copy-clipboard", &[]);
            let copied = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
            let copied_cb = copied.clone();
            clipboard.read_text_async(None::<&gtk4::gio::Cancellable>, move |res| {
                if let Ok(Some(text)) = res {
                    *copied_cb.borrow_mut() = Some(text.to_string());
                }
            });
            let copy_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while copied.borrow().is_none() && std::time::Instant::now() < copy_deadline {
                ctx.iteration(false);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                copied.borrow().as_deref(),
                Some(expected_clip.as_str()),
                "Ctrl+C on focused Share preview selection must copy selected substring"
            );
        }
        assert!(
            tile_btns[0].grab_focus(),
            "Share tile buttons must remain keyboard-focusable"
        );
        // End-to-end Share launch failure: a real non-zero exiting launcher command (exit 3,
        // matching xdg-open missing handler) must post ShareOpenFailed and display localized
        // error toasts inside Main Window.
        ctrl.spawn_open_share_target_with(SharePlatform::Mail, "mailto:".into(), |_| {
            crate::platform::portal_settings::spawn_command_and_verify_launch(
                "sh",
                &["-c", "exit 3"],
                Duration::from_millis(500),
            )
        });
        ctrl.spawn_open_share_target_with(
            SharePlatform::X,
            "https://x.com/intent/post?text=test".into(),
            |_| {
                crate::platform::portal_settings::spawn_command_and_verify_launch(
                    "sh",
                    &["-c", "exit 3"],
                    Duration::from_millis(500),
                )
            },
        );
        let toast_deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut toast_texts: Vec<String> = Vec::new();
        let expected_mail_err = ctrl.translate("failed_to_open_email_client");
        let expected_link_err = ctrl.translate("failed_to_open_link");
        while std::time::Instant::now() < toast_deadline {
            ctrl.drain_events();
            while ctx.iteration(false) {}
            let mut toast_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.toast_stack.upcast_ref(), &mut toast_labels);
            toast_texts = toast_labels.iter().map(|l| l.text().to_string()).collect();
            if toast_texts.iter().any(|t| t == &expected_mail_err)
                && toast_texts.iter().any(|t| t == &expected_link_err)
                && toast_texts
                    .iter()
                    .any(|t| t == "https://x.com/intent/post?text=test")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            toast_texts.iter().any(|t| t == &expected_mail_err),
            "Mail open failure must show localized failed_to_open_email_client toast, got: {toast_texts:?}"
        );
        assert!(
            toast_texts.iter().any(|t| t == &expected_link_err),
            "Browser share open failure must show localized failed_to_open_link toast, got: {toast_texts:?}"
        );
        assert!(
            toast_texts
                .iter()
                .any(|t| t == "https://x.com/intent/post?text=test"),
            "Browser share open failure toast must include target URL body, got: {toast_texts:?}"
        );

        // 8. Shortcuts + SetShortcut in-window modal + modal_seq guard
        ctrl.navigate_and_clear_stack(MainWindowRoute::ShortcutKeys, None);
        while ctx.iteration(false) {}
        ctrl.open_app_modal(ActiveAppModal::SetShortcut {
            action: crate::stores::shortcuts_store::SHORTCUT_WINDOW_ACTIONS[0],
        });
        while ctx.iteration(false) {}
        let first_modal_seq = ctrl.app_modal_seq.get();
        assert!(
            ctrl.devices_modal_host.is_visible(),
            "SetShortcut must open centered in-window modal"
        );
        let mut sc_boxes: Vec<gtk4::Box> = Vec::new();
        collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut sc_boxes);
        assert!(
            sc_boxes
                .iter()
                .any(|b| b.has_css_class("cp-shortcut-capture-box")),
            "SetShortcut modal must render bordered capture box"
        );
        let mut sc_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut sc_btns);
        let clear_btn = sc_btns
            .iter()
            .find(|b| b.has_css_class("cp-dialog-error-text-btn"))
            .expect("Assigned shortcut modal must render explicit Clear button");
        assert!(clear_btn.is_sensitive());
        let confirm_btn = sc_btns
            .iter()
            .find(|b| b.has_css_class("cp-dialog-tonal-btn"))
            .expect("SetShortcut modal must render Confirm button");
        assert!(
            !confirm_btn.is_sensitive(),
            "Confirm must stay disabled until a shortcut key combination is captured"
        );
        // Unassigned shortcut omits the Clear button and keeps Confirm disabled.
        ctrl.open_app_modal(ActiveAppModal::SetShortcut {
            action: crate::stores::shortcuts_store::SHORTCUT_PASTE_ACTIONS[0],
        });
        while ctx.iteration(false) {}
        let mut unassigned_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut unassigned_btns);
        assert!(
            !unassigned_btns
                .iter()
                .any(|b| b.has_css_class("cp-dialog-error-text-btn")),
            "Unassigned shortcut modal must hide Clear button"
        );
        assert!(
            !unassigned_btns
                .iter()
                .find(|b| b.has_css_class("cp-dialog-tonal-btn"))
                .expect("Unassigned shortcut modal must render Confirm button")
                .is_sensitive()
        );
        // Open a second modal and post a stale ShortcutUpdated for the first modal_seq.
        ctrl.open_app_modal(ActiveAppModal::SetShortcut {
            action: crate::stores::shortcuts_store::SHORTCUT_WINDOW_ACTIONS[1],
        });
        while ctx.iteration(false) {}
        let second_modal_seq = ctrl.app_modal_seq.get();
        assert_ne!(first_modal_seq, second_modal_seq);
        let current_shortcuts = ctrl.stores.shortcuts.borrow().snapshot().clone();
        ctrl.events.post(MainEvent::ShortcutUpdated {
            action: crate::stores::shortcuts_store::SHORTCUT_WINDOW_ACTIONS[0],
            modal_seq: first_modal_seq,
            result: Ok(ShortcutUpdateResult::Updated {
                snapshot: current_shortcuts.clone(),
            }),
        });
        ctrl.drain_events();
        assert!(
            ctrl.devices_modal_host.is_visible(),
            "Stale ShortcutUpdated from an older modal_seq must not close a newer modal"
        );
        ctrl.events.post(MainEvent::ShortcutUpdated {
            action: crate::stores::shortcuts_store::SHORTCUT_WINDOW_ACTIONS[1],
            modal_seq: second_modal_seq,
            result: Ok(ShortcutUpdateResult::Updated {
                snapshot: current_shortcuts,
            }),
        });
        ctrl.drain_events();
        while ctx.iteration(false) {}
        assert!(
            !ctrl.devices_modal_host.is_visible(),
            "Matching ShortcutUpdated modal_seq must close the active SetShortcut modal"
        );
    }

    // Verify rounded surface clipping on Main Window root overlay.
    let main_surface = ctrl
        .window
        .child()
        .expect("Main Window must have root surface overlay");
    assert!(main_surface.has_css_class("cp-main-surface"));
    assert_eq!(main_surface.overflow(), gtk4::Overflow::Hidden);

    // Verify X11 keeps decorated(false) while Wayland uses CSD with a hidden 0px titlebar
    // so compositors such as KDE KWin never attach a server-side titlebar.
    assert!(
        !ctrl.window.is_decorated(),
        "X11 Main Window must stay undecorated"
    );
    let wayland_ctrl = MainWindowController::new(
        &app,
        DisplayServer::Wayland,
        AppShellCoordinator::new(),
        Rc::new(AppStores::new("en")),
        palette,
        dummy_callbacks(),
    );
    assert!(
        wayland_ctrl.window.is_decorated(),
        "Wayland xdg_toplevel Main Window must request CSD to suppress KWin SSD titlebar"
    );
    let hidden_titlebar = wayland_ctrl
        .window
        .titlebar()
        .expect("Wayland Main Window must attach an empty hidden titlebar");
    assert!(
        !hidden_titlebar.is_visible(),
        "Wayland Main Window empty titlebar must be hidden (0px)"
    );
    wayland_ctrl.window.destroy();

    ctrl.window.destroy();
    gtk4::style_context_remove_provider_for_display(&display, &css_provider);
    while ctx.iteration(false) {}
}
