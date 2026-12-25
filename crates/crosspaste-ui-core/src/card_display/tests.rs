use std::borrow::Cow;

use unicode_width::UnicodeWidthStr;

use super::*;

#[test]
fn smart_image_strategy_matches_kotlin_thresholds_and_decode_sizes() {
    let s = SmartImageDisplayStrategy::default();

    // Long screenshot: aspect > 3.0 AND height > 2000 -> FillWidth + TopCenter.
    assert_eq!(
        s.compute(1080.0, 4000.0, 252.0, 192.0),
        SmartImageDisplayResult {
            content_scale: SmartImageContentScale::FillWidth,
            alignment: SmartImageAlignment::TopCenter,
        }
    );
    // Boundary cases -> Fit + Center.
    assert_eq!(
        s.compute(500.0, 2000.0, 252.0, 192.0).content_scale,
        SmartImageContentScale::Fit
    );
    assert_eq!(
        s.compute(1000.0, 3000.0, 252.0, 192.0).content_scale,
        SmartImageContentScale::Fit
    );

    // Similar aspect ratios -> Crop + Center.
    assert_eq!(
        s.compute(1920.0, 1080.0, 252.0, 192.0).content_scale,
        SmartImageContentScale::Crop
    );
    assert_eq!(
        s.compute(512.0, 512.0, 252.0, 192.0).content_scale,
        SmartImageContentScale::Crop
    );

    // Disparate aspect ratios -> Fit + Center.
    assert_eq!(
        s.compute(1920.0, 400.0, 252.0, 192.0).content_scale,
        SmartImageContentScale::Fit
    );
    assert_eq!(
        s.compute(1170.0, 2532.0, 252.0, 192.0).content_scale,
        SmartImageContentScale::Fit
    );

    // Decode max pixel sizes.
    assert_eq!(
        s.compute_decode_max_pixel_size(Some(1920.0), Some(1080.0), 504.0, 384.0, 4096, 1.0, 1.0),
        683
    );
    assert_eq!(
        s.compute_decode_max_pixel_size(Some(1080.0), Some(4000.0), 504.0, 384.0, 4096, 1.0, 1.0),
        1867
    );
    assert_eq!(
        s.compute_decode_max_pixel_size(Some(1080.0), Some(20000.0), 504.0, 384.0, 4096, 1.0, 1.0),
        4096
    );
    assert_eq!(
        s.compute_decode_max_pixel_size(Some(64.0), Some(64.0), 504.0, 384.0, 4096, 1.0, 1.0),
        64
    );
    // Unknown source fallback honors scale and floor.
    assert_eq!(
        s.compute_decode_max_pixel_size(
            None,
            None,
            200.0,
            100.0,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            1.5,
            512.0
        ),
        512
    );
    assert_eq!(
        s.compute_decode_max_pixel_size(
            None,
            None,
            200.0,
            100.0,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            1.0,
            1.0
        ),
        200
    );
    assert_eq!(SMART_IMAGE_CARD_DECODE_MAX_CAP, 2048);
    assert_eq!(
        s.compute_decode_max_pixel_size(
            Some(1080.0),
            Some(20000.0),
            504.0,
            384.0,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            1.0,
            1.0
        ),
        2048
    );

    // Unified compute_request_size handles FillWidth, Crop, and Fit consistently.
    let req_long = s.compute_request_size(1080.0, 4000.0, 504.0, 384.0);
    assert!((req_long.width - 504.0).abs() < 0.5);
    assert!((req_long.height - 1866.67).abs() < 0.5);
    let req_crop = s.compute_request_size(1920.0, 1080.0, 504.0, 384.0);
    assert!((req_crop.width - 682.67).abs() < 0.5);
    assert!((req_crop.height - 384.0).abs() < 0.5);
    let req_fit = s.compute_request_size(1920.0, 400.0, 504.0, 384.0);
    assert!((req_fit.width - 504.0).abs() < 0.5);
    assert!((req_fit.height - 105.0).abs() < 0.5);
}

