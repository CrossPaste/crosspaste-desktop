//! Card colored title header, inline rename entry, and source/type icon canvas.

use crosspaste_ui_core::{
    DETAIL_FALLBACK_BADGE_BORDER_WIDTH, DETAIL_FALLBACK_BADGE_CORNER_RADIUS,
    DETAIL_FALLBACK_BADGE_GLYPH_SIZE, DETAIL_FALLBACK_BADGE_SIZE, FallbackCardHeaderIconMetrics,
    SOURCE_HEADER_SUBTITLE_ALPHA, compute_fallback_header_icon_metrics,
    source_card_header_text_colors,
};

use super::*;

// ============================================================================
// Card Header (SidePasteTitleView.kt + Fallback B1 Header)
// ============================================================================

pub(super) struct CardHeaderParts {
    pub(super) header: gtk4::Box,
    pub(super) css_provider: gtk4::CssProvider,
    pub(super) time_label: Option<gtk4::Label>,
    pub(super) time_css_provider: Option<gtk4::CssProvider>,
    pub(super) fg: Rc<Cell<ArgbColor>>,
    pub(super) right_slot: gtk4::Box,
    pub(super) editing_title: Rc<Cell<bool>>,
}

/// Maps `PasteKind` to its fallback card/detail header glyph (`Unknown` uses the neutral
/// clipboard glyph `ContentPaste` so it stays visually distinct from `Text`'s `Title` glyph).
pub(crate) fn fallback_header_icon(kind: PasteKind) -> CrossPasteIcon {
    match kind {
        PasteKind::Unknown => CrossPasteIcon::ContentPaste,
        _ => kind_to_icon(Some(kind)),
    }
}

/// Computes inline CSS for the card header box, its relative-time label, and the active title ink.
pub(super) fn build_header_style_css(
    source_bg: Option<ArgbColor>,
    kind: PasteKind,
    palette: ThemePalette,
) -> (String, String, ArgbColor) {
    if let Some(bg) = source_bg {
        let colors = source_card_header_text_colors(bg.to_u32(), SOURCE_HEADER_SUBTITLE_ALPHA);
        let title_fg = ArgbColor::from_u32(colors.title_color);
        let subtitle_fg = ArgbColor::from_u32(colors.subtitle_color);
        let header_css = format!(
            "box.cp-card-header {{ background-image: none; background-color: {}; color: {}; box-shadow: none; }}",
            bg.to_css_rgba(),
            title_fg.to_css_rgba(),
        );
        let time_css = format!(
            "label.cp-card-header-time {{ color: {}; font-weight: 300; opacity: 1.0; }}",
            subtitle_fg.to_css_rgba(),
        );
        (header_css, time_css, title_fg)
    } else {
        let style = palette.fallback_card_header_for_kind(kind);
        let bg_top = ArgbColor::from_u32(style.bg_top);
        let bg_bottom = ArgbColor::from_u32(style.bg_bottom);
        let title_fg = ArgbColor::from_u32(style.title_color);
        let subtitle_fg = ArgbColor::from_u32(style.subtitle_color);
        let divider = ArgbColor::from_u32(style.divider_color);
        let header_css = format!(
            "box.cp-card-header {{ background-image: linear-gradient(to bottom, {}, {}); background-color: {}; color: {}; box-shadow: inset 0 -1px 0 0 {}; }}",
            bg_top.to_css_rgba(),
            bg_bottom.to_css_rgba(),
            bg_bottom.to_css_rgba(),
            title_fg.to_css_rgba(),
            divider.to_css_rgba(),
        );
        let time_css = format!(
            "label.cp-card-header-time {{ color: {}; font-weight: 400; opacity: 1.0; }}",
            subtitle_fg.to_css_rgba(),
        );
        (header_css, time_css, title_fg)
    }
}

