//! Full 1:1 Paste Detail preview dialog (`Ctrl+Y` / `Detail`), matching macOS
//! `PasteDetailSheetView` and Windows `PasteDetailDialog`:
//! - Colored header with alpha-trimmed source icon, title/source, relative time, image dimensions,
//!   and formatted byte size.
//! - Kind-specific preview body: image preview over checkerboard with animated GIF/WebP playback,
//!   multi-file / multi-image list with localized file count, URL title + raw URL, checkerboard
//!   color preview with contrast-safe hex badge, or selectable text view with localized fallback.
//! - Interactive horizontal tag toggle strip.
//! - Footer action bar: `Delete`, `Cancel`, `Copy`, `Paste Primary Type`, `Paste`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::{
    DETAIL_FALLBACK_BADGE_SIZE, DETAIL_SOURCE_HEADER_SUBTITLE_ALPHA, DETAIL_TEXT_PREVIEW_MAX_CHARS,
    PasteDetailViewModel, PasteKind, PasteTagViewModel, ThemePalette,
    sanitize_bounded_display_text_cow, source_card_header_text_colors,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::card_helpers::format_file_bytes;
use crate::color::ArgbColor;
use crate::icons::CrossPasteIcon;
use crate::ui::icons::icon_image;
use crate::ui::main_window::commands::copy_text_local_only_to_display;
use crate::ui::main_window::widgets::apply_inline_css;
use crate::ui::media_cache::{
    CachedCardImage, CachedSourceIcon, decode_card_image_uncropped, frame_to_texture,
};
use crate::ui::search::paste_card::{
    MAX_GTK_DETAIL_URL_LABEL_CHARS, MAX_GTK_LABEL_DISPLAY_CHARS, build_checkerboard_canvas,
    build_fallback_type_badge, sanitize_bounded_gtk_label, sanitize_for_gtk_label,
};

const DETAIL_WINDOW_WIDTH: i32 = 600;
const DETAIL_WINDOW_HEIGHT: i32 = 480;
const MIN_ANIMATION_FRAME_MS: u64 = 20;

pub type TranslateArgFn = Rc<dyn Fn(&str, &str, &str) -> String>;

/// Live widget handle for the inline cloud original image download banner inside the Paste Detail dialog.
pub struct DetailCloudBannerHandle {
    label: glib::WeakRef<gtk4::Label>,
    button: glib::WeakRef<gtk4::Button>,
    progress_bar: glib::WeakRef<gtk4::ProgressBar>,
    download_label: String,
    downloading_label: String,
}

impl DetailCloudBannerHandle {
    pub fn sync(&self, is_downloading: bool, progress: Option<f32>) {
        let active = is_downloading || progress.is_some();
        if let Some(btn) = self.button.upgrade() {
            btn.set_sensitive(!active);
            btn.set_visible(!active);
        }
        if let Some(lbl) = self.label.upgrade() {
            if active {
                if let Some(p) = progress {
                    let pct = (p.clamp(0.0, 1.0) * 100.0).round() as u32;
                    lbl.set_text(&format!("{} ({pct}%)", self.downloading_label));
                } else {
                    lbl.set_text(&sanitize_for_gtk_label(&self.downloading_label));
                }
            } else {
                lbl.set_text(&sanitize_for_gtk_label(&self.download_label));
            }
        }
        if let Some(bar) = self.progress_bar.upgrade() {
            if let Some(p) = progress {
                bar.set_fraction(f64::from(p.clamp(0.0, 1.0)));
                bar.set_visible(true);
            } else {
                bar.set_visible(false);
            }
        }
    }
}

/// Callbacks wired from `ShellController` into the Paste Detail dialog.
#[derive(Clone)]
pub struct PasteDetailCallbacks {
    pub on_copy: Rc<dyn Fn(i64)>,
    pub on_paste: Rc<dyn Fn(i64)>,
    pub on_paste_primary: Rc<dyn Fn(i64)>,
    pub on_delete: Rc<dyn Fn(i64)>,
    pub on_download_original: Rc<dyn Fn(i64)>,
    pub on_toggle_tag: Rc<dyn Fn(i64, i64)>,
    pub on_open_url: Rc<dyn Fn(String)>,
    pub on_closed: Rc<dyn Fn()>,
    pub translate: Rc<dyn Fn(&str) -> String>,
    pub translate_arg: TranslateArgFn,
}