#[test]
fn long_screenshot_top_slice_plan_covers_normal_narrow_clamped_and_skipped_cases() {
    let s = SmartImageDisplayStrategy::default();

    // Standard long screenshot: 1000x12000 on 504x400 card -> 504x6048 scaled, 504x504 top slice.
    assert_eq!(
        s.compute_long_screenshot_top_slice_plan(
            1000,
            12000,
            1000,
            12000,
            true,
            504,
            400,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            65535
        ),
        Some(LongScreenshotTopSlicePlan {
            scaled_width: 504,
            scaled_height: 6048,
            needs_scaling: true,
            bounds_x: 0,
            bounds_y: 0,
            slice_width: 504,
            slice_height: 504,
        })
    );

    // Narrow long screenshot: 400x4800 on 504x400 card -> never upscales past native 400px width.
    assert_eq!(
        s.compute_long_screenshot_top_slice_plan(
            400,
            4800,
            400,
            4800,
            true,
            504,
            400,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            65535
        ),
        Some(LongScreenshotTopSlicePlan {
            scaled_width: 400,
            scaled_height: 4800,
            needs_scaling: false,
            bounds_x: 0,
            bounds_y: 0,
            slice_width: 400,
            slice_height: 504,
        })
    );

    // Extreme tall screenshot triggers max_scaled_height=65535 (WIC) clamp cleanly.
    let wic_clamped = s
        .compute_long_screenshot_top_slice_plan(
            1000,
            200_000,
            1000,
            200_000,
            true,
            504,
            400,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            65535,
        )
        .expect("extreme tall screenshot should produce clamped slice plan");
    assert!(wic_clamped.scaled_height <= 65535);
    assert_eq!(wic_clamped.scaled_width, 327);
    assert_eq!(wic_clamped.slice_width, 327);
    assert_eq!(wic_clamped.slice_height, 504);
    assert!(wic_clamped.needs_scaling);

    // Ordinary portrait image (Crop) -> None.
    assert_eq!(
        s.compute_long_screenshot_top_slice_plan(
            1000,
            1050,
            1000,
            1050,
            true,
            504,
            384,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            65535
        ),
        None
    );

    // EXIF-rotated image (flag false or swapped raw/oriented dims) -> None.
    assert_eq!(
        s.compute_long_screenshot_top_slice_plan(
            1000,
            12000,
            1000,
            12000,
            false,
            504,
            400,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            65535
        ),
        None
    );
    assert_eq!(
        s.compute_long_screenshot_top_slice_plan(
            12000,
            1000,
            1000,
            12000,
            true,
            504,
            400,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            65535
        ),
        None
    );

    // Detail dialog / zero target -> None.
    assert_eq!(
        s.compute_long_screenshot_top_slice_plan(
            1000,
            12000,
            1000,
            12000,
            true,
            0,
            0,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            65535
        ),
        None
    );

    // Boundary: scaled_height <= max_slice_h -> None (no slice needed).
    assert_eq!(
        s.compute_long_screenshot_top_slice_plan(
            600,
            2001,
            600,
            2001,
            true,
            600,
            2048,
            SMART_IMAGE_CARD_DECODE_MAX_CAP,
            65535
        ),
        None
    );

    // Small max_dim_cap_px below SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX must never panic.
    let small_cap = s
        .compute_long_screenshot_top_slice_plan(1000, 12000, 1000, 12000, true, 504, 400, 32, 65535)
        .expect("small cap should clamp safely without panicking");
    assert_eq!(small_cap.scaled_width, 32);
    assert_eq!(small_cap.slice_width, 32);
    assert_eq!(small_cap.slice_height, 32);
}

