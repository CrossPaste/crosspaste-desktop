//! 1:1 GTK4 port of Kotlin `SidePasteItemView.kt`, `SidePasteTitleView.kt`,
//! `PreSidePreviewView.kt`, all 7 `*SidePreviewView.kt`, `Top9IndexView.kt`,
//! and `DesktopPasteMenuService.kt` context menu.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::{
    CARD_RICH_TEXT_PREVIEW_MAX_CHARS, CARD_RICH_TEXT_PREVIEW_MAX_LINES, ConnectedDeviceViewModel,
    DETAIL_URL_LABEL_MAX_CHARS, DISPLAY_LABEL_MAX_CHARS, PasteCardViewModel, PasteDetailViewModel,
    PasteKind, PasteTagViewModel, PluginItemViewModel, RTF_PREVIEW_MAX_OUTPUT_BYTES,
    RichTextDocument, ThemePalette, parse_html_preview, sanitize_bounded_display_text_cow,
    truncate_rich_text_for_preview, truncate_rtf_for_preview,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

use crate::card_helpers::{
    TitleEditDecision, decide_title_edit, format_count_badge, format_file_bytes,
    format_url_middle_ellipsis_for_width, image_format_label, parse_rtf_to_rich_text,
    resolve_file_card_display_info,
};
use crate::color::ArgbColor;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{MAX_SIDE_ICON_WIDTH_RATIO, SearchWindowMetrics, paste_kind_i18n_key};
use crate::source_icon_cropper::side_card_display_size;
use crate::ui::icons::icon_image;
use crate::ui::media_cache::{CachedCardImage, CachedSourceIcon, FileCardMeta};
use crate::ui::search::top_bar::{apply_inline_css, kind_to_icon, replace_inline_css};

mod body;
mod context_menu;
mod drag;
mod header;
mod paintables;
#[cfg(test)]
mod tests;

pub(crate) use body::{
    cached_large_rtf_doc, clear_rich_text_doc_cache, insert_large_rtf_doc,
    parse_large_rtf_preview_off_thread,
};
#[cfg(test)]
pub(super) use context_menu::ContextMenuCoordinator;
pub(super) use context_menu::show_paste_context_menu;
pub(super) use drag::{build_card_drag_preview_paintable, build_drag_content_provider};
pub(crate) use header::build_fallback_type_badge;
pub(crate) use paintables::build_checkerboard_canvas;
#[cfg(test)]
pub(super) use tests::{
    assert_xvfb_card_drag_preview_paintable, assert_xvfb_source_icon_canvas_layout,
};

use body::{
    apply_rich_text_doc_to_label, build_broken_image_fallback, build_card_body,
    build_file_body_parts, build_image_info_col,
};
use header::{build_card_header, build_header_style_css, build_source_icon_canvas};
use paintables::{SmartImagePaintable, build_smart_image_picture};

pub type TranslateArgFn = Rc<dyn Fn(&str, &str, &str) -> String>;

pub type RunPluginFn = Rc<dyn Fn(String, i64, Option<String>)>;

/// Callbacks invoked by a paste card widget.
#[derive(Clone)]
pub struct CardCallbacks {
    pub on_press: Rc<dyn Fn(i64, bool)>,
    pub on_double_tap: Rc<dyn Fn(i64, bool)>,
    pub on_copy: Rc<dyn Fn(i64)>,
    pub on_cut: Rc<dyn Fn(i64)>,
    pub on_edit: Rc<dyn Fn(i64)>,
    pub on_open: Rc<dyn Fn(i64)>,
    pub on_extract_text: Rc<dyn Fn(i64)>,
    pub on_run_plugin: RunPluginFn,
    pub on_delete: Rc<dyn Fn(i64)>,
    pub on_download_original: Rc<dyn Fn(i64)>,
    pub on_rename_title: Rc<dyn Fn(i64, String)>,
    pub on_title_edit_ended: Rc<dyn Fn()>,
    pub on_toggle_paste_tag: Rc<dyn Fn(i64, i64)>,
    pub on_sync_to_device: Rc<dyn Fn(i64, String)>,
    pub get_paste_detail: Rc<dyn Fn(i64) -> Option<PasteDetailViewModel>>,
    pub get_paste_tags: Rc<dyn Fn(i64) -> Vec<i64>>,
    pub get_all_tags: Rc<dyn Fn() -> Vec<PasteTagViewModel>>,
    pub get_connected_devices: Rc<dyn Fn() -> Vec<ConnectedDeviceViewModel>>,
    pub get_runnable_plugins: Rc<dyn Fn(PasteKind) -> Vec<PluginItemViewModel>>,
    pub translate: Rc<dyn Fn(&str) -> String>,
    pub translate_arg: TranslateArgFn,
}