/// Static inputs rendered by the Paste Detail dialog.
pub struct PasteDetailInput<'a> {
    pub detail: &'a PasteDetailViewModel,
    pub palette: ThemePalette,
    pub relative_time: Option<&'a str>,
    pub all_tags: &'a [PasteTagViewModel],
    pub is_downloading_original: bool,
    pub download_progress: Option<f32>,
    pub cached_source_icon: Option<&'a CachedSourceIcon>,
    pub cached_image: Option<&'a CachedCardImage>,
}

/// Opens the full Paste Detail dialog transient to `parent` and returns the created `gtk4::Window`
/// plus an optional live handle to its cloud original-image download banner.
pub fn open_paste_detail_dialog(
    parent: &impl IsA<gtk4::Window>,
    input: PasteDetailInput<'_>,
    callbacks: PasteDetailCallbacks,
) -> (gtk4::Window, Option<DetailCloudBannerHandle>) {
    let detail = input.detail;
    let paste_id = detail.id;
    let kind_label = (callbacks.translate)(kind_i18n_key(detail.kind));
    let header_title = detail
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            detail
                .source_app
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| kind_label.clone());

    let dlg = gtk4::Window::builder()
        .transient_for(parent)
        .modal(false)
        .title(&*sanitize_bounded_gtk_label(
            &header_title,
            MAX_GTK_LABEL_DISPLAY_CHARS,
        ))
        .default_width(DETAIL_WINDOW_WIDTH)
        .default_height(DETAIL_WINDOW_HEIGHT)
        .build();
    dlg.add_css_class("cp-detail-window");
    dlg.set_size_request(480, 360);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.set_hexpand(true);
    root.set_vexpand(true);

    // 1. Colored Header (extracted source color when present, else Quiet Tinted Surface fallback)
    let source_bg = input
        .cached_source_icon
        .and_then(|icon| icon.dominant_color);
    let fallback_style = input.palette.fallback_card_header_for_kind(detail.kind);
    let detail_icon_size = DETAIL_FALLBACK_BADGE_SIZE.round() as i32;

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    header.add_css_class("cp-detail-header");
    header.set_valign(gtk4::Align::Start);
    let subtitle_fg = if let Some(bg) = source_bg {
        let colors =
            source_card_header_text_colors(bg.to_u32(), DETAIL_SOURCE_HEADER_SUBTITLE_ALPHA);
        let title_fg = ArgbColor::from_u32(colors.title_color);
        apply_inline_css(
            &header,
            &format!(
                "box.cp-detail-header {{ background-image: none; background-color: {}; color: {}; box-shadow: none; }}",
                bg.to_css_rgba(),
                title_fg.to_css_rgba(),
            ),
        );
        ArgbColor::from_u32(colors.subtitle_color)
    } else {
        let bg_top = ArgbColor::from_u32(fallback_style.bg_top);
        let bg_bottom = ArgbColor::from_u32(fallback_style.bg_bottom);
        let title_fg = ArgbColor::from_u32(fallback_style.title_color);
        let divider = ArgbColor::from_u32(fallback_style.divider_color);
        apply_inline_css(
            &header,
            &format!(
                "box.cp-detail-header {{ background-image: linear-gradient(to bottom, {}, {}); background-color: {}; color: {}; box-shadow: inset 0 -1px 0 0 {}; }}",
                bg_top.to_css_rgba(),
                bg_bottom.to_css_rgba(),
                bg_bottom.to_css_rgba(),
                title_fg.to_css_rgba(),
                divider.to_css_rgba(),
            ),
        );
        ArgbColor::from_u32(fallback_style.subtitle_color)
    };

    if let Some(icon) = input.cached_source_icon
        && let Some(surface) = icon.surface.clone()
    {
        let area = gtk4::DrawingArea::new();
        area.set_content_width(detail_icon_size);
        area.set_content_height(detail_icon_size);
        area.set_valign(gtk4::Align::Center);
        let sw = icon.width.max(1) as f64;
        let sh = icon.height.max(1) as f64;
        area.set_draw_func(move |_, cr, w, h| {
            let wf = f64::from(w.max(1));
            let hf = f64::from(h.max(1));
            let scale = (wf / sw).min(hf / sh);
            let dx = (wf - sw * scale) * 0.5;
            let dy = (hf - sh * scale) * 0.5;
            cr.translate(dx, dy);
            cr.scale(scale, scale);
            let _ = cr.set_source_surface(&surface, 0.0, 0.0);
            let _ = cr.paint();
        });
        header.append(&area);
    } else {
        let badge = build_fallback_type_badge(detail.kind, input.palette.is_dark);
        header.append(&badge);
    }

    let header_text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    header_text_col.set_hexpand(true);
    header_text_col.set_valign(gtk4::Align::Center);

    let title_lbl = gtk4::Label::new(Some(&sanitize_bounded_gtk_label(
        &header_title,
        MAX_GTK_LABEL_DISPLAY_CHARS,
    )));
    title_lbl.add_css_class("cp-detail-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    header_text_col.append(&title_lbl);

    let mut meta_parts: Vec<String> = Vec::new();
    if let Some(src) = detail
        .source_app
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && src != header_title
    {
        meta_parts.push(src.to_owned());
    }
    if header_title != kind_label {
        meta_parts.push(kind_label);
    }
    if let Some(rel) = input.relative_time.filter(|s| !s.trim().is_empty()) {
        meta_parts.push(rel.to_owned());
    }
    if let (Some(w), Some(h)) = (detail.image_width, detail.image_height)
        && w > 0
        && h > 0
    {
        meta_parts.push(format!("{w} × {h}"));
    }
    if detail.size_bytes > 0 {
        meta_parts.push(format_file_bytes(detail.size_bytes as u64));
    }
    if !meta_parts.is_empty() {
        let sub = gtk4::Label::new(Some(&sanitize_for_gtk_label(&meta_parts.join(" · "))));
        sub.add_css_class("cp-detail-subtitle");
        sub.set_xalign(0.0);
        sub.set_ellipsize(pango::EllipsizeMode::End);
        apply_inline_css(
            &sub,
            &format!(
                "label.cp-detail-subtitle {{ color: {}; opacity: 1.0; }}",
                subtitle_fg.to_css_rgba(),
            ),
        );
        header_text_col.append(&sub);
    }
    header.append(&header_text_col);
    root.append(&header);

    // 2. Content Body
    let content_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    content_wrap.set_hexpand(true);
    content_wrap.set_vexpand(true);
    content_wrap.set_margin_top(14);
    content_wrap.set_margin_bottom(10);
    content_wrap.set_margin_start(16);
    content_wrap.set_margin_end(16);

    let anim_timer_slot: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let (body_widget, cloud_banner) = build_detail_body(
        detail,
        input.is_downloading_original,
        input.download_progress,
        input.cached_image,
        &callbacks,
        &anim_timer_slot,
        &dlg,
    );
    content_wrap.append(&body_widget);

    // 3. Interactive Tag Toggle Strip
    if !input.all_tags.is_empty() {
        let tag_strip = build_tag_toggle_strip(
            paste_id,
            input.all_tags,
            &detail.tag_ids,
            &callbacks.on_toggle_tag,
        );
        content_wrap.append(&tag_strip);
    }

    root.append(&content_wrap);

    // 4. Footer Action Bar (`Delete` on left; `Cancel`, `Copy`, `Paste Primary Type`, `Paste` on right)
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    footer.add_css_class("cp-detail-footer");

    let delete_btn = gtk4::Button::with_label(&(callbacks.translate)("delete"));
    delete_btn.add_css_class("cp-danger-btn");
    {
        let dlg_weak = dlg.downgrade();
        let on_delete = callbacks.on_delete.clone();
        delete_btn.connect_clicked(move |_| {
            if let Some(d) = dlg_weak.upgrade() {
                d.close();
            }
            on_delete(paste_id);
        });
    }
    footer.append(&delete_btn);

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    footer.append(&spacer);

    let cancel_btn = gtk4::Button::with_label(&(callbacks.translate)("cancel"));
    cancel_btn.add_css_class("cp-tonal-btn");
    {
        let dlg_weak = dlg.downgrade();
        cancel_btn.connect_clicked(move |_| {
            if let Some(d) = dlg_weak.upgrade() {
                d.close();
            }
        });
    }
    footer.append(&cancel_btn);

    let copy_btn = gtk4::Button::with_label(&(callbacks.translate)("copy"));
    copy_btn.add_css_class("cp-tonal-btn");
    {
        let dlg_weak = dlg.downgrade();
        let on_copy = callbacks.on_copy.clone();
        copy_btn.connect_clicked(move |_| {
            if let Some(d) = dlg_weak.upgrade() {
                d.close();
            }
            on_copy(paste_id);
        });
    }
    footer.append(&copy_btn);

    let paste_primary_btn = gtk4::Button::with_label(&(callbacks.translate)("paste_primary_type"));
    paste_primary_btn.add_css_class("cp-tonal-btn");
    {
        let dlg_weak = dlg.downgrade();
        let on_primary = callbacks.on_paste_primary.clone();
        paste_primary_btn.connect_clicked(move |_| {
            if let Some(d) = dlg_weak.upgrade() {
                d.close();
            }
            on_primary(paste_id);
        });
    }
    footer.append(&paste_primary_btn);

    let paste_btn = gtk4::Button::with_label(&(callbacks.translate)("paste"));
    paste_btn.add_css_class("cp-primary-btn");
    {
        let dlg_weak = dlg.downgrade();
        let on_paste = callbacks.on_paste.clone();
        paste_btn.connect_clicked(move |_| {
            if let Some(d) = dlg_weak.upgrade() {
                d.close();
            }
            on_paste(paste_id);
        });
    }
    footer.append(&paste_btn);

    root.append(&footer);

    // Keyboard shortcuts: Esc closes; Enter triggers Paste when focus is not on another button.
    {
        let dlg_weak = dlg.downgrade();
        let on_paste = callbacks.on_paste.clone();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, _| match key {
            gdk::Key::Escape => {
                if let Some(d) = dlg_weak.upgrade() {
                    d.close();
                }
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                if let Some(d) = dlg_weak.upgrade() {
                    let on_button = gtk4::prelude::GtkWindowExt::focus(&d)
                        .is_some_and(|w| w.is::<gtk4::Button>() || w.is::<gtk4::LinkButton>());
                    if on_button {
                        return glib::Propagation::Proceed;
                    }
                    d.close();
                    on_paste(paste_id);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
            _ => glib::Propagation::Proceed,
        });
        dlg.add_controller(key_ctrl);
    }

    // Stop any running animation timer and invoke `on_closed` when window closes.
    {
        let timer_slot = anim_timer_slot.clone();
        let on_closed = callbacks.on_closed.clone();
        dlg.connect_close_request(move |_| {
            if let Some(source_id) = timer_slot.borrow_mut().take() {
                source_id.remove();
            }
            on_closed();
            glib::Propagation::Proceed
        });
    }

    dlg.set_child(Some(&root));
    dlg.present();
    (dlg, cloud_banner)
}

fn build_detail_body(
    detail: &PasteDetailViewModel,
    is_downloading_original: bool,
    download_progress: Option<f32>,
    cached_image: Option<&CachedCardImage>,
    callbacks: &PasteDetailCallbacks,
    anim_timer_slot: &Rc<RefCell<Option<glib::SourceId>>>,
    dlg: &gtk4::Window,
) -> (gtk4::Widget, Option<DetailCloudBannerHandle>) {
    match detail.kind {
        PasteKind::Image => build_image_detail_body(
            detail,
            is_downloading_original,
            download_progress,
            cached_image,
            callbacks,
            anim_timer_slot,
            dlg,
        ),
        PasteKind::File => (build_file_detail_body(detail, callbacks), None),
        PasteKind::Color => (build_color_detail_body(detail), None),
        PasteKind::Url => (build_url_detail_body(detail, callbacks), None),
        PasteKind::Text | PasteKind::Html | PasteKind::Rtf | PasteKind::Unknown => {
            (build_text_detail_body(detail, callbacks), None)
        }
    }
}

fn build_image_detail_body(
    detail: &PasteDetailViewModel,
    is_downloading_original: bool,
    download_progress: Option<f32>,
    cached_image: Option<&CachedCardImage>,
    callbacks: &PasteDetailCallbacks,
    anim_timer_slot: &Rc<RefCell<Option<glib::SourceId>>>,
    dlg: &gtk4::Window,
) -> (gtk4::Widget, Option<DetailCloudBannerHandle>) {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    vbox.set_hexpand(true);
    vbox.set_vexpand(true);

    let cloud_banner = if detail.cloud_original_pending {
        let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        banner.add_css_class("cp-detail-cloud-banner");

        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        top_row.set_valign(gtk4::Align::Center);
        top_row.append(&icon_image(CrossPasteIcon::Cloud, 16));

        let download_label = (callbacks.translate)("cloud_download_original_full");
        let downloading_label = (callbacks.translate)("cloud_downloading_original");
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&download_label)));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        top_row.append(&lbl);

        let dl_btn = gtk4::Button::with_label(&download_label);
        dl_btn.add_css_class("cp-primary-btn");
        dl_btn.set_valign(gtk4::Align::Center);
        let on_download = callbacks.on_download_original.clone();
        let pid = detail.id;
        dl_btn.connect_clicked(move |_| on_download(pid));
        top_row.append(&dl_btn);

        banner.append(&top_row);

        let progress_bar = gtk4::ProgressBar::new();
        progress_bar.add_css_class("cp-account-storage-bar");
        progress_bar.set_visible(false);
        banner.append(&progress_bar);

        let handle = DetailCloudBannerHandle {
            label: lbl.downgrade(),
            button: dl_btn.downgrade(),
            progress_bar: progress_bar.downgrade(),
            download_label,
            downloading_label,
        };
        handle.sync(is_downloading_original, download_progress);
        vbox.append(&banner);
        Some(handle)
    } else {
        None
    };

    let fallback_path = detail
        .image_path
        .as_deref()
        .or_else(|| detail.file_paths.first().map(String::as_str))
        .map(std::path::PathBuf::from);

    if let Some(cached) = cached_image
        && !cached.frames.is_empty()
        && !cached.top_cropped
    {
        let (preview_overlay, picture) = build_image_preview_surface();
        picture.set_paintable(Some(&cached.frames[0].0));
        vbox.append(&preview_overlay);

        if cached.frames.len() > 1 {
            start_detail_animation(&picture, cached.frames.clone(), anim_timer_slot, dlg);
        }
    } else if let Some(path) = fallback_path {
        let (preview_overlay, picture) = build_image_preview_surface();
        let spinner = gtk4::Spinner::new();
        spinner.set_size_request(32, 32);
        spinner.set_halign(gtk4::Align::Center);
        spinner.set_valign(gtk4::Align::Center);
        spinner.start();
        preview_overlay.add_overlay(&spinner);
        vbox.append(&preview_overlay);

        // Decode off the GTK main thread using `media_cache::decode_card_image`, which streams
        // animated GIF/WebP frames one-by-one with downscaling, frame caps, and total-byte budgets
        // (falling back to the first frame if budgets are exceeded).
        let scale_factor = dlg.scale_factor().max(1) as u32;
        let target_w = (DETAIL_WINDOW_WIDTH as u32).saturating_mul(scale_factor);
        let target_h = (DETAIL_WINDOW_HEIGHT as u32).saturating_mul(scale_factor);

        let dlg_weak = dlg.downgrade();
        let pic_weak = picture.downgrade();
        let overlay_weak = preview_overlay.downgrade();
        let spinner_weak = spinner.downgrade();
        let timer_slot = anim_timer_slot.clone();
        let not_found_text = (callbacks.translate)("file_not_found");

        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let decoded = decode_card_image_uncropped(&path, target_w, target_h, true);
            let _ = tx.send(decoded);
        });
        glib::MainContext::default().spawn_local(async move {
            let Ok(decoded) = rx.await else {
                return;
            };
            let (Some(win), Some(pic), Some(overlay)) = (
                dlg_weak.upgrade(),
                pic_weak.upgrade(),
                overlay_weak.upgrade(),
            ) else {
                return;
            };
            if let Some(sp) = spinner_weak.upgrade() {
                sp.stop();
                overlay.remove_overlay(&sp);
            }
            if !win.is_visible() {
                return;
            }
            if let Some(img) = decoded
                && !img.frames.is_empty()
            {
                let frames: Vec<(gdk::Texture, Duration)> = img
                    .frames
                    .into_iter()
                    .map(|f| {
                        let delay = f.delay;
                        (frame_to_texture(f), delay)
                    })
                    .collect();
                pic.set_paintable(Some(&frames[0].0));
                if frames.len() > 1 {
                    start_detail_animation(&pic, frames, &timer_slot, &win);
                }
            } else {
                let empty = gtk4::Label::new(Some(&not_found_text));
                empty.add_css_class("cp-muted");
                empty.set_halign(gtk4::Align::Center);
                empty.set_valign(gtk4::Align::Center);
                overlay.add_overlay(&empty);
            }
        });
    } else {
        let empty = gtk4::Label::new(Some(&(callbacks.translate)("file_not_found")));
        empty.add_css_class("cp-muted");
        empty.set_vexpand(true);
        empty.set_halign(gtk4::Align::Center);
        empty.set_valign(gtk4::Align::Center);
        vbox.append(&empty);
    }

    // Multi-image file list underneath preview
    if detail.file_paths.len() > 1 {
        let list = build_file_list_widget(&detail.file_paths, callbacks, 110);
        vbox.append(&list);
    }

    (vbox.upcast(), cloud_banner)
}