#[test]
fn bytes_labels_badges_and_extensions_match_kotlin() {
    assert_eq!(format_card_bytes(0), "");
    assert_eq!(format_card_bytes(-10), "");
    assert_eq!(format_card_bytes(500), "500 B");
    assert_eq!(format_card_bytes(1023), "1023 B");
    assert_eq!(format_card_bytes(1024), "1 KB");
    assert_eq!(format_card_bytes(1536), "1.5 KB");
    assert_eq!(format_card_bytes(2048), "2 KB");
    assert_eq!(format_card_bytes(1024 * 1024), "1 MB");
    assert_eq!(format_card_bytes(1_863_330), "1.7 MB");
    assert_eq!(format_card_bytes(1024 * 1024 * 1024), "1 GB");

    assert_eq!(image_format_label(Some(".png")), Some("PNG".into()));
    assert_eq!(image_format_label(Some(" jpeg ")), Some("JPEG".into()));
    assert_eq!(image_format_label(Some("   ")), None);
    assert_eq!(
        image_format_label_from_path("/tmp/photo.WebP"),
        Some("WEBP".into())
    );

    assert_eq!(
        image_resolution_label(Some(1920), Some(1080)),
        Some("1920 × 1080".into())
    );
    assert_eq!(image_resolution_label(Some(0), Some(1080)), None);

    assert_eq!(count_badge_label(2), "2");
    assert_eq!(count_badge_label(99), "99");
    assert_eq!(count_badge_label(100), "99+");
    assert_eq!(format_count_badge(1), None);
    assert_eq!(format_count_badge(5), Some("5".into()));
    assert_eq!(format_count_badge(120), Some("99+".into()));

    assert!(is_video_file_path(r"C:\clips\demo.mp4"));
    assert!(is_video_file_path("/clips/cam.mts"));
    assert!(is_video_file_path("/clips/disc.vob"));
    assert!(is_video_file_path("/clips/clip.ogv"));
    assert!(!is_video_file_path(r"C:\src\index.ts"));
    assert!(!is_video_file_path("/src/app.ts"));

    assert!(is_svg_file_path(r"C:\icons\logo.SVG"));
    assert!(!is_svg_file_path("/icons/logo.png"));
    assert!(is_animated_image_path("/a/b.gif"));
    assert!(is_animated_image_path("/a/b.WEBP"));
    assert!(!is_animated_image_path("/a/b.png"));

    assert_eq!(
        build_image_info_labels(
            Some("In Downloads"),
            Some(".png"),
            Some(1920),
            Some(1080),
            1536
        ),
        vec!["In Downloads", "PNG", "1920 × 1080", "1.5 KB"]
    );
    assert_eq!(
        build_image_metadata_chips(Some(".webp"), Some(1200), Some(800), 2048),
        vec!["WEBP", "1200 × 800", "2 KB"]
    );
    assert_eq!(resolve_text_card_font_size(140.0), 15.0);
    assert_eq!(resolve_text_card_font_size(192.0), 16.0);
}