/// Render context snapshot passed into [`build_paste_card`].
pub struct CardRenderContext<'a> {
    pub card: &'a PasteCardViewModel,
    pub index: usize,
    pub is_selected: bool,
    pub show_top9: bool,
    pub window_visible: Rc<Cell<bool>>,
    pub metrics: SearchWindowMetrics,
    pub palette: ThemePalette,
    pub relative_time_text: Option<&'a str>,
    pub sync_progress: Option<f32>,
    pub is_downloading_original: bool,
    pub cached_image: Option<Option<&'a CachedCardImage>>,
    pub cached_source_icon: Option<&'a CachedSourceIcon>,
    pub cached_file_meta: Option<&'a FileCardMeta>,
    pub cached_video_thumb: Option<Option<&'a CachedCardImage>>,
    pub callbacks: &'a CardCallbacks,
}

/// Slot metadata enabling in-place media updates when background decoding finishes, so the
/// horizontal card strip never tears down or interrupts active kinetic scrolling.
enum CardMediaSlot {
    None,
    Image {
        media_holder: gtk4::Box,
        info_col_holder: gtk4::Box,
    },
    Url {
        preview_slot: gtk4::Box,
    },
    File {
        body_holder: gtk4::Box,
    },
    RichText {
        label: gtk4::Label,
    },
}

/// Interactive on-demand cloud original image download pill mounted on image cards when
/// `cloud_original_pending` is true.
pub struct CloudOriginalDownloadControl {
    button: gtk4::Button,
    label: gtk4::Label,
    progress_bar: gtk4::ProgressBar,
    download_label: String,
    downloading_label: String,
    is_downloading: Cell<bool>,
}

impl CloudOriginalDownloadControl {
    pub(super) fn new(
        paste_id: i64,
        is_downloading: bool,
        progress: Option<f32>,
        callbacks: &CardCallbacks,
    ) -> Self {
        let download_label = (callbacks.translate)("cloud_download_original");
        let downloading_label = (callbacks.translate)("cloud_downloading_original");
        let tooltip = (callbacks.translate)("cloud_download_original_full");

        let button = gtk4::Button::new();
        button.add_css_class("cp-cloud-original-btn");
        button.set_halign(gtk4::Align::Start);
        button.set_valign(gtk4::Align::Start);
        button.set_margin_top(12);
        button.set_margin_start(12);
        button.set_focusable(false);
        button.set_tooltip_text(Some(&sanitize_for_gtk_label(&tooltip)));

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        row.set_valign(gtk4::Align::Center);
        row.append(&icon_image(CrossPasteIcon::Download, 12));

        let label = gtk4::Label::new(Some(&sanitize_for_gtk_label(&download_label)));
        label.set_single_line_mode(true);
        row.append(&label);
        outer.append(&row);

        let progress_bar = gtk4::ProgressBar::new();
        progress_bar.add_css_class("cp-cloud-original-progress");
        progress_bar.set_visible(false);
        outer.append(&progress_bar);

        button.set_child(Some(&outer));

        let on_download = callbacks.on_download_original.clone();
        button.connect_clicked(move |_| {
            on_download(paste_id);
        });

        let control = Self {
            button,
            label,
            progress_bar,
            download_label,
            downloading_label,
            is_downloading: Cell::new(false),
        };
        control.sync(is_downloading, progress);
        control
    }

    pub fn widget(&self) -> &gtk4::Button {
        &self.button
    }

    pub fn is_downloading(&self) -> bool {
        self.is_downloading.get()
    }