/// Builds the floating `32×32` app-style solid squircle badge rendered in the Paste Detail
/// dialog when no source app icon is available.
pub(crate) fn build_fallback_type_badge(kind: PasteKind, is_dark: bool) -> gtk4::Box {
    let badge_size = DETAIL_FALLBACK_BADGE_SIZE.round() as i32;
    let corner_radius = DETAIL_FALLBACK_BADGE_CORNER_RADIUS.round() as i32;
    let glyph_size = DETAIL_FALLBACK_BADGE_GLYPH_SIZE.round() as i32;
    let border_width = DETAIL_FALLBACK_BADGE_BORDER_WIDTH;

    let style = crosspaste_ui_core::fallback_card_header_style(kind, is_dark);
    let badge_top = ArgbColor::from_u32(style.badge_bg_top);
    let badge_bottom = ArgbColor::from_u32(style.badge_bg_bottom);
    let badge_border = ArgbColor::from_u32(style.badge_border);
    let badge_icon = ArgbColor::from_u32(style.badge_icon_color);
    let shadow_alpha = if is_dark { 0.30 } else { 0.16 };

    let badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    badge.add_css_class("cp-card-fallback-badge");
    badge.set_size_request(badge_size, badge_size);
    badge.set_halign(gtk4::Align::Start);
    badge.set_valign(gtk4::Align::Center);
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    apply_inline_css(
        &badge,
        &format!(
            "box.cp-card-fallback-badge {{ min-width: {badge_size}px; min-height: {badge_size}px; border-radius: {corner_radius}px; background-image: linear-gradient(135deg, {}, {}); background-color: {}; color: {}; box-shadow: inset 0 0 0 {border_width:.2}px {}, 0 1.5px 3px rgba(0, 0, 0, {shadow_alpha:.2}); }}",
            badge_top.to_css_rgba(),
            badge_bottom.to_css_rgba(),
            badge_bottom.to_css_rgba(),
            badge_icon.to_css_rgba(),
            badge_border.to_css_rgba(),
        ),
    );

    let glyph = icon_image(fallback_header_icon(kind), glyph_size);
    glyph.set_halign(gtk4::Align::Center);
    glyph.set_valign(gtk4::Align::Center);
    glyph.set_hexpand(true);
    glyph.set_vexpand(true);
    badge.append(&glyph);
    badge
}

fn cairo_rounded_rect_path(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -0.5 * pi, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 0.5 * pi);
    cr.arc(x + r, y + h - r, r, 0.5 * pi, pi);
    cr.arc(x + r, y + r, r, pi, 1.5 * pi);
    cr.close_path();
}

