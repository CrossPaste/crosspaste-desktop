//! Native GTK4 Color Picker dialog for editing `PasteKind::Color` items, matching Kotlin
//! `DesktopUISupport.openColorPicker` (`JColorChooser` + `PasteContentEditor.updateColor`),
//! macOS `ColorPickerSheetView`, and Windows `ColorPickerDialog`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::cairo;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::color::ArgbColor;

/// Opens the native GTK4 Color Picker dialog for editing a color paste item.
#[allow(clippy::too_many_arguments)]
pub fn open_color_picker_dialog(
    parent: &gtk4::ApplicationWindow,
    dialog_id: u64,
    paste_id: i64,
    initial_argb: i32,
    translate: Rc<dyn Fn(&str) -> String>,
    on_save: Rc<dyn Fn(u64, i64, i32, i32)>,
    on_closed: Rc<dyn Fn(u64)>,
) -> gtk4::Window {
    let initial_color = ArgbColor::from_argb_i32(initial_argb);
    let (init_h, init_s, init_v) = initial_color.to_hsv();

    let hue = Rc::new(Cell::new(init_h));
    let sat = Rc::new(Cell::new(init_s));
    let val = Rc::new(Cell::new(init_v));
    let alpha = Rc::new(Cell::new(f64::from(initial_color.a) / 255.0));
    let current_color = Rc::new(Cell::new(initial_color));
    let hex_valid = Rc::new(Cell::new(true));
    let suppress_entry = Rc::new(Cell::new(false));
    let closed_flag = Rc::new(Cell::new(false));

    let dlg = gtk4::Window::builder()
        .transient_for(parent)
        .modal(true)
        .resizable(false)
        .title(translate("color_picker"))
        .default_width(340)
        .build();
    dlg.add_css_class("cp-color-picker-dialog");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    root.set_margin_top(20);
    root.set_margin_bottom(20);
    root.set_margin_start(20);
    root.set_margin_end(20);

    let title_lbl = gtk4::Label::new(Some(&translate("color_picker")));
    title_lbl.add_css_class("cp-color-picker-title");
    title_lbl.set_xalign(0.0);
    root.append(&title_lbl);

    // 1. Live swatch preview (`88 px` high) with checkerboard + WCAG contrast hex label.
    let preview_overlay = gtk4::Overlay::new();
    preview_overlay.add_css_class("cp-color-picker-preview");
    preview_overlay.set_size_request(300, 88);

    let preview_area = gtk4::DrawingArea::new();
    preview_area.set_content_width(300);
    preview_area.set_content_height(88);
    {
        let color_ref = current_color.clone();
        preview_area.set_draw_func(move |_, cr, w, h| {
            draw_rounded_swatch_preview(cr, f64::from(w), f64::from(h), color_ref.get());
        });
    }
    preview_overlay.set_child(Some(&preview_area));

    let preview_hex_lbl = gtk4::Label::new(Some(&initial_color.to_rrggbbaa_hex()));
    preview_hex_lbl.add_css_class("cp-color-picker-preview-hex");
    preview_hex_lbl.set_halign(gtk4::Align::Center);
    preview_hex_lbl.set_valign(gtk4::Align::Center);
    preview_hex_lbl.set_can_target(false);
    preview_overlay.add_overlay(&preview_hex_lbl);
    root.append(&preview_overlay);

    // 2. Interactive Saturation × Value spectrum box (`300 × 156 px`).
    let sv_area = gtk4::DrawingArea::new();
    sv_area.add_css_class("cp-color-picker-canvas");
    sv_area.set_content_width(300);
    sv_area.set_content_height(156);
    {
        let h_ref = hue.clone();
        let s_ref = sat.clone();
        let v_ref = val.clone();
        sv_area.set_draw_func(move |_, cr, w, h| {
            draw_sv_spectrum(
                cr,
                f64::from(w),
                f64::from(h),
                h_ref.get(),
                s_ref.get(),
                v_ref.get(),
            );
        });
    }
    root.append(&sv_area);

    // 3. Hue bar (`300 × 18 px`).
    let hue_area = gtk4::DrawingArea::new();
    hue_area.add_css_class("cp-color-picker-slider");
    hue_area.set_content_width(300);
    hue_area.set_content_height(18);
    {
        let h_ref = hue.clone();
        hue_area.set_draw_func(move |_, cr, w, h| {
            draw_hue_bar(cr, f64::from(w), f64::from(h), h_ref.get());
        });
    }
    root.append(&hue_area);

    // 4. Alpha bar (`300 × 18 px`).
    let alpha_area = gtk4::DrawingArea::new();
    alpha_area.add_css_class("cp-color-picker-slider");
    alpha_area.set_content_width(300);
    alpha_area.set_content_height(18);
    {
        let c_ref = current_color.clone();
        let a_ref = alpha.clone();
        alpha_area.set_draw_func(move |_, cr, w, h| {
            draw_alpha_bar(cr, f64::from(w), f64::from(h), c_ref.get(), a_ref.get());
        });
    }
    root.append(&alpha_area);

    // 5. Synchronized `#RRGGBB` / `#RRGGBBAA` hex input field.
    let hex_entry = gtk4::Entry::new();
    hex_entry.add_css_class("cp-color-picker-hex-entry");
    hex_entry.set_text(&initial_color.to_rrggbbaa_hex());
    hex_entry.set_placeholder_text(Some("#RRGGBBAA"));
    root.append(&hex_entry);

    // 6. Action buttons (Cancel / Save).
    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_row.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&translate("cancel"));
    let save_btn = gtk4::Button::with_label(&translate("save"));
    save_btn.add_css_class("suggested-action");
    btn_row.append(&cancel_btn);
    btn_row.append(&save_btn);
    root.append(&btn_row);

    dlg.set_child(Some(&root));

    let preview_css = gtk4::CssProvider::new();
    preview_hex_lbl
        .style_context()
        .add_provider(&preview_css, gtk4::STYLE_PROVIDER_PRIORITY_USER);

    let render_color_preview = {
        let current_color = current_color.clone();
        let hex_valid = hex_valid.clone();
        let suppress_entry = suppress_entry.clone();
        let preview_area = preview_area.clone();
        let preview_hex_lbl = preview_hex_lbl.clone();
        let preview_css = preview_css.clone();
        let sv_area = sv_area.clone();
        let hue_area = hue_area.clone();
        let alpha_area = alpha_area.clone();
        let hex_entry = hex_entry.clone();
        let save_btn = save_btn.clone();
        Rc::new(move |color: ArgbColor, update_entry: bool| {
            current_color.set(color);

            let hex = color.to_rrggbbaa_hex();
            preview_hex_lbl.set_text(&hex);
            let text_style = color.resolve_checkerboard_text_style(
                ArgbColor::new(0xFF, 0xF2, 0xF2, 0xF2),
                ArgbColor::new(0xFF, 0xCC, 0xCC, 0xCC),
            );
            let css = if let Some(pill) = text_style.backdrop_pill {
                format!(
                    "label {{ color: {}; background-color: {}; padding: 2px 8px; border-radius: 6px; }}",
                    text_style.text.to_css_rgba(),
                    pill.to_css_rgba()
                )
            } else {
                format!(
                    "label {{ color: {}; background-color: transparent; padding: 0; }}",
                    text_style.text.to_css_rgba()
                )
            };
            preview_css.load_from_data(&css);

            if update_entry {
                suppress_entry.set(true);
                hex_entry.set_text(&hex);
                hex_entry.remove_css_class("error");
                suppress_entry.set(false);
                hex_valid.set(true);
                save_btn.set_sensitive(true);
            }

            preview_area.queue_draw();
            sv_area.queue_draw();
            hue_area.queue_draw();
            alpha_area.queue_draw();
        })
    };
    let sync_ui_from_hsv = {
        let hue = hue.clone();
        let sat = sat.clone();
        let val = val.clone();
        let alpha = alpha.clone();
        let render = render_color_preview.clone();
        Rc::new(move |update_entry: bool| {
            let a_u8 = (alpha.get().clamp(0.0, 1.0) * 255.0).round() as u8;
            let color = ArgbColor::from_hsv(hue.get(), sat.get(), val.get(), a_u8);
            render(color, update_entry);
        })
    };
    // Preserve exact initial RGB channels on open without round-tripping through HSV.
    render_color_preview(initial_color, false);

    // Interactive pointer drag for SV spectrum box.
    attach_2d_drag(&sv_area, {
        let sat = sat.clone();
        let val = val.clone();
        let sync = sync_ui_from_hsv.clone();
        move |nx, ny| {
            sat.set(nx.clamp(0.0, 1.0));
            val.set((1.0 - ny).clamp(0.0, 1.0));
            sync(true);
        }
    });

    // Interactive pointer drag for Hue bar.
    attach_1d_drag(&hue_area, {
        let hue = hue.clone();
        let sync = sync_ui_from_hsv.clone();
        move |nx| {
            hue.set((nx.clamp(0.0, 1.0) * 359.99).clamp(0.0, 359.99));
            sync(true);
        }
    });

    // Interactive pointer drag for Alpha bar.
    attach_1d_drag(&alpha_area, {
        let alpha = alpha.clone();
        let current_color = current_color.clone();
        let render = render_color_preview.clone();
        move |nx| {
            let clamped = nx.clamp(0.0, 1.0);
            alpha.set(clamped);
            let mut color = current_color.get();
            color.a = (clamped * 255.0).round() as u8;
            render(color, true);
        }
    });

    // Hex entry bidirectional binding.
    {
        let hue = hue.clone();
        let sat = sat.clone();
        let val = val.clone();
        let alpha = alpha.clone();
        let current_color = current_color.clone();
        let hex_valid = hex_valid.clone();
        let suppress_entry = suppress_entry.clone();
        let save_btn = save_btn.clone();
        let render = render_color_preview.clone();
        hex_entry.connect_changed(move |entry| {
            if suppress_entry.get() {
                return;
            }
            if let Some(parsed) = ArgbColor::parse_hex(&entry.text()) {
                hex_valid.set(true);
                entry.remove_css_class("error");
                save_btn.set_sensitive(true);
                if parsed != current_color.get() {
                    let (h, s, v) = parsed.to_hsv();
                    hue.set(h);
                    sat.set(s);
                    val.set(v);
                    alpha.set(f64::from(parsed.a) / 255.0);
                    render(parsed, false);
                }
            } else {
                hex_valid.set(false);
                entry.add_css_class("error");
                save_btn.set_sensitive(false);
            }
        });
    }

    let commit_save = {
        let hex_valid = hex_valid.clone();
        let current_color = current_color.clone();
        let dlg_weak = dlg.downgrade();
        let on_save = on_save.clone();
        Rc::new(move || {
            if !hex_valid.get() {
                return;
            }
            let chosen = current_color.get().to_argb_i32();
            if chosen == initial_argb {
                if let Some(w) = dlg_weak.upgrade() {
                    w.close();
                }
                return;
            }
            on_save(dialog_id, paste_id, chosen, initial_argb);
        })
    };

    {
        let commit = commit_save.clone();
        save_btn.connect_clicked(move |_| commit());
    }
    {
        let commit = commit_save.clone();
        hex_entry.connect_activate(move |_| commit());
    }
    {
        let dlg_weak = dlg.downgrade();
        cancel_btn.connect_clicked(move |_| {
            if let Some(w) = dlg_weak.upgrade() {
                w.close();
            }
        });
    }

    // Esc cancels the dialog.
    {
        let dlg_weak = dlg.downgrade();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(w) = dlg_weak.upgrade() {
                    w.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dlg.add_controller(key_ctrl);
    }

    dlg.connect_close_request(move |_| {
        if !closed_flag.replace(true) {
            on_closed(dialog_id);
        }
        glib::Propagation::Proceed
    });

    dlg.present();
    dlg
}