    pub fn sync(&self, is_downloading: bool, progress: Option<f32>) {
        let active = is_downloading || progress.is_some();
        self.is_downloading.set(active);
        self.button.set_sensitive(!active);
        if active {
            if let Some(p) = progress {
                let clamped = p.clamp(0.0, 1.0);
                let pct = (clamped * 100.0).round() as u32;
                self.label.set_text(&format!("{pct}%"));
                self.progress_bar.set_fraction(f64::from(clamped));
                self.progress_bar.set_visible(true);
            } else {
                self.label
                    .set_text(&sanitize_for_gtk_label(&self.downloading_label));
                self.progress_bar.set_visible(false);
            }
        } else {
            self.label
                .set_text(&sanitize_for_gtk_label(&self.download_label));
            self.progress_bar.set_visible(false);
        }
    }
}

/// Handle returned for each rendered card so the strip can cheaply toggle selection border,
/// Top-9 badge visibility, live sync progress, in-place media slots, viewport animation state,
/// and container-level hit-tested pointer/DnD interactions without rebuilding the card widget tree.
pub struct RenderedCardHandle {
    pub paste_id: i64,
    pub card: PasteCardViewModel,
    pub root: gtk4::Box,
    pub inner_card: gtk4::Box,
    pub top9_badge: Option<gtk4::Label>,
    pub progress_fill: Option<gtk4::Box>,
    pub progress_track: Option<gtk4::Box>,
    pub shimmer_bar: Option<gtk4::Box>,
    pub cloud_original_control: Option<CloudOriginalDownloadControl>,
    pub card_size: i32,
    header_box: Option<gtk4::Box>,
    header_css_provider: RefCell<Option<gtk4::CssProvider>>,
    header_time_label: Option<gtk4::Label>,
    header_time_css_provider: RefCell<Option<gtk4::CssProvider>>,
    header_fg: Rc<Cell<ArgbColor>>,
    header_right_slot: Option<gtk4::Box>,
    pub source_icon_path: Option<String>,
    pub thumbnail_path: Option<String>,
    video_thumb_path: RefCell<Option<String>>,
    media_slot: CardMediaSlot,
    anim_paintable: RefCell<Option<SmartImagePaintable>>,
    loading_spinner: RefCell<Option<gtk4::Spinner>>,
    viewport_active: Cell<bool>,
    editing_title: Rc<Cell<bool>>,
}

impl RenderedCardHandle {
    pub fn is_editing_title(&self) -> bool {
        self.editing_title.get()
    }
    pub fn set_selected(&self, selected: bool) {
        if selected {
            self.root.add_css_class("cp-selected");
        } else {
            self.root.remove_css_class("cp-selected");
        }
    }

    pub fn set_top9_visible(&self, visible: bool) {
        if let Some(badge) = &self.top9_badge {
            badge.set_visible(visible);
        }
    }

    pub fn update_sync_progress(&self, progress: Option<f32>) {
        if let (Some(track), Some(fill), Some(shimmer)) =
            (&self.progress_track, &self.progress_fill, &self.shimmer_bar)
        {
            match progress {
                Some(p) => {
                    let frac = p.clamp(0.0, 1.0);
                    let width = ((self.card_size as f32) * frac).round() as i32;
                    fill.set_size_request(width.max(0), -1);
                    track.set_visible(true);
                    shimmer.set_visible(false);
                }
                None => {
                    track.set_visible(false);
                    shimmer.set_visible(true);
                }
            }
        }
    }

    pub fn is_downloading_original(&self) -> bool {
        self.cloud_original_control
            .as_ref()
            .is_some_and(CloudOriginalDownloadControl::is_downloading)
    }

    pub fn update_cloud_original_state(&self, is_downloading: bool, progress: Option<f32>) {
        if let Some(ctrl) = &self.cloud_original_control {
            ctrl.sync(is_downloading, progress);
        }
    }

