//! Card colored title header, inline rename entry, and source/type icon canvas.

use super::*;

// ============================================================================
// Card Header (SidePasteTitleView.kt + SidePasteTypeIconView.kt)
// ============================================================================

pub(super) struct CardHeaderParts {
    pub(super) header: gtk4::Box,
    pub(super) css_provider: gtk4::CssProvider,
    pub(super) fg: Rc<Cell<ArgbColor>>,
    pub(super) right_slot: gtk4::Box,
    pub(super) editing_title: Rc<Cell<bool>>,
}

pub(super) fn build_card_header(ctx: &CardRenderContext<'_>) -> CardHeaderParts {
    let card = ctx.card;
    let palette = ctx.palette;
    let default_bg = ArgbColor::from_u32(palette.header_background_for_kind(card.kind));
    let header_bg = ctx
        .cached_source_icon
        .and_then(|icon| icon.dominant_color)
        .unwrap_or(default_bg);
    let fg = header_bg.best_text_color();
    let fg_cell = Rc::new(Cell::new(fg));

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.add_css_class("cp-card-header");
    header.set_size_request(-1, ctx.metrics.card_title_height);
    header.set_hexpand(true);
    // Prevent `icon_box.set_vexpand(true)` from propagating upward and expanding the
    // header to half the card height on cards using the default type icon badge.
    header.set_vexpand(false);
    // Clip flush top-right source icons cleanly to the header's top-right corner radius.
    header.set_overflow(gtk4::Overflow::Hidden);
    let css_provider = replace_inline_css(
        &header,
        None,
        &format!(
            "box.cp-card-header {{ background-color: {}; color: {}; padding-left: 16px; }}",
            header_bg.to_css_rgba(),
            fg.to_css_rgba()
        ),
    );

    // Left column: lazily-editable Title + Relative Time
    let left_col = gtk4::Box::new(
        gtk4::Orientation::Vertical,
        ctx.metrics.card_title_spacing(),
    );
    left_col.set_hexpand(true);
    left_col.set_valign(gtk4::Align::Center);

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
            apply_inline_css(
                &entry,
                &format!(
                    "entry.cp-card-title-entry {{ color: {}; }}",
                    fg_ref.get().to_css_rgba()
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

    if let Some(rel) = ctx.relative_time_text {
        let time_label = gtk4::Label::new(Some(rel));
        time_label.add_css_class("cp-card-header-time");
        time_label.set_xalign(0.0);
        time_label.set_ellipsize(pango::EllipsizeMode::End);
        left_col.append(&time_label);
    }

    header.append(&left_col);

    // Right slot: cropped source app icon flush to top-right (Kotlin `SideAppSourceIcon`),
    // else Kotlin `SideDefaultPasteTypeIcon` (rounded-left badge). Wrapped in a stable slot so
    // late-arriving icons can swap in-place without rebuilding the card.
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
        let pair = palette.type_icon_for_kind(card.kind);
        let icon_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        icon_box.add_css_class("cp-card-type-icon-box");
        icon_box.set_vexpand(true);
        icon_box.set_valign(gtk4::Align::Fill);
        apply_inline_css(
            &icon_box,
            &format!(
                "box.cp-card-type-icon-box {{ background-color: {}; color: {}; }}",
                ArgbColor::from_u32(pair.bg_color).to_css_rgba(),
                ArgbColor::from_u32(pair.color).to_css_rgba(),
            ),
        );
        let glyph_px = (ctx.metrics.card_title_height - 16).clamp(28, 42);
        let glyph = icon_image(kind_to_icon(Some(card.kind)), glyph_px);
        glyph.set_valign(gtk4::Align::Center);
        icon_box.append(&glyph);
        right_slot.append(&icon_box);
    }
    header.append(&right_slot);

    CardHeaderParts {
        header,
        css_provider,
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