fn attach_2d_drag<F>(area: &gtk4::DrawingArea, on_point: F)
where
    F: Fn(f64, f64) + 'static,
{
    let on_point = Rc::new(on_point);
    let drag = gtk4::GestureDrag::new();
    let origin = Rc::new(Cell::new((0.0_f64, 0.0_f64)));

    {
        let area_weak = area.downgrade();
        let origin = origin.clone();
        let cb = on_point.clone();
        drag.connect_drag_begin(move |_, x, y| {
            origin.set((x, y));
            if let Some(a) = area_weak.upgrade() {
                let w = f64::from(a.width().max(1));
                let h = f64::from(a.height().max(1));
                cb(x / w, y / h);
            }
        });
    }
    {
        let area_weak = area.downgrade();
        let origin = origin.clone();
        let cb = on_point;
        drag.connect_drag_update(move |_, dx, dy| {
            let (ox, oy) = origin.get();
            if let Some(a) = area_weak.upgrade() {
                let w = f64::from(a.width().max(1));
                let h = f64::from(a.height().max(1));
                cb((ox + dx) / w, (oy + dy) / h);
            }
        });
    }
    area.add_controller(drag);
}

fn attach_1d_drag<F>(area: &gtk4::DrawingArea, on_x: F)
where
    F: Fn(f64) + 'static,
{
    attach_2d_drag(area, move |nx, _| on_x(nx));
}

