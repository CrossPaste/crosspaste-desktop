use crosspaste_ui_core as ui;

use super::*;

#[test]
fn history_query_and_snapshot_conversions_preserve_fields() {
    let ffi_query = HistoryQuery {
        generation: 7,
        search_text: "hello world".into(),
        kind_filter: vec![PasteKind::Text, PasteKind::Image],
        local_only: Some(true),
        tag_id: Some(9),
        limit: 40,
        after: Some(HistoryCursor {
            created_at_ms: 1_700_000_000_000,
            id: 42,
        }),
    };
    let core_query: ui::HistoryQuery = ffi_query.into();
    assert_eq!(core_query.generation, 7);
    assert_eq!(core_query.search_text, "hello world");
    assert_eq!(
        core_query.kind_filter,
        vec![ui::PasteKind::Text, ui::PasteKind::Image]
    );
    assert_eq!(core_query.local_only, Some(true));
    assert_eq!(core_query.tag_id, Some(9));
    assert_eq!(core_query.limit, 40);
    assert_eq!(
        core_query.after,
        Some(ui::HistoryCursor {
            created_at_ms: 1_700_000_000_000,
            id: 42,
        })
    );

    let core_snapshot = ui::HistorySnapshot {
        revision: 3,
        query_generation: 7,
        items: vec![ui::PasteCardViewModel {
            id: 42,
            created_at_ms: 1_700_000_000_000,
            kind: ui::PasteKind::Color,
            preview: "#FF8000FF".into(),
            title: Some("Accent".into()),
            source_app: Some("Xcode".into()),
            source_icon_path: Some("/tmp/xcode.png".into()),
            thumbnail_path: None,
            color_argb: Some(0xFFFF_8000_u32 as i32),
            file_count: None,
            char_count: None,
            url_title: None,
            url_raw: None,
            primary_file_name: None,
            primary_file_path: None,
            external_folder_name: None,
            is_ref_files: false,
            image_width: None,
            image_height: None,
            rich_background_argb: None,
            rich_preview_html: None,
            rich_preview_rtf: None,
            size_bytes: 8,
            favorite: true,
            is_remote: false,
            is_loading: false,
        }],
        next_cursor: Some(ui::HistoryCursor {
            created_at_ms: 1_700_000_000_000,
            id: 42,
        }),
        has_more: true,
    };
    let ffi_snapshot: HistorySnapshot = core_snapshot.into();
    assert_eq!(ffi_snapshot.revision, 3);
    assert_eq!(ffi_snapshot.query_generation, 7);
    assert!(ffi_snapshot.has_more);
    assert_eq!(ffi_snapshot.items.len(), 1);
    assert_eq!(ffi_snapshot.items[0].kind, PasteKind::Color);
    assert_eq!(ffi_snapshot.items[0].title.as_deref(), Some("Accent"));
    assert_eq!(
        ffi_snapshot.items[0].color_argb,
        Some(0xFFFF_8000_u32 as i32)
    );
}

#[test]
fn error_and_sync_status_conversions_match() {
    let err: CrossPasteError = ui::UiError::AlreadyRunning {
        running_pid: Some("1234".into()),
    }
    .into();
    assert_eq!(
        err,
        CrossPasteError::AlreadyRunning {
            running_pid: Some("1234".into())
        }
    );

    let status: SyncStatus = ui::SyncStatus::Unavailable {
        reason: "port in use".into(),
    }
    .into();
    assert_eq!(
        status,
        SyncStatus::Unavailable {
            reason: "port in use".into()
        }
    );
}

#[test]
fn localization_ffi_helpers_work_for_all_locales() {
    let locales = supported_locales();
    assert_eq!(locales.len(), 10);
    assert!(
        locales
            .iter()
            .any(|l| l.code == "zh-Hant" && l.legacy_code == "zh_hant")
    );
    assert!(
        locales
            .iter()
            .any(|l| l.code == "fa" && l.layout_direction == LayoutDirection::RightToLeft)
    );
    assert_eq!(
        translate_for_locale("zh".into(), "all_types".into(), vec![]),
        "全部类型"
    );
    assert_eq!(
        translate_for_locale(
            "en".into(),
            "character_count".into(),
            vec![TextArg {
                name: "count".into(),
                value: "12".into(),
            }],
        ),
        "12 characters"
    );
}