    /// Starts or pauses per-card animated GIF/WebP timers and loading spinners based on whether
    /// this card is currently visible inside the Search Window viewport.
    pub fn set_viewport_active(&self, active: bool) {
        if self.viewport_active.replace(active) == active {
            return;
        }
        if let Some(paintable) = self.anim_paintable.borrow().as_ref() {
            paintable.set_animating(active);
        }
        if let Some(spinner) = self.loading_spinner.borrow().as_ref() {
            if active {
                spinner.start();
            } else {
                spinner.stop();
            }
        }
    }

    pub fn matches_video_thumb(&self, path: &str) -> bool {
        self.video_thumb_path.borrow().as_deref() == Some(path)
    }

    #[cfg(test)]
    pub fn is_loading_spinner_spinning(&self) -> bool {
        self.loading_spinner
            .borrow()
            .as_ref()
            .is_some_and(gtk4::Spinner::is_spinning)
    }

    /// Patches the card header color and source app icon in-place without rebuilding the card.
    pub fn update_source_icon(
        &self,
        icon: &CachedSourceIcon,
        metrics: SearchWindowMetrics,
        palette: ThemePalette,
    ) {
        let Some(header) = self.header_box.as_ref() else {
            return;
        };
        let (header_css, time_css, title_fg) =
            build_header_style_css(icon.dominant_color, self.card.kind, palette);
        self.header_fg.set(title_fg);

        let next_provider = replace_inline_css(
            header,
            self.header_css_provider.borrow().as_ref(),
            &header_css,
        );
        *self.header_css_provider.borrow_mut() = Some(next_provider);

        if let Some(time_label) = self.header_time_label.as_ref() {
            let next_time_provider = replace_inline_css(
                time_label,
                self.header_time_css_provider.borrow().as_ref(),
                &time_css,
            );
            *self.header_time_css_provider.borrow_mut() = Some(next_time_provider);
        }

        if let Some(right_slot) = self.header_right_slot.as_ref()
            && let Some(surface) = icon.surface.as_ref()
        {
            clear_box_children(right_slot);
            let canvas =
                build_source_icon_canvas(surface.clone(), icon.width, icon.height, metrics);
            right_slot.append(&canvas);
        }
    }

    /// Patches a decoded card image (Image, URL OG image, or File video thumbnail) in-place.
    pub fn update_card_image(
        &self,
        cached: Option<&CachedCardImage>,
        file_meta: Option<&FileCardMeta>,
        metrics: SearchWindowMetrics,
        palette: ThemePalette,
        callbacks: &CardCallbacks,
    ) {
        let active = self.viewport_active.get();
        match &self.media_slot {
            CardMediaSlot::Image {
                media_holder,
                info_col_holder,
            } => {
                if let Some(prev) = self.anim_paintable.borrow_mut().take() {
                    prev.set_animating(false);
                }
                if let Some(spinner) = self.loading_spinner.borrow_mut().take() {
                    spinner.stop();
                }
                clear_box_children(media_holder);
                match cached {
                    Some(img) if img.first_texture().is_some() => {
                        let (picture, paintable) =
                            build_smart_image_picture(img.clone(), true, active);
                        media_holder.append(&picture);
                        *self.anim_paintable.borrow_mut() = Some(paintable);
                    }
                    _ => {
                        media_holder.append(&build_broken_image_fallback());
                    }
                }
                clear_box_children(info_col_holder);
                if let Some(info_col) = build_image_info_col(&self.card, Some(cached), callbacks) {
                    info_col_holder.append(&info_col);
                }
            }
            CardMediaSlot::Url { preview_slot } => {
                if let Some(img) = cached
                    && img.first_texture().is_some()
                {
                    if let Some(prev) = self.anim_paintable.borrow_mut().take() {
                        prev.set_animating(false);
                    }
                    clear_box_children(preview_slot);
                    let (picture, paintable) =
                        build_smart_image_picture(img.clone(), false, active);
                    preview_slot.append(&picture);
                    *self.anim_paintable.borrow_mut() = Some(paintable);
                }
            }
            CardMediaSlot::File { body_holder } => {
                if let Some(meta) = file_meta {
                    self.rebuild_file_body_in_place(
                        body_holder,
                        Some(meta),
                        Some(cached),
                        metrics,
                        palette,
                        callbacks,
                    );
                }
            }
            CardMediaSlot::None | CardMediaSlot::RichText { .. } => {}
        }
    }