fn build_image_preview_surface() -> (gtk4::Overlay, gtk4::Picture) {
    let preview_overlay = gtk4::Overlay::new();
    preview_overlay.add_css_class("cp-detail-body-scroll");
    preview_overlay.set_overflow(gtk4::Overflow::Hidden);
    preview_overlay.set_hexpand(true);
    preview_overlay.set_vexpand(true);

    let checker = build_checkerboard_canvas();
    preview_overlay.set_child(Some(&checker));

    let picture = gtk4::Picture::new();
    picture.set_can_shrink(true);
    picture.set_keep_aspect_ratio(true);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    picture.set_halign(gtk4::Align::Fill);
    picture.set_valign(gtk4::Align::Fill);
    preview_overlay.add_overlay(&picture);

    (preview_overlay, picture)
}

fn start_detail_animation(
    picture: &gtk4::Picture,
    frames: Vec<(gdk::Texture, Duration)>,
    timer_slot: &Rc<RefCell<Option<glib::SourceId>>>,
    dlg: &gtk4::Window,
) {
    let idx = Rc::new(Cell::new(0usize));
    let frames = Rc::new(frames);

    fn schedule_next(
        pic_weak: glib::WeakRef<gtk4::Picture>,
        dlg_weak: glib::WeakRef<gtk4::Window>,
        frames: Rc<Vec<(gdk::Texture, Duration)>>,
        idx: Rc<Cell<usize>>,
        timer_slot: Rc<RefCell<Option<glib::SourceId>>>,
    ) {
        let current = idx.get();
        let delay = frames[current]
            .1
            .max(Duration::from_millis(MIN_ANIMATION_FRAME_MS));
        let slot_for_cb = timer_slot.clone();
        let id = glib::timeout_add_local_once(delay, move || {
            slot_for_cb.borrow_mut().take();
            let (Some(pic), Some(win)) = (pic_weak.upgrade(), dlg_weak.upgrade()) else {
                return;
            };
            if !win.is_visible() {
                return;
            }
            let next = (idx.get() + 1) % frames.len();
            idx.set(next);
            pic.set_paintable(Some(&frames[next].0));
            schedule_next(pic_weak, dlg_weak, frames, idx, slot_for_cb);
        });
        *timer_slot.borrow_mut() = Some(id);
    }

    schedule_next(
        picture.downgrade(),
        dlg.downgrade(),
        frames,
        idx,
        timer_slot.clone(),
    );
}