#[test]
fn svg_dimension_parser_handles_explicit_viewbox_and_overflow_bounds() {
    assert_eq!(
        parse_svg_dimensions(
            r#"<svg width="256px" height="128px" xmlns="http://www.w3.org/2000/svg"></svg>"#
        ),
        Some(SvgDimensions {
            width: 256,
            height: 128
        })
    );
    assert_eq!(
        parse_svg_dimensions(r#"<svg viewBox="0 0 640 480"></svg>"#),
        Some(SvgDimensions {
            width: 640,
            height: 480
        })
    );
    assert_eq!(
        parse_svg_dimensions(r#"<svg viewBox="-10,-20 100.4,49.6">"#),
        Some(SvgDimensions {
            width: 100,
            height: 50
        })
    );
    // Must not confuse stroke-width with width.
    assert_eq!(
        parse_svg_dimensions(r#"<svg stroke-width="2" viewBox="0 0 32 16"></svg>"#),
        Some(SvgDimensions {
            width: 32,
            height: 16
        })
    );
    assert_eq!(parse_svg_dimensions("not an svg"), None);
    assert_eq!(
        parse_svg_dimensions(r#"<svg width="0" height="100"></svg>"#),
        None
    );
    assert_eq!(
        parse_svg_dimensions(r#"<svg width="0.2" height="0.2"></svg>"#),
        None
    );
    let huge = "9".repeat(30);
    assert_eq!(
        parse_svg_dimensions(&format!(r#"<svg width="{huge}" height="100"></svg>"#)),
        None
    );
    let inf = "9".repeat(320);
    assert_eq!(
        parse_svg_dimensions(&format!(r#"<svg viewBox="0 0 {inf} 100"></svg>"#)),
        None
    );
    // Non-ASCII trailing units must never panic on UTF-8 byte boundaries and should fall back to viewBox.
    assert_eq!(
        parse_svg_dimensions(
            r#"<svg width="100像素" height="50像素" viewBox="0 0 320 180"></svg>"#
        ),
        Some(SvgDimensions {
            width: 320,
            height: 180
        })
    );
    assert_eq!(
        parse_svg_dimensions(r#"<svg width="100😀" height="50°"></svg>"#),
        None
    );
    assert_eq!(
        parse_svg_dimensions(r#"<svg width="°" height="50"></svg>"#),
        None
    );
}

#[test]
fn file_card_display_info_handles_single_folder_and_multi_file() {
    let single = resolve_file_card_display_info(
        1,
        Some("report.pdf"),
        Some("/tmp/report.pdf"),
        "report.pdf",
        Some("In Downloads"),
        0,
        Some(false),
        Some(1536),
        "Folder",
    );
    assert_eq!(single.title.as_deref(), Some("report.pdf"));
    assert_eq!(single.subtitle, "In Downloads · 1.5 KB");

    let folder = resolve_file_card_display_info(
        1,
        Some("Projects"),
        Some(r"C:\Projects\"),
        "Projects",
        Some("In Desktop"),
        4096,
        Some(true),
        None,
        "Folder",
    );
    assert_eq!(folder.title.as_deref(), Some("Projects"));
    assert_eq!(folder.subtitle, "In Desktop · Folder");

    let multi = resolve_file_card_display_info(
        3,
        Some("a.txt"),
        Some("/tmp/a.txt"),
        "a.txt, b.txt, c.txt",
        Some("In Work"),
        999,
        None,
        None,
        "Folder",
    );
    assert_eq!(multi.title, None);
    assert_eq!(multi.subtitle, "In Work · a.txt, b.txt, c.txt");

    let fallback_name = resolve_file_card_display_info(
        1,
        None,
        Some(r"C:\dir\sub\archive.tar.gz\"),
        "",
        None,
        1024,
        None,
        None,
        "Folder",
    );
    assert_eq!(fallback_name.title.as_deref(), Some("archive.tar.gz"));
    assert_eq!(fallback_name.subtitle, "1 KB");
}

#[test]
fn url_helpers_strip_scheme_and_middle_ellipsize() {
    assert_eq!(
        remove_url_scheme("https://crosspaste.com/docs/intro"),
        "crosspaste.com/docs/intro"
    );
    assert_eq!(
        remove_url_scheme("crosspaste.com/no-scheme"),
        "crosspaste.com/no-scheme"
    );

    let url = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/138/files";
    let truncated = middle_ellipsis_url(url, 30, 0.6);
    assert_eq!(truncated.chars().count(), 30);
    assert_eq!(truncated, "https://github.co…ll/138/files");

    // Width-aware URL card formatter strips scheme, accounts for wide CJK/emoji cells, and
    // never splits combining marks or ZWJ emoji sequences.
    let cjk_url = "https://example.com/这是一段非常长的中文路径标题内容测试地址/末端";
    let formatted_cjk = format_url_middle_ellipsis_for_width(cjk_url, 260, 1, 0.6);
    assert!(!formatted_cjk.starts_with("https://"));
    assert!(formatted_cjk.starts_with("example.com/"));
    assert!(formatted_cjk.contains('…'));
    assert!(formatted_cjk.ends_with("末端"));
    let cjk_cells = UnicodeWidthStr::width(formatted_cjk.as_str());
    assert!(cjk_cells <= url_char_budget(260, 1));

    let zwj_url = format!(
        "https://a.co/{}e\u{0301}👨‍👩‍👧‍👦/{}",
        "x".repeat(12),
        "y".repeat(40)
    );
    let formatted_zwj = format_url_middle_ellipsis_for_width(&zwj_url, 200, 1, 0.6);
    assert!(!formatted_zwj.contains("\u{200D}…"));
    assert!(!formatted_zwj.contains("…\u{0301}"));
    assert!(!formatted_zwj.contains("…\u{200D}"));

    // Non-Latin combining marks (e.g. Japanese voiced sound mark U+3099) must stay attached to
    // their base kana rather than detaching onto the ellipsis.
    let jp_nfd_url = format!(
        "https://example.com/{}か\u{3099}{}",
        "x".repeat(32),
        "y".repeat(12)
    );
    let formatted_jp = format_url_middle_ellipsis_for_width(&jp_nfd_url, 260, 1, 0.6);
    assert!(formatted_jp.contains('…'));
    assert!(!formatted_jp.contains("…\u{3099}"));
    assert!(!formatted_jp.contains("か…"));
}

#[test]
fn animated_sampling_plan_and_exif_transform_sizes() {
    assert_eq!(clamp_animation_frame_delay_ms(0), 100);
    assert_eq!(clamp_animation_frame_delay_ms(10), 20);
    assert_eq!(clamp_animation_frame_delay_ms(125), 125);
    assert_eq!(clamp_min_animation_frame_delay_ms(None), 20);
    assert_eq!(clamp_min_animation_frame_delay_ms(Some(0)), 20);
    assert_eq!(clamp_min_animation_frame_delay_ms(Some(150)), 150);

    let delays130 = vec![33; 130];
    let plan = build_animated_frame_sampling_plan(&delays130, 32);
    assert_eq!(plan.kept_frame_indices.len(), 32);
    assert_eq!(plan.kept_frame_indices[0], 0);
    assert_eq!(*plan.kept_frame_indices.last().unwrap(), 129);
    assert_eq!(plan.merged_frame_delays_ms.iter().sum::<i32>(), 130 * 33);

    let rotated = compute_exif_transform_sizes(1200, 600, 600, 1200, 160);
    assert!(rotated.needs_scaling);
    assert_eq!(rotated.transform_scaled_width, 160);
    assert_eq!(rotated.transform_scaled_height, 80);
    assert_eq!(rotated.output_oriented_width, 80);
    assert_eq!(rotated.output_oriented_height, 160);
}

#[test]
fn title_edit_decision_paste_detail_and_drag_geometry() {
    assert_eq!(decide_title_edit("Text", "   "), TitleEditDecision::Revert);
    assert_eq!(
        decide_title_edit("Notes", "  Notes "),
        TitleEditDecision::Unchanged {
            title: "Notes".into()
        }
    );
    assert_eq!(
        decide_title_edit("Text", "  Snippet  "),
        TitleEditDecision::Commit {
            title: "Snippet".into()
        }
    );
    // Untouched legacy untrimmed title (e.g. opened then blurred) must NOT trigger a write.
    assert_eq!(
        decide_title_edit("  Legacy  ", "  Legacy  "),
        TitleEditDecision::Unchanged {
            title: "  Legacy  ".into()
        }
    );
    // Trimming leading/trailing whitespace off a legacy untrimmed title must persist.
    assert_eq!(
        decide_title_edit("  Legacy  ", "Legacy"),
        TitleEditDecision::Commit {
            title: "Legacy".into()
        }
    );

    let min_host = compute_paste_detail_layout_metrics(1280.0, 250.0);
    assert_eq!(min_host.max_height, 226.0);
    let large_host = compute_paste_detail_layout_metrics(1920.0, 1080.0);
    assert_eq!(large_host.width, PASTE_DETAIL_DEFAULT_WIDTH);
    assert_eq!(large_host.max_height, PASTE_DETAIL_DEFAULT_MAX_HEIGHT);

    assert_eq!(
        compute_card_drag_preview_size(258.0, 258.0),
        Some(CardDragPreviewSize {
            width: 219,
            height: 219
        })
    );
    assert_eq!(compute_card_drag_preview_size(0.0, 258.0), None);
    assert_eq!(
        compute_card_drag_hotspot(None, None, 258, 258, 219, 219),
        CardDragHotspot { x: 110, y: 110 }
    );
    assert_eq!(
        compute_card_drag_anchor_point(65.0, 195.0, 260.0, 260.0, 200, 200),
        CardDragAnchorPoint { x: 50.0, y: 150.0 }
    );
}

#[test]
fn rich_text_digest_truncation_rtf_parser_and_rtf_truncator() {
    assert_eq!(compute_rich_text_preview_digest(None, None), "0");
    let d1 = compute_rich_text_preview_digest(Some("<b>Hello</b>"), None);
    let d2 = compute_rich_text_preview_digest(Some("<i>Hello</i>"), None);
    assert_ne!(d1, d2);
    assert_eq!(
        d1,
        compute_rich_text_preview_digest(Some("<b>Hello</b>"), None)
    );

    // RTF parser: bold, italic, color, surrogate emoji, GBK codepage.
    let rtf = r#"{\rtf1\ansi{\colortbl;\red255\green0\blue0;}{\b Hello }{\i\cf1 World}\par Next}"#;
    let doc = parse_rtf_to_rich_text(rtf).expect("valid RTF");
    assert_eq!(doc.paragraphs.len(), 2);
    assert_eq!(doc.plain_text(), "Hello World\nNext");
    assert!(doc.paragraphs[0].runs[0].style.bold);
    assert_eq!(
        doc.paragraphs[0].runs[1].style.foreground_argb,
        Some(0xFFFF_0000u32 as i32)
    );

    let emoji_rtf = r#"{\rtf1\ansi\uc1 Hi \u-10179?\u-8704?!}"#;
    assert_eq!(
        parse_rtf_to_rich_text(emoji_rtf).unwrap().plain_text(),
        "Hi 😀!"
    );

    let gbk_rtf = r#"{\rtf1\ansi\ansicpg936 \'c4\'e3\'ba\'c3}"#;
    assert_eq!(
        parse_rtf_to_rich_text(gbk_rtf).unwrap().plain_text(),
        "你好"
    );

    // RTF parser skips \binN payloads, resets \u fallback on group boundaries, and decodes
    // Shift_JIS hex lead bytes followed by literal ASCII trail bytes (\'83A -> ア).
    assert_eq!(
        parse_rtf_to_rich_text(r#"{\rtf1\ansi before\bin5 }xyz}after}"#)
            .unwrap()
            .plain_text(),
        "beforeafter"
    );
    assert_eq!(
        parse_rtf_to_rich_text(r#"{\rtf1\ansi\uc1 {\b \u20013}abc}"#)
            .unwrap()
            .plain_text(),
        "中abc"
    );
    assert_eq!(
        parse_rtf_to_rich_text(
            r#"{\rtf1\ansi\ansicpg932{\fonttbl{\f0\fcharset128 MS;}}\f0\'83A~\'83\\}"#
        )
        .unwrap()
        .plain_text(),
        "ア~ソ"
    );
    assert!(parse_rtf_to_rich_text(r#"{\rtf1\ansi\bin99999999999999999999 abc}"#).is_none());

    // RTF truncator guards \bin overflow and strips \pict.
    assert!(
        truncate_rtf_for_preview(
            r#"{\rtf1\ansi \bin99999999999999999999999999 Hello}"#,
            20,
            1600,
            48 * 1024
        )
        .is_none()
    );
    assert!(
        truncate_rtf_for_preview(r#"{\rtf1\ansi \bin-5 Hello}"#, 20, 1600, 48 * 1024).is_none()
    );
    let valid_bin =
        truncate_rtf_for_preview(r#"{\rtf1\ansi \bin4 ABCDHello}"#, 20, 1600, 48 * 1024).unwrap();
    assert!(!valid_bin.contains("ABCD"));
    assert!(valid_bin.contains("Hello"));

    // RTF truncator preserves complete raw UTF-8 characters, paired \uN UTF-16 surrogates,
    // \uc2 fallback bytes, and multibyte \'hh CJK sequences at the truncation boundary.
    let utf8_trunc = truncate_rtf_for_preview(r#"{\rtf1\ansi\bin0 你好世界}"#, 20, 2, 4096)
        .expect("truncated utf8 rtf");
    assert!(!utf8_trunc.contains('\u{FFFD}'));
    assert_eq!(
        parse_rtf_to_rich_text(&utf8_trunc).unwrap().plain_text(),
        "你好"
    );

    let surrogate_trunc =
        truncate_rtf_for_preview(r#"{\rtf1\ansi\uc1\bin0 A\u-10179?\u-8704?B}"#, 20, 2, 4096)
            .expect("truncated surrogate rtf");
    assert_eq!(
        parse_rtf_to_rich_text(&surrogate_trunc)
            .unwrap()
            .plain_text(),
        "A😀"
    );

    // Tight max_bytes cutting between high and low surrogate rewinds cleanly before the high surrogate.
    let tight_surrogate =
        truncate_rtf_for_preview(r#"{\rtf1\ansi\uc1\bin0 A\u-10179?\u-8704?B}"#, 20, 10, 12)
            .expect("tight surrogate rtf");
    assert_eq!(
        parse_rtf_to_rich_text(&tight_surrogate)
            .unwrap()
            .plain_text(),
        "A"
    );

    let uc2_trunc = truncate_rtf_for_preview(
        r#"{\rtf1\ansi\uc2\bin0 \u20013\'d6\'d0\u25991\'ce\'c4\u23383\'d7\'d6}"#,
        20,
        2,
        4096,
    )
    .expect("truncated uc2 rtf");
    assert_eq!(
        parse_rtf_to_rich_text(&uc2_trunc).unwrap().plain_text(),
        "中文"
    );

    let gbk_trunc = truncate_rtf_for_preview(
        r#"{\rtf1\ansi\ansicpg936\bin0 \'c4\'e3\'ba\'c3}"#,
        20,
        1,
        4096,
    )
    .expect("truncated gbk rtf");
    assert_eq!(
        parse_rtf_to_rich_text(&gbk_trunc).unwrap().plain_text(),
        "你"
    );

    // Raw CR/LF between multibyte hex escape bytes must not split the character at max_chars.
    let gbk_crlf_rtf = format!(
        "{{\\rtf1\\ansi\\ansicpg936\\bin0 {}\\'c4\r\n\\'e3tail}}",
        "a".repeat(599)
    );
    let gbk_crlf_trunc =
        truncate_rtf_for_preview(&gbk_crlf_rtf, 20, 600, 4096).expect("crlf gbk rtf");
    let gbk_crlf_text = parse_rtf_to_rich_text(&gbk_crlf_trunc)
        .unwrap()
        .plain_text();
    assert_eq!(gbk_crlf_text.chars().count(), 600);
    assert!(gbk_crlf_text.ends_with('你'));

    // Stripping \binN fallbacks or skipped groups after \uN must not eat subsequent body text.
    let bin_fallback =
        truncate_rtf_for_preview(r#"{\rtf1\ansi\uc1 \u123\bin3 xyzword}"#, 20, 10, 4096)
            .expect("bin fallback rtf");
    assert_eq!(
        parse_rtf_to_rich_text(&bin_fallback).unwrap().plain_text(),
        "{word"
    );
    let pict_after_unicode =
        truncate_rtf_for_preview(r#"{\rtf1\ansi\uc1 \u20013{\pict 00}BC}"#, 20, 10, 4096)
            .expect("pict after unicode rtf");
    assert_eq!(
        parse_rtf_to_rich_text(&pict_after_unicode)
            .unwrap()
            .plain_text(),
        "中BC"
    );

    let injected = inject_rtf_default_font_size(r#"{\rtf1\ansi {\b Bold}\par \plain Reset}"#, 14.0);
    assert!(injected.contains(r"\fs28"));
    assert!(injected.contains(r"\plain\fs28"));
}

#[test]
fn shared_text_preview_limits_and_sanitizers_bound_large_inputs() {
    let limits = ui_text_preview_limits();
    assert_eq!(limits.card_rich_text_max_lines, 12);
    assert_eq!(limits.card_rich_text_max_chars, 600);
    assert_eq!(limits.detail_text_preview_max_chars, 200_000);
    assert_eq!(limits.display_label_max_chars, 512);
    assert_eq!(limits.detail_url_label_max_chars, 2_048);
    assert_eq!(limits.url_ellipsis_max_input_chars, 2_048);

    let clean = sanitize_bounded_display_text("hello", 10);
    assert_eq!(clean.text, "hello");
    assert!(!clean.was_truncated);

    let exact = sanitize_bounded_display_text("你好世界", 4);
    assert_eq!(exact.text, "你好世界");
    assert!(!exact.was_truncated);

    let trunc = sanitize_bounded_display_text("你好世界!", 4);
    assert_eq!(trunc.text, "你好世界…");
    assert!(trunc.was_truncated);

    let nul_and_trunc = sanitize_bounded_display_text("a\0b\0cdef", 4);
    assert_eq!(nul_and_trunc.text, "a\u{FFFD}b\u{FFFD}…");
    assert!(nul_and_trunc.was_truncated);

    let nul_within = sanitize_bounded_display_text("a\0b", 10);
    assert_eq!(nul_within.text, "a\u{FFFD}b");
    assert!(!nul_within.was_truncated);

    let zero = sanitize_bounded_display_text("abc", 0);
    assert_eq!(zero.text, "");
    assert!(zero.was_truncated);

    let zero_empty = sanitize_bounded_display_text("", 0);
    assert_eq!(zero_empty.text, "");
    assert!(!zero_empty.was_truncated);

    // Zero-allocation Cow fast path borrows unchanged strings.
    let (cow, was_trunc) = sanitize_bounded_display_text_cow("plain-ascii", 32);
    assert!(matches!(cow, Cow::Borrowed("plain-ascii")));
    assert!(!was_trunc);

    // Pre-clamping a huge URL preserves head + tail and replaces embedded NULs.
    let huge_url = format!(
        "example.com/start/{}/end-segment\0tail",
        "x".repeat(100_000)
    );
    let clamped = clamp_url_input_for_ellipsis(&huge_url, 64);
    assert_eq!(clamped.chars().count(), 64);
    assert!(clamped.starts_with("example.com/start/"));
    assert!(clamped.contains('…'));
    assert!(clamped.ends_with("end-segment\u{FFFD}tail"));
    assert!(!clamped.contains('\0'));

    assert_eq!(clamp_url_input_for_ellipsis("abcdef", 3), "abc…");
    assert_eq!(clamp_url_input_for_ellipsis("abcdef", 0), "");

    // Truncated rich-text previews must not retain original multi-thousand run capacity.
    let mut many_runs_html = String::from("<p>");
    for i in 0..3_600 {
        if i % 2 == 0 {
            many_runs_html.push_str("<b>a</b>");
        } else {
            many_runs_html.push_str("<i>b</i>");
        }
    }
    many_runs_html.push_str("</p>");
    let preview = parse_html_preview(
        &many_runs_html,
        CARD_RICH_TEXT_PREVIEW_MAX_LINES as usize,
        CARD_RICH_TEXT_PREVIEW_MAX_CHARS as usize,
    )
    .expect("html preview");
    assert_eq!(preview.paragraphs.len(), 1);
    assert_eq!(
        preview.paragraphs[0].runs.len(),
        CARD_RICH_TEXT_PREVIEW_MAX_CHARS as usize
    );
    assert!(
        preview.paragraphs[0].runs.capacity() <= CARD_RICH_TEXT_PREVIEW_MAX_CHARS as usize,
        "retained run capacity {} should not exceed preview char budget {}",
        preview.paragraphs[0].runs.capacity(),
        CARD_RICH_TEXT_PREVIEW_MAX_CHARS
    );
}

#[test]
fn card_open_decision_aligns_url_media_multi_file_and_non_regular_rules() {
    assert!(!is_previewable_image_path("/tmp/icon.svg"));
    assert!(!is_previewable_media_path(r"C:\Sync\icon.SVG"));
    assert!(is_previewable_image_path("/tmp/photo.HEIC"));
    assert!(is_previewable_media_path(r"C:\Videos\clip.mp4"));
    assert!(!is_previewable_media_path("/tmp/index.ts"));

    assert_eq!(
        resolve_card_open_decision(
            1,
            crate::PasteKind::Text,
            None,
            None,
            "",
            None,
            1,
            LocalFileProbe::Missing,
        ),
        CardOpenDecision::OpenBubbleEditor { paste_id: 1 }
    );
    assert_eq!(
        resolve_card_open_decision(
            2,
            crate::PasteKind::Color,
            Some(0xFF11_2233_u32 as i32),
            None,
            "",
            None,
            1,
            LocalFileProbe::Missing,
        ),
        CardOpenDecision::OpenColorPicker {
            paste_id: 2,
            initial_argb: 0xFF11_2233_u32 as i32
        }
    );
    assert_eq!(
        resolve_card_open_decision(
            3,
            crate::PasteKind::Rtf,
            None,
            None,
            "",
            None,
            1,
            LocalFileProbe::Missing,
        ),
        CardOpenDecision::OpenRtfExternal { paste_id: 3 }
    );
    assert_eq!(
        resolve_card_open_decision(
            4,
            crate::PasteKind::Url,
            None,
            Some("crosspaste.com/docs"),
            "",
            None,
            1,
            LocalFileProbe::Missing,
        ),
        CardOpenDecision::OpenUrl {
            url: "https://crosspaste.com/docs".into()
        }
    );
    assert_eq!(
        resolve_card_open_decision(
            5,
            crate::PasteKind::Url,
            None,
            Some("https://example.com/\nfoo"),
            "",
            None,
            1,
            LocalFileProbe::Missing,
        ),
        CardOpenDecision::InvalidUrl {
            raw: "https://example.com/\nfoo".into()
        }
    );
    assert_eq!(
        resolve_card_open_decision(
            6,
            crate::PasteKind::File,
            None,
            None,
            "",
            Some(r"C:\Pictures\a.png"),
            2,
            LocalFileProbe::RegularFile,
        ),
        CardOpenDecision::RevealFile {
            path: r"C:\Pictures\a.png".into()
        }
    );
    assert_eq!(
        resolve_card_open_decision(
            7,
            crate::PasteKind::File,
            None,
            None,
            "",
            Some("/tmp/link.png"),
            1,
            LocalFileProbe::NonRegularOrDirectory,
        ),
        CardOpenDecision::RevealFile {
            path: "/tmp/link.png".into()
        }
    );
    assert_eq!(
        resolve_card_open_decision(
            8,
            crate::PasteKind::Image,
            None,
            None,
            "",
            Some("/tmp/vector.svg"),
            1,
            LocalFileProbe::RegularFile,
        ),
        CardOpenDecision::RevealFile {
            path: "/tmp/vector.svg".into()
        }
    );
    assert_eq!(
        resolve_card_open_decision(
            9,
            crate::PasteKind::Image,
            None,
            None,
            "",
            Some("/tmp/missing.png"),
            1,
            LocalFileProbe::Missing,
        ),
        CardOpenDecision::FileNotFound
    );
    assert_eq!(
        resolve_card_open_decision(
            10,
            crate::PasteKind::Unknown,
            None,
            None,
            "",
            None,
            1,
            LocalFileProbe::Missing,
        ),
        CardOpenDecision::OpenDetail { paste_id: 10 }
    );
}