/// Builds the source-style full-height bleed-cropped squircle icon rendered flush against the
/// trailing edge of fallback clipboard card headers, matching `SideAppSourceIcon`'s `88:76`
/// (`12%` top/bottom/trailing crop) footprint across compact, default, and tall heights.
pub(super) fn build_fallback_bleed_header_icon(
    kind: PasteKind,
    is_dark: bool,
    metrics: FallbackCardHeaderIconMetrics,
) -> gtk4::Overlay {
    let slot_w = metrics.slot_width.round().max(1.0) as i32;
    let slot_h = metrics.slot_height.round().max(1.0) as i32;
    let glyph_px = metrics.glyph_size.round().max(1.0) as i32;
    let style = crosspaste_ui_core::fallback_card_header_style(kind, is_dark);
    let badge_top = ArgbColor::from_u32(style.badge_bg_top);
    let badge_bottom = ArgbColor::from_u32(style.badge_bg_bottom);
    let badge_border = ArgbColor::from_u32(style.badge_border);
    let badge_icon = ArgbColor::from_u32(style.badge_icon_color);
    let sheen_alpha = if is_dark { 0.16 } else { 0.22 };

    let overlay = gtk4::Overlay::new();
    overlay.add_css_class("cp-card-fallback-bleed");
    overlay.set_size_request(slot_w, slot_h);
    overlay.set_hexpand(false);
    overlay.set_vexpand(false);
    overlay.set_halign(gtk4::Align::End);
    overlay.set_valign(gtk4::Align::Fill);
    overlay.set_overflow(gtk4::Overflow::Hidden);
    overlay.set_can_target(false);

    let area = gtk4::DrawingArea::new();
    area.set_content_width(slot_w);
    area.set_content_height(slot_h);
    area.set_hexpand(false);
    area.set_vexpand(false);
    area.set_can_target(false);

    let virtual_size = metrics.virtual_size;
    let leading_inset = metrics.leading_inset;
    let corner_radius = metrics.corner_radius;
    let border_width = metrics.border_width;
    let shadow_scale = (leading_inset / 5.2).clamp(0.45, 1.0);
    area.set_draw_func(move |widget, cr, width, height| {
        if width <= 0 || height <= 0 {
            return;
        }
        let alloc_w = f64::from(width);
        let alloc_h = f64::from(height);
        let is_rtl = widget.direction() == gtk4::TextDirection::Rtl;
        let sq_x = if is_rtl {
            alloc_w - leading_inset - virtual_size
        } else {
            leading_inset
        };
        let sq_y = (alloc_h - virtual_size) * 0.5;

        let _ = cr.save();
        cr.rectangle(0.0, 0.0, alloc_w, alloc_h);
        cr.clip();

        // Soft macOS-style drop shadow inside the transparent leading margin.
        let shadow_passes: [(f64, f64); 3] = if is_dark {
            [
                (2.6 * shadow_scale, 0.08),
                (1.5 * shadow_scale, 0.11),
                (0.6 * shadow_scale, 0.14),
            ]
        } else {
            [
                (2.6 * shadow_scale, 0.04),
                (1.5 * shadow_scale, 0.06),
                (0.6 * shadow_scale, 0.08),
            ]
        };
        for (spread, alpha) in shadow_passes {
            cairo_rounded_rect_path(
                cr,
                sq_x - spread,
                sq_y - spread + 1.0,
                virtual_size + 2.0 * spread,
                virtual_size + 2.0 * spread,
                corner_radius + spread,
            );
            cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
            let _ = cr.fill();
        }

        let (grad_start_x, grad_end_x) = if is_rtl {
            (sq_x + virtual_size, sq_x)
        } else {
            (sq_x, sq_x + virtual_size)
        };
        cairo_rounded_rect_path(cr, sq_x, sq_y, virtual_size, virtual_size, corner_radius);
        let grad =
            gtk4::cairo::LinearGradient::new(grad_start_x, sq_y, grad_end_x, sq_y + virtual_size);
        grad.add_color_stop_rgba(
            0.0,
            f64::from(badge_top.r) / 255.0,
            f64::from(badge_top.g) / 255.0,
            f64::from(badge_top.b) / 255.0,
            f64::from(badge_top.a) / 255.0,
        );
        grad.add_color_stop_rgba(
            1.0,
            f64::from(badge_bottom.r) / 255.0,
            f64::from(badge_bottom.g) / 255.0,
            f64::from(badge_bottom.b) / 255.0,
            f64::from(badge_bottom.a) / 255.0,
        );
        let _ = cr.set_source(&grad);
        let _ = cr.fill_preserve();

        let sheen = gtk4::cairo::LinearGradient::new(
            grad_start_x,
            sq_y,
            sq_x + virtual_size * 0.5,
            sq_y + virtual_size * 0.5,
        );
        sheen.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, sheen_alpha);
        sheen.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
        let _ = cr.set_source(&sheen);
        let _ = cr.fill();

        let half_b = border_width * 0.5;
        cairo_rounded_rect_path(
            cr,
            sq_x + half_b,
            sq_y + half_b,
            virtual_size - border_width,
            virtual_size - border_width,
            (corner_radius - half_b).max(0.0),
        );
        cr.set_source_rgba(
            f64::from(badge_border.r) / 255.0,
            f64::from(badge_border.g) / 255.0,
            f64::from(badge_border.b) / 255.0,
            f64::from(badge_border.a) / 255.0,
        );
        cr.set_line_width(border_width);
        let _ = cr.stroke();
        let _ = cr.restore();
    });
    overlay.set_child(Some(&area));

    let glyph = icon_image(fallback_header_icon(kind), glyph_px);
    glyph.set_halign(gtk4::Align::Center);
    glyph.set_valign(gtk4::Align::Center);
    // Match macOS/Windows optical centering inside the inset squircle body:
    // `(slot_w + delta) / 2 == leading_inset + (virtual_size - glyph_trailing_padding) / 2` in LTR
    // and `(slot_w - delta) / 2 == slot_w - leading_inset - (virtual_size - glyph_trailing_padding) / 2` in RTL.
    let optical_start_margin = (2.0 * metrics.leading_inset + metrics.virtual_size
        - f64::from(slot_w)
        - metrics.glyph_trailing_padding)
        .round() as i32;
    if optical_start_margin >= 0 {
        glyph.set_margin_start(optical_start_margin);
    } else {
        glyph.set_margin_end(-optical_start_margin);
    }
    glyph.set_can_target(false);
    apply_inline_css(
        &glyph,
        &format!("image {{ color: {}; }}", badge_icon.to_css_rgba()),
    );
    overlay.add_overlay(&glyph);
    overlay.set_measure_overlay(&glyph, false);
    overlay
}