fn build_file_detail_body(
    detail: &PasteDetailViewModel,
    callbacks: &PasteDetailCallbacks,
) -> gtk4::Widget {
    build_file_list_widget(&detail.file_paths, callbacks, 0)
}

fn build_file_list_widget(
    file_paths: &[String],
    callbacks: &PasteDetailCallbacks,
    max_height: i32,
) -> gtk4::Widget {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    vbox.set_hexpand(true);
    if max_height == 0 {
        vbox.set_vexpand(true);
    }

    let count_str = file_paths.len().to_string();
    let header_text = (callbacks.translate_arg)("file_count", "count", &count_str);
    let count_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&header_text)));
    count_lbl.add_css_class("cp-detail-file-header");
    count_lbl.set_xalign(0.0);
    vbox.append(&count_lbl);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    list_box.set_margin_top(6);
    list_box.set_margin_bottom(6);
    list_box.set_margin_start(6);
    list_box.set_margin_end(6);

    for raw in file_paths {
        let p = Path::new(raw);
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(raw.as_str());
        let parent_dir = p
            .parent()
            .and_then(|d| d.to_str())
            .filter(|s| !s.is_empty());

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("cp-detail-file-row");
        let icon = if p.is_dir() {
            CrossPasteIcon::Folder
        } else {
            CrossPasteIcon::Article
        };
        row.append(&icon_image(icon, 18));

        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text_col.set_hexpand(true);
        let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(name)));
        name_lbl.set_xalign(0.0);
        name_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
        name_lbl.set_selectable(true);
        text_col.append(&name_lbl);

        if let Some(dir) = parent_dir {
            let dir_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(dir)));
            dir_lbl.add_css_class("cp-muted");
            dir_lbl.set_xalign(0.0);
            dir_lbl.set_ellipsize(pango::EllipsizeMode::Start);
            text_col.append(&dir_lbl);
        }
        row.append(&text_col);

        if let Ok(meta) = std::fs::metadata(p)
            && meta.is_file()
        {
            let sz = gtk4::Label::new(Some(&format_file_bytes(meta.len())));
            sz.add_css_class("cp-muted");
            sz.set_valign(gtk4::Align::Center);
            row.append(&sz);
        }

        list_box.append(&row);
    }

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(max_height == 0)
        .child(&list_box)
        .build();
    scrolled.add_css_class("cp-detail-body-scroll");
    if max_height > 0 {
        scrolled.set_min_content_height(max_height);
        scrolled.set_max_content_height(max_height);
    }
    vbox.append(&scrolled);
    vbox.upcast()
}