#[test]
fn theme_palette_ffi_helpers_match_ui_core() {
    assert!(!resolve_is_dark(ThemeMode::Light, true));
    assert!(resolve_is_dark(ThemeMode::Dark, false));
    assert!(resolve_is_dark(ThemeMode::System, true));

    let light = theme_palette(false);
    assert!(!light.is_dark);
    assert_eq!(light.ui.content_background, 0xFFF6_F7F8);
    assert_eq!(light.ui.section_card_background, 0xFFFF_FFFF);
    assert_eq!(light.ui.section_card_border, 0xFFE5_E7EB);

    let dark = resolve_theme_palette(ThemeMode::Dark, false);
    assert!(dark.is_dark);
    assert_eq!(dark.ui.content_background, 0xFF0A_0A0A);
    assert_eq!(dark.ui.section_card_background, 0xFF1F_1F1F);

    let sky_blue = source_card_header_text_colors(0xFF44_A5E5, 0.85);
    let expected_sky = crosspaste_ui_core::source_card_header_text_colors(0xFF44_A5E5, 0.85);
    assert_eq!(sky_blue.title_color, expected_sky.title_color);
    assert_eq!(sky_blue.subtitle_color, expected_sky.subtitle_color);
}

#[test]
fn rich_text_ffi_helpers_round_trip() {
    let html = "<p><b>Hello</b> &lt;世界&gt; 🎉</p><p><br></p><p><i>Line 2</i></p>".to_owned();
    let doc = parse_html_to_rich_text(html.clone());
    assert_eq!(doc.paragraphs.len(), 3);
    assert_eq!(
        rich_text_to_plain_text(doc.clone()),
        "Hello <世界> 🎉\n\nLine 2"
    );
    assert_eq!(rich_text_to_html(normalize_rich_text_document(doc)), html);
}

#[test]
fn shortcuts_ffi_helpers_and_conversions_match_ui_core() {
    let catalog = shortcut_key_catalog();
    assert_eq!(catalog.len(), 81);
    assert!(catalog.iter().any(|k| k.is_modifier));

    let defaults = default_shortcuts_snapshot();
    assert_eq!(defaults.revision, 0);
    assert_eq!(defaults.bindings.len(), 11);
    assert!(
        defaults
            .bindings
            .iter()
            .any(|b| b.action == ShortcutAction::ShowSearch && !b.keys.is_empty())
    );

    let converted: ShortcutUpdateResult = ui::ShortcutUpdateResult::AlreadyAssigned {
        conflicting_action: ui::ShortcutAction::ShowMain,
    }
    .into();
    assert_eq!(
        converted,
        ShortcutUpdateResult::AlreadyAssigned {
            conflicting_action: ShortcutAction::ShowMain,
        }
    );
}

#[test]
fn color_and_source_icon_ffi_helpers_match_ui_core() {
    let orange = 0xFFFF_8000u32 as i32;
    assert_eq!(format_argb_hex(orange), "#FF8000");
    assert_eq!(format_rgba_hex(orange), "#FF8000");
    assert_eq!(format_kotlin_rgba_hex(orange), "#FF8000FF");
    assert_eq!(parse_hex_color("#FF8000".into()), Some(orange));
    assert_eq!(parse_hex_color("#1234".into()), None);

    assert_eq!(color_best_text_argb(0xFFFF_FFFF), 0xFF00_0000);
    assert_eq!(color_best_text_argb(0xFF00_0000), 0xFFFF_FFFF);
    assert_eq!(source_icon_side_card_request_size(60), 93);
    assert_eq!(source_icon_trim_request_size(28), 66);

    let rect = source_icon_side_card_crop_rect(100, 100, 7).expect("side rect");
    assert_eq!(
        rect,
        IconCropRect {
            x: 7,
            y: 17,
            width: 76,
            height: 66
        }
    );
}