fn draw_checkerboard(cr: &cairo::Context, w: f64, h: f64, tile: f64) {
    let mut row = 0;
    let mut y = 0.0;
    while y < h {
        let mut col = 0;
        let mut x = 0.0;
        while x < w {
            if (row + col) % 2 == 0 {
                cr.set_source_rgb(0.95, 0.95, 0.95);
            } else {
                cr.set_source_rgb(0.80, 0.80, 0.80);
            }
            cr.rectangle(x, y, tile.min(w - x), tile.min(h - y));
            let _ = cr.fill();
            x += tile;
            col += 1;
        }
        y += tile;
        row += 1;
    }
}

fn rounded_rect_path(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let pi = std::f64::consts::PI;
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
    cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
    cr.arc(x + r, y + r, r, pi, 1.5 * pi);
    cr.close_path();
}

fn draw_rounded_swatch_preview(cr: &cairo::Context, w: f64, h: f64, color: ArgbColor) {
    let _ = cr.save();
    rounded_rect_path(cr, 0.5, 0.5, w - 1.0, h - 1.0, 10.0);
    cr.clip();

    draw_checkerboard(cr, w, h, 8.0);
    cr.set_source_rgba(
        f64::from(color.r) / 255.0,
        f64::from(color.g) / 255.0,
        f64::from(color.b) / 255.0,
        f64::from(color.a) / 255.0,
    );
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();
    let _ = cr.restore();

    rounded_rect_path(cr, 0.5, 0.5, w - 1.0, h - 1.0, 10.0);
    cr.set_source_rgba(0.5, 0.5, 0.5, 0.35);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

fn draw_sv_spectrum(cr: &cairo::Context, w: f64, h: f64, hue: f64, sat: f64, val: f64) {
    let pure = ArgbColor::from_hsv(hue, 1.0, 1.0, 0xFF);
    let _ = cr.save();
    rounded_rect_path(cr, 0.5, 0.5, w - 1.0, h - 1.0, 8.0);
    cr.clip();

    // Horizontal white -> pure hue
    let horiz = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
    horiz.add_color_stop_rgb(0.0, 1.0, 1.0, 1.0);
    horiz.add_color_stop_rgb(
        1.0,
        f64::from(pure.r) / 255.0,
        f64::from(pure.g) / 255.0,
        f64::from(pure.b) / 255.0,
    );
    let _ = cr.set_source(&horiz);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Vertical transparent -> black
    let vert = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    vert.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, 0.0);
    vert.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 1.0);
    let _ = cr.set_source(&vert);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Selection reticle
    let cx = sat.clamp(0.0, 1.0) * w;
    let cy = (1.0 - val.clamp(0.0, 1.0)) * h;
    cr.arc(cx, cy, 7.0, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.65);
    cr.set_line_width(3.0);
    let _ = cr.stroke_preserve();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.set_line_width(1.5);
    let _ = cr.stroke();
    let _ = cr.restore();

    rounded_rect_path(cr, 0.5, 0.5, w - 1.0, h - 1.0, 8.0);
    cr.set_source_rgba(0.5, 0.5, 0.5, 0.35);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