fn build_color_detail_body(detail: &PasteDetailViewModel) -> gtk4::Widget {
    let color = detail
        .color_argb
        .map(ArgbColor::from_argb_i32)
        .unwrap_or(ArgbColor::BLACK);
    let text_style =
        color.resolve_checkerboard_text_style(ArgbColor::WHITE, ArgbColor::from_u32(0xFFE2_E2E2));
    let hex = color.to_rrggbbaa_hex();

    let overlay = gtk4::Overlay::new();
    overlay.add_css_class("cp-detail-body-scroll");
    overlay.set_overflow(gtk4::Overflow::Hidden);
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    let checker = build_checkerboard_canvas();
    overlay.set_child(Some(&checker));

    let swatch = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    swatch.set_hexpand(true);
    swatch.set_vexpand(true);
    apply_inline_css(
        &swatch,
        &format!("box {{ background-color: {}; }}", color.to_css_rgba()),
    );

    let holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    holder.set_halign(gtk4::Align::Center);
    holder.set_valign(gtk4::Align::Center);
    holder.set_hexpand(true);
    holder.set_vexpand(true);

    let lbl = gtk4::Label::new(Some(&hex));
    lbl.set_selectable(true);
    let label_css = if let Some(pill) = text_style.backdrop_pill {
        format!(
            "label {{ font-size: 24px; font-weight: 700; color: {}; background-color: {}; padding: 6px 16px; border-radius: 10px; }}",
            text_style.text.to_css_rgba(),
            pill.to_css_rgba()
        )
    } else {
        format!(
            "label {{ font-size: 24px; font-weight: 700; color: {}; }}",
            text_style.text.to_css_rgba()
        )
    };
    apply_inline_css(&lbl, &label_css);
    holder.append(&lbl);
    swatch.append(&holder);

    overlay.add_overlay(&swatch);
    overlay.upcast()
}