#[test]
fn layout_metrics_ffi_helpers_match_ui_core() {
    let m = compute_search_window_metrics(332.0);
    assert_eq!(m.window_height, 332.0);
    assert_eq!(m.card_size, 252.0);
    assert!((m.card_title_font_size - 15.0).abs() < 1e-9);
    assert_eq!(m.card_title_editor_height, 21.0);

    let cols = search_window_top_bar_column_widths(1440.0);
    assert_eq!(cols.search_width, 600.0);
    assert_eq!(cols.side_width, 420.0);

    assert_eq!(default_tag_color_for_next_sort_order(-1), 0xFFFF_3B30);
    assert_eq!(default_paste_kind_title(PasteKind::File), "Files");

    let palette = resolve_tag_chip_palette(0xFFFF_9500, false, 0xFFFF_FFFF);
    assert_eq!(palette.content_argb, 0xFF63_3700);

    let main_size = main_window_clamped_logical_size(700.0);
    assert_eq!(
        main_size,
        UiLogicalSize {
            width: 600.0,
            height: 668.0
        }
    );

    let bubble = bubble_placement_y_up(
        UiLayoutRect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 332.0,
        },
        Some(960.0),
        None,
    );
    assert_eq!(bubble.rect.x, 720.0);
    assert_eq!(bubble.rect.y, 272.0);
    assert!((bubble.tail_center_fraction - 0.5).abs() < 1e-9);

    assert_eq!(
        format_paste_panel_row_title(None, "  hello\nworld ".into(), false, "Text".into()),
        "hello world"
    );
    assert_eq!(
        crosspaste_tutorial_url("zh".into()),
        "https://crosspaste.com/tutorial/pasteboard"
    );

    assert!(!is_dark_srgb_luma(0xFFA0_A0A0));
    let light = theme_palette(false);
    let mid_gray = resolve_html_editor_colors(
        Some(0xFFA0_A0A0u32 as i32),
        light.ui.section_card_background,
        light.scheme.background,
        light.scheme.on_background,
        false,
        false,
        false,
    );
    assert_eq!(mid_gray.default_text_argb, light.scheme.on_background);
}