pub(super) fn build_card_header(ctx: &CardRenderContext<'_>) -> CardHeaderParts {
    let card = ctx.card;
    let palette = ctx.palette;
    let source_bg = ctx.cached_source_icon.and_then(|icon| icon.dominant_color);
    let (header_css, time_css, fg) = build_header_style_css(source_bg, card.kind, palette);
    let fg_cell = Rc::new(Cell::new(fg));

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.add_css_class("cp-card-header");
    header.set_size_request(-1, ctx.metrics.card_title_height);
    header.set_hexpand(true);
    header.set_vexpand(false);
    // Clip flush top-right source icons cleanly to the header's top-right corner radius.
    header.set_overflow(gtk4::Overflow::Hidden);
    let css_provider = replace_inline_css(&header, None, &header_css);

    // Left column: lazily-editable Title + Relative Time
    let left_col = gtk4::Box::new(
        gtk4::Orientation::Vertical,
        ctx.metrics.card_title_spacing(),
    );
    left_col.set_hexpand(true);
    left_col.set_valign(gtk4::Align::Center);
    left_col.set_margin_start(16);

    let display_title = card
        .title
        .clone()
        .unwrap_or_else(|| (ctx.callbacks.translate)(paste_kind_i18n_key(Some(card.kind))));
    let full_title = sanitize_for_gtk_label(&display_title).into_owned();
    let bounded_title = sanitize_bounded_gtk_label(&full_title, MAX_GTK_LABEL_DISPLAY_CHARS);

    let title_host = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    title_host.set_hexpand(true);

    let title_label = gtk4::Label::new(Some(bounded_title.as_ref()));
    title_label.add_css_class("cp-card-header-title");
    title_label.set_xalign(0.0);
    title_label.set_ellipsize(pango::EllipsizeMode::End);
    title_label.set_max_width_chars(16);
    title_label.set_tooltip_text(Some(bounded_title.as_ref()));
    title_host.append(&title_label);

    // Lazily mount `gtk4::Entry` only when the user actually clicks the title to rename it,
    // avoiding per-card IM context and 3 event controllers during strip rendering/scrolling.
    // Keep the untruncated title here so inline rename preserves long saved names intact.
    let original_title = Rc::new(RefCell::new(full_title));
    let editing_title = Rc::new(Cell::new(false));
    {
        let host_weak = title_host.downgrade();
        let label_weak = title_label.downgrade();
        let orig_ref = original_title;
        let fg_ref = fg_cell.clone();
        let on_rename = ctx.callbacks.on_rename_title.clone();
        let on_title_edit_ended = ctx.callbacks.on_title_edit_ended.clone();
        let editing_flag = editing_title.clone();
        let paste_id = card.id;
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_released(move |gesture, n_press, _, _| {
            if n_press != 1
                || gesture
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK)
            {
                return;
            }
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            let (Some(host), Some(label)) = (host_weak.upgrade(), label_weak.upgrade()) else {
                return;
            };
            if !label.is_visible() {
                return;
            }

            let entry = gtk4::Entry::new();
            entry.add_css_class("cp-card-title-entry");
            entry.set_hexpand(true);
            entry.set_text(&orig_ref.borrow());
            let active_fg = fg_ref.get();
            apply_inline_css(
                &entry,
                &format!(
                    "entry.cp-card-title-entry {{ color: {}; background-color: {}; border-color: {}; }}",
                    active_fg.to_css_rgba(),
                    active_fg.with_alpha(0.08).to_css_rgba(),
                    active_fg.with_alpha(0.32).to_css_rgba(),
                ),
            );

            editing_flag.set(true);
            label.set_visible(false);
            host.append(&entry);
            entry.grab_focus();
            entry.select_region(0, -1);

            let committed = Rc::new(Cell::new(false));
            let finish_edit = {
                let host_w = host.downgrade();
                let label_w = label.downgrade();
                let entry_w = entry.downgrade();
                let orig = orig_ref.clone();
                let rename_cb = on_rename.clone();
                let edit_ended_cb = on_title_edit_ended.clone();
                let editing_flag = editing_flag.clone();
                Rc::new(move |cancel: bool| {
                    if committed.replace(true) {
                        return;
                    }
                    editing_flag.set(false);
                    let (Some(host), Some(label), Some(entry)) =
                        (host_w.upgrade(), label_w.upgrade(), entry_w.upgrade())
                    else {
                        edit_ended_cb();
                        return;
                    };
                    if !cancel {
                        let edited = entry.text().to_string();
                        let prev = orig.borrow().clone();
                        if let TitleEditDecision::Commit { title: new_title } =
                            decide_title_edit(&prev, &edited)
                        {
                            let bounded =
                                sanitize_bounded_gtk_label(&new_title, MAX_GTK_LABEL_DISPLAY_CHARS);
                            label.set_text(bounded.as_ref());
                            label.set_tooltip_text(Some(bounded.as_ref()));
                            *orig.borrow_mut() = new_title.clone();
                            rename_cb(paste_id, new_title);
                        }
                    }
                    host.remove(&entry);
                    label.set_visible(true);
                    edit_ended_cb();
                })
            };

            {
                let f = finish_edit.clone();
                entry.connect_activate(move |_| f(false));
            }
            {
                let f = finish_edit.clone();
                let focus = gtk4::EventControllerFocus::new();
                focus.connect_leave(move |_| f(false));
                entry.add_controller(focus);
            }
            {
                let f = finish_edit;
                let key = gtk4::EventControllerKey::new();
                key.connect_key_pressed(move |_, k, _, _| {
                    if k == gdk::Key::Escape {
                        f(true);
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                });
                entry.add_controller(key);
            }
        });
        title_label.add_controller(click);
    }

    left_col.append(&title_host);

    let (time_label, time_css_provider) = if let Some(rel) = ctx.relative_time_text {
        let lbl = gtk4::Label::new(Some(rel));
        lbl.add_css_class("cp-card-header-time");
        lbl.set_xalign(0.0);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        let provider = replace_inline_css(&lbl, None, &time_css);
        left_col.append(&lbl);
        (Some(lbl), Some(provider))
    } else {
        (None, None)
    };

    header.append(&left_col);

    // Right slot: cropped source app icon flush to the trailing edge (`SideAppSourceIcon`), else
    // the full-height bleed-cropped fallback squircle icon matching macOS and Windows. Wrapped in
    // a stable slot so late-arriving icons can swap in-place without rebuilding the card.
    let right_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    right_slot.set_vexpand(true);
    right_slot.set_valign(gtk4::Align::Fill);
    right_slot.set_halign(gtk4::Align::End);
    if let Some(icon) = ctx.cached_source_icon
        && let Some(surface) = icon.surface.as_ref()
    {
        let canvas =
            build_source_icon_canvas(surface.clone(), icon.width, icon.height, ctx.metrics);
        right_slot.append(&canvas);
    } else {
        let icon_metrics =
            compute_fallback_header_icon_metrics(f64::from(ctx.metrics.card_title_height));
        let icon_view = build_fallback_bleed_header_icon(card.kind, palette.is_dark, icon_metrics);
        right_slot.append(&icon_view);
    }
    header.append(&right_slot);

    CardHeaderParts {
        header,
        css_provider,
        time_label,
        time_css_provider,
        fg: fg_cell,
        right_slot,
        editing_title,
    }
}