fn build_url_detail_body(
    detail: &PasteDetailViewModel,
    callbacks: &PasteDetailCallbacks,
) -> gtk4::Widget {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    vbox.set_hexpand(true);
    vbox.set_vexpand(true);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    card.add_css_class("cp-detail-body-scroll");
    card.set_margin_top(2);
    card.set_hexpand(true);
    card.set_vexpand(true);

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    inner.set_margin_top(16);
    inner.set_margin_bottom(16);
    inner.set_margin_start(16);
    inner.set_margin_end(16);

    if let Some(title) = detail.url_title.as_deref().filter(|s| !s.trim().is_empty()) {
        let title_lbl = gtk4::Label::new(Some(&sanitize_bounded_gtk_label(
            title,
            MAX_GTK_LABEL_DISPLAY_CHARS,
        )));
        title_lbl.add_css_class("cp-detail-url-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_wrap(true);
        title_lbl.set_selectable(true);
        inner.append(&title_lbl);
    }

    if let Some(url) = detail
        .url
        .as_deref()
        .or(detail.full_text.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        let (bounded_url, is_truncated) =
            sanitize_bounded_display_text_cow(url, MAX_GTK_DETAIL_URL_LABEL_CHARS);
        let url_lbl = gtk4::Label::new(Some(bounded_url.as_ref()));
        url_lbl.add_css_class("cp-detail-url-raw");
        url_lbl.set_xalign(0.0);
        url_lbl.set_wrap(true);
        url_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        // Disable text selection when the preview is truncated so users cannot inadvertently copy
        // an ellipsis-truncated URL; provide a dedicated Copy button backed by the full URL.
        url_lbl.set_selectable(!is_truncated);
        inner.append(&url_lbl);

        let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions_row.set_halign(gtk4::Align::Start);

        let open_btn = gtk4::Button::with_label(&(callbacks.translate)("open"));
        open_btn.add_css_class("cp-tonal-btn");
        let on_open = callbacks.on_open_url.clone();
        let url_owned = url.to_owned();
        open_btn.connect_clicked(move |_| on_open(url_owned.clone()));
        actions_row.append(&open_btn);

        if is_truncated {
            let copy_url_btn = gtk4::Button::with_label(&(callbacks.translate)("copy"));
            copy_url_btn.add_css_class("cp-tonal-btn");
            let full_url = url.to_owned();
            copy_url_btn.connect_clicked(move |btn| {
                copy_text_local_only_to_display(&btn.display(), &full_url);
            });
            actions_row.append(&copy_url_btn);
        }

        inner.append(&actions_row);
    } else {
        let empty = gtk4::Label::new(Some(&(callbacks.translate)("no_text_preview_available")));
        empty.add_css_class("cp-muted");
        empty.set_xalign(0.0);
        inner.append(&empty);
    }

    card.append(&inner);
    vbox.append(&card);
    vbox.upcast()
}

fn build_text_detail_body(
    detail: &PasteDetailViewModel,
    callbacks: &PasteDetailCallbacks,
) -> gtk4::Widget {
    let raw_text = detail
        .full_text
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| detail.html.as_deref().filter(|s| !s.is_empty()))
        .or_else(|| detail.rtf.as_deref().filter(|s| !s.is_empty()))
        .or_else(|| detail.url.as_deref().filter(|s| !s.is_empty()));

    let Some(text) = raw_text else {
        let box_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        box_wrap.add_css_class("cp-detail-body-scroll");
        box_wrap.set_hexpand(true);
        box_wrap.set_vexpand(true);
        let empty = gtk4::Label::new(Some(&(callbacks.translate)("no_text_preview_available")));
        empty.add_css_class("cp-muted");
        empty.set_halign(gtk4::Align::Center);
        empty.set_valign(gtk4::Align::Center);
        empty.set_hexpand(true);
        empty.set_vexpand(true);
        box_wrap.append(&empty);
        return box_wrap.upcast();
    };

    let (safe, _) = sanitize_bounded_display_text_cow(text, DETAIL_TEXT_PREVIEW_MAX_CHARS as usize);
    let text_view = gtk4::TextView::new();
    text_view.add_css_class("cp-detail-textview");
    text_view.set_editable(false);
    text_view.set_cursor_visible(false);
    text_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    text_view.buffer().set_text(&safe);

    let scrolled = gtk4::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&text_view)
        .build();
    scrolled.add_css_class("cp-detail-body-scroll");
    scrolled.upcast()
}