fn draw_hue_bar(cr: &cairo::Context, w: f64, h: f64, hue: f64) {
    let _ = cr.save();
    rounded_rect_path(cr, 0.5, 0.5, w - 1.0, h - 1.0, h / 2.0);
    cr.clip();

    let grad = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
    let stops = [
        (0.0 / 6.0, 1.0, 0.0, 0.0),
        (1.0 / 6.0, 1.0, 1.0, 0.0),
        (2.0 / 6.0, 0.0, 1.0, 0.0),
        (3.0 / 6.0, 0.0, 1.0, 1.0),
        (4.0 / 6.0, 0.0, 0.0, 1.0),
        (5.0 / 6.0, 1.0, 0.0, 1.0),
        (1.0, 1.0, 0.0, 0.0),
    ];
    for (pos, r, g, b) in stops {
        grad.add_color_stop_rgb(pos, r, g, b);
    }
    let _ = cr.set_source(&grad);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();
    let _ = cr.restore();

    let x = (hue.rem_euclid(360.0) / 360.0) * (w - h) + h / 2.0;
    draw_slider_thumb(cr, x, h / 2.0, (h / 2.0 - 1.5).max(4.0));
}

fn draw_alpha_bar(cr: &cairo::Context, w: f64, h: f64, color: ArgbColor, alpha: f64) {
    let _ = cr.save();
    rounded_rect_path(cr, 0.5, 0.5, w - 1.0, h - 1.0, h / 2.0);
    cr.clip();

    draw_checkerboard(cr, w, h, 6.0);
    let grad = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
    let r = f64::from(color.r) / 255.0;
    let g = f64::from(color.g) / 255.0;
    let b = f64::from(color.b) / 255.0;
    grad.add_color_stop_rgba(0.0, r, g, b, 0.0);
    grad.add_color_stop_rgba(1.0, r, g, b, 1.0);
    let _ = cr.set_source(&grad);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();
    let _ = cr.restore();

    let x = alpha.clamp(0.0, 1.0) * (w - h) + h / 2.0;
    draw_slider_thumb(cr, x, h / 2.0, (h / 2.0 - 1.5).max(4.0));
}

fn draw_slider_thumb(cr: &cairo::Context, cx: f64, cy: f64, r: f64) {
    cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
    cr.set_source_rgb(1.0, 1.0, 1.0);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.45);
    cr.set_line_width(1.5);
    let _ = cr.stroke();
}
