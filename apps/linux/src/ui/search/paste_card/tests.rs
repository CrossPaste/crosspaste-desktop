//! Unit and Xvfb GTK4 tests for paste card layout, drag previews, and rich text rendering.

use super::body::{
    FILE_BOTTOM_BAR_HEIGHT, MAX_CARD_PREVIEW_PARAGRAPHS, MAX_CARD_RICH_PREVIEW_CHARS,
    MULTI_FILE_BACK_MARGIN_BOTTOM, MULTI_FILE_PRIMARY_MARGIN_TOP, file_icon_pixel_sizes,
    rich_text_doc_to_pango, truncate_card_preview_lines,
};
use super::drag::format_url_uri_list;
use super::header::{build_source_icon_canvas, source_icon_slot_dimensions};
use super::*;

/// Helper invoked from the single-threaded Xvfb GTK4 test harness in `ui::tests`.
#[cfg(test)]
pub(crate) fn assert_xvfb_source_icon_canvas_layout() {
    let metrics = SearchWindowMetrics::default();
    let stride = gtk4::cairo::Format::ARgb32
        .stride_for_width(88)
        .expect("stride") as usize;
    let data = vec![0xFFu8; stride * 76];
    let surface = gtk4::cairo::ImageSurface::create_for_data(
        data,
        gtk4::cairo::Format::ARgb32,
        88,
        76,
        stride as i32,
    )
    .expect("surface");

    let canvas = build_source_icon_canvas(surface, 88, 76, metrics);
    let expected_w = (60.0f64 * (88.0 / 76.0)).round() as i32;
    assert!(canvas.has_css_class("cp-card-source-icon"));
    assert_eq!(canvas.content_height(), metrics.card_title_height);
    assert_eq!(canvas.content_width(), expected_w);
    assert_eq!(canvas.margin_top(), 0);
    assert_eq!(canvas.margin_bottom(), 0);
    assert_eq!(canvas.margin_start(), 0);
    assert_eq!(canvas.margin_end(), 0);
    assert_eq!(canvas.halign(), gtk4::Align::End);
    assert_eq!(canvas.valign(), gtk4::Align::Fill);
    assert!(!canvas.can_target());

    // Measure inside a header box to verify GTK4 does not inflate height beyond `card_title_height`.
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.set_size_request(-1, metrics.card_title_height);
    header.set_vexpand(false);
    header.set_overflow(gtk4::Overflow::Hidden);
    header.append(&canvas);
    let (min_h, nat_h, _, _) = header.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(min_h, metrics.card_title_height);
    assert_eq!(nat_h, metrics.card_title_height);
    let (min_w, nat_w, _, _) = canvas.measure(gtk4::Orientation::Horizontal, -1);
    assert_eq!(min_w, expected_w);
    assert_eq!(nat_w, expected_w);
}