    /// Patches an on-demand large (>16 KiB) RTF preview into an existing RTF card in-place.
    pub fn update_large_rtf_preview(&self, size_bytes: i64, doc: &RichTextDocument) {
        if self.card.kind != PasteKind::Rtf
            || self.card.rich_preview_rtf.is_some()
            || self.card.size_bytes != size_bytes
        {
            return;
        }
        if let CardMediaSlot::RichText { label } = &self.media_slot {
            apply_rich_text_doc_to_label(label, doc, &self.card.preview);
        }
    }

    /// Patches a File card's metadata and optional video thumbnail in-place.
    pub fn update_file_meta(
        &self,
        meta: &FileCardMeta,
        cached_video_thumb: Option<Option<&CachedCardImage>>,
        metrics: SearchWindowMetrics,
        palette: ThemePalette,
        callbacks: &CardCallbacks,
    ) {
        *self.video_thumb_path.borrow_mut() = meta.video_thumb_path.clone();
        if let CardMediaSlot::File { body_holder } = &self.media_slot {
            self.rebuild_file_body_in_place(
                body_holder,
                Some(meta),
                cached_video_thumb,
                metrics,
                palette,
                callbacks,
            );
        }
    }

    fn rebuild_file_body_in_place(
        &self,
        body_holder: &gtk4::Box,
        file_meta: Option<&FileCardMeta>,
        cached_video_thumb: Option<Option<&CachedCardImage>>,
        metrics: SearchWindowMetrics,
        palette: ThemePalette,
        callbacks: &CardCallbacks,
    ) {
        if let Some(prev) = self.anim_paintable.borrow_mut().take() {
            prev.set_animating(false);
        }
        clear_box_children(body_holder);
        let (body, paintable) = build_file_body_parts(
            &self.card,
            metrics,
            palette,
            file_meta,
            cached_video_thumb,
            callbacks,
            self.viewport_active.get(),
        );
        body_holder.append(&body);
        *self.anim_paintable.borrow_mut() = paintable;
    }
}

fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Builds a 1:1 square GTK4 Paste Card widget for `ctx.card`.
pub fn build_paste_card(ctx: &CardRenderContext<'_>) -> RenderedCardHandle {
    let card = ctx.card;
    let metrics = ctx.metrics;
    // Start newly constructed handles inactive so appended offscreen cards never leave
    // loading spinners or animated GIF/WebP timers running; HorizontalCardStrip activates
    // strictly the handles inside the visible viewport window.
    let initial_active = false;

    // Outer frame is strictly `card_size x card_size` (matching macOS `PasteCardRowView` and
    // Windows `PasteCardControl`). The 3px selection stroke is rendered by a non-measured overlay
    // flush with the card's 10px rounded corners so selection never inflates card bounds or shifts
    // layout, while `inner_card` stays borderless for clean drag-preview snapshots.
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    outer.add_css_class("cp-paste-card-outer");
    outer.set_size_request(metrics.card_size, metrics.card_size);
    outer.set_valign(gtk4::Align::Start);
    outer.set_halign(gtk4::Align::Start);
    if ctx.is_selected {
        outer.add_css_class("cp-selected");
    }

    let card_overlay = gtk4::Overlay::new();
    card_overlay.set_hexpand(true);
    card_overlay.set_vexpand(true);

    let inner_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    inner_card.add_css_class("cp-paste-card");
    inner_card.set_hexpand(true);
    inner_card.set_vexpand(true);
    inner_card.set_overflow(gtk4::Overflow::Hidden);

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Use a bare spacer as the sole measured child of `overlay` and place the card content
    // as a non-measured, clipped overlay. In GTK4, `set_size_request` only sets a minimum size,
    // so without this guard any overflowing child (e.g., multi-paragraph text or HTML) would
    // inflate the card and propagate upward into the Search Window height.
    let card_spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card_spacer.set_hexpand(true);
    card_spacer.set_vexpand(true);
    overlay.set_child(Some(&card_spacer));

    let mut progress_fill = None;
    let mut progress_track = None;
    let mut shimmer_bar = None;
    let mut cloud_original_control = None;
    let mut header_box = None;
    let mut header_css_provider = None;
    let mut header_time_label = None;
    let mut header_time_css_provider = None;
    let mut header_fg = Rc::new(Cell::new(ArgbColor::WHITE));
    let mut header_right_slot = None;
    let mut media_slot = CardMediaSlot::None;
    let mut anim_paintable = None;
    let mut loading_spinner = None;
    let mut editing_title = Rc::new(Cell::new(false));

    if card.is_loading {
        let (loading_view, track, fill, shimmer) = build_loading_skeleton(ctx);
        loading_view.set_halign(gtk4::Align::Fill);
        loading_view.set_valign(gtk4::Align::Fill);
        overlay.add_overlay(&loading_view);
        overlay.set_measure_overlay(&loading_view, false);
        overlay.set_clip_overlay(&loading_view, true);
        progress_track = Some(track);
        progress_fill = Some(fill);
        shimmer_bar = Some(shimmer);
    } else {
        let card_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        card_col.set_hexpand(true);
        card_col.set_vexpand(true);
        card_col.set_halign(gtk4::Align::Fill);
        card_col.set_valign(gtk4::Align::Fill);

        let header_parts = build_card_header(ctx);
        card_col.append(&header_parts.header);
        header_box = Some(header_parts.header);
        header_css_provider = Some(header_parts.css_provider);
        header_time_label = header_parts.time_label;
        header_time_css_provider = header_parts.time_css_provider;
        header_fg = header_parts.fg;
        header_right_slot = Some(header_parts.right_slot);
        editing_title = header_parts.editing_title;

        let body_parts = build_card_body(ctx, initial_active);
        body_parts.widget.set_vexpand(true);
        body_parts.widget.set_hexpand(true);
        card_col.append(&body_parts.widget);
        media_slot = body_parts.media_slot;
        anim_paintable = body_parts.anim_paintable;
        loading_spinner = body_parts.loading_spinner;
        cloud_original_control = body_parts.cloud_original_control;

        overlay.add_overlay(&card_col);
        overlay.set_measure_overlay(&card_col, false);
        overlay.set_clip_overlay(&card_col, true);
    }

    inner_card.append(&overlay);
    card_overlay.set_child(Some(&inner_card));

    // Flush inset border/selection ring overlay sharing the exact `card_size x card_size` bounds
    // (1px subtle border at rest, 3px `importantColor` when `.cp-selected` is set on `outer`).
    let selection_ring = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    selection_ring.add_css_class("cp-card-selection-ring");
    selection_ring.set_hexpand(true);
    selection_ring.set_vexpand(true);
    selection_ring.set_halign(gtk4::Align::Fill);
    selection_ring.set_valign(gtk4::Align::Fill);
    selection_ring.set_can_target(false);
    card_overlay.add_overlay(&selection_ring);
    card_overlay.set_measure_overlay(&selection_ring, false);

    // Top-9 quick paste badge (`#1..#9`, bottom-left overlay, 20x16, padding start=16 bottom=8).
    let top9_badge = if ctx.index < 9 {
        let badge = gtk4::Label::new(Some(&format!("#{}", ctx.index + 1)));
        badge.add_css_class("cp-top9-badge");
        badge.set_halign(gtk4::Align::Start);
        badge.set_valign(gtk4::Align::End);
        badge.set_margin_start(16);
        badge.set_margin_bottom(8);
        badge.set_visible(ctx.show_top9);
        badge.set_can_target(false);
        card_overlay.add_overlay(&badge);
        card_overlay.set_measure_overlay(&badge, false);
        Some(badge)
    } else {
        None
    };

    outer.append(&card_overlay);

    RenderedCardHandle {
        paste_id: card.id,
        card: card.clone(),
        root: outer,
        inner_card,
        top9_badge,
        progress_fill,
        progress_track,
        shimmer_bar,
        cloud_original_control,
        card_size: metrics.card_size,
        header_box,
        header_css_provider: RefCell::new(header_css_provider),
        header_time_label,
        header_time_css_provider: RefCell::new(header_time_css_provider),
        header_fg,
        header_right_slot,
        source_icon_path: card.source_icon_path.clone(),
        thumbnail_path: card.thumbnail_path.clone(),
        video_thumb_path: RefCell::new(
            ctx.cached_file_meta
                .and_then(|m| m.video_thumb_path.clone()),
        ),
        media_slot,
        anim_paintable: RefCell::new(anim_paintable),
        loading_spinner: RefCell::new(loading_spinner),
        viewport_active: Cell::new(initial_active),
        editing_title,
    }
}