pub(super) fn source_icon_slot_dimensions(
    image_width: i32,
    image_height: i32,
    metrics: SearchWindowMetrics,
) -> (i32, i32, f64, f64) {
    let title_h = f64::from(metrics.card_title_height.max(1));
    let max_icon_width = (f64::from(metrics.card_size) * MAX_SIDE_ICON_WIDTH_RATIO).max(36.0);
    let (display_w, display_h) = side_card_display_size(
        f64::from(image_width),
        f64::from(image_height),
        title_h,
        max_icon_width,
    );
    let slot_w = display_w.round().max(1.0) as i32;
    let slot_h = metrics.card_title_height.max(1);
    (slot_w, slot_h, display_w, display_h)
}

/// Renders a pre-cropped source app icon flush against the top-right edge of the card header,
/// matching Kotlin `SideAppSourceIcon`, macOS `PasteCardRowView`, and Windows `PasteCardControl`.
pub(super) fn build_source_icon_canvas(
    surface: gtk4::cairo::ImageSurface,
    image_width: i32,
    image_height: i32,
    metrics: SearchWindowMetrics,
) -> gtk4::DrawingArea {
    let (slot_w, slot_h, _display_w, display_h) =
        source_icon_slot_dimensions(image_width, image_height, metrics);
    let fills_height = (display_h - f64::from(slot_h)).abs() < 0.5;

    let area = gtk4::DrawingArea::new();
    area.add_css_class("cp-card-source-icon");
    area.set_content_width(slot_w);
    area.set_content_height(slot_h);
    area.set_hexpand(false);
    area.set_vexpand(false);
    area.set_halign(gtk4::Align::End);
    area.set_valign(gtk4::Align::Fill);
    area.set_can_target(false);

    area.set_draw_func(move |_, cr, width, height| {
        let surf_w = f64::from(surface.width());
        let surf_h = f64::from(surface.height());
        if surf_w <= 0.0 || surf_h <= 0.0 || width <= 0 || height <= 0 {
            return;
        }
        let alloc_w = f64::from(width);
        let alloc_h = f64::from(height);
        let (draw_w, draw_h) = if fills_height {
            (alloc_w, alloc_h)
        } else {
            let h = (alloc_w * (surf_h / surf_w)).min(alloc_h);
            (alloc_w, h)
        };
        let draw_x = (alloc_w - draw_w).max(0.0);
        let draw_y = (alloc_h - draw_h) / 2.0;

        let _ = cr.save();
        cr.rectangle(0.0, 0.0, alloc_w, alloc_h);
        cr.clip();
        cr.translate(draw_x, draw_y);
        cr.scale(draw_w / surf_w, draw_h / surf_h);
        let _ = cr.set_source_surface(&surface, 0.0, 0.0);
        cr.source().set_filter(gtk4::cairo::Filter::Best);
        let _ = cr.paint();
        let _ = cr.restore();
    });

    area
}