/// Validates under live Xvfb GTK4 that `CardDragPreviewPaintable` reports the shrunk intrinsic
/// size, snapshots `inner_card` without the outer `.cp-selected` border at the configured
/// translucency, and remains unaffected when `.cp-dragging` dims the source widget afterward.
#[cfg(test)]
pub(crate) fn assert_xvfb_card_drag_preview_paintable() {
    use crate::card_helpers::{CARD_DRAG_PREVIEW_OPACITY, compute_card_drag_preview_size};

    let window = gtk4::Window::new();
    window.set_default_size(252, 252);

    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    outer.add_css_class("cp-paste-card-outer");
    outer.add_css_class("cp-selected");
    outer.set_size_request(252, 252);
    apply_inline_css(
        &outer,
        ".cp-paste-card-outer { min-width: 252px; min-height: 252px; border: none; padding: 0; } \
         .cp-paste-card-outer.cp-dragging { opacity: 0.45; transform: scale(0.96); }",
    );

    let card_overlay = gtk4::Overlay::new();
    card_overlay.set_hexpand(true);
    card_overlay.set_vexpand(true);

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    inner.add_css_class("cp-paste-card");
    inner.set_hexpand(true);
    inner.set_vexpand(true);
    apply_inline_css(
        &inner,
        ".cp-paste-card { background-color: rgb(64, 128, 255); border: none; }",
    );
    card_overlay.set_child(Some(&inner));

    let ring = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    ring.add_css_class("cp-card-selection-ring");
    ring.set_halign(gtk4::Align::Fill);
    ring.set_valign(gtk4::Align::Fill);
    ring.set_can_target(false);
    apply_inline_css(
        &ring,
        ".cp-card-selection-ring { border: 3px solid rgb(255, 0, 0); background: transparent; }",
    );
    card_overlay.add_overlay(&ring);
    card_overlay.set_measure_overlay(&ring, false);
    outer.append(&card_overlay);

    window.set_child(Some(&outer));
    window.present();

    let ctx = glib::MainContext::default();
    for _ in 0..40 {
        while ctx.iteration(false) {}
        if inner.width() >= 252 && inner.height() >= 252 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(outer.width(), 252);
    assert_eq!(outer.height(), 252);

    let card_w = inner.width();
    let card_h = inner.height();
    assert!(
        card_w > 0 && card_h > 0,
        "expected realized inner card dimensions, got {card_w}x{card_h}"
    );

    let (preview_w, preview_h) =
        compute_card_drag_preview_size(card_w, card_h).expect("preview size");
    assert!(preview_w < card_w && preview_h < card_h);

    let preview = build_card_drag_preview_paintable(
        inner.upcast_ref::<gtk4::Widget>(),
        preview_w,
        preview_h,
        CARD_DRAG_PREVIEW_OPACITY,
    );
    assert_eq!(preview.intrinsic_width(), preview_w);
    assert_eq!(preview.intrinsic_height(), preview_h);
    assert_eq!(
        preview.flags(),
        gdk::PaintableFlags::CONTENTS | gdk::PaintableFlags::SIZE
    );

    // Dim the source card afterward and ensure our static preview keeps its 70% opacity.
    outer.add_css_class("cp-dragging");
    while ctx.iteration(false) {}

    let snap = gtk4::Snapshot::new();
    preview.snapshot(&snap, f64::from(preview_w), f64::from(preview_h));
    let node = snap
        .to_node()
        .expect("drag preview should emit a non-empty render node");

    let renderer = gtk4::gsk::CairoRenderer::new();
    renderer
        .realize(None::<&gdk::Surface>)
        .expect("realize CairoRenderer");
    let bounds = gtk4::graphene::Rect::new(0.0, 0.0, preview_w as f32, preview_h as f32);
    let texture = renderer.render_texture(&node, Some(&bounds));
    assert_eq!(texture.width(), preview_w);
    assert_eq!(texture.height(), preview_h);

    let stride = (preview_w as usize) * 4;
    let mut pixels = vec![0u8; stride * (preview_h as usize)];
    texture.download(&mut pixels, stride);

    // Sample the center pixel: premultiplied BGRA8 should be non-transparent (~70% alpha ≈ 178).
    let cx = (preview_w as usize) / 2;
    let cy = (preview_h as usize) / 2;
    let offset = cy * stride + cx * 4;
    let alpha = pixels[offset + 3];
    let expected_alpha = (255.0 * CARD_DRAG_PREVIEW_OPACITY).round() as u8;
    assert!(
        alpha.abs_diff(expected_alpha) <= 4,
        "expected ~{expected_alpha} alpha for {CARD_DRAG_PREVIEW_OPACITY} translucent preview, got {alpha}"
    );
    // Blue channel in BGRA8 should be non-zero (from rgb(64, 128, 255)).
    assert!(
        pixels[offset] > 100,
        "expected non-empty rendered card pixels, got B={}",
        pixels[offset]
    );
    // Edge pixel at (0, cy) must reflect `inner` (blue > red), NOT `outer`'s red selection border.
    let edge_offset = cy * stride;
    assert!(
        pixels[edge_offset] > pixels[edge_offset + 2],
        "drag preview edge should exclude outer selection border, got BGRA={:?}",
        &pixels[edge_offset..edge_offset + 4]
    );

    renderer.unrealize();
    window.close();
    while ctx.iteration(false) {}
}

#[test]
fn truncate_card_preview_lines_preserves_short_text_and_caps_many_paragraphs() {
    let short = "line1\nline2\nline3";
    assert_eq!(
        truncate_card_preview_lines(short, MAX_CARD_PREVIEW_PARAGRAPHS),
        short
    );

    let many: String = (1..=66)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let capped = truncate_card_preview_lines(&many, MAX_CARD_PREVIEW_PARAGRAPHS);
    assert!(capped.ends_with('…'));
    assert_eq!(capped.lines().count(), MAX_CARD_PREVIEW_PARAGRAPHS);
}

#[test]
fn rich_text_doc_to_pango_caps_multi_break_html_and_long_runs() {
    use crosspaste_ui_core::parse_html_to_rich_text;
    let mut html = String::from("<pre>");
    for i in 1..=66 {
        html.push_str(&format!("<b>row {i}</b><br>"));
    }
    html.push_str("</pre>");
    let doc = parse_html_to_rich_text(&html);
    let (text, _attrs) = rich_text_doc_to_pango(&doc);
    assert!(text.ends_with('…'));
    assert!(
        text.lines().count() <= MAX_CARD_PREVIEW_PARAGRAPHS,
        "expected <= {MAX_CARD_PREVIEW_PARAGRAPHS} lines, got {}",
        text.lines().count()
    );

    let long_html = format!("<p>{}</p>", "汉".repeat(MAX_CARD_RICH_PREVIEW_CHARS + 100));
    let long_doc = parse_html_to_rich_text(&long_html);
    let (long_text, _) = rich_text_doc_to_pango(&long_doc);
    assert!(long_text.ends_with('…'));
    assert_eq!(long_text.chars().count(), MAX_CARD_RICH_PREVIEW_CHARS + 1);
}

#[test]
fn file_icon_pixel_sizes_fit_within_card_budget_at_minimum_height() {
    let min_metrics = SearchWindowMetrics::from_height(250);
    let inner_card_budget = min_metrics.card_size - 2; // 1px top + 1px bottom inner card border

    let (single_px, _) = file_icon_pixel_sizes(min_metrics, false);
    assert!(
        min_metrics.card_title_height + single_px + FILE_BOTTOM_BAR_HEIGHT <= inner_card_budget,
        "single file card ({} + {} + {}) exceeds inner card budget {}",
        min_metrics.card_title_height,
        single_px,
        FILE_BOTTOM_BAR_HEIGHT,
        inner_card_budget
    );

    let (multi_primary, multi_back) = file_icon_pixel_sizes(min_metrics, true);
    let multi_slot_h = (multi_primary + MULTI_FILE_PRIMARY_MARGIN_TOP)
        .max(multi_back + MULTI_FILE_BACK_MARGIN_BOTTOM);
    assert!(
        min_metrics.card_title_height + multi_slot_h + FILE_BOTTOM_BAR_HEIGHT <= inner_card_budget,
        "multi-file card ({} + {} + {}) exceeds inner card budget {}",
        min_metrics.card_title_height,
        multi_slot_h,
        FILE_BOTTOM_BAR_HEIGHT,
        inner_card_budget
    );

    // At default (332) and max (420) heights, full 84/76 px icons are preserved.
    for h in [332, 420] {
        let m = SearchWindowMetrics::from_height(h);
        assert_eq!(file_icon_pixel_sizes(m, false).0, 84);
        assert_eq!(file_icon_pixel_sizes(m, true), (84, 76));
    }
}

#[test]
fn source_icon_slot_fills_header_height_and_caps_wide_icons() {
    for height in [250u32, 332, 420] {
        let m = SearchWindowMetrics::from_height(height);
        // Standard cropped square icon (88x76, aspect ~1.158) fills full title height.
        let (slot_w, slot_h, display_w, display_h) = source_icon_slot_dimensions(88, 76, m);
        assert_eq!(slot_h, m.card_title_height);
        assert!((display_h - f64::from(m.card_title_height)).abs() < 1e-6);
        assert_eq!(slot_w, display_w.round() as i32);
        assert!(f64::from(slot_w) <= f64::from(m.card_size) * MAX_SIDE_ICON_WIDTH_RATIO + 1.0);

        // Wide panoramic icon (320x48) is capped at 45% of card_size and scaled down vertically.
        let (wide_w, wide_h, _, wide_display_h) = source_icon_slot_dimensions(320, 48, m);
        let max_w = (f64::from(m.card_size) * MAX_SIDE_ICON_WIDTH_RATIO).max(36.0);
        assert_eq!(wide_w, max_w.round() as i32);
        assert_eq!(wide_h, m.card_title_height);
        assert!(wide_display_h < f64::from(m.card_title_height));
    }
}

fn sample_drag_card(kind: PasteKind, preview: &str) -> PasteCardViewModel {
    PasteCardViewModel {
        id: 1,
        created_at_ms: 1_000,
        kind,
        preview: preview.to_owned(),
        title: None,
        source_app: Some("Chrome".into()),
        source_icon_path: None,
        thumbnail_path: None,
        color_argb: None,
        file_count: None,
        char_count: Some(preview.chars().count() as u32),
        url_title: None,
        url_raw: (kind == PasteKind::Url).then(|| preview.to_owned()),
        primary_file_name: None,
        primary_file_path: None,
        external_folder_name: None,
        is_ref_files: false,
        image_width: None,
        image_height: None,
        rich_background_argb: None,
        rich_preview_html: None,
        rich_preview_rtf: None,
        size_bytes: preview.len() as i64,
        favorite: false,
        is_remote: false,
        is_loading: false,
        cloud_original_pending: false,
    }
}

fn sample_drag_detail(kind: PasteKind) -> PasteDetailViewModel {
    PasteDetailViewModel {
        id: 1,
        created_at_ms: 1_000,
        kind,
        title: None,
        source_app: Some("Chrome".into()),
        source_icon_path: None,
        full_text: None,
        html: None,
        rtf: None,
        url: None,
        url_title: None,
        color_argb: None,
        image_path: None,
        image_width: None,
        image_height: None,
        file_paths: Vec::new(),
        size_bytes: 0,
        favorite: false,
        is_remote: false,
        tag_ids: Vec::new(),
        cloud_original_pending: false,
    }
}

#[test]
fn format_url_uri_list_accepts_http_https_and_rejects_unsafe_or_multiline() {
    assert_eq!(
        format_url_uri_list("  https://www.google.com/search?q=crosspaste  ").as_deref(),
        Some("https://www.google.com/search?q=crosspaste\r\n")
    );
    assert_eq!(
        format_url_uri_list("HTTP://example.com").as_deref(),
        Some("HTTP://example.com\r\n")
    );
    assert_eq!(format_url_uri_list("file:///etc/passwd"), None);
    assert_eq!(format_url_uri_list("javascript:alert(1)"), None);
    assert_eq!(
        format_url_uri_list("https://example.com\nhttps://evil.com"),
        None
    );
    assert_eq!(format_url_uri_list("https://example.com/with space"), None);
    assert_eq!(format_url_uri_list("   "), None);
}

#[test]
fn drag_content_provider_advertises_utf8_mimes_for_text_html_and_url() {
    let text_card = sample_drag_card(PasteKind::Text, "测试拖入 Google 搜索");
    let text_provider = build_drag_content_provider(&text_card, None).expect("text provider");
    let text_mimes: Vec<String> = text_provider
        .formats()
        .mime_types()
        .into_iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        text_mimes,
        vec!["UTF8_STRING", "text/plain;charset=utf-8", "text/plain"]
    );

    let html_card = sample_drag_card(PasteKind::Html, "中文富文本");
    let mut html_detail = sample_drag_detail(PasteKind::Html);
    html_detail.html = Some("<p>中文富文本</p>".into());
    html_detail.full_text = Some("中文富文本".into());
    let html_provider =
        build_drag_content_provider(&html_card, Some(&html_detail)).expect("html provider");
    let html_mimes: Vec<String> = html_provider
        .formats()
        .mime_types()
        .into_iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        html_mimes,
        vec![
            "text/html",
            "UTF8_STRING",
            "text/plain;charset=utf-8",
            "text/plain"
        ]
    );

    let url_card = sample_drag_card(PasteKind::Url, "https://www.google.com/");
    let url_provider = build_drag_content_provider(&url_card, None).expect("url provider");
    let url_mimes: Vec<String> = url_provider
        .formats()
        .mime_types()
        .into_iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        url_mimes,
        vec![
            "text/uri-list",
            "UTF8_STRING",
            "text/plain;charset=utf-8",
            "text/plain"
        ]
    );

    let file_url_card = sample_drag_card(PasteKind::Url, "file:///tmp/not-a-web-url");
    let file_url_provider =
        build_drag_content_provider(&file_url_card, None).expect("non-http url provider");
    let file_url_mimes: Vec<String> = file_url_provider
        .formats()
        .mime_types()
        .into_iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        file_url_mimes,
        vec!["UTF8_STRING", "text/plain;charset=utf-8", "text/plain"]
    );
}