fn build_tag_toggle_strip(
    paste_id: i64,
    all_tags: &[PasteTagViewModel],
    initial_linked_ids: &[i64],
    on_toggle_tag: &Rc<dyn Fn(i64, i64)>,
) -> gtk4::Widget {
    let linked = Rc::new(RefCell::new(
        initial_linked_ids.iter().copied().collect::<HashSet<i64>>(),
    ));

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.set_valign(gtk4::Align::Center);

    for tag in all_tags {
        let tag_id = tag.id;
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-detail-tag-chip");
        if linked.borrow().contains(&tag_id) {
            btn.add_css_class("cp-active");
        }

        let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.set_size_request(8, 8);
        dot.set_valign(gtk4::Align::Center);
        apply_inline_css(
            &dot,
            &format!(
                "box {{ border-radius: 999px; background-color: {}; }}",
                ArgbColor::from_argb_i64(tag.color).to_css_rgba()
            ),
        );
        inner.append(&dot);
        inner.append(&gtk4::Label::new(Some(&sanitize_for_gtk_label(&tag.name))));
        btn.set_child(Some(&inner));

        let linked_ref = linked.clone();
        let cb = on_toggle_tag.clone();
        btn.connect_clicked(move |b| {
            let mut set = linked_ref.borrow_mut();
            if set.remove(&tag_id) {
                b.remove_css_class("cp-active");
            } else {
                set.insert(tag_id);
                b.add_css_class("cp-active");
            }
            drop(set);
            cb(paste_id, tag_id);
        });
        row.append(&btn);
    }

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&row)
        .build();
    scrolled.upcast()
}

const fn kind_i18n_key(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text => "paste_type_text",
        PasteKind::Html => "paste_type_html",
        PasteKind::Rtf => "paste_type_rtf",
        PasteKind::Image => "paste_type_image",
        PasteKind::File => "paste_type_files",
        PasteKind::Url => "paste_type_url",
        PasteKind::Color => "paste_type_color",
        PasteKind::Unknown => "paste_type_text",
    }
}
