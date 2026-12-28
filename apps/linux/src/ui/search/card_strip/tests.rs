//! Unit and Xvfb GTK4 tests for horizontal card strip layout, virtualization, and scrollbars.

use super::*;

/// - Top bar measures and allocates exact `64 px` height
/// - Card strip fills the remaining `card_size + 16` height flush to the window bottom
/// - Selected and unselected paste cards allocate strictly `card_size x card_size` (`252 x 252`)
/// - Card bottom sits `16 px` above the window bottom, with `16 px` leading & inter-card gaps
/// - Custom horizontal scrollbar docks flush to the window bottom (`10 px` hit area) inside the
///   `16 px` bottom padding strip and reveals on scroll
/// - `ToStart` button is `36 x 36`, inset `32 px` from trailing edge and `48 px` from bottom
#[cfg(test)]
pub(crate) fn assert_xvfb_search_window_layout_and_scrollbar() {
    use std::time::Duration;

    use crosspaste_ui_core::{PasteCardViewModel, PasteKind, theme_palette};

    use crate::layout_metrics::{
        TAG_ADD_CHIP_MIN_WIDTH, TAG_CHIP_HEIGHT, default_tag_color_for_next_sort_order,
    };
    use crate::ui::search::horizontal_scrollbar::HorizontalScrollbarMetrics;
    use crate::ui::search::paste_card::{CardCallbacks, CardRenderContext, build_paste_card};
    use crate::ui::search::top_bar::{SearchTopBar, TopBarCallbacks};
    use crate::ui::theme_css::build_search_window_css;
    use crosspaste_ui_core::PasteTagViewModel;

    let palette = theme_palette(false);
    let metrics = SearchWindowMetrics::default();
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(&build_search_window_css(&palette, metrics, ""));
    let display = gdk::Display::default().expect("default display");
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let created_tags: Rc<RefCell<Vec<(String, i64)>>> = Rc::new(RefCell::new(Vec::new()));
    let created_tags_cb = created_tags.clone();
    let translate: Rc<dyn Fn(&str) -> String> = Rc::new(|k| k.to_owned());
    let top_bar = SearchTopBar::new(
        palette,
        TopBarCallbacks {
            on_quick_paste: Rc::new(|| {}),
            on_tutorial_click: Rc::new(|| {}),
            on_search_changed: Rc::new(|_| {}),
            on_search_committed: Rc::new(|_| {}),
            on_search_activate: Rc::new(|| {}),
            on_select_type: Rc::new(|_| {}),
            on_toggle_tag: Rc::new(|_| {}),
            on_create_tag: Rc::new(move |name, color| {
                created_tags_cb.borrow_mut().push((name, color));
            }),
            on_rename_tag: Rc::new(|_, _| {}),
            on_update_tag_color: Rc::new(|_, _| {}),
            on_delete_tag: Rc::new(|_| {}),
            on_reorder_tags: Rc::new(|_| {}),
            on_cancel_cut: Rc::new(|| {}),
            on_open_settings: Rc::new(|| {}),
            on_focus_zone_changed: Rc::new(|_| {}),
            on_popover_closed: Rc::new(|| {}),
            translate: translate.clone(),
        },
    );
    let strip = HorizontalCardStrip::new(
        metrics,
        CardStripCallbacks {
            on_need_load_more: Rc::new(|| {}),
            on_scrolled: Rc::new(|| {}),
            on_viewport_range_changed: Rc::new(|_, _| {}),
            on_clear_filters: Rc::new(|| {}),
            on_popover_closed: Rc::new(|| {}),
            translate: translate.clone(),
        },
    );
    top_bar.set_cancel_cut_visible(true);

    let card_callbacks = CardCallbacks {
        on_press: Rc::new(|_, _| {}),
        on_double_tap: Rc::new(|_, _| {}),
        on_copy: Rc::new(|_| {}),
        on_cut: Rc::new(|_| {}),
        on_edit: Rc::new(|_| {}),
        on_open: Rc::new(|_| {}),
        on_extract_text: Rc::new(|_| {}),
        on_run_plugin: Rc::new(|_, _, _| {}),
        on_delete: Rc::new(|_| {}),
        on_download_original: Rc::new(|_| {}),
        on_rename_title: Rc::new(|_, _| {}),
        on_title_edit_ended: Rc::new(|| {}),
        on_toggle_paste_tag: Rc::new(|_, _| {}),
        on_sync_to_device: Rc::new(|_, _| {}),
        get_paste_detail: Rc::new(|_| None),
        get_paste_tags: Rc::new(|_| Vec::new()),
        get_all_tags: Rc::new(Vec::new),
        get_connected_devices: Rc::new(Vec::new),
        get_runnable_plugins: Rc::new(|_| Vec::new()),
        translate: translate.clone(),
        translate_arg: Rc::new(|k, _, _| k.to_owned()),
    };

    let visible_flag = Rc::new(Cell::new(true));
    let mut handles = Vec::new();
    for i in 0..8i64 {
        let card = PasteCardViewModel {
            id: i + 1,
            created_at_ms: 1_700_000_000_000,
            kind: PasteKind::Text,
            preview: format!("Sample clipboard card #{i}"),
            title: Some(format!("Card {}", i + 1)),
            source_app: None,
            source_icon_path: None,
            thumbnail_path: None,
            color_argb: None,
            file_count: None,
            char_count: Some(24),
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
            size_bytes: 24,
            favorite: false,
            is_remote: false,
            is_loading: false,
            cloud_original_pending: false,
        };
        let render_ctx = CardRenderContext {
            card: &card,
            index: i as usize,
            is_selected: i == 0,
            show_top9: false,
            window_visible: visible_flag.clone(),
            metrics,
            palette,
            relative_time_text: Some("just now"),
            sync_progress: None,
            is_downloading_original: false,
            cached_image: None,
            cached_source_icon: None,
            cached_file_meta: None,
            cached_video_thumb: None,
            callbacks: &card_callbacks,
        };
        handles.push(build_paste_card(&render_ctx));
    }
    strip.set_cards(handles, card_callbacks);
    strip.to_start_button.set_visible(true);

    let content_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content_col.append(&top_bar.root);
    content_col.append(&strip.root);

    let window = gtk4::Window::builder()
        .title("CrossPaste Search Layout Test")
        .default_width(1280)
        .default_height(metrics.window_height)
        .decorated(false)
        .resizable(false)
        .child(&content_col)
        .build();
    window.add_css_class("cp-search-window");
    window.present();

    let ctx = glib::MainContext::default();
    for _ in 0..50 {
        while ctx.iteration(false) {}
        if window.height() == metrics.window_height
            && strip.scrollbar.widget.width() >= 1200
            && strip.scrolled.hadjustment().upper() > strip.scrolled.hadjustment().page_size()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // 1. Window & top bar exact heights (332px window = 64px top bar + 268px card strip),
    //    plus exact top bar button allocations (32x32 icon triggers and 20px Cancel Cut pill).
    let (win_min_h, _, _, _) = window.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(win_min_h, metrics.window_height);
    assert_eq!(window.height(), metrics.window_height);
    assert_eq!(top_bar.root.height(), metrics.top_bar_height);
    let (type_filter_btn, cancel_cut_btn, settings_btn) = top_bar.test_buttons();
    let tf_bounds = type_filter_btn
        .compute_bounds(&content_col)
        .expect("type filter button bounds");
    assert_eq!(tf_bounds.width().round() as i32, 32);
    assert_eq!(tf_bounds.height().round() as i32, 32);
    let cc_bounds = cancel_cut_btn
        .compute_bounds(&content_col)
        .expect("cancel cut button bounds");
    assert_eq!(cc_bounds.height().round() as i32, 20);
    let st_bounds = settings_btn
        .compute_bounds(&content_col)
        .expect("settings button bounds");
    assert_eq!(st_bounds.width().round() as i32, 32);
    assert_eq!(st_bounds.height().round() as i32, 32);

    // 1b. Tag chips & inline tag editor match macOS/Windows/Kotlin dimensions, compact initial
    //     width, actual allocated growth in a crowded 1280px tag bar, trailing close icon button,
    //     and draft/cursor/selection preservation across live theme switches.
    top_bar.set_tags(
        vec![
            PasteTagViewModel {
                id: 1,
                name: "Work".to_owned(),
                color: 0xFF00_7AFF,
                sort_order: 1,
            },
            PasteTagViewModel {
                id: 2,
                name: "Design".to_owned(),
                color: 0xFFFF_9500,
                sort_order: 2,
            },
            PasteTagViewModel {
                id: 3,
                name: "Snippets".to_owned(),
                color: 0xFF4C_D964,
                sort_order: 3,
            },
            PasteTagViewModel {
                id: 4,
                name: "Release".to_owned(),
                color: 0xFFAF_52DE,
                sort_order: 4,
            },
        ],
        Some(1),
    );
    top_bar.start_create_tag();
    let pump_layout = || {
        for _ in 0..20 {
            while ctx.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    pump_layout();

    let tags_box = top_bar.test_tags_box();
    let tag_chip_widget = tags_box.first_child().expect("first tag chip");
    let find_inline_chip = || -> (gtk4::Box, gtk4::Text, gtk4::Button) {
        let mut cur = tags_box.first_child();
        while let Some(w) = cur {
            if w.has_css_class("cp-tag-editing") {
                let inline_box = w.downcast::<gtk4::Box>().expect("inline tag chip is a Box");
                let dot_child = inline_box.first_child().expect("leading dot");
                let overlay_child = dot_child
                    .next_sibling()
                    .expect("input overlay")
                    .downcast::<gtk4::Overlay>()
                    .expect("input host is an Overlay");
                let text_child = overlay_child
                    .first_child()
                    .and_then(|c| c.next_sibling())
                    .expect("overlay text widget")
                    .downcast::<gtk4::Text>()
                    .expect("overlay child is a Text");
                let close_btn_child = overlay_child
                    .next_sibling()
                    .expect("trailing close button")
                    .downcast::<gtk4::Button>()
                    .expect("trailing close widget is a Button");
                return (inline_box, text_child, close_btn_child);
            }
            cur = w.next_sibling();
        }
        panic!("expected active inline tag editor chip in tags_box");
    };

    let (inline_box, text_child, close_btn_initial) = find_inline_chip();
    let add_btn_widget = inline_box.next_sibling().expect("trailing add tag button");
    let tags_scrolled = top_bar.test_tags_scrolled();
    let scrolled_w = tags_scrolled.width() as f32;
    assert!(scrolled_w > 100.0);

    let (_, chip_nat_h, _, _) = tag_chip_widget.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(chip_nat_h, TAG_CHIP_HEIGHT);

    let (_, add_nat_w, _, _) = add_btn_widget.measure(gtk4::Orientation::Horizontal, -1);
    let (_, add_nat_h, _, _) = add_btn_widget.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(add_nat_w, TAG_ADD_CHIP_MIN_WIDTH);
    assert_eq!(add_nat_h, TAG_CHIP_HEIGHT);

    let (_, inline_nat_w, _, _) = inline_box.measure(gtk4::Orientation::Horizontal, -1);
    let (_, inline_nat_h, _, _) = inline_box.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(inline_nat_h, TAG_CHIP_HEIGHT);
    assert!(
        inline_nat_w < 130,
        "initial inline tag chip for 'unnamed' must stay compact (< 130px), got {inline_nat_w}px"
    );

    // Even in a crowded 1280px tag bar with 4 existing tags, the mounted GtkText must receive
    // its natural width (not collapse to 30px), grow in actual allocated width when progressively
    // typing a longer name, and auto-scroll the viewport so the caret and close icon stay visible.
    top_bar.set_cancel_cut_visible(false);
    pump_layout();
    let scrolled_w = tags_scrolled.width() as f32;
    assert!(scrolled_w >= 180.0);
    let initial_alloc_w = text_child.width();
    let initial_scroll_x = tags_scrolled.hadjustment().value();
    assert!(
        initial_alloc_w > 45,
        "crowded tag bar must not crush initial GtkText allocation to ~30px, got {initial_alloc_w}px"
    );
    for prefix in ["T", "Team", "Team Release", "Team Release Planning"] {
        text_child.set_text(prefix);
        text_child.set_position(-1);
        pump_layout();
    }
    let (_, long_nat_w, _, _) = inline_box.measure(gtk4::Orientation::Horizontal, -1);
    let long_alloc_w = text_child.width();
    let final_scroll_x = tags_scrolled.hadjustment().value();
    let text_bounds = text_child
        .compute_bounds(tags_scrolled)
        .expect("inline GtkText bounds in tags_scrolled");
    let close_bounds = close_btn_initial
        .compute_bounds(tags_scrolled)
        .expect("inline close button bounds in tags_scrolled");
    assert!(
        long_nat_w > inline_nat_w && long_nat_w < 240,
        "long inline tag width should grow smoothly and stay capped: initial={inline_nat_w}px, long={long_nat_w}px"
    );
    assert!(
        long_alloc_w > initial_alloc_w + 40 && long_alloc_w < 200,
        "actual allocated GtkText width must grow smoothly in crowded bar and stay capped: initial={initial_alloc_w}px, long={long_alloc_w}px"
    );
    assert!(
        final_scroll_x > initial_scroll_x + 20.0,
        "horizontal scroll offset must advance as the inline chip grows: initial={initial_scroll_x}, final={final_scroll_x}"
    );
    assert!(
        text_bounds.x() >= 0.0 && text_bounds.x() + text_bounds.width() <= scrolled_w + 1.0,
        "grown GtkText must stay inside the visible viewport ({scrolled_w}px), got x={}..{}",
        text_bounds.x(),
        text_bounds.x() + text_bounds.width()
    );
    assert!(
        close_bounds.x() + close_bounds.width() <= scrolled_w + 1.0,
        "trailing close button must stay inside the visible viewport ({scrolled_w}px), got right={}",
        close_bounds.x() + close_bounds.width()
    );
    top_bar.set_cancel_cut_visible(true);
    pump_layout();
    // Narrow viewport (Cancel Cut visible -> ~131px < 206px chip width): continuing to type past
    // the max chip width must keep the rendered caret inside the viewport with zero scroll
    // oscillation between the chip's left and right edges.
    let narrow_w = tags_scrolled.width() as f32;
    assert!(
        narrow_w < inline_box.width() as f32,
        "expected narrow viewport ({narrow_w}px) smaller than grown inline chip ({}px)",
        inline_box.width()
    );
    let mut stable_scroll: Option<f64> = None;
    for extended in [
        "Team Release Planning Q",
        "Team Release Planning Q4",
        "Team Release Planning Q4 ",
        "Team Release Planning Q4 2",
        "Team Release Planning Q4 2026",
    ] {
        text_child.set_text(extended);
        text_child.set_position(-1);
        pump_layout();

        let cur_scroll = tags_scrolled.hadjustment().value();
        let tb = text_child
            .compute_bounds(tags_scrolled)
            .expect("narrow-viewport GtkText bounds");
        let pos = text_child.position().max(0) as usize;
        let (strong, _) = text_child.compute_cursor_extents(pos);
        let caret_vp_x = tb.x() + strong.x().clamp(0.0, tb.width());
        assert!(
            caret_vp_x >= 0.0 && caret_vp_x <= narrow_w + 1.0,
            "caret must stay visible in narrow viewport ({narrow_w}px) for '{extended}', got x={caret_vp_x}"
        );
        if let Some(prev) = stable_scroll {
            assert!(
                (cur_scroll - prev).abs() < 1.0,
                "narrow viewport must not oscillate on continued typing '{extended}': prev={prev}, cur={cur_scroll}"
            );
        } else {
            stable_scroll = Some(cur_scroll);
        }
    }
    assert_eq!(
        window.width(),
        1280,
        "natural hscroll viewport must not stretch the search window width"
    );

    // Live theme switch while editing must preserve typed text, selection, and cursor position.
    text_child.set_text("Custom Draft");
    text_child.select_region(2, 7);
    top_bar.update_palette(theme_palette(true));
    pump_layout();
    let (_, text_after_dark, _) = find_inline_chip();
    assert_eq!(text_after_dark.text().as_str(), "Custom Draft");
    assert_eq!(text_after_dark.selection_bounds(), Some((2, 7)));

    text_after_dark.select_region(5, 5);
    text_after_dark.set_position(5);
    top_bar.update_palette(palette);
    pump_layout();
    let (_, text_after_light, close_btn_after_light) = find_inline_chip();
    assert_eq!(text_after_light.text().as_str(), "Custom Draft");
    assert_eq!(text_after_light.selection_bounds(), None);
    assert_eq!(text_after_light.position(), 5);

    let (_, close_nat_w, _, _) = close_btn_after_light.measure(gtk4::Orientation::Horizontal, -1);
    let (_, close_nat_h, _, _) = close_btn_after_light.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(close_nat_w, 16);
    assert_eq!(close_nat_h, 16);
    assert!(close_btn_after_light.has_css_class("cp-tag-inline-close"));
    assert!(!close_btn_after_light.is_focusable());
    close_btn_after_light.emit_clicked();
    while ctx.iteration(false) {}
    assert!(!top_bar.is_tag_inline_editing());
    assert_eq!(
        created_tags.borrow().as_slice(),
        &[(
            "Custom Draft".to_owned(),
            default_tag_color_for_next_sort_order(4)
        )]
    );
    assert_eq!(
        strip.root.height(),
        metrics.card_size + metrics.padding,
        "card strip root must span full remaining height down to window bottom"
    );
    assert_eq!(strip.root.margin_bottom(), 0);

    // 2. Both selected (index 0) and unselected (index 1) cards are strictly card_size x card_size,
    //    flush below the 64px top bar, with exact 16px leading, inter-card, and bottom padding.
    let handles = strip.handles.borrow();
    let b0 = handles[0]
        .root
        .compute_bounds(&content_col)
        .expect("card 0 bounds");
    let b1 = handles[1]
        .root
        .compute_bounds(&content_col)
        .expect("card 1 bounds");
    assert_eq!(b0.width().round() as i32, metrics.card_size);
    assert_eq!(b0.height().round() as i32, metrics.card_size);
    assert_eq!(b1.width().round() as i32, metrics.card_size);
    assert_eq!(b1.height().round() as i32, metrics.card_size);
    assert_eq!(b0.x().round() as i32, metrics.padding);
    assert_eq!(b0.y().round() as i32, metrics.top_bar_height);
    assert_eq!(b1.y().round() as i32, metrics.top_bar_height);
    assert_eq!(
        (b1.x() - (b0.x() + b0.width())).round() as i32,
        metrics.padding,
        "inter-card horizontal gap must be exact 16px"
    );
    assert_eq!(
        metrics.window_height - (b0.y() + b0.height()).round() as i32,
        metrics.padding,
        "selected card bottom padding must be exact 16px"
    );
    assert_eq!(
        metrics.window_height - (b1.y() + b1.height()).round() as i32,
        metrics.padding,
        "unselected card bottom padding must be exact 16px"
    );

    // 3. Bottom horizontal scrollbar is a native GtkScrollbar (preserving AccessibleRole::Scrollbar
    //    and GTK 4.14 GtkAccessibleRange), docks flush to window bottom inside the 16px bottom
    //    strip, never overlaps cards, starts hidden at rest, and reveals when scrolled.
    assert_eq!(
        strip.scrollbar.widget.accessible_role(),
        gtk4::AccessibleRole::Scrollbar
    );
    let sb_bounds = strip
        .scrollbar
        .widget
        .compute_bounds(&content_col)
        .expect("scrollbar bounds");
    assert_eq!(
        sb_bounds.height().round() as i32,
        HorizontalScrollbarMetrics::HIT_AREA_HEIGHT
    );
    assert_eq!(
        (sb_bounds.y() + sb_bounds.height()).round() as i32,
        metrics.window_height,
        "scrollbar hit strip must sit flush against window bottom"
    );
    assert!(
        sb_bounds.y() >= b0.y() + b0.height(),
        "scrollbar must sit strictly below cards inside the 16px bottom padding"
    );
    assert!(!strip.scrollbar.widget.has_css_class("cp-visible"));
    assert!(strip.scrollbar.widget.is_visible());
    assert!(strip.scrollbar.widget.can_target());

    // 3b. Inject real X11 vertical (button 5) and horizontal (button 7) wheel events directly
    //     onto the bottom 10px scrollbar strip to ensure neither scroll axis is swallowed.
    if let Some(win_bounds) = crate::platform::x11_window::query_x11_window_bounds(
        "CrossPaste Search Layout Test",
        std::process::id(),
    ) && let Ok((conn, screen_num)) = x11rb::connect(None)
    {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{
            BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
        };
        use x11rb::protocol::xtest::fake_input;

        let root_win = conn.setup().roots[screen_num].root;
        let target_x =
            (win_bounds.x + (sb_bounds.x() + sb_bounds.width() / 2.0).round() as i32) as i16;
        let target_y =
            (win_bounds.y + (sb_bounds.y() + sb_bounds.height() / 2.0).round() as i32) as i16;
        let _ = fake_input(
            &conn,
            MOTION_NOTIFY_EVENT,
            0,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = conn.flush();
        for _ in 0..10 {
            while ctx.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }

        let before_vert = strip.scrolled.hadjustment().value();
        let _ = fake_input(
            &conn,
            BUTTON_PRESS_EVENT,
            5,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = fake_input(
            &conn,
            BUTTON_RELEASE_EVENT,
            5,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = conn.flush();
        for _ in 0..20 {
            while ctx.iteration(false) {}
            if strip.scrolled.hadjustment().value() > before_vert + 10.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let after_vert = strip.scrolled.hadjustment().value();
        assert!(
            after_vert > before_vert + 10.0,
            "vertical wheel over bottom scrollbar strip must scroll horizontally (before={before_vert}, after={after_vert})"
        );
        assert!(
            strip.scrollbar.widget.has_css_class("cp-visible"),
            "scrollbar should reveal on wheel scroll"
        );

        let _ = fake_input(
            &conn,
            BUTTON_PRESS_EVENT,
            7,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = fake_input(
            &conn,
            BUTTON_RELEASE_EVENT,
            7,
            0,
            root_win,
            target_x,
            target_y,
            0,
        );
        let _ = conn.flush();
        for _ in 0..20 {
            while ctx.iteration(false) {}
            if strip.scrolled.hadjustment().value() > after_vert + 10.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let after_horiz = strip.scrolled.hadjustment().value();
        assert!(
            after_horiz > after_vert + 10.0,
            "horizontal wheel over bottom scrollbar strip must scroll horizontally (before={after_vert}, after={after_horiz})"
        );
    } else {
        panic!("expected live X11 window bounds and XTEST connection under Xvfb");
    }

    // 3c. Verify GTK 4.8+ resolves `gdk_scroll_event_get_unit` at runtime, and continuous smooth
    //     horizontal scroll (dx = 4.0 without a discrete wheel event) moves by pixel scale (~4 px),
    //     never amplified by discrete wheel step (~472 px).
    if gtk4::minor_version() >= 8 {
        assert!(
            crate::ui::search::horizontal_scrollbar::has_runtime_scroll_unit_symbol(),
            "GTK 4.8+ must resolve gdk_scroll_event_get_unit via RTLD_DEFAULT"
        );
    }
    let before_smooth = strip.scrolled.hadjustment().value();
    let scroll_ctrl = strip
        .scrollbar
        .scroll_ctrl
        .borrow()
        .clone()
        .expect("scrollbar scroll controller");
    let handled = scroll_ctrl.emit_by_name::<bool>("scroll", &[&4.0_f64, &0.0_f64]);
    while ctx.iteration(false) {}
    let after_smooth = strip.scrolled.hadjustment().value();
    assert!(handled, "continuous horizontal scroll should be handled");
    assert!(
        (after_smooth - before_smooth - 4.0).abs() < 0.5,
        "continuous dx=4.0 should scroll ~4px, got delta={}",
        after_smooth - before_smooth
    );

    strip.scrolled.hadjustment().set_value(120.0);
    while ctx.iteration(false) {}
    assert!(
        strip.scrollbar.widget.has_css_class("cp-visible"),
        "scrollbar should reveal when horizontal scroll offset changes"
    );

    // 4. ToStart button is 36x36, 32px from trailing edge and 48px (32+16) from window bottom.
    // (`set_value(120.0)` above triggered `on_scroll_changed`, which hid `to_start_button` since
    // offset 120px is less than 3 screens; re-show it and flush one layout pass to measure.)
    strip.to_start_button.set_visible(true);
    for _ in 0..20 {
        while ctx.iteration(false) {}
        if strip.to_start_button.width() > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let ts_bounds = strip
        .to_start_button
        .compute_bounds(&content_col)
        .expect("to_start bounds");
    assert_eq!(ts_bounds.width().round() as i32, 36);
    assert_eq!(ts_bounds.height().round() as i32, 36);
    assert_eq!(
        content_col.width() - (ts_bounds.x() + ts_bounds.width()).round() as i32,
        32
    );
    assert_eq!(
        metrics.window_height - (ts_bounds.y() + ts_bounds.height()).round() as i32,
        32 + metrics.padding
    );

    // 5. Verify shrinking to minimum height (250px) and growing to maximum height (420px)
    //    keep exact window min heights without inflation.
    for target_h in [250u32, 420u32] {
        let m = SearchWindowMetrics::from_height(target_h);
        provider.load_from_data(&build_search_window_css(&palette, m, ""));
        strip.update_metrics(m);
        for handle in handles.iter() {
            handle.root.set_size_request(m.card_size, m.card_size);
        }
        while ctx.iteration(false) {}
        let (min_h, _, _, _) = window.measure(gtk4::Orientation::Vertical, -1);
        assert_eq!(
            min_h, m.window_height,
            "window minimum height should match configured height {target_h}"
        );
    }

    // 6. Regression: closing or replacing open card/tag context popovers must not re-entrantly
    //    panic on `RefCell` when GTK synchronously emits `closed` during `popdown()`.
    strip.open_card_context_menu_for_index(0, 12.0, 12.0);
    while ctx.iteration(false) {}
    assert!(
        strip.has_open_popover(),
        "card context popover should be tracked as open"
    );
    // Replace open card popover via a second right-click, then close explicitly (present/hide path).
    strip.open_card_context_menu_for_index(0, 20.0, 20.0);
    while ctx.iteration(false) {}
    assert!(strip.has_open_popover());
    strip.close_context_menu();
    while ctx.iteration(false) {}
    assert!(
        !strip.has_open_popover(),
        "card context popover should close cleanly without RefCell panic"
    );

    assert!(
        top_bar.test_open_tag_context_menu(1),
        "tag chip 1 should be present for context menu regression test"
    );
    while ctx.iteration(false) {}
    assert!(
        top_bar.has_open_popover(),
        "tag context popover should be tracked as open"
    );
    // Replace open tag popover, then close all top-bar popovers explicitly.
    assert!(top_bar.test_open_tag_context_menu(2));
    while ctx.iteration(false) {}
    assert!(top_bar.has_open_popover());
    top_bar.close_popovers();
    while ctx.iteration(false) {}
    assert!(
        !top_bar.has_open_popover(),
        "tag context popover should close cleanly without RefCell panic"
    );

    // 7. Regression: `clear_dragging_visual()` called at the start of `drag-begin` must clear
    //    only the stale `active_drag_widget` visual state and preserve `pending_drag` set by
    //    `prepare` so preview snapshots and `is_drag_active()` focus-loss protection stay intact.
    {
        let card0 = &handles[0];
        let card1 = &handles[1];
        card0.root.add_css_class("cp-dragging");
        *strip.active_drag_widget.borrow_mut() = Some(card0.root.downgrade());
        *strip.pending_drag.borrow_mut() = Some(PendingCardDrag {
            outer: card1.root.downgrade(),
            inner_card: card1.inner_card.downgrade(),
            local_x: 24.0,
            local_y: 24.0,
        });
        assert!(strip.is_drag_active());
        strip.clear_dragging_visual();
        assert!(!card0.root.has_css_class("cp-dragging"));
        assert!(!strip.is_drag_active());
        assert!(
            strip.pending_drag.borrow().is_some(),
            "clear_dragging_visual must preserve pending_drag for drag-begin"
        );
        strip.pending_drag.borrow_mut().take();
    }

    // 8. Regression: pagination append preserves existing card widgets & scroll offset,
    //    `can_append_prefix` rejects mutated existing cards, and offscreen `trailing_spinner`
    //    stays stopped when scrolled at offset 0.
    {
        let existing_first_root = handles[0].root.clone();
        let existing_cards: Vec<PasteCardViewModel> =
            handles.iter().map(|h| h.card.clone()).collect();
        drop(handles);

        strip.scrolled.hadjustment().set_value(0.0);
        pump_layout();
        strip.set_trailing_loading(true);
        assert!(
            !strip.trailing_spinner.is_spinning(),
            "offscreen trailing spinner must stay stopped at scroll offset 0"
        );

        let mut next_cards = existing_cards.clone();
        let mut extra_card = existing_cards[0].clone();
        extra_card.id = 999;
        extra_card.kind = PasteKind::Image;
        extra_card.title = Some("Paginated Card".into());
        next_cards.push(extra_card.clone());
        assert_eq!(strip.can_append_prefix(&next_cards), Some(8));

        let mut mutated = next_cards.clone();
        mutated[0].is_loading = true;
        assert_eq!(
            strip.can_append_prefix(&mutated),
            None,
            "mutating an existing card must force full rebuild instead of append-only"
        );

        let cbs = strip
            .card_callbacks
            .borrow()
            .clone()
            .expect("card callbacks");
        let extra_ctx = CardRenderContext {
            card: &extra_card,
            index: 8,
            is_selected: false,
            show_top9: false,
            window_visible: visible_flag.clone(),
            metrics,
            palette,
            relative_time_text: Some("just now"),
            sync_progress: None,
            is_downloading_original: false,
            cached_image: None,
            cached_source_icon: None,
            cached_file_meta: None,
            cached_video_thumb: None,
            callbacks: &cbs,
        };
        let extra_handle = build_paste_card(&extra_ctx);
        strip.scrolled.hadjustment().set_value(120.0);
        pump_layout();
        strip.append_cards(vec![extra_handle], cbs);
        pump_layout();
        assert_eq!(strip.handles.borrow().len(), 9);
        assert!(
            !strip.handles.borrow()[8].is_loading_spinner_spinning(),
            "appended offscreen image card must not leave its loading spinner running"
        );
        assert_eq!(
            strip.cards_row.first_child(),
            Some(existing_first_root.upcast()),
            "append_cards must preserve existing card widgets without tearing down the strip"
        );
        assert!(
            (strip.scrolled.hadjustment().value() - 120.0).abs() < 1.0,
            "append_cards must not reset active scroll offset"
        );

        strip.set_window_visible(false);
        assert!(!strip.trailing_spinner.is_spinning());
        strip.set_window_visible(true);

        // Immediately starts/stops trailing spinner synchronously on scroll without 1-frame lag.
        let hadj = strip.scrolled.hadjustment();
        let end_val = (hadj.upper() - hadj.page_size()).max(0.0);
        hadj.set_value(end_val);
        assert!(
            strip.trailing_spinner.is_spinning(),
            "trailing spinner must start immediately when scrolled into viewport"
        );
        hadj.set_value(0.0);
        assert!(
            !strip.trailing_spinner.is_spinning(),
            "trailing spinner must stop immediately when scrolled back offscreen"
        );
    }

    window.close();
    gtk4::style_context_remove_provider_for_display(&display, &provider);
    while ctx.iteration(false) {}
}

#[cfg(test)]
mod removal_slide_tests {
    use crosspaste_ui_core::VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS;

    use super::geometry::{
        MAX_INLINE_EDIT_PRESERVE_SPAN, compute_card_physical_x_bounds,
        compute_removal_slide_target, compute_start_scroll_offset,
        compute_strip_window_for_adjustment, compute_virtual_spacer_widths, is_at_logical_start,
        is_trailing_slot_in_viewport, preserve_editing_index_in_window,
    };

    #[test]
    fn start_scroll_offset_targets_logical_index_zero_in_ltr_and_rtl() {
        assert_eq!(compute_start_scroll_offset(13_416.0, 1280.0, false), 0.0);
        assert_eq!(
            compute_start_scroll_offset(13_416.0, 1280.0, true),
            12_136.0
        );
        // Narrow content fitting inside viewport clamps cleanly to 0.0 in RTL too.
        assert_eq!(compute_start_scroll_offset(800.0, 1280.0, true), 0.0);

        // Logical start detection prevents capturing a stale scroll anchor in RTL after reset.
        assert!(is_at_logical_start(0.5, 13_416.0, 1280.0, false));
        assert!(!is_at_logical_start(120.0, 13_416.0, 1280.0, false));
        assert!(is_at_logical_start(12_136.0, 13_416.0, 1280.0, true));
        assert!(!is_at_logical_start(8_384.0, 13_416.0, 1280.0, true));
    }

    #[test]
    fn trailing_spinner_only_activates_when_slot_intersects_measured_viewport() {
        let metrics = crate::layout_metrics::SearchWindowMetrics::default();
        let padding = f64::from(metrics.padding);
        let stride = f64::from(metrics.card_stride());
        let total = 50usize;
        let upper = padding + (total as f64) * stride + stride;

        // 640 px LTR window at offset 12,000: slot starts at 13,416 (offscreen) -> must stay stopped.
        assert!(!is_trailing_slot_in_viewport(
            12_000.0, 640.0, upper, metrics, total, false
        ));
        // Once viewport right edge crosses 13,416 (e.g. offset 12,800 -> right 13,440) -> starts.
        assert!(is_trailing_slot_in_viewport(
            12_800.0, 640.0, upper, metrics, total, false
        ));
        // RTL at physical right edge (logical start) -> slot on physical left is offscreen -> stopped.
        assert!(!is_trailing_slot_in_viewport(
            upper - 1280.0,
            1280.0,
            upper,
            metrics,
            total,
            true
        ));
        // RTL scrolled to physical left edge (offset 0) -> slot intersects viewport -> starts.
        assert!(is_trailing_slot_in_viewport(
            0.0, 1280.0, upper, metrics, total, true
        ));
    }

    #[test]
    fn logical_visible_indices_handle_ltr_and_rtl_layouts() {
        let card_size = 252.0;
        let stride = 268.0;
        let padding = 16.0;
        let total = 50usize;
        let upper = padding + (total as f64) * stride;
        let page = 1280.0;

        let visible_of = |view_left: f64, page: f64, upper: f64, is_rtl: bool| {
            let (win, _) = compute_strip_window_for_adjustment(
                view_left,
                page,
                upper,
                padding,
                card_size,
                stride,
                total,
                0.0,
                VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
                false,
                is_rtl,
            );
            (win.visible_start as usize, win.visible_end as usize)
        };

        // LTR at offset 0 -> shows cards 0..5.
        assert_eq!(visible_of(0.0, page, upper, false), (0, 5));
        // Narrow 640 px LTR window at offset 11,780 -> measured exclusive end is 47 (not inflated to 48),
        // keeping the offscreen trailing spinner stopped (`47 + 2 < 50`) and pagination idle.
        assert_eq!(visible_of(11_780.0, 640.0, upper, false), (43, 47));
        // RTL at physical right edge (view_left = upper - page) -> shows logical cards 0..5, NOT tail!
        assert_eq!(visible_of(upper - page, page, upper, true), (0, 5));
        // RTL scrolled to physical left edge (view_left = 0.0) -> shows oldest cards 45..50.
        assert_eq!(visible_of(0.0, page, upper, true), (45, 50));
        // RTL before initial layout allocates upper (upper == 0.0) -> defaults safely to start 0..5.
        assert_eq!(visible_of(0.0, page, 0.0, true), (0, 5));
        // RTL before either page or upper is allocated with fallback enabled -> mounts leading cards 0..12.
        let (rtl_unmeasured, _) = compute_strip_window_for_adjustment(
            0.0,
            0.0,
            0.0,
            padding,
            card_size,
            stride,
            total,
            0.0,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            true,
            true,
        );
        assert_eq!(
            (rtl_unmeasured.visible_start, rtl_unmeasured.visible_end),
            (0, 10)
        );
        assert_eq!(
            (rtl_unmeasured.mounted_start, rtl_unmeasured.mounted_end),
            (0, 12)
        );
        // RTL pagination append while GTK's `hadjustment` still carries the pre-append `upper`
        // and `view_left = 0.0` (viewing logical cards 45..50): translating via distance from
        // the right edge (`upper - (view_left + page)`) keeps 43..52 mounted instead of jumping
        // to 93..100 and tearing down visible cards / an open inline title editor.
        let (rtl_stale_append, _) = compute_strip_window_for_adjustment(
            0.0,
            page,
            upper,
            padding,
            card_size,
            stride,
            100,
            0.0,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            true,
            true,
        );
        assert_eq!(
            (rtl_stale_append.visible_start, rtl_stale_append.visible_end),
            (45, 50)
        );
        assert_eq!(
            (rtl_stale_append.mounted_start, rtl_stale_append.mounted_end),
            (43, 52)
        );
    }

    #[test]
    fn detects_only_in_place_removals_with_trailing_cards() {
        // Middle card (30 at index 2) removed -> card 40 now at index 2 slides 1 slot.
        assert_eq!(
            compute_removal_slide_target(&[10, 20, 30, 40, 50], &[10, 20, 40, 50]),
            Some((2, 1))
        );
        // First card (10) removed -> card 20 now at index 0 slides 1 slot.
        assert_eq!(
            compute_removal_slide_target(&[10, 20, 30], &[20, 30]),
            Some((0, 1))
        );
        // Trailing card removed -> no cards after it to slide.
        assert_eq!(compute_removal_slide_target(&[10, 20, 30], &[10, 20]), None);
        // Middle card removed with trailing refill -> card 30 at index 1 slides 1 slot.
        assert_eq!(
            compute_removal_slide_target(&[10, 20, 30], &[10, 30, 40]),
            Some((1, 1))
        );
        // Live prepend at index 0 is not an in-place removal.
        assert_eq!(compute_removal_slide_target(&[10, 20], &[99, 10, 20]), None);
        // Unchanged list produces no slide.
        assert_eq!(compute_removal_slide_target(&[10, 20], &[10, 20]), None);
    }

    #[test]
    fn virtual_mount_window_and_spacers_preserve_total_strip_width_invariant() {
        let total = 250usize;
        let card_size = 252i32;
        let stride = 268i32;
        let padding = 16i32;
        let expected_total_width = padding + (total as i32) * stride;
        let upper = f64::from(expected_total_width);
        let page = 1280.0;

        for first_visible in [0usize, 1, 5, 42, 120, 245, 249] {
            let view_left = f64::from(padding) + (first_visible as f64) * f64::from(stride);
            let (win, _) = compute_strip_window_for_adjustment(
                view_left,
                page,
                upper,
                f64::from(padding),
                f64::from(card_size),
                f64::from(stride),
                total,
                0.0,
                VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
                true,
                false,
            );
            let start = win.mounted_start as usize;
            let end = win.mounted_end as usize;
            assert!(start < end && end <= total);
            let mounted = end - start;
            assert!(
                mounted <= 6 + 2 * (VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS as usize),
                "mounted window must stay O(visible), got {mounted}"
            );
            let (leading, trailing) = compute_virtual_spacer_widths(start, end, total, stride);
            assert_eq!(leading as f64, win.leading_spacer_width);
            assert_eq!(trailing as f64, win.trailing_spacer_width);
            let cards_row_with_margins = padding + (mounted as i32) * stride;
            assert_eq!(
                leading + cards_row_with_margins + trailing,
                expected_total_width
            );
        }

        let (empty_win, _) = compute_strip_window_for_adjustment(
            0.0,
            page,
            0.0,
            f64::from(padding),
            f64::from(card_size),
            f64::from(stride),
            0,
            0.0,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            true,
            false,
        );
        assert_eq!((empty_win.mounted_start, empty_win.mounted_end), (0, 0));
        assert_eq!(compute_virtual_spacer_widths(0, 0, 0, stride), (0, 0));
    }

    #[test]
    fn inline_edit_preserve_keeps_editing_card_mounted_within_span_cap() {
        // Already inside target window -> unchanged.
        assert_eq!(
            preserve_editing_index_in_window(10, 19, Some(12), 100),
            (10, 19)
        );
        // Nearby off-screen editing card on leading side -> expanded to preserve editor widget.
        assert_eq!(
            preserve_editing_index_in_window(10, 19, Some(4), 100),
            (4, 19)
        );
        // Nearby off-screen editing card on trailing side -> expanded to preserve editor widget.
        assert_eq!(
            preserve_editing_index_in_window(10, 19, Some(25), 100),
            (10, 26)
        );
        // Far away editing card exceeding span cap -> falls back to bounded target window.
        assert_eq!(
            preserve_editing_index_in_window(50, 59, Some(50 - MAX_INLINE_EDIT_PRESERVE_SPAN), 100),
            (50, 59)
        );
        // None -> unchanged.
        assert_eq!(
            preserve_editing_index_in_window(10, 19, None, 100),
            (10, 19)
        );
    }

    #[test]
    fn physical_card_x_bounds_match_ltr_and_rtl_strip_geometry() {
        let total = 50usize;
        let padding = 16.0;
        let card_size = 252.0;
        let stride = 268.0;
        let upper = padding + (total as f64) * stride;
        let page = 1280.0;

        // LTR index 0 -> [16, 268], index 10 -> [2696, 2948].
        assert_eq!(
            compute_card_physical_x_bounds(
                0, total, upper, page, padding, card_size, stride, false
            ),
            (16.0, 268.0)
        );
        assert_eq!(
            compute_card_physical_x_bounds(
                10, total, upper, page, padding, card_size, stride, false
            ),
            (2696.0, 2948.0)
        );
        // RTL index 0 sits at the physical right edge: [upper - 16 - 252, upper - 16].
        assert_eq!(
            compute_card_physical_x_bounds(0, total, upper, page, padding, card_size, stride, true),
            (upper - 268.0, upper - 16.0)
        );
    }
}