#[test]
fn card_display_ffi_helpers_match_ui_core() {
    let cfg = UiSmartImageStrategyConfig {
        long_screenshot_threshold: 3.0,
        long_screenshot_min_height: 2000.0,
        aspect_ratio_difference_threshold: 0.3,
    };
    let long = smart_image_compute(cfg, 1080.0, 4000.0, 252.0, 192.0);
    assert_eq!(long.content_scale, UiSmartImageContentScale::FillWidth);
    assert_eq!(long.alignment, UiSmartImageAlignment::TopCenter);
    assert_eq!(smart_image_card_decode_max_cap(), 2048);
    assert_eq!(smart_image_min_top_slice_target_px(), 64);
    let req_long = smart_image_compute_request_size(cfg, 1080.0, 4000.0, 504.0, 384.0);
    assert!((req_long.width - 504.0).abs() < 0.5);
    assert!((req_long.height - 1866.67).abs() < 0.5);
    assert_eq!(
        smart_image_compute_long_screenshot_top_slice_plan(
            cfg,
            1000,
            12000,
            1000,
            12000,
            true,
            504,
            400,
            smart_image_card_decode_max_cap(),
            65535,
        ),
        Some(UiLongScreenshotTopSlicePlan {
            scaled_width: 504,
            scaled_height: 6048,
            needs_scaling: true,
            bounds_x: 0,
            bounds_y: 0,
            slice_width: 504,
            slice_height: 504,
        })
    );
    assert_eq!(
        smart_image_compute_decode_max_pixel_size(
            cfg,
            Some(1920.0),
            Some(1080.0),
            504.0,
            384.0,
            smart_image_card_decode_max_cap(),
            1.0,
            1.0,
        ),
        683
    );
    assert_eq!(format_card_bytes(1536), "1.5 KB");
    assert_eq!(format_card_bytes(0), "");
    assert!(is_video_file_path("clip.mp4".into()));
    assert!(!is_video_file_path("index.ts".into()));
    assert!(is_previewable_image_path("photo.PNG".into()));
    assert!(!is_previewable_image_path("icon.svg".into()));
    assert!(is_previewable_media_path("clip.mkv".into()));
    assert!(should_open_image_card_directly(
        "/tmp/a.png".into(),
        1,
        true
    ));
    assert!(!should_open_file_card_directly(
        "/tmp/a.png".into(),
        2,
        true
    ));
    assert_eq!(
        normalize_external_url("crosspaste.com/docs".into()),
        Some("https://crosspaste.com/docs".into())
    );
    assert_eq!(normalize_external_url("file:///tmp/a.sh".into()), None);
    assert_eq!(
        resolve_card_open_decision(
            42,
            PasteKind::File,
            None,
            None,
            String::new(),
            Some(r"C:\Pictures\a.png".into()),
            2,
            UiLocalFileProbe::RegularFile,
        ),
        UiCardOpenDecision::RevealFile {
            path: r"C:\Pictures\a.png".into()
        }
    );
    assert_eq!(
        parse_svg_dimensions(r#"<svg viewBox="0 0 640 480"></svg>"#.into()),
        Some(UiSvgDimensions {
            width: 640,
            height: 480
        })
    );
    let file_info = resolve_file_card_display_info(
        1,
        Some("report.pdf".into()),
        Some("/tmp/report.pdf".into()),
        "report.pdf".into(),
        Some("In Downloads".into()),
        0,
        Some(false),
        Some(1536),
        "Folder".into(),
    );
    assert_eq!(file_info.title.as_deref(), Some("report.pdf"));
    assert_eq!(file_info.subtitle, "In Downloads · 1.5 KB");
    assert_eq!(
        remove_url_scheme("https://crosspaste.com/docs".into()),
        "crosspaste.com/docs"
    );
    assert_eq!(
        decide_title_edit("Text".into(), "  New  ".into()),
        UiTitleEditDecision::Commit {
            title: "New".into()
        }
    );
    assert_eq!(
        compute_paste_detail_layout_metrics(1920.0, 1080.0).width,
        560.0
    );
    assert_eq!(
        compute_card_drag_preview_size(260.0, 260.0),
        Some(UiCardDragPreviewSize {
            width: 221,
            height: 221
        })
    );
    assert_ne!(
        compute_rich_text_preview_digest(Some("<b>A</b>".into()), None),
        compute_rich_text_preview_digest(Some("<i>A</i>".into()), None)
    );
    let limits = ui_text_preview_limits();
    assert_eq!(limits.card_rich_text_max_lines, 12);
    assert_eq!(limits.card_rich_text_max_chars, 600);
    assert_eq!(limits.detail_text_preview_max_chars, 200_000);
    assert_eq!(limits.display_label_max_chars, 512);
    assert_eq!(limits.detail_url_label_max_chars, 2_048);
    assert_eq!(limits.url_ellipsis_max_input_chars, 2_048);
    let bounded = sanitize_bounded_display_text("a\0bcde".into(), 3);
    assert_eq!(bounded.text, "a\u{FFFD}b…");
    assert!(bounded.was_truncated);
    let clamped_url =
        clamp_url_input_for_ellipsis(format!("example.com/{}/tail", "a".repeat(5_000)), 64);
    assert_eq!(clamped_url.chars().count(), 64);
    assert!(clamped_url.ends_with("/tail"));
    let parsed = parse_html_preview(
        "<p><b>Hello</b></p>".into(),
        limits.card_rich_text_max_lines,
        limits.card_rich_text_max_chars,
    )
    .expect("html");
    assert_eq!(rich_text_to_plain_text(parsed), "Hello");
    let truncated_rtf = truncate_rtf_for_preview(
        r#"{\rtf1\ansi \bin4 ABCDHello}"#.into(),
        limits.card_rich_text_max_lines,
        limits.card_rich_text_max_chars,
        49152,
    )
    .expect("rtf");
    assert!(truncated_rtf.contains("Hello"));
}

#[test]
fn search_navigation_pairing_and_changelog_ffi_helpers_match_ui_core() {
    let action = resolve_search_window_key(
        UiSearchKeyPhase::Preview,
        UiSearchKeyState {
            zone: UiSearchFocusZone::Settings,
            is_search_caret_at_end: true,
            is_search_empty: true,
            is_type_menu_open: false,
            is_right_to_left: false,
            is_composing: false,
        },
        UiSearchKeyStroke {
            key: UiSearchKeyCode::Tab,
            ctrl: false,
            shift: true,
            alt: false,
            meta: false,
        },
    );
    assert_eq!(action, Some(UiSearchWindowKeyAction::FocusTagBarEnd));

    let drag_step = compute_tag_drag_move(
        vec![1, 2, 3],
        1,
        70.0,
        10.0,
        vec![
            UiTagDragSlot {
                tag_id: 1,
                min_x: 0.0,
                width: 40.0,
            },
            UiTagDragSlot {
                tag_id: 2,
                min_x: 48.0,
                width: 100.0,
            },
        ],
    );
    assert!(drag_step.swapped);
    assert_eq!(drag_step.from_index, 0);
    assert_eq!(drag_step.to_index, 1);
    assert!((drag_step.next_offset_x - (-28.0)).abs() < 1e-6);

    let sessions = vec![
        PairingSessionViewModel {
            session_id: "s1".into(),
            role: PairingRole::Acceptor,
            peer_display_name: "Mac".into(),
            peer_app_instance_id: "m1".into(),
            peer_key_fingerprint_display: "AA".into(),
            pin: Some("123456".into()),
            pin_expires_at: 35_000,
            token_generation: 1,
            state: PairingSessionState::PinAvailable,
            created_at: 10,
        },
        PairingSessionViewModel {
            session_id: "s2".into(),
            role: PairingRole::Acceptor,
            peer_display_name: "Linux".into(),
            peer_app_instance_id: "m2".into(),
            peer_key_fingerprint_display: "BB".into(),
            pin: None,
            pin_expires_at: 0,
            token_generation: 1,
            state: PairingSessionState::Trusted,
            created_at: 20,
        },
    ];
    assert!(is_pairing_session_self_dismissing(
        PairingSessionState::Trusted
    ));
    assert_eq!(visible_token_card_sessions(sessions.clone()).len(), 1);
    assert_eq!(self_dismissing_session_ids(sessions), vec!["s2"]);
    assert_eq!(pairing_seconds_until(10_001, 10_000), 1);
    assert!((pairing_pin_progress(15, 30.0) - 0.5).abs() < 1e-6);
    assert_eq!(pairing_qr_display_size(400.0), 260.0);
    assert_eq!(pairing_qr_seconds_remaining(0, 10_000), 30);
    assert_eq!(format_ip_input("192.168.0.10abc".into()), "192.168.0.10");
    assert_eq!(sanitize_host_input("myhost.local\n".into()), "myhost.local");
    assert!(is_valid_host("myhost.local".into()));
    assert!(is_valid_hostname("myhost.local".into()));
    assert_eq!(normalize_host("192.168.001.010".into()), "192.168.1.10");
    assert_eq!(sanitize_port_input("13a1299".into()), "13129");
    assert_eq!(sanitize_pin_input("12-34 5678".into()), "123456");
    assert_eq!(parse_valid_port("13129".into()), Some(13129));
    assert!(is_valid_add_device_input(
        "192.168.0.10".into(),
        "13129".into()
    ));

    let inline = parse_changelog_inline("Added **MCP** at https://crosspaste.com/docs.".into());
    assert_eq!(
        inline,
        vec![
            UiChangelogInlineSegment::Text {
                value: "Added ".into(),
            },
            UiChangelogInlineSegment::Bold {
                value: "MCP".into(),
            },
            UiChangelogInlineSegment::Text {
                value: " at ".into(),
            },
            UiChangelogInlineSegment::Link {
                url: "https://crosspaste.com/docs".into(),
                display: "https://crosspaste.com/docs".into(),
            },
            UiChangelogInlineSegment::Text { value: ".".into() },
        ]
    );
    assert_eq!(
        parse_changelog_line("## Search".into()),
        UiChangelogLineKind::Heading {
            text: "Search".into(),
        }
    );
    let selection = select_changelog_entries(
        vec![
            ChangelogEntry {
                version: "3.0.0".into(),
                date: "2026-12-01".into(),
                body: vec![],
            },
            ChangelogEntry {
                version: "2.3.1".into(),
                date: "2026-10-01".into(),
                body: vec![],
            },
        ],
        "2.3.1".into(),
    );
    assert_eq!(
        selection.primary.as_ref().map(|e| e.version.as_str()),
        Some("2.3.1")
    );
    assert_eq!(selection.remaining.len(), 1);
}

#[test]
fn history_window_reducer_ffi_bridge_round_trips() {
    assert!(is_history_in_place_removal(vec![30, 20, 10], vec![30, 10]));
    assert!(!is_history_in_place_removal(vec![30, 20], vec![40, 30]));
    assert_eq!(dedupe_tail_indices(vec![30, 20], vec![20, 10]), vec![1]);

    let reducer = HistoryWindowReducer::new(2);
    let s = reducer.begin_subscription();
    assert_eq!(s.current_generation, 1);

    let snap = reducer.apply_snapshot(
        1,
        1,
        vec![
            HistoryItemKey {
                id: 30,
                created_at_ms: 300,
            },
            HistoryItemKey {
                id: 20,
                created_at_ms: 200,
            },
        ],
        Some(HistoryCursor {
            created_at_ms: 200,
            id: 20,
        }),
        true,
        true,
        true,
    );
    assert!(snap.applied);
    assert_eq!(snap.state.selected_id, Some(30));

    let moved = reducer.move_selection(1);
    assert!(moved.changed);
    assert_eq!(moved.state.selected_id, Some(20));

    let lm = reducer.begin_load_more(true, true);
    assert_eq!(
        lm.decision,
        HistoryLoadMoreDecision::FetchPage {
            generation: 1,
            revision: 1,
            cursor: HistoryCursor {
                created_at_ms: 200,
                id: 20,
            },
        }
    );

    let next_page = reducer.apply_next_page(
        1,
        1,
        Some(1),
        Some(HistoryCursor {
            created_at_ms: 200,
            id: 20,
        }),
        vec![
            HistoryItemKey {
                id: 20,
                created_at_ms: 200,
            },
            HistoryItemKey {
                id: 10,
                created_at_ms: 100,
            },
        ],
        None,
        false,
    );
    assert!(next_page.applied);
    assert_eq!(next_page.appended_page_indices, vec![1]);
    assert!(!next_page.state.has_more);
}

#[test]
fn virtual_strip_ffi_helpers_match_ui_core() {
    assert_eq!(virtual_strip_default_overscan_cards(), 2);
    assert_eq!(virtual_strip_unmeasured_fallback_cards(), 10);

    let ltr = UiVirtualStripMetrics {
        item_count: 100,
        card_size: 260.0,
        spacing: 12.0,
        leading_padding: 12.0,
        trailing_padding: 12.0,
        extra_trailing_width: 272.0,
        is_rtl: false,
    };
    let expected_width = 12.0 + 101.0 * 272.0;
    assert_eq!(compute_virtual_strip_content_width(ltr), expected_width);
    assert_eq!(compute_virtual_card_origin_x(ltr, 0, 1200.0), 12.0);
    assert_eq!(
        compute_virtual_card_origin_x(ltr, 100, 1200.0),
        12.0 + 100.0 * 272.0
    );

    let win = compute_virtual_strip_window(
        ltr,
        13_600.0,
        1200.0,
        virtual_strip_default_overscan_cards(),
        false,
    );
    assert_eq!((win.visible_start, win.visible_end), (49, 55));
    assert_eq!((win.mounted_start, win.mounted_end), (47, 57));
    assert_eq!(win.content_width, expected_width);
    assert_eq!(win.leading_spacer_width, 47.0 * 272.0);
    assert_eq!(win.trailing_spacer_width, 43.0 * 272.0);

    let max_scroll = expected_width - 1200.0;
    assert!(!should_trigger_virtual_pagination(
        0.0,
        1200.0,
        expected_width,
        true,
        false,
    ));
    assert!(should_trigger_virtual_pagination(
        max_scroll - 1200.0,
        1200.0,
        expected_width,
        true,
        false,
    ));
    assert!(!should_trigger_virtual_pagination(
        max_scroll,
        1200.0,
        expected_width,
        true,
        true,
    ));
    assert!(should_trigger_virtual_pagination(
        1200.0,
        1200.0,
        expected_width,
        true,
        true,
    ));
}

#[test]
fn glyph_scrollbar_edit_history_extensions_share_and_plugin_ffi_helpers_match_ui_core() {
    let local_glyph = crosspaste_glyph_geometry(false);
    let viewport_glyph = crosspaste_glyph_geometry(true);
    assert_eq!(local_glyph.strokes.len(), 6);
    assert_eq!(viewport_glyph.strokes.len(), 6);
    assert!((local_glyph.total_length - viewport_glyph.total_length).abs() < 1e-9);
    assert!(!glyph_trim_stroke(0, local_glyph.strokes[0].length * 0.5, true).is_empty());
    assert!(glyph_evaluate_easing(0.5) > 0.75);
    assert_eq!(glyph_compute_shoulder_alpha(1.0), 1.0);
    let mut tap_count = 0;
    let mut first_tap = None;
    for ts in [100_u64, 200, 300, 400] {
        let out = glyph_record_debug_tap(tap_count, first_tap, ts);
        assert!(!out.triggered);
        tap_count = out.tap_count;
        first_tap = out.first_tap_ms;
    }
    assert!(glyph_record_debug_tap(tap_count, first_tap, 500).triggered);

    // Shell logging bridge smoke assertions (no-op without attached subscriber, valid default path).
    shell_log(
        LogLevel::Info,
        "FfiTest".into(),
        "hello from ffi test".into(),
    );
    shell_log(
        LogLevel::Debug,
        "FfiTest".into(),
        "debug from ffi test".into(),
    );
    let log_path = current_log_file_path();
    assert!(
        log_path.ends_with("crosspaste.log"),
        "unexpected default log path: {log_path}"
    );

    let sb = compute_scrollbar_metrics(200.0, 400.0, 800.0, 392.0, 16.0);
    assert!(sb.is_scrollable);
    assert!(
        (scrollbar_content_offset_for_thumb(
            sb.thumb_offset,
            sb.thumb_length,
            392.0,
            sb.max_scroll_offset
        ) - 200.0)
            .abs()
            < 1e-9
    );
    assert!(scrollbar_should_show_thumb(true, true, false, true, false));
    assert!((vertical_scrollbar_wheel_step_dip(600.0) - 90.0).abs() < 1e-9);
    assert_eq!(clamp_segmented_index(5, 3), 2);
    assert_eq!(
        compute_segmented_indicator_geometry(vec![40.0, 60.0], 1, 28.0),
        Some(UiSegmentedIndicatorGeometry {
            offset_x: 40.0,
            width: 60.0,
            height: 28.0,
        })
    );
    assert_eq!(theme_mode_slider_index(ThemeMode::Dark), 2);
    assert!((theme_mode_slider_thumb_offset_x(ThemeMode::Dark) - 92.0).abs() < 1e-9);

    let plan = plan_edit_history_push(vec![72, 84], 1, 84, 50, Some(200));
    assert_eq!(plan.truncate_from, 2);
    assert_eq!(plan.drop_prefix, 1);
    assert_eq!(plan.new_index, 1);
    assert_eq!(plan.new_total_weight, 168);
    assert!(text_edit_has_changes("a".into(), "b".into()));
    assert!(!text_edit_has_changes("a".into(), "".into()));

    assert_eq!(mcp_resolve_port(0), 13130);
    assert_eq!(mcp_endpoint_url(14140), "http://127.0.0.1:14140/mcp");
    assert_eq!(
        mcp_claude_command(14140),
        "claude mcp add --transport http crosspaste http://127.0.0.1:14140/mcp"
    );
    assert_eq!(mcp_parse_valid_port(" 13130 ".into()), Some(13130));
    assert_eq!(
        build_manual_proxy_url("SOCKS".into(), "[::1]".into(), "1080".into()).as_deref(),
        Some("socks5://[::1]:1080/")
    );
    assert_eq!(
        encode_system_font_uri("Helvetica Neue".into()),
        "system:Helvetica%20Neue"
    );
    assert_eq!(
        resolve_font_family_name("system:Helvetica%20Neue".into()).as_deref(),
        Some("Helvetica Neue")
    );
    assert!(is_supported_import_archive_path("/tmp/backup.data".into()));
    assert_eq!(
        decide_main_window_drop(false, vec!["/tmp/backup.data".into()], true, true, false),
        UiMainWindowDropDecision::SelectImportArchive {
            path: "/tmp/backup.data".into()
        }
    );

    assert_eq!(all_share_platform_specs().len(), 8);
    let payload = build_share_payload("zh".into(), "CrossPaste".into(), "Hi & Bye".into());
    assert_eq!(
        build_share_url(UiSharePlatform::X, payload).as_deref(),
        Some(
            "https://x.com/intent/post?text=Hi%20%26%20Bye%0Ahttps%3A%2F%2Fcrosspaste.com%2Fdownload"
        )
    );

    let plugin = PluginItemViewModel {
        directory_path: "/plugins/a".into(),
        directory_name: "a".into(),
        id: Some("com.example.a".into()),
        version: Some("1.2.0".into()),
        runtime: "process".into(),
        is_service: false,
        display_name: "A".into(),
        status_text: String::new(),
        has_error_status: false,
        paste_types: vec!["TEXT".into()],
        supported_kinds: vec![PasteKind::Text],
        hosts: vec![],
        capabilities: vec![],
        capability_labels: vec![],
        actions: vec![],
        enabled: false,
        toggleable: true,
        runnable: false,
        service_status: None,
        has_settings_ui: false,
        can_restart: false,
        is_app_bundled: false,
        license_notice: None,
    };
    assert_eq!(
        format_plugin_metadata_line(plugin.clone()),
        "com.example.a 1.2.0 · TEXT"
    );
    assert!(plugin_consent_still_valid(
        plugin.clone(),
        vec![plugin.clone()]
    ));

    let service_plugin = PluginItemViewModel {
        directory_path: "/plugins/svc".into(),
        directory_name: "svc".into(),
        id: Some("com.example.svc".into()),
        version: Some("2.0.0".into()),
        runtime: "service".into(),
        is_service: true,
        display_name: "Svc".into(),
        status_text: "2.0.0 · Running".into(),
        has_error_status: false,
        paste_types: vec![],
        supported_kinds: vec![],
        hosts: vec![],
        capabilities: vec!["devices.read".into()],
        capability_labels: vec!["Read paired devices and online status".into()],
        actions: vec![],
        enabled: true,
        toggleable: true,
        runnable: false,
        service_status: Some(ServicePluginStatus::Running),
        has_settings_ui: true,
        can_restart: false,
        is_app_bundled: true,
        license_notice: Some("Independent commercial plugin".into()),
    };
    assert_eq!(
        format_plugin_metadata_line(service_plugin.clone()),
        "com.example.svc 2.0.0"
    );
    let mut cap_drift = service_plugin.clone();
    cap_drift.capabilities.push("peer.psk".into());
    assert!(!plugin_matches_approval(service_plugin.clone(), cap_drift));
    let approval_ui: crosspaste_ui_core::PluginEnableApproval = PluginEnableApproval {
        id: "com.example.svc".into(),
        version: "2.0.0".into(),
        runtime: "service".into(),
        paste_types: vec![],
        hosts: vec![],
        capabilities: vec!["devices.read".into()],
    }
    .into();
    assert_eq!(approval_ui.runtime, "service");
    assert_eq!(approval_ui.capabilities, vec!["devices.read"]);
    let svc_roundtrip: PluginItemViewModel =
        crosspaste_ui_core::PluginItemViewModel::from(service_plugin.clone()).into();
    assert_eq!(svc_roundtrip, service_plugin);
    let _ = plugin;
}