// ============================================================================
// LOADING Skeleton + Live Progress Bar (PreSidePreviewView.kt)
// ============================================================================

fn build_loading_skeleton(
    ctx: &CardRenderContext<'_>,
) -> (gtk4::Box, gtk4::Box, gtk4::Box, gtk4::Box) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.set_hexpand(true);
    root.set_vexpand(true);

    // Top bar slot (card_title_height): switches between shimmer and #C3FF93 progress bar.
    let top_slot = gtk4::Overlay::new();
    top_slot.set_size_request(-1, ctx.metrics.card_title_height);
    top_slot.set_vexpand(false);

    let shimmer_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    shimmer_bar.add_css_class("cp-shimmer-bar");
    shimmer_bar.set_size_request(-1, ctx.metrics.card_title_height);
    shimmer_bar.set_hexpand(true);
    top_slot.set_child(Some(&shimmer_bar));

    let progress_track = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    progress_track.add_css_class("cp-sync-progress-track");
    progress_track.set_size_request(-1, ctx.metrics.card_title_height);
    progress_track.set_hexpand(true);

    let progress_fill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    progress_fill.add_css_class("cp-sync-progress-fill");
    progress_fill.set_vexpand(true);
    progress_track.append(&progress_fill);

    if let Some(p) = ctx.sync_progress {
        let width = ((ctx.metrics.card_size as f32) * p.clamp(0.0, 1.0)).round() as i32;
        progress_fill.set_size_request(width.max(0), -1);
        progress_track.set_visible(true);
        shimmer_bar.set_visible(false);
    } else {
        progress_track.set_visible(false);
        shimmer_bar.set_visible(true);
    }
    top_slot.add_overlay(&progress_track);

    // Bottom 16px-inset, 16px-radius shimmer body block.
    let body_block = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    body_block.add_css_class("cp-shimmer-body");
    body_block.set_hexpand(true);
    body_block.set_vexpand(true);
    body_block.set_margin_top(16);
    body_block.set_margin_bottom(16);
    body_block.set_margin_start(16);
    body_block.set_margin_end(16);

    root.append(&top_slot);
    root.append(&body_block);

    (root, progress_track, progress_fill, shimmer_bar)
}

pub const MAX_GTK_LABEL_DISPLAY_CHARS: usize = DISPLAY_LABEL_MAX_CHARS as usize;
/// Maximum Unicode scalar values passed to wrapped URL `gtk4::Label` widgets in detail dialogs.
pub const MAX_GTK_DETAIL_URL_LABEL_CHARS: usize = DETAIL_URL_LABEL_MAX_CHARS as usize;

/// Replaces embedded NUL bytes with U+FFFD before passing strings to GLib/GTK C APIs,
/// preventing debug panics and C-string truncation while leaving stored clipboard payloads intact.
pub fn sanitize_for_gtk_label(text: &str) -> Cow<'_, str> {
    if text.contains('\0') {
        Cow::Owned(text.replace('\0', "\u{FFFD}"))
    } else {
        Cow::Borrowed(text)
    }
}

/// Bounds and sanitizes display text before passing it to `gtk4::Label` / Pango layout.
///
/// Delegates to [`crosspaste_ui_core::sanitize_bounded_display_text_cow`] so macOS, Windows, and
/// Linux share one single-pass truncation and NUL-replacement implementation.
pub fn sanitize_bounded_gtk_label(text: &str, max_chars: usize) -> Cow<'_, str> {
    sanitize_bounded_display_text_cow(text, max_chars).0
}
