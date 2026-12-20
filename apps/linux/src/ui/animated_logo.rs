//! GTK4 + Cairo brand-gradient CrossPaste logo tile whose clipboard glyph traces itself once
//! each time it maps, matching Kotlin `AnimatedCrossPasteLogo`, macOS `AnimatedCrossPasteLogoView`,
//! and Windows `AnimatedCrossPasteLogoView`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use crosspaste_ui_core::BrandGradient;
use gtk4::cairo;
use gtk4::glib;
use gtk4::prelude::*;

use crate::color::ArgbColor;
use crate::crosspaste_glyph::{
    CrossPasteGlyphGeometry, DebugTapTracker, GLYPH_OFFSET_X, GLYPH_OFFSET_Y, GlyphPoint,
    GlyphSegment, TRACE_DURATION_SECS, VIEWPORT, evaluate_easing,
};

/// Builds a `size × size` brand-gradient CrossPaste logo widget with a one-shot 1.6 s self-tracing
/// glyph animation and optional hidden 5-tap (within 5 s) debug-mode toggle.
///
/// When `on_debug_toggle` is provided, the drawing canvas is wrapped in a frameless `gtk4::Button`
/// so pointer clicks and keyboard activation (Tab + Enter/Space) share the same `clicked` path.
pub fn build_animated_crosspaste_logo(
    brand_gradient: BrandGradient,
    size: i32,
    on_debug_toggle: Option<Rc<dyn Fn()>>,
) -> gtk4::Widget {
    let area = gtk4::DrawingArea::new();
    area.add_css_class("cp-about-logo");
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_size_request(size, size);
    area.set_halign(gtk4::Align::Center);
    area.set_valign(gtk4::Align::Center);
    area.set_hexpand(false);
    area.set_vexpand(false);

    let initial_progress = if system_animations_enabled() {
        0.0
    } else {
        1.0
    };
    let progress = Rc::new(Cell::new(initial_progress));
    let active_tick: Rc<RefCell<Option<gtk4::TickCallbackId>>> = Rc::new(RefCell::new(None));

    {
        let progress = Rc::clone(&progress);
        area.set_draw_func(move |_, cr, w, h| {
            draw_animated_logo(
                cr,
                f64::from(w),
                f64::from(h),
                brand_gradient,
                progress.get(),
            );
        });
    }

    // Start the one-shot trace animation whenever the logo becomes visible (`map`), matching
    // macOS `.onAppear` and Windows `Loaded`.
    {
        let progress = Rc::clone(&progress);
        let active_tick = Rc::clone(&active_tick);
        area.connect_map(move |widget| {
            if let Some(prev) = active_tick.borrow_mut().take() {
                prev.remove();
            }

            if !system_animations_enabled() {
                progress.set(1.0);
                widget.queue_draw();
                return;
            }

            progress.set(0.0);
            widget.queue_draw();

            let started_at = Instant::now();
            let progress_tick = Rc::clone(&progress);
            let active_tick_inner = Rc::clone(&active_tick);
            let tick_id = widget.add_tick_callback(move |w, _| {
                let raw = started_at.elapsed().as_secs_f64() / TRACE_DURATION_SECS;
                if raw >= 1.0 {
                    progress_tick.set(1.0);
                    w.queue_draw();
                    // Do not call `remove()` on the currently running callback ID; returning
                    // `ControlFlow::Break` removes it cleanly.
                    let _ = active_tick_inner.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                progress_tick.set(evaluate_easing(raw));
                w.queue_draw();
                glib::ControlFlow::Continue
            });
            *active_tick.borrow_mut() = Some(tick_id);
        });
    }

    // Stop any in-flight tick callback when the page or window is hidden (`unmap`).
    {
        let active_tick = Rc::clone(&active_tick);
        area.connect_unmap(move |_| {
            if let Some(id) = active_tick.borrow_mut().take() {
                id.remove();
            }
        });
    }

    if let Some(on_toggle) = on_debug_toggle {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-about-logo-btn");
        btn.set_has_frame(false);
        btn.set_size_request(size, size);
        btn.set_halign(gtk4::Align::Center);
        btn.set_valign(gtk4::Align::Center);
        btn.set_hexpand(false);
        btn.set_vexpand(false);
        btn.update_property(&[gtk4::accessible::Property::Label("CrossPaste Logo")]);
        btn.set_child(Some(&area));

        let origin = Instant::now();
        let tracker = Rc::new(RefCell::new(DebugTapTracker::new()));
        btn.connect_clicked(move |_| {
            let now_ms = origin.elapsed().as_millis() as u64;
            if tracker.borrow_mut().record_tap(now_ms) {
                on_toggle();
            }
        });
        btn.upcast()
    } else {
        area.update_property(&[gtk4::accessible::Property::Label("CrossPaste Logo")]);
        area.upcast()
    }
}

fn system_animations_enabled() -> bool {
    gtk4::Settings::default()
        .map(|s| s.is_gtk_enable_animations())
        .unwrap_or(true)
}

fn draw_animated_logo(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    brand_gradient: BrandGradient,
    progress: f64,
) {
    let side = w.min(h);
    if side <= 0.0 {
        return;
    }

    let tile_x = (w - side) * 0.5;
    let tile_y = (h - side) * 0.5;
    let radius = side * 0.25;

    let top = ArgbColor::from_u32(brand_gradient.top);
    let mid = ArgbColor::from_u32(brand_gradient.middle);
    let bot = ArgbColor::from_u32(brand_gradient.bottom);

    let grad = cairo::LinearGradient::new(tile_x, tile_y, tile_x, tile_y + side);
    grad.add_color_stop_rgb(
        0.0,
        f64::from(top.r) / 255.0,
        f64::from(top.g) / 255.0,
        f64::from(top.b) / 255.0,
    );
    grad.add_color_stop_rgb(
        0.5,
        f64::from(mid.r) / 255.0,
        f64::from(mid.g) / 255.0,
        f64::from(mid.b) / 255.0,
    );
    grad.add_color_stop_rgb(
        1.0,
        f64::from(bot.r) / 255.0,
        f64::from(bot.g) / 255.0,
        f64::from(bot.b) / 255.0,
    );

    let _ = cr.save();
    rounded_rect_path(cr, tile_x, tile_y, side, side, radius);
    let _ = cr.set_source(&grad);
    let _ = cr.fill_preserve();
    cr.clip();

    // Draw the self-tracing white clipboard glyph inset by `side * 0.1` on all edges.
    let padding = side * 0.1;
    let inner_side = (side - 2.0 * padding).max(0.0);
    if inner_side > 0.0 {
        let scale = inner_side / VIEWPORT;
        let geom = CrossPasteGlyphGeometry::shared();
        let clamped = progress.clamp(0.0, 1.0);
        let pen_at = clamped * geom.total_length;

        cr.translate(tile_x + padding, tile_y + padding);
        cr.scale(scale, scale);
        cr.translate(GLYPH_OFFSET_X, GLYPH_OFFSET_Y);

        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.set_line_join(cairo::LineJoin::Round);

        let mut travelled = 0.0;
        for stroke in &geom.strokes {
            let drawn = (pen_at - travelled).clamp(0.0, stroke.length);
            travelled += stroke.length;
            if drawn <= 0.0 {
                break;
            }

            cr.set_line_width(stroke.stroke_width);
            if drawn >= stroke.length {
                cr.set_line_cap(if stroke.flat_cap_when_complete {
                    cairo::LineCap::Butt
                } else {
                    cairo::LineCap::Round
                });
                append_segments(cr, stroke.start, &stroke.segments);
                let _ = cr.stroke();
            } else {
                let trimmed = stroke.trim_to_length(drawn);
                if !trimmed.is_empty() {
                    cr.set_line_cap(cairo::LineCap::Round);
                    append_segments(cr, stroke.start, &trimmed);
                    let _ = cr.stroke();
                }
            }
        }

        let shoulder_alpha = geom.compute_shoulder_alpha(clamped);
        if shoulder_alpha > 0.0 {
            cr.set_source_rgba(1.0, 1.0, 1.0, shoulder_alpha);
            append_segments(cr, geom.shoulder_start, &geom.shoulder_segments);
            cr.close_path();
            let _ = cr.fill();
        }
    }

    let _ = cr.restore();
}

fn rounded_rect_path(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w * 0.5).min(h * 0.5);
    let frac_pi_2 = std::f64::consts::FRAC_PI_2;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -frac_pi_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, frac_pi_2);
    cr.arc(x + r, y + h - r, r, frac_pi_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * frac_pi_2);
    cr.close_path();
}

fn append_segments(cr: &cairo::Context, start: GlyphPoint, segments: &[GlyphSegment]) {
    cr.new_path();
    cr.move_to(start.x, start.y);
    for seg in segments {
        match *seg {
            GlyphSegment::Line { end, .. } => {
                cr.line_to(end.x, end.y);
            }
            GlyphSegment::Cubic { c1, c2, end, .. } => {
                cr.curve_to(c1.x, c1.y, c2.x, c2.y, end.x, end.y);
            }
        }
    }
}
