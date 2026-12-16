//! 1:1 GTK4 port of Kotlin `SidePasteItemView.kt`, `SidePasteTitleView.kt`,
//! `PreSidePreviewView.kt`, all 7 `*SidePreviewView.kt`, `Top9IndexView.kt`,
//! and `DesktopPasteMenuService.kt` context menu.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::{
    CARD_RICH_TEXT_PREVIEW_MAX_CHARS, CARD_RICH_TEXT_PREVIEW_MAX_LINES, ConnectedDeviceViewModel,
    DETAIL_URL_LABEL_MAX_CHARS, DISPLAY_LABEL_MAX_CHARS, PasteCardViewModel, PasteDetailViewModel,
    PasteKind, PasteTagViewModel, PluginItemViewModel, RichTextDocument, ThemePalette,
    parse_html_preview, sanitize_bounded_display_text_cow, truncate_rich_text_for_preview,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::pango;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

use crate::card_helpers::{
    TitleEditDecision, decide_title_edit, format_count_badge, format_file_bytes,
    image_format_label, middle_ellipsis_url, parse_rtf_to_rich_text,
    resolve_file_card_display_info, url_char_budget,
};
use crate::color::ArgbColor;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{MAX_SIDE_ICON_WIDTH_RATIO, SearchWindowMetrics, paste_kind_i18n_key};
use crate::source_icon_cropper::side_card_display_size;
use crate::ui::icons::icon_image;
use crate::ui::media_cache::{CachedCardImage, CachedSourceIcon, FileCardMeta};
use crate::ui::search::top_bar::{apply_inline_css, kind_to_icon, replace_inline_css};
use crate::ui::theme_css::bottom_gradient_css;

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
    pub card_size: i32,
    header_box: Option<gtk4::Box>,
    header_css_provider: RefCell<Option<gtk4::CssProvider>>,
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
        let default_bg = ArgbColor::from_u32(palette.header_background_for_kind(self.card.kind));
        let header_bg = icon.dominant_color.unwrap_or(default_bg);
        let fg = header_bg.best_text_color();
        self.header_fg.set(fg);

        let css = format!(
            "box.cp-card-header {{ background-color: {}; color: {}; padding-left: 16px; }}",
            header_bg.to_css_rgba(),
            fg.to_css_rgba()
        );
        let next_provider =
            replace_inline_css(header, self.header_css_provider.borrow().as_ref(), &css);
        *self.header_css_provider.borrow_mut() = Some(next_provider);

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
            CardMediaSlot::None => {}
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
    let mut header_box = None;
    let mut header_css_provider = None;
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
        card_size: metrics.card_size,
        header_box,
        header_css_provider: RefCell::new(header_css_provider),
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
// Card Drag Preview Paintable & Payload Helpers
// ============================================================================

mod drag_preview_paintable_imp {
    use std::cell::{Cell, RefCell};

    use gtk4::gdk;
    use gtk4::gdk::subclass::prelude::*;
    use gtk4::glib;
    use gtk4::prelude::*;

    #[derive(Default)]
    pub(super) struct CardDragPreviewPaintable {
        pub(super) inner: RefCell<Option<gdk::Paintable>>,
        pub(super) width: Cell<i32>,
        pub(super) height: Cell<i32>,
        pub(super) opacity: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CardDragPreviewPaintable {
        const NAME: &'static str = "CrossPasteCardDragPreviewPaintable";
        type Type = super::CardDragPreviewPaintable;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for CardDragPreviewPaintable {}

    impl PaintableImpl for CardDragPreviewPaintable {
        fn flags(&self) -> gdk::PaintableFlags {
            gdk::PaintableFlags::CONTENTS | gdk::PaintableFlags::SIZE
        }

        fn intrinsic_width(&self) -> i32 {
            self.width.get()
        }

        fn intrinsic_height(&self) -> i32 {
            self.height.get()
        }

        fn intrinsic_aspect_ratio(&self) -> f64 {
            let w = self.width.get();
            let h = self.height.get();
            if w > 0 && h > 0 {
                f64::from(w) / f64::from(h)
            } else {
                0.0
            }
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            let Some(inner) = self.inner.borrow().clone() else {
                return;
            };
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let opacity = self.opacity.get().clamp(0.0, 1.0);
            if let Some(gtk_snap) = snapshot.downcast_ref::<gtk4::Snapshot>() {
                gtk_snap.push_opacity(opacity);
                inner.snapshot(snapshot, width, height);
                gtk_snap.pop();
            } else {
                inner.snapshot(snapshot, width, height);
            }
        }
    }
}

glib::wrapper! {
    /// Static, scaled, semi-transparent `gdk::Paintable` wrapper for clipboard card DND previews.
    ///
    /// Wrapping `WidgetPaintable::current_image()` of `inner_card` keeps the drag ghost crisp on
    /// HiDPI displays (vector `GskRenderNode` scaling), excludes the outer `.cp-selected` border
    /// (matching Kotlin/macOS/Windows), reports the shrunk `(width, height)` as its intrinsic size
    /// so `GtkDragIcon` allocates the exact shrunk surface, composites the whole card as a single
    /// translucent group via `Snapshot::push_opacity`, and stays decoupled when the source card
    /// dims via `.cp-dragging`.
    struct CardDragPreviewPaintable(ObjectSubclass<drag_preview_paintable_imp::CardDragPreviewPaintable>)
        @implements gdk::Paintable;
}

impl CardDragPreviewPaintable {
    fn new(inner: gdk::Paintable, width: i32, height: i32, opacity: f64) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        *imp.inner.borrow_mut() = Some(inner);
        imp.width.set(width.max(1));
        imp.height.set(height.max(1));
        imp.opacity.set(opacity.clamp(0.0, 1.0));
        obj
    }
}

pub(super) fn build_card_drag_preview_paintable(
    widget: &gtk4::Widget,
    preview_width: i32,
    preview_height: i32,
    opacity: f64,
) -> gdk::Paintable {
    let snapshot_paintable = gtk4::WidgetPaintable::new(Some(widget)).current_image();
    CardDragPreviewPaintable::new(snapshot_paintable, preview_width, preview_height, opacity)
        .upcast()
}

pub(super) fn build_drag_content_provider(
    card: &PasteCardViewModel,
    detail: Option<&PasteDetailViewModel>,
) -> Option<gdk::ContentProvider> {
    match card.kind {
        PasteKind::File | PasteKind::Image => {
            let paths: Vec<&str> = detail
                .map(|d| d.file_paths.iter().map(String::as_str).collect::<Vec<_>>())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| card.primary_file_path.as_deref().into_iter().collect());
            if paths.is_empty() {
                return None;
            }
            let mut uri_list = String::new();
            for path in paths {
                let file = gio::File::for_path(path);
                uri_list.push_str(&file.uri());
                uri_list.push_str("\r\n");
            }
            let bytes = glib::Bytes::from_owned(uri_list.into_bytes());
            Some(gdk::ContentProvider::for_bytes("text/uri-list", &bytes))
        }
        PasteKind::Html => {
            let mut providers = Vec::new();
            if let Some(html) = detail
                .and_then(|d| d.html.as_deref())
                .filter(|s| !s.is_empty())
            {
                let bytes = glib::Bytes::from_owned(html.as_bytes().to_vec());
                providers.push(gdk::ContentProvider::for_bytes("text/html", &bytes));
            }
            let plain = detail
                .and_then(|d| d.full_text.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&card.preview);
            if !plain.is_empty() {
                providers.push(gdk::ContentProvider::for_value(&plain.to_value()));
            }
            combine_content_providers(providers)
        }
        PasteKind::Rtf => {
            let mut providers = Vec::new();
            if let Some(rtf) = detail
                .and_then(|d| d.rtf.as_deref())
                .filter(|s| !s.is_empty())
            {
                let bytes = glib::Bytes::from_owned(rtf.as_bytes().to_vec());
                providers.push(gdk::ContentProvider::for_bytes("text/rtf", &bytes));
            }
            let plain = detail
                .and_then(|d| d.full_text.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&card.preview);
            if !plain.is_empty() {
                providers.push(gdk::ContentProvider::for_value(&plain.to_value()));
            }
            combine_content_providers(providers)
        }
        PasteKind::Url => {
            let text = detail
                .and_then(|d| d.url.as_deref())
                .or(card.url_raw.as_deref())
                .unwrap_or(&card.preview);
            (!text.is_empty()).then(|| gdk::ContentProvider::for_value(&text.to_value()))
        }
        _ => {
            let text = detail
                .and_then(|d| d.full_text.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&card.preview);
            (!text.is_empty()).then(|| gdk::ContentProvider::for_value(&text.to_value()))
        }
    }
}

fn combine_content_providers(providers: Vec<gdk::ContentProvider>) -> Option<gdk::ContentProvider> {
    match providers.len() {
        0 => None,
        1 => providers.into_iter().next(),
        _ => Some(gdk::ContentProvider::new_union(&providers)),
    }
}

/// Hover grace period before closing an open cascading submenu when the pointer leaves
/// the trigger row or submenu surface, allowing diagonal cursor movement into the submenu.
const SUBMENU_CLOSE_DELAY_MS: u64 = 160;
const SUBMENU_MAX_SCROLL_HEIGHT: i32 = 260;

/// Coordinates cascading submenus inside a context [`gtk4::Popover`] so only one child
/// submenu is open at a time, hover transitions preserve diagonal-movement grace, and every
/// child popover is cleanly torn down when the root menu closes.
pub(super) struct ContextMenuCoordinator {
    submenus: RefCell<Vec<(gtk4::Button, gtk4::Popover)>>,
    pub(super) active_index: Cell<Option<usize>>,
    pending_timer: RefCell<Option<glib::SourceId>>,
    #[cfg(test)]
    pub(super) pending_target: Cell<Option<Option<usize>>>,
}

impl ContextMenuCoordinator {
    pub(super) fn new() -> Self {
        Self {
            submenus: RefCell::new(Vec::new()),
            active_index: Cell::new(None),
            pending_timer: RefCell::new(None),
            #[cfg(test)]
            pending_target: Cell::new(None),
        }
    }

    pub(super) fn register_submenu(
        &self,
        trigger: gtk4::Button,
        sub_popover: gtk4::Popover,
    ) -> usize {
        let mut submenus = self.submenus.borrow_mut();
        let idx = submenus.len();
        submenus.push((trigger, sub_popover));
        idx
    }

    pub(super) fn cancel_pending_transition(&self) {
        if let Some(id) = self.pending_timer.borrow_mut().take() {
            id.remove();
        }
        #[cfg(test)]
        self.pending_target.set(None);
    }

    /// Immediately opens submenu `idx` (used for initial hover when none is open, clicks,
    /// keyboard open, and deferred timer completion).
    pub(super) fn open_submenu(&self, idx: usize) {
        self.cancel_pending_transition();
        if self.active_index.get() == Some(idx) {
            if let Some((trigger, sub)) = self.submenus.borrow().get(idx) {
                trigger.add_css_class("cp-submenu-open");
                if !sub.is_visible() {
                    sub.popup();
                }
            }
            return;
        }
        self.close_active_submenu();
        if let Some((trigger, sub)) = self.submenus.borrow().get(idx) {
            trigger.add_css_class("cp-submenu-open");
            self.active_index.set(Some(idx));
            sub.popup();
        }
    }

    /// Immediately closes whichever submenu is currently open.
    pub(super) fn close_active_submenu(&self) {
        self.cancel_pending_transition();
        if let Some(prev) = self.active_index.take()
            && let Some((trigger, sub)) = self.submenus.borrow().get(prev)
        {
            trigger.remove_css_class("cp-submenu-open");
            if sub.is_visible() {
                sub.popdown();
            }
        }
    }

    fn schedule_transition(self: &Rc<Self>, target: Option<usize>) {
        self.cancel_pending_transition();
        #[cfg(test)]
        self.pending_target.set(Some(target));
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(
            Duration::from_millis(SUBMENU_CLOSE_DELAY_MS),
            move || {
                if let Some(coord) = weak.upgrade() {
                    coord.pending_timer.borrow_mut().take();
                    #[cfg(test)]
                    coord.pending_target.set(None);
                    match target {
                        Some(idx) => coord.open_submenu(idx),
                        None => coord.close_active_submenu(),
                    }
                }
            },
        );
        *self.pending_timer.borrow_mut() = Some(source);
    }

    /// Pointer entered a submenu trigger row: opens immediately if no submenu is active,
    /// cancels pending dismissal if re-entering the active row, or defers switching by the
    /// hover grace window so diagonal movement into the open submenu is never disrupted.
    pub(super) fn hover_enter_submenu(self: &Rc<Self>, idx: usize) {
        match self.active_index.get() {
            None => self.open_submenu(idx),
            Some(active) if active == idx => self.open_submenu(idx),
            Some(_) => self.schedule_transition(Some(idx)),
        }
    }

    /// Pointer left a submenu trigger row: schedules closing the active submenu after the
    /// grace period (also replacing any pending switch to `idx` so glancing across a sibling
    /// trigger never pops it open after the pointer moves away).
    pub(super) fn hover_leave_submenu(self: &Rc<Self>, _idx: usize) {
        if self.active_index.get().is_some() {
            self.schedule_transition(None);
        }
    }

    /// Pointer entered a non-submenu sibling row in the parent menu: defers closing any open
    /// submenu by the same hover grace window so diagonal paths across adjacent items keep
    /// the submenu alive until the pointer lands inside it.
    pub(super) fn hover_enter_non_submenu(self: &Rc<Self>) {
        if self.active_index.get().is_some() {
            self.schedule_transition(None);
        } else {
            self.cancel_pending_transition();
        }
    }

    /// Pointer entered the open submenu's own popover surface.
    pub(super) fn hover_enter_submenu_surface(&self, idx: usize) {
        if self.active_index.get() == Some(idx) {
            self.cancel_pending_transition();
        }
    }

    /// Pointer left the open submenu's own popover surface.
    pub(super) fn hover_leave_submenu_surface(self: &Rc<Self>, idx: usize) {
        if self.active_index.get() == Some(idx) {
            self.schedule_transition(None);
        }
    }

    /// Idempotent teardown invoked when the root popover closes.
    pub(super) fn dispose(&self) {
        self.cancel_pending_transition();
        self.active_index.set(None);
        let submenus = std::mem::take(&mut *self.submenus.borrow_mut());
        for (trigger, sub) in submenus {
            trigger.remove_css_class("cp-submenu-open");
            if sub.is_visible() {
                sub.popdown();
            }
            sub.unparent();
        }
    }
}

fn build_context_separator() -> gtk4::Separator {
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.add_css_class("cp-context-separator");
    sep
}

fn build_empty_context_row(text: &str) -> gtk4::Label {
    let empty = gtk4::Label::new(Some(&sanitize_for_gtk_label(text)));
    empty.add_css_class("cp-context-empty");
    empty.set_xalign(0.0);
    empty.set_ellipsize(pango::EllipsizeMode::End);
    empty.set_max_width_chars(24);
    empty
}

fn wrap_submenu_content(content: &gtk4::Box, item_count: usize) -> gtk4::Widget {
    if item_count <= 8 {
        return content.clone().upcast();
    }
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .max_content_height(SUBMENU_MAX_SCROLL_HEIGHT)
        .child(content)
        .build();
    scrolled.add_css_class("cp-context-submenu-scroll");
    scrolled.upcast()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_paste_context_menu(
    anchor: &gtk4::Box,
    x: f64,
    y: f64,
    paste_id: i64,
    kind: PasteKind,
    is_loading: bool,
    is_ref_files: bool,
    is_remote: bool,
    primary_file_path: Option<&str>,
    callbacks: &CardCallbacks,
) -> gtk4::Popover {
    let is_rtl = anchor.direction() == gtk4::TextDirection::Rtl;

    let popover = gtk4::Popover::new();
    popover.add_css_class("cp-context-popover");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_cascade_popdown(true);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.set_parent(anchor);

    let coordinator = Rc::new(ContextMenuCoordinator::new());

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    root.set_size_request(192, -1);

    let add_action = |container: &gtk4::Box,
                      icon: CrossPasteIcon,
                      label: String,
                      destructive: bool,
                      close_submenu_on_hover: bool,
                      action: Box<dyn Fn()>| {
        let btn = gtk4::Button::new();
        btn.add_css_class("flat");
        btn.add_css_class("cp-context-item");
        if destructive {
            btn.add_css_class("cp-destructive");
        }
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.set_hexpand(true);
        row.set_halign(gtk4::Align::Fill);
        let leading = icon_image(icon, 16);
        leading.add_css_class("cp-context-item-icon");
        row.append(&leading);
        let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(&label)));
        text.set_hexpand(true);
        text.set_xalign(0.0);
        text.set_ellipsize(pango::EllipsizeMode::End);
        text.set_max_width_chars(24);
        row.append(&text);
        btn.set_child(Some(&row));

        if close_submenu_on_hover {
            let coord_weak = Rc::downgrade(&coordinator);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_weak.upgrade() {
                    coord.hover_enter_non_submenu();
                }
            });
            btn.add_controller(motion);
        }

        let pop_weak = popover.downgrade();
        let coord_weak = Rc::downgrade(&coordinator);
        btn.connect_clicked(move |_| {
            if let Some(coord) = coord_weak.upgrade() {
                coord.close_active_submenu();
            }
            if let Some(pop) = pop_weak.upgrade() {
                pop.popdown();
            }
            action();
        });
        container.append(&btn);
    };

    let add_submenu = |container: &gtk4::Box,
                       icon: CrossPasteIcon,
                       label: String,
                       sub_items: gtk4::Box,
                       item_count: usize| {
        let trigger = gtk4::Button::new();
        trigger.add_css_class("flat");
        trigger.add_css_class("cp-context-item");
        trigger.add_css_class("cp-context-submenu-row");

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.set_hexpand(true);
        row.set_halign(gtk4::Align::Fill);
        let leading = icon_image(icon, 16);
        leading.add_css_class("cp-context-item-icon");
        row.append(&leading);
        let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(&label)));
        text.set_hexpand(true);
        text.set_xalign(0.0);
        text.set_ellipsize(pango::EllipsizeMode::End);
        text.set_max_width_chars(22);
        row.append(&text);
        let chevron = icon_image(
            if is_rtl {
                CrossPasteIcon::ChevronLeft
            } else {
                CrossPasteIcon::ChevronRight
            },
            14,
        );
        chevron.add_css_class("cp-context-submenu-arrow");
        row.append(&chevron);
        trigger.set_child(Some(&row));

        let sub_popover = gtk4::Popover::new();
        sub_popover.add_css_class("cp-context-popover");
        sub_popover.add_css_class("cp-context-subpopover");
        sub_popover.set_has_arrow(false);
        // Keep `autohide = false` so pointer motion over sibling items in the parent menu
        // is never swallowed by a nested grab; the parent popover handles outside-click dismissal.
        sub_popover.set_autohide(false);
        sub_popover.set_cascade_popdown(true);
        sub_popover.set_position(if is_rtl {
            gtk4::PositionType::Left
        } else {
            gtk4::PositionType::Right
        });
        sub_popover.set_valign(gtk4::Align::Start);
        sub_popover.set_offset(if is_rtl { -2 } else { 2 }, -5);
        sub_popover.set_parent(&trigger);

        sub_items.set_size_request(172, -1);
        let wrapped = wrap_submenu_content(&sub_items, item_count);
        sub_popover.set_child(Some(&wrapped));

        let idx = coordinator.register_submenu(trigger.clone(), sub_popover.clone());

        // Hovering the trigger opens immediately if no submenu is active, or uses the shared
        // grace window when another submenu is already open so diagonal movement stays intact.
        {
            let coord_enter = Rc::downgrade(&coordinator);
            let coord_leave = Rc::downgrade(&coordinator);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_enter.upgrade() {
                    coord.hover_enter_submenu(idx);
                }
            });
            motion.connect_leave(move |_| {
                if let Some(coord) = coord_leave.upgrade() {
                    coord.hover_leave_submenu(idx);
                }
            });
            trigger.add_controller(motion);
        }

        // Clicking the trigger row keeps/opens the submenu immediately.
        {
            let coord_click = Rc::downgrade(&coordinator);
            trigger.connect_clicked(move |_| {
                if let Some(coord) = coord_click.upgrade() {
                    coord.open_submenu(idx);
                }
            });
        }

        // Keyboard open/close on the focused submenu trigger row.
        let open_key = if is_rtl {
            gdk::Key::Left
        } else {
            gdk::Key::Right
        };
        let close_key = if is_rtl {
            gdk::Key::Right
        } else {
            gdk::Key::Left
        };
        {
            let coord_key = Rc::downgrade(&coordinator);
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == open_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.open_submenu(idx);
                    }
                    return glib::Propagation::Stop;
                }
                if key == close_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.close_active_submenu();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            trigger.add_controller(key_ctrl);
        }

        // Capture the back-arrow key inside the submenu popover so pressing Left (or Right in
        // RTL) from a focused submenu child closes the submenu in one keystroke and restores
        // focus to its parent trigger row instead of merely moving focus back first.
        {
            let coord_key = Rc::downgrade(&coordinator);
            let trigger_weak = trigger.downgrade();
            let sub_key_ctrl = gtk4::EventControllerKey::new();
            sub_key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            sub_key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == close_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.close_active_submenu();
                    }
                    if let Some(trig) = trigger_weak.upgrade() {
                        trig.grab_focus();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            sub_popover.add_controller(sub_key_ctrl);
        }

        // Pointer entering anywhere on the submenu popover (including its outer padding)
        // cancels any pending close or sibling-switch timer.
        {
            let coord_enter = Rc::downgrade(&coordinator);
            let coord_leave = Rc::downgrade(&coordinator);
            let sub_motion = gtk4::EventControllerMotion::new();
            sub_motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_enter.upgrade() {
                    coord.hover_enter_submenu_surface(idx);
                }
            });
            sub_motion.connect_leave(move |_| {
                if let Some(coord) = coord_leave.upgrade() {
                    coord.hover_leave_submenu_surface(idx);
                }
            });
            sub_popover.add_controller(sub_motion);
        }

        container.append(&trigger);
    };

    // 1. Primary actions per Kotlin `DesktopPasteMenuService.kt`
    {
        let on_copy = callbacks.on_copy.clone();
        add_action(
            &root,
            CrossPasteIcon::ContentPaste,
            (callbacks.translate)("copy"),
            false,
            true,
            Box::new(move || on_copy(paste_id)),
        );
    }

    if is_loading {
        root.append(&build_context_separator());
        let on_delete = callbacks.on_delete.clone();
        add_action(
            &root,
            CrossPasteIcon::Delete,
            (callbacks.translate)("delete"),
            true,
            true,
            Box::new(move || on_delete(paste_id)),
        );
    } else {
        match kind {
            PasteKind::Text | PasteKind::Html | PasteKind::Unknown => {
                let on_edit = callbacks.on_edit.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Edit,
                    (callbacks.translate)("edit"),
                    false,
                    true,
                    Box::new(move || on_edit(paste_id)),
                );
            }
            PasteKind::Color | PasteKind::Url | PasteKind::Rtf => {
                let on_open = callbacks.on_open.clone();
                add_action(
                    &root,
                    CrossPasteIcon::ExitToApp,
                    (callbacks.translate)("open"),
                    false,
                    true,
                    Box::new(move || on_open(paste_id)),
                );
            }
            PasteKind::Image => {
                if !is_ref_files {
                    let on_cut = callbacks.on_cut.clone();
                    add_action(
                        &root,
                        CrossPasteIcon::Backspace,
                        (callbacks.translate)("cut"),
                        false,
                        true,
                        Box::new(move || on_cut(paste_id)),
                    );
                }
                let on_edit = callbacks.on_edit.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Edit,
                    (callbacks.translate)("edit"),
                    false,
                    true,
                    Box::new(move || on_edit(paste_id)),
                );
            }
            PasteKind::File => {
                if !is_ref_files {
                    let on_cut = callbacks.on_cut.clone();
                    add_action(
                        &root,
                        CrossPasteIcon::Backspace,
                        (callbacks.translate)("cut"),
                        false,
                        true,
                        Box::new(move || on_cut(paste_id)),
                    );
                }
                let on_open = callbacks.on_open.clone();
                add_action(
                    &root,
                    CrossPasteIcon::ExitToApp,
                    (callbacks.translate)("open"),
                    false,
                    true,
                    Box::new(move || on_open(paste_id)),
                );
            }
        }

        // 1b. Contributed actions (Kotlin `DesktopPasteComponentModule`: OCR then Plugins)
        if kind == PasteKind::Image
            && crate::platform::ocr::can_extract_text_from_image_path(primary_file_path)
        {
            let on_extract = callbacks.on_extract_text.clone();
            add_action(
                &root,
                CrossPasteIcon::DocumentScanner,
                (callbacks.translate)("extract_text"),
                false,
                true,
                Box::new(move || on_extract(paste_id)),
            );
        }

        let contributed_plugins = (callbacks.get_runnable_plugins)(kind);
        for plugin in contributed_plugins {
            if plugin.actions.is_empty() {
                let on_run = callbacks.on_run_plugin.clone();
                let dir_path = plugin.directory_path.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Extension,
                    plugin.display_name.clone(),
                    false,
                    true,
                    Box::new(move || on_run(dir_path.clone(), paste_id, None)),
                );
            } else {
                let actions_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                let action_count = plugin.actions.len();
                for action in &plugin.actions {
                    let on_run = callbacks.on_run_plugin.clone();
                    let dir_path = plugin.directory_path.clone();
                    let action_id = action.id.clone();
                    add_action(
                        &actions_box,
                        CrossPasteIcon::Extension,
                        action.label.clone(),
                        false,
                        false,
                        Box::new(move || {
                            on_run(dir_path.clone(), paste_id, Some(action_id.clone()))
                        }),
                    );
                }
                add_submenu(
                    &root,
                    CrossPasteIcon::Extension,
                    plugin.display_name,
                    actions_box,
                    action_count,
                );
            }
        }

        // 2. Tags cascading submenu
        root.append(&build_context_separator());
        let all_tags = (callbacks.get_all_tags)();
        let linked_tags = (callbacks.get_paste_tags)(paste_id);
        let tags_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let tag_count = all_tags.len();
        if all_tags.is_empty() {
            tags_list.append(&build_empty_context_row(&(callbacks.translate)("no_tags")));
        } else {
            for tag in all_tags {
                let is_linked = linked_tags.contains(&tag.id);
                let btn = gtk4::Button::new();
                btn.add_css_class("flat");
                btn.add_css_class("cp-context-item");
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.set_hexpand(true);
                row.set_halign(gtk4::Align::Fill);
                let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                dot.add_css_class("cp-context-tag-dot");
                dot.set_size_request(10, 10);
                dot.set_halign(gtk4::Align::Center);
                dot.set_valign(gtk4::Align::Center);
                apply_inline_css(
                    &dot,
                    &format!(
                        "box.cp-context-tag-dot {{ border-radius: 999px; background-image: none; background-color: {}; }}",
                        ArgbColor::from_argb_i64(tag.color).to_css_rgba()
                    ),
                );
                row.append(&dot);
                let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&tag.name)));
                lbl.set_hexpand(true);
                lbl.set_xalign(0.0);
                lbl.set_ellipsize(pango::EllipsizeMode::End);
                lbl.set_max_width_chars(22);
                row.append(&lbl);
                if is_linked {
                    let check = icon_image(CrossPasteIcon::Check, 15);
                    check.add_css_class("cp-context-check-icon");
                    row.append(&check);
                }
                btn.set_child(Some(&row));
                let on_toggle = callbacks.on_toggle_paste_tag.clone();
                let pop_weak = popover.downgrade();
                let coord_weak = Rc::downgrade(&coordinator);
                let tid = tag.id;
                btn.connect_clicked(move |_| {
                    if let Some(coord) = coord_weak.upgrade() {
                        coord.close_active_submenu();
                    }
                    if let Some(pop) = pop_weak.upgrade() {
                        pop.popdown();
                    }
                    on_toggle(paste_id, tid);
                });
                tags_list.append(&btn);
            }
        }
        add_submenu(
            &root,
            CrossPasteIcon::Tag,
            (callbacks.translate)("tags"),
            tags_list,
            tag_count,
        );

        // 3. Sync to cascading submenu (hidden on remote cards because `sync_paste_to_device`
        // rejects remote pastes, matching macOS and Windows)
        if !is_remote {
            let devices = (callbacks.get_connected_devices)();
            let devices_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let device_count = devices.len();
            if devices.is_empty() {
                devices_list.append(&build_empty_context_row(&(callbacks.translate)(
                    "no_connected_devices",
                )));
            } else {
                for dev in devices {
                    let btn = gtk4::Button::new();
                    btn.add_css_class("flat");
                    btn.add_css_class("cp-context-item");
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                    row.set_hexpand(true);
                    row.set_halign(gtk4::Align::Fill);
                    let leading = icon_image(CrossPasteIcon::Devices, 16);
                    leading.add_css_class("cp-context-item-icon");
                    row.append(&leading);
                    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&dev.display_name)));
                    lbl.set_hexpand(true);
                    lbl.set_xalign(0.0);
                    lbl.set_ellipsize(pango::EllipsizeMode::End);
                    lbl.set_max_width_chars(24);
                    row.append(&lbl);
                    btn.set_child(Some(&row));
                    let on_sync = callbacks.on_sync_to_device.clone();
                    let pop_weak = popover.downgrade();
                    let coord_weak = Rc::downgrade(&coordinator);
                    let target_id = dev.app_instance_id;
                    btn.connect_clicked(move |_| {
                        if let Some(coord) = coord_weak.upgrade() {
                            coord.close_active_submenu();
                        }
                        if let Some(pop) = pop_weak.upgrade() {
                            pop.popdown();
                        }
                        on_sync(paste_id, target_id.clone());
                    });
                    devices_list.append(&btn);
                }
            }
            add_submenu(
                &root,
                CrossPasteIcon::Sync,
                (callbacks.translate)("sync_to"),
                devices_list,
                device_count,
            );
        }

        // 4. Divider + Delete
        root.append(&build_context_separator());
        {
            let on_delete = callbacks.on_delete.clone();
            add_action(
                &root,
                CrossPasteIcon::Delete,
                (callbacks.translate)("delete"),
                true,
                true,
                Box::new(move || on_delete(paste_id)),
            );
        }
    }

    popover.set_child(Some(&root));
    popover.connect_closed(move |p| {
        coordinator.dispose();
        p.unparent();
    });
    popover.popup();
    popover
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

// ============================================================================
// Card Header (SidePasteTitleView.kt + SidePasteTypeIconView.kt)
// ============================================================================

struct CardHeaderParts {
    header: gtk4::Box,
    css_provider: gtk4::CssProvider,
    fg: Rc<Cell<ArgbColor>>,
    right_slot: gtk4::Box,
    editing_title: Rc<Cell<bool>>,
}

fn build_card_header(ctx: &CardRenderContext<'_>) -> CardHeaderParts {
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

fn source_icon_slot_dimensions(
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
fn build_source_icon_canvas(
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

// ============================================================================
// Card Body Dispatcher (All 7 Paste Types)
// ============================================================================

struct CardBodyParts {
    widget: gtk4::Widget,
    media_slot: CardMediaSlot,
    anim_paintable: Option<SmartImagePaintable>,
    loading_spinner: Option<gtk4::Spinner>,
}

impl CardBodyParts {
    fn plain(widget: gtk4::Widget) -> Self {
        Self {
            widget,
            media_slot: CardMediaSlot::None,
            anim_paintable: None,
            loading_spinner: None,
        }
    }
}

fn build_card_body(ctx: &CardRenderContext<'_>, viewport_active: bool) -> CardBodyParts {
    match ctx.card.kind {
        PasteKind::Text | PasteKind::Unknown => CardBodyParts::plain(build_text_body(ctx)),
        PasteKind::Html | PasteKind::Rtf => CardBodyParts::plain(build_rich_text_body(ctx)),
        PasteKind::Color => CardBodyParts::plain(build_color_body(ctx)),
        PasteKind::Url => build_url_body(ctx, viewport_active),
        PasteKind::Image => build_image_body(ctx, viewport_active),
        PasteKind::File => build_file_body(ctx, viewport_active),
    }
}

/// Maximum newline-separated paragraphs passed to a card preview `gtk4::Label`.
/// Pango's `gtk_label_set_lines()` caps lines *per paragraph*, not across `\n` breaks,
/// so bounding paragraphs prevents multi-line text/HTML cards from requesting thousands
/// of pixels of layout height or wasting Pango shaping work off-screen.
const MAX_CARD_PREVIEW_PARAGRAPHS: usize = CARD_RICH_TEXT_PREVIEW_MAX_LINES as usize;

/// Maximum Unicode scalar values rendered into a single rich-text card preview label.
const MAX_CARD_RICH_PREVIEW_CHARS: usize = CARD_RICH_TEXT_PREVIEW_MAX_CHARS as usize;

/// Truncates `text` to at most `max_lines` newline-separated lines for card preview rendering.
fn truncate_card_preview_lines(text: &str, max_lines: usize) -> Cow<'_, str> {
    if max_lines == 0 {
        return Cow::Borrowed("");
    }
    let mut lines_seen = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            lines_seen += 1;
            if lines_seen >= max_lines {
                let mut out = String::with_capacity(idx + '…'.len_utf8());
                out.push_str(&text[..idx]);
                if !out.ends_with('…') {
                    out.push('…');
                }
                return Cow::Owned(out);
            }
        }
    }
    Cow::Borrowed(text)
}

/// 1. TEXT (`TextSidePreviewView.kt`)
fn build_text_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Host the wrapped label as a non-measured, clipped overlay inside a spacer-backed
    // Overlay so its preferred height never pushes `bottom_gradient` off-card or grows
    // the card beyond `metrics.card_size`.
    let pad = gtk4::Overlay::new();
    pad.set_margin_top(12);
    pad.set_margin_bottom(12);
    pad.set_margin_start(12);
    pad.set_margin_end(12);
    pad.set_hexpand(true);
    pad.set_vexpand(true);
    pad.set_overflow(gtk4::Overflow::Hidden);

    let pad_spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    pad_spacer.set_hexpand(true);
    pad_spacer.set_vexpand(true);
    pad.set_child(Some(&pad_spacer));

    let safe_text = sanitize_for_gtk_label(&ctx.card.preview);
    let bounded_text = truncate_card_preview_lines(safe_text.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
    let label = gtk4::Label::new(Some(bounded_text.as_ref()));
    // Auto-shrink 16px -> 15px for longer snippets (matching Kotlin `previewAutoSize`).
    if ctx.card.preview.chars().count() > 110 {
        label.add_css_class("cp-text-preview-compact");
    } else {
        label.add_css_class("cp-text-preview");
    }
    label.set_xalign(0.0);
    label.set_yalign(0.0);
    label.set_halign(gtk4::Align::Fill);
    label.set_valign(gtk4::Align::Start);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_lines(9);
    label.set_ellipsize(pango::EllipsizeMode::End);
    pad.add_overlay(&label);
    pad.set_measure_overlay(&label, false);
    pad.set_clip_overlay(&label, true);

    overlay.set_child(Some(&pad));

    let count = ctx
        .card
        .char_count
        .unwrap_or_else(|| ctx.card.preview.chars().count() as u32);
    let count_text = (ctx.callbacks.translate_arg)("character_count", "count", &count.to_string());
    let bg = ArgbColor::from_u32(ctx.palette.ui.paste_background);
    overlay.add_overlay(&build_bottom_gradient(&count_text, bg));
    overlay.upcast()
}

const MAX_RICH_TEXT_DOC_CACHE: usize = 64;
type RichTextCacheKey = (i64, bool, u64);
type RichTextDocCache = (
    HashMap<RichTextCacheKey, Rc<Option<RichTextDocument>>>,
    VecDeque<RichTextCacheKey>,
);

thread_local! {
    static RICH_TEXT_DOC_CACHE: RefCell<RichTextDocCache> =
        RefCell::new((HashMap::new(), VecDeque::new()));
}

/// Clears the thread-local parsed rich-text document cache when the Search Window hides.
pub(crate) fn clear_rich_text_doc_cache() {
    RICH_TEXT_DOC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.0.clear();
        cache.0.shrink_to_fit();
        cache.1.clear();
        cache.1.shrink_to_fit();
    });
}

fn parse_cached_rich_text(
    paste_id: i64,
    html: Option<&str>,
    rtf: Option<&str>,
) -> Rc<Option<RichTextDocument>> {
    let (is_html, raw) = if let Some(h) = html {
        (true, h)
    } else if let Some(r) = rtf {
        (false, r)
    } else {
        return Rc::new(None);
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut hasher);
    let key = (paste_id, is_html, hasher.finish());

    RICH_TEXT_DOC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(existing) = cache.0.get(&key) {
            return existing.clone();
        }
        let parsed = if is_html {
            parse_html_preview(
                raw,
                MAX_CARD_PREVIEW_PARAGRAPHS,
                MAX_CARD_RICH_PREVIEW_CHARS,
            )
        } else {
            parse_rtf_to_rich_text(raw).map(|doc| {
                truncate_rich_text_for_preview(
                    &doc,
                    MAX_CARD_PREVIEW_PARAGRAPHS,
                    MAX_CARD_RICH_PREVIEW_CHARS,
                )
            })
        };
        let entry = Rc::new(parsed);
        if cache.0.len() >= MAX_RICH_TEXT_DOC_CACHE
            && let Some(oldest) = cache.1.pop_front()
        {
            cache.0.remove(&oldest);
        }
        cache.1.push_back(key);
        cache.0.insert(key, entry.clone());
        entry
    })
}
fn build_rich_text_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let theme_bg = ArgbColor::from_u32(ctx.palette.scheme.background);
    let item_bg = match ctx.card.rich_background_argb {
        Some(argb) => {
            let raw = ArgbColor::from_argb_i32(argb);
            if raw.a == 0 {
                theme_bg
            } else {
                raw.composite_over(theme_bg)
            }
        }
        None => theme_bg,
    };
    let text_color = if item_bg.is_dark() == ctx.palette.is_dark {
        ArgbColor::from_u32(ctx.palette.scheme.on_background)
    } else {
        ArgbColor::from_u32(ctx.palette.scheme.background)
    };

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    container.set_hexpand(true);
    container.set_vexpand(true);
    container.set_overflow(gtk4::Overflow::Hidden);
    apply_inline_css(
        &container,
        &format!(
            "box {{ background-color: {}; color: {}; padding: 12px; }}",
            item_bg.to_css_rgba(),
            text_color.to_css_rgba(),
        ),
    );

    let label_clip = gtk4::Overlay::new();
    label_clip.set_hexpand(true);
    label_clip.set_vexpand(true);
    label_clip.set_overflow(gtk4::Overflow::Hidden);
    let label_spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    label_spacer.set_hexpand(true);
    label_spacer.set_vexpand(true);
    label_clip.set_child(Some(&label_spacer));

    let label = gtk4::Label::new(None);
    label.add_css_class("cp-rich-preview");
    label.set_xalign(0.0);
    label.set_yalign(0.0);
    label.set_halign(gtk4::Align::Fill);
    label.set_valign(gtk4::Align::Start);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_lines(9);
    label.set_ellipsize(pango::EllipsizeMode::End);

    let rich_doc = parse_cached_rich_text(
        ctx.card.id,
        ctx.card.rich_preview_html.as_deref(),
        ctx.card.rich_preview_rtf.as_deref(),
    );

    if let Some(doc) = rich_doc.as_ref() {
        let (text, attrs) = rich_text_doc_to_pango(doc);
        let safe = sanitize_for_gtk_label(&text);
        if safe.trim().is_empty() {
            let fallback = sanitize_for_gtk_label(&ctx.card.preview);
            let bounded =
                truncate_card_preview_lines(fallback.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
            label.set_text(bounded.as_ref());
        } else {
            label.set_text(safe.as_ref());
            label.set_attributes(Some(&attrs));
        }
    } else {
        let fallback = sanitize_for_gtk_label(&ctx.card.preview);
        let bounded = truncate_card_preview_lines(fallback.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
        label.set_text(bounded.as_ref());
    }

    label_clip.add_overlay(&label);
    label_clip.set_measure_overlay(&label, false);
    label_clip.set_clip_overlay(&label, true);
    container.append(&label_clip);
    overlay.set_child(Some(&container));

    let count = ctx
        .card
        .char_count
        .unwrap_or_else(|| ctx.card.preview.chars().count() as u32);
    let count_text = (ctx.callbacks.translate_arg)("character_count", "count", &count.to_string());
    overlay.add_overlay(&build_bottom_gradient(&count_text, item_bg));
    overlay.upcast()
}

/// Converts a shared [`crosspaste_ui_core::RichTextDocument`] into bounded UTF-8 text +
/// `pango::AttrList` (WebKit-free styled rich-text preview capped to card preview limits).
fn rich_text_doc_to_pango(doc: &crosspaste_ui_core::RichTextDocument) -> (String, pango::AttrList) {
    let attrs = pango::AttrList::new();
    let mut out = String::new();
    let mut chars_written = 0usize;
    let mut lines_written = 1usize;
    let mut truncated = false;

    'paras: for (p_idx, para) in doc.paragraphs.iter().enumerate() {
        if p_idx > 0 {
            if lines_written >= MAX_CARD_PREVIEW_PARAGRAPHS
                || chars_written >= MAX_CARD_RICH_PREVIEW_CHARS
            {
                truncated = true;
                break;
            }
            out.push('\n');
            chars_written += 1;
            lines_written += 1;
        }
        for run in &para.runs {
            if run.text.is_empty() {
                continue;
            }
            let remaining = MAX_CARD_RICH_PREVIEW_CHARS.saturating_sub(chars_written);
            if remaining == 0 {
                truncated = true;
                break 'paras;
            }
            let start = out.len() as u32;
            let sanitized = sanitize_for_gtk_label(&run.text);
            let mut run_chars = 0usize;
            for ch in sanitized.chars() {
                if run_chars >= remaining {
                    truncated = true;
                    break;
                }
                if ch == '\n' {
                    if lines_written >= MAX_CARD_PREVIEW_PARAGRAPHS {
                        truncated = true;
                        break;
                    }
                    lines_written += 1;
                }
                out.push(ch);
                run_chars += 1;
            }
            chars_written += run_chars;
            let end = out.len() as u32;
            if start >= end {
                if truncated {
                    break 'paras;
                }
                continue;
            }
            let st = run.style;
            if st.bold {
                let mut attr = pango::AttrInt::new_weight(pango::Weight::Bold);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.italic {
                let mut attr = pango::AttrInt::new_style(pango::Style::Italic);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.underline {
                let mut attr = pango::AttrInt::new_underline(pango::Underline::Single);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.strikethrough {
                let mut attr = pango::AttrInt::new_strikethrough(true);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if let Some(fg) = st.foreground_argb {
                let c = ArgbColor::from_argb_i32(fg);
                let mut attr = pango::AttrColor::new_foreground(
                    u16::from(c.r) * 257,
                    u16::from(c.g) * 257,
                    u16::from(c.b) * 257,
                );
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if let Some(bg) = st.background_argb {
                let c = ArgbColor::from_argb_i32(bg);
                let mut attr = pango::AttrColor::new_background(
                    u16::from(c.r) * 257,
                    u16::from(c.g) * 257,
                    u16::from(c.b) * 257,
                );
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if truncated {
                break 'paras;
            }
        }
    }
    if truncated && !out.ends_with('…') {
        out.push('…');
    }
    (out, attrs)
}

/// 4. COLOR (`ColorSidePreviewView.kt`)
fn build_color_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let color = ctx
        .card
        .color_argb
        .map(ArgbColor::from_argb_i32)
        .unwrap_or(ArgbColor::BLACK);
    // Checkerboard tiles painted by `build_checkerboard_canvas()` are `#FFFFFF` and `#E2E2E2`.
    let text_style =
        color.resolve_checkerboard_text_style(ArgbColor::WHITE, ArgbColor::from_u32(0xFFE2_E2E2));

    let hex_text = if !ctx.card.preview.is_empty() && ctx.card.preview.starts_with('#') {
        ctx.card.preview.clone()
    } else {
        color.to_rrggbbaa_hex()
    };

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Checkerboard visible behind translucent colors.
    if color.a < 0xFF {
        let checker = build_checkerboard_canvas();
        overlay.set_child(Some(&checker));
    }

    let swatch = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    swatch.set_hexpand(true);
    swatch.set_vexpand(true);
    swatch.set_halign(gtk4::Align::Fill);
    swatch.set_valign(gtk4::Align::Fill);
    apply_inline_css(
        &swatch,
        &format!(
            "box {{ background-color: {}; color: {}; }}",
            color.to_css_rgba(),
            text_style.text.to_css_rgba()
        ),
    );

    let label = gtk4::Label::new(Some(&hex_text));
    label.add_css_class("cp-color-hex-label");
    label.set_halign(gtk4::Align::Center);
    label.set_valign(gtk4::Align::Center);
    label.set_vexpand(true);
    label.set_hexpand(true);
    if let Some(pill) = text_style.backdrop_pill {
        label.set_vexpand(false);
        label.set_hexpand(false);
        let holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        holder.set_halign(gtk4::Align::Center);
        holder.set_valign(gtk4::Align::Center);
        holder.set_vexpand(true);
        holder.set_hexpand(true);
        apply_inline_css(
            &label,
            &format!(
                "label.cp-color-hex-label {{ background-color: {}; color: {}; padding: 3px 10px; border-radius: 6px; }}",
                pill.to_css_rgba(),
                text_style.text.to_css_rgba()
            ),
        );
        holder.append(&label);
        swatch.append(&holder);
    } else {
        swatch.append(&label);
    }

    if color.a < 0xFF {
        overlay.add_overlay(&swatch);
    } else {
        overlay.set_child(Some(&swatch));
    }
    overlay.upcast()
}

/// 5. URL (`UrlSidePreviewView.kt` + `UrlBottomSolid.kt`)
fn build_url_body(ctx: &CardRenderContext<'_>, viewport_active: bool) -> CardBodyParts {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.set_hexpand(true);
    vbox.set_vexpand(true);

    // Top OpenGraph preview area (leaves 60px bottom solid bar).
    let preview_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    preview_slot.set_hexpand(true);
    preview_slot.set_vexpand(true);
    preview_slot.set_overflow(gtk4::Overflow::Hidden);

    let mut anim_paintable = None;
    if let Some(Some(cached_img)) = ctx.cached_image
        && cached_img.first_texture().is_some()
    {
        let (picture, paintable) =
            build_smart_image_picture(cached_img.clone(), false, viewport_active);
        preview_slot.append(&picture);
        anim_paintable = Some(paintable);
    } else {
        let fallback_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        fallback_wrap.set_hexpand(true);
        fallback_wrap.set_vexpand(true);
        fallback_wrap.set_halign(gtk4::Align::Center);
        fallback_wrap.set_valign(gtk4::Align::Center);
        let pair = ctx.palette.paste_type_icons.for_kind(PasteKind::Url);
        let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        pill.set_size_request(48, 48);
        pill.set_halign(gtk4::Align::Center);
        pill.set_valign(gtk4::Align::Center);
        apply_inline_css(
            &pill,
            &format!(
                "box {{ border-radius: 12px; background-color: {}; color: {}; }}",
                ArgbColor::from_u32(pair.bg_color).to_css_rgba(),
                ArgbColor::from_u32(pair.color).to_css_rgba()
            ),
        );
        let icon = icon_image(CrossPasteIcon::Link, 26);
        icon.set_hexpand(true);
        icon.set_vexpand(true);
        pill.append(&icon);
        fallback_wrap.append(&pill);
        preview_slot.append(&fallback_wrap);
    }
    vbox.append(&preview_slot);

    // Bottom solid 60px bar (`UrlBottomSolid.kt`).
    let bottom = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bottom.add_css_class("cp-bottom-solid");
    bottom.set_size_request(-1, 60);
    bottom.set_vexpand(false);
    bottom.set_valign(gtk4::Align::End);

    let inner_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    inner_col.set_valign(gtk4::Align::Center);
    inner_col.set_vexpand(true);

    let has_title = ctx
        .card
        .url_title
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    if let Some(title) = ctx
        .card
        .url_title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    {
        let title_lbl = gtk4::Label::new(Some(
            sanitize_bounded_gtk_label(title, MAX_GTK_LABEL_DISPLAY_CHARS).as_ref(),
        ));
        title_lbl.add_css_class("cp-bottom-solid-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.set_lines(1);
        inner_col.append(&title_lbl);
    }

    let raw_url = ctx.card.url_raw.as_deref().unwrap_or(&ctx.card.preview);
    let max_lines = if has_title { 1 } else { 2 };
    let budget = url_char_budget(ctx.metrics.card_size, max_lines);
    let formatted_url = middle_ellipsis_url(raw_url, budget, 0.6);
    let url_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(&formatted_url).as_ref()));
    url_lbl.add_css_class("cp-bottom-solid-sub");
    url_lbl.set_xalign(0.0);
    url_lbl.set_wrap(max_lines > 1);
    url_lbl.set_wrap_mode(pango::WrapMode::Char);
    url_lbl.set_lines(max_lines as i32);
    url_lbl.set_ellipsize(pango::EllipsizeMode::None);
    inner_col.append(&url_lbl);

    bottom.append(&inner_col);
    vbox.append(&bottom);
    CardBodyParts {
        widget: vbox.upcast(),
        media_slot: CardMediaSlot::Url { preview_slot },
        anim_paintable,
        loading_spinner: None,
    }
}

fn build_broken_image_fallback() -> gtk4::Box {
    let err_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    err_box.set_hexpand(true);
    err_box.set_vexpand(true);
    err_box.set_halign(gtk4::Align::Center);
    err_box.set_valign(gtk4::Align::Center);
    err_box.append(&icon_image(CrossPasteIcon::BrokenImage, 48));
    err_box
}

fn build_image_info_col(
    card: &PasteCardViewModel,
    cached_image: Option<Option<&CachedCardImage>>,
    callbacks: &CardCallbacks,
) -> Option<gtk4::Box> {
    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    info_col.set_halign(gtk4::Align::Center);
    info_col.set_valign(gtk4::Align::End);
    info_col.set_can_target(false);

    if let Some(folder) = card.external_folder_name.as_deref() {
        let folder_text = (callbacks.translate_arg)("in_folder", "folder", folder);
        let pill = gtk4::Label::new(Some(&folder_text));
        pill.add_css_class("cp-image-info-pill");
        pill.set_ellipsize(pango::EllipsizeMode::End);
        pill.set_max_width_chars(24);
        info_col.append(&pill);
    }

    let pills_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    pills_row.set_halign(gtk4::Align::Center);

    if let Some(path) = card.primary_file_path.as_deref()
        && let Some(fmt) = image_format_label(Path::new(path))
    {
        let pill = gtk4::Label::new(Some(&fmt));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    let dims = cached_image
        .flatten()
        .map(|img| (img.intrinsic_width, img.intrinsic_height))
        .or_else(|| card.image_width.zip(card.image_height));
    if let Some((w, h)) = dims
        && w > 0
        && h > 0
    {
        let pill = gtk4::Label::new(Some(&format!("{w}×{h}")));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    let bytes = cached_image
        .flatten()
        .map(|img| img.file_size_bytes)
        .filter(|&b| b > 0)
        .or_else(|| (card.size_bytes > 0).then_some(card.size_bytes as u64));
    if let Some(b) = bytes {
        let pill = gtk4::Label::new(Some(&format_file_bytes(b)));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    if pills_row.first_child().is_some() {
        info_col.append(&pills_row);
    }
    info_col.first_child().is_some().then_some(info_col)
}

/// 6. IMAGE (`ImageSidePreviewView.kt` + `StaticImageSidePreview.kt` + `AnimatedImageSidePreview.kt`)
fn build_image_body(ctx: &CardRenderContext<'_>, viewport_active: bool) -> CardBodyParts {
    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);
    overlay.set_overflow(gtk4::Overflow::Hidden);

    let media_holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    media_holder.set_hexpand(true);
    media_holder.set_vexpand(true);
    media_holder.set_overflow(gtk4::Overflow::Hidden);

    let mut anim_paintable = None;
    let mut loading_spinner = None;

    match ctx.cached_image {
        Some(Some(cached_img)) if cached_img.first_texture().is_some() => {
            let (picture, paintable) =
                build_smart_image_picture(cached_img.clone(), true, viewport_active);
            media_holder.append(&picture);
            anim_paintable = Some(paintable);
        }
        Some(None) => {
            media_holder.append(&build_broken_image_fallback());
        }
        _ => {
            // Loading spinner while background worker decodes image; only runs while in viewport.
            let spin_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spin_box.set_hexpand(true);
            spin_box.set_vexpand(true);
            spin_box.set_halign(gtk4::Align::Center);
            spin_box.set_valign(gtk4::Align::Center);
            let spinner = gtk4::Spinner::new();
            spinner.set_size_request(36, 36);
            if viewport_active {
                spinner.start();
            }
            spin_box.append(&spinner);
            media_holder.append(&spin_box);
            loading_spinner = Some(spinner);
        }
    }
    overlay.set_child(Some(&media_holder));

    // Multi-image count badge (top-end, 16px margin, Material 3 `error`/`onError`).
    if let Some(count) = ctx.card.file_count
        && let Some(badge_text) = format_count_badge(count)
    {
        let badge = gtk4::Label::new(Some(&badge_text));
        badge.add_css_class("cp-count-badge");
        badge.set_halign(gtk4::Align::End);
        badge.set_valign(gtk4::Align::Start);
        badge.set_margin_top(16);
        badge.set_margin_end(16);
        badge.set_can_target(false);
        overlay.add_overlay(&badge);
    }

    // Bottom centered info pills (`ImageInfoLabels`: optional `in_folder` + format / resolution / size).
    let info_col_holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    info_col_holder.set_halign(gtk4::Align::Center);
    info_col_holder.set_valign(gtk4::Align::End);
    info_col_holder.set_margin_bottom(12);
    info_col_holder.set_can_target(false);
    if let Some(info_col) = build_image_info_col(ctx.card, ctx.cached_image, ctx.callbacks) {
        info_col_holder.append(&info_col);
    }
    overlay.add_overlay(&info_col_holder);

    CardBodyParts {
        widget: overlay.upcast(),
        media_slot: CardMediaSlot::Image {
            media_holder,
            info_col_holder,
        },
        anim_paintable,
        loading_spinner,
    }
}

/// 7. FILE (`FilesSidePreviewView.kt` + `VideoFilePreviewContent.kt` + `FileBottomSolid.kt`)
fn build_file_body(ctx: &CardRenderContext<'_>, viewport_active: bool) -> CardBodyParts {
    let body_holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    body_holder.set_hexpand(true);
    body_holder.set_vexpand(true);
    let (content, anim_paintable) = build_file_body_parts(
        ctx.card,
        ctx.metrics,
        ctx.palette,
        ctx.cached_file_meta,
        ctx.cached_video_thumb,
        ctx.callbacks,
        viewport_active,
    );
    body_holder.append(&content);
    CardBodyParts {
        widget: body_holder.clone().upcast(),
        media_slot: CardMediaSlot::File { body_holder },
        anim_paintable,
        loading_spinner: None,
    }
}

fn build_file_body_parts(
    card: &PasteCardViewModel,
    metrics: SearchWindowMetrics,
    palette: ThemePalette,
    cached_file_meta: Option<&FileCardMeta>,
    cached_video_thumb: Option<Option<&CachedCardImage>>,
    callbacks: &CardCallbacks,
    viewport_active: bool,
) -> (gtk4::Box, Option<SmartImagePaintable>) {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.set_hexpand(true);
    vbox.set_vexpand(true);

    let file_count = card.file_count.unwrap_or(1);
    let is_single_video = cached_file_meta.is_some_and(|meta| meta.is_single_video);

    // Main top box (leaves 60px bottom solid bar).
    let main_overlay = gtk4::Overlay::new();
    main_overlay.set_hexpand(true);
    main_overlay.set_vexpand(true);
    main_overlay.set_overflow(gtk4::Overflow::Hidden);

    let mut anim_paintable = None;
    if is_single_video {
        if let Some(Some(thumb)) = cached_video_thumb
            && thumb.first_texture().is_some()
        {
            let (picture, paintable) =
                build_smart_image_picture(thumb.clone(), false, viewport_active);
            main_overlay.set_child(Some(&picture));
            anim_paintable = Some(paintable);
        } else {
            let icon_holder =
                build_file_icon_widget(card, metrics, palette, cached_file_meta, file_count);
            main_overlay.set_child(Some(&icon_holder));
        }

        // Persistent 60px translucent black circle + white Play_arrow (`VideoFilePreviewContent.kt`).
        let play_circle = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        play_circle.add_css_class("cp-video-play-circle");
        play_circle.set_size_request(60, 60);
        play_circle.set_halign(gtk4::Align::Center);
        play_circle.set_valign(gtk4::Align::Center);
        let play_icon = icon_image(CrossPasteIcon::PlayArrow, 36);
        play_icon.set_hexpand(true);
        play_icon.set_vexpand(true);
        play_circle.append(&play_icon);
        play_circle.set_can_target(false);
        main_overlay.add_overlay(&play_circle);
    } else {
        let icon_holder =
            build_file_icon_widget(card, metrics, palette, cached_file_meta, file_count);
        main_overlay.set_child(Some(&icon_holder));
    }

    if let Some(badge_text) = format_count_badge(file_count) {
        let badge = gtk4::Label::new(Some(&badge_text));
        badge.add_css_class("cp-count-badge");
        badge.set_halign(gtk4::Align::End);
        badge.set_valign(gtk4::Align::Start);
        badge.set_margin_top(16);
        badge.set_margin_end(16);
        badge.set_can_target(false);
        main_overlay.add_overlay(&badge);
    }
    vbox.append(&main_overlay);

    // Bottom solid 60px bar (`FileBottomSolid.kt`).
    let bottom = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bottom.add_css_class("cp-bottom-solid");
    bottom.set_size_request(-1, FILE_BOTTOM_BAR_HEIGHT);
    bottom.set_vexpand(false);
    bottom.set_valign(gtk4::Align::End);

    let inner_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    inner_col.set_valign(gtk4::Align::Center);
    inner_col.set_vexpand(true);

    let in_folder = card
        .external_folder_name
        .as_deref()
        .map(|f| (callbacks.translate_arg)("in_folder", "folder", f));
    let folder_label = (callbacks.translate)("folder");
    let display_info = resolve_file_card_display_info(
        file_count,
        card.primary_file_name.as_deref(),
        card.primary_file_path.as_deref(),
        &card.preview,
        in_folder.as_deref(),
        card.size_bytes,
        cached_file_meta.map(|m| m.is_dir),
        cached_file_meta
            .filter(|m| !m.is_dir && m.file_size_bytes > 0)
            .map(|m| m.file_size_bytes.min(i64::MAX as u64) as i64),
        &folder_label,
    );
    let title = display_info.title;
    let subtitle = display_info.subtitle;

    if let Some(t) = title.as_deref().filter(|s| !s.is_empty()) {
        let title_lbl = gtk4::Label::new(Some(
            sanitize_bounded_gtk_label(t, MAX_GTK_LABEL_DISPLAY_CHARS).as_ref(),
        ));
        title_lbl.add_css_class("cp-bottom-solid-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.set_lines(1);
        inner_col.append(&title_lbl);
    }

    let sub_lbl = gtk4::Label::new(Some(
        sanitize_bounded_gtk_label(&subtitle, MAX_GTK_LABEL_DISPLAY_CHARS).as_ref(),
    ));
    sub_lbl.add_css_class("cp-bottom-solid-sub");
    sub_lbl.set_xalign(0.0);
    let max_lines = if title.is_none() { 2 } else { 1 };
    sub_lbl.set_wrap(max_lines > 1);
    sub_lbl.set_lines(max_lines);
    sub_lbl.set_ellipsize(pango::EllipsizeMode::End);
    inner_col.append(&sub_lbl);

    bottom.append(&inner_col);
    vbox.append(&bottom);
    (vbox, anim_paintable)
}

/// Height of the solid bottom bar on URL and File cards (`FileBottomSolid.kt`).
const FILE_BOTTOM_BAR_HEIGHT: i32 = 60;
/// Safety margin reserved for inner card borders and taller header label metrics at small heights.
const FILE_ICON_VERTICAL_RESERVE: i32 = 16;
/// Vertical offsets used by the multi-file stacked icon (`MultiFileIcon`).
const MULTI_FILE_PRIMARY_MARGIN_TOP: i32 = 6;
const MULTI_FILE_BACK_MARGIN_BOTTOM: i32 = 10;

/// Computes `(primary_px, back_px)` for file preview icons so the icon slot never pushes
/// the 60 px `FileBottomSolid` bar past the bottom of the card even at minimum window height (250 px).
fn file_icon_pixel_sizes(metrics: SearchWindowMetrics, is_multi_file: bool) -> (i32, i32) {
    let available =
        (metrics.card_content_height - FILE_BOTTOM_BAR_HEIGHT - FILE_ICON_VERTICAL_RESERVE).max(24);
    if is_multi_file {
        let primary_px = (available - MULTI_FILE_PRIMARY_MARGIN_TOP).clamp(24, 84);
        let back_px = (available - MULTI_FILE_BACK_MARGIN_BOTTOM).clamp(20, 76);
        (primary_px, back_px)
    } else {
        let primary_px = available.clamp(24, 84);
        (primary_px, 76)
    }
}

fn build_file_icon_widget(
    card: &PasteCardViewModel,
    metrics: SearchWindowMetrics,
    palette: ThemePalette,
    cached_file_meta: Option<&FileCardMeta>,
    file_count: u32,
) -> gtk4::Box {
    let holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    holder.set_hexpand(true);
    holder.set_vexpand(true);
    holder.set_halign(gtk4::Align::Center);
    holder.set_valign(gtk4::Align::Center);

    let is_multi_file = file_count > 1;
    let (primary_px, back_px) = file_icon_pixel_sizes(metrics, is_multi_file);
    let primary_icon = resolve_file_gtk_image(card, palette, cached_file_meta, primary_px);
    if is_multi_file {
        // Multi-file stacked look matching Kotlin `MultiFileIcon`.
        let stack_overlay = gtk4::Overlay::new();
        let back_icon = resolve_file_gtk_image(card, palette, cached_file_meta, back_px);
        back_icon.set_opacity(0.45);
        back_icon.set_margin_start(14);
        back_icon.set_margin_bottom(MULTI_FILE_BACK_MARGIN_BOTTOM);
        stack_overlay.set_child(Some(&back_icon));

        primary_icon.set_margin_end(8);
        primary_icon.set_margin_top(MULTI_FILE_PRIMARY_MARGIN_TOP);
        stack_overlay.add_overlay(&primary_icon);
        holder.append(&stack_overlay);
    } else {
        holder.append(&primary_icon);
    }
    holder
}

fn resolve_file_gtk_image(
    card: &PasteCardViewModel,
    palette: ThemePalette,
    cached_file_meta: Option<&FileCardMeta>,
    pixel_size: i32,
) -> gtk4::Image {
    let is_dir = cached_file_meta.is_some_and(|m| m.is_dir);
    if is_dir {
        let img = icon_image(CrossPasteIcon::Folder, pixel_size);
        let pair = palette.paste_type_icons.for_kind(PasteKind::File);
        apply_inline_css(
            &img,
            &format!(
                "image {{ color: {}; }}",
                ArgbColor::from_u32(pair.color).to_css_rgba()
            ),
        );
        return img;
    }

    if let Some(path) = card.primary_file_path.as_deref() {
        let (mime, _) = gio::content_type_guess(Some(path), &[]);
        let gicon = gio::content_type_get_icon(&mime);
        let img = gtk4::Image::from_gicon(&gicon);
        img.set_pixel_size(pixel_size);
        return img;
    }

    let fallback = icon_image(CrossPasteIcon::Docs, pixel_size);
    let pair = palette.paste_type_icons.for_kind(PasteKind::File);
    apply_inline_css(
        &fallback,
        &format!(
            "image {{ color: {}; }}",
            ArgbColor::from_u32(pair.color).to_css_rgba()
        ),
    );
    fallback
}

// ============================================================================
// Shared Visual Helpers (BottomGradient, Checkerboard, SmartImage Canvas)
// ============================================================================

fn build_bottom_gradient(text: &str, background: ArgbColor) -> gtk4::Box {
    let gradient = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    gradient.set_halign(gtk4::Align::Fill);
    gradient.set_valign(gtk4::Align::End);
    gradient.set_hexpand(true);
    gradient.set_can_target(false);
    apply_inline_css(&gradient, &bottom_gradient_css(background));

    let label = gtk4::Label::new(Some(text));
    label.add_css_class("cp-bottom-gradient-label");
    label.set_halign(gtk4::Align::Center);
    label.set_valign(gtk4::Align::Center);
    label.set_hexpand(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    gradient.append(&label);
    gradient
}

thread_local! {
    /// Pre-rendered 10x10 RGBA tile (two 5x5 `#FFFFFF` / `#E2E2E2` checker cells) uploaded once
    /// to GPU and tiled via `gsk::RepeatNode` in a single draw call instead of 1,200+ Cairo rects.
    static CHECKERBOARD_TILE_TEXTURE: OnceCell<gdk::Texture> = const { OnceCell::new() };
}

fn shared_checkerboard_texture() -> gdk::Texture {
    CHECKERBOARD_TILE_TEXTURE.with(|cell| {
        cell.get_or_init(|| {
            const CELL: usize = 5;
            const TILE: usize = CELL * 2;
            let mut pixels = vec![0u8; TILE * TILE * 4];
            for y in 0..TILE {
                for x in 0..TILE {
                    let is_gray = ((x / CELL) + (y / CELL)) % 2 == 1;
                    let v = if is_gray { 226u8 } else { 255u8 };
                    let idx = (y * TILE + x) * 4;
                    pixels[idx] = v;
                    pixels[idx + 1] = v;
                    pixels[idx + 2] = v;
                    pixels[idx + 3] = 255;
                }
            }
            let bytes = glib::Bytes::from_owned(pixels);
            gdk::MemoryTexture::new(
                TILE as i32,
                TILE as i32,
                gdk::MemoryFormat::R8g8b8a8,
                &bytes,
                TILE * 4,
            )
            .upcast::<gdk::Texture>()
        })
        .clone()
    })
}

fn append_checkerboard_repeat(gtk_snap: &gtk4::Snapshot, width: f64, height: f64) {
    let bounds = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let tile_rect = graphene::Rect::new(0.0, 0.0, 10.0, 10.0);
    let tex = shared_checkerboard_texture();
    let tile_node = gsk::TextureNode::new(&tex, &tile_rect);
    let repeat_node = gsk::RepeatNode::new(&bounds, &tile_node, Some(&tile_rect));
    gtk_snap.append_node(&repeat_node);
}

mod checkerboard_paintable_imp {
    use gtk4::gdk;
    use gtk4::gdk::subclass::prelude::*;
    use gtk4::glib;
    use gtk4::prelude::*;

    #[derive(Default)]
    pub(super) struct CheckerboardPaintable;

    #[glib::object_subclass]
    impl ObjectSubclass for CheckerboardPaintable {
        const NAME: &'static str = "CrossPasteCheckerboardPaintable";
        type Type = super::CheckerboardPaintable;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for CheckerboardPaintable {}

    impl PaintableImpl for CheckerboardPaintable {
        fn flags(&self) -> gdk::PaintableFlags {
            gdk::PaintableFlags::CONTENTS | gdk::PaintableFlags::SIZE
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            if let Some(gtk_snap) = snapshot.downcast_ref::<gtk4::Snapshot>() {
                super::append_checkerboard_repeat(gtk_snap, width, height);
            }
        }
    }
}

glib::wrapper! {
    struct CheckerboardPaintable(ObjectSubclass<checkerboard_paintable_imp::CheckerboardPaintable>)
        @implements gdk::Paintable;
}

impl CheckerboardPaintable {
    fn new() -> Self {
        glib::Object::new()
    }
}

/// 5px `#E2E2E2` / `#FFFFFF` GPU-tiled checkerboard matching Kotlin `TransparentBackground`.
pub(crate) fn build_checkerboard_canvas() -> gtk4::Picture {
    let paintable = CheckerboardPaintable::new();
    let picture = gtk4::Picture::for_paintable(&paintable);
    picture.set_can_shrink(true);
    #[allow(deprecated)]
    picture.set_keep_aspect_ratio(false);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    picture
}

mod smart_image_paintable_imp {
    use std::cell::{Cell, RefCell};

    use gtk4::gdk;
    use gtk4::gdk::subclass::prelude::*;
    use gtk4::glib;
    use gtk4::graphene;
    use gtk4::prelude::*;

    use crate::card_helpers::SmartImageDisplayStrategy;
    use crate::ui::media_cache::CachedCardImage;

    #[derive(Default)]
    pub(super) struct SmartImagePaintable {
        pub(super) cached: RefCell<Option<CachedCardImage>>,
        pub(super) draw_checkerboard: Cell<bool>,
        pub(super) frame_idx: Cell<usize>,
        pub(super) animating: Cell<bool>,
        pub(super) timer: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SmartImagePaintable {
        const NAME: &'static str = "CrossPasteSmartImagePaintable";
        type Type = super::SmartImagePaintable;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for SmartImagePaintable {
        fn dispose(&self) {
            self.animating.set(false);
            if let Some(id) = self.timer.borrow_mut().take() {
                id.remove();
            }
        }
    }

    impl PaintableImpl for SmartImagePaintable {
        fn flags(&self) -> gdk::PaintableFlags {
            gdk::PaintableFlags::SIZE
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let Some(gtk_snap) = snapshot.downcast_ref::<gtk4::Snapshot>() else {
                return;
            };
            let borrowed = self.cached.borrow();
            let Some(cached) = borrowed.as_ref() else {
                return;
            };
            let Some((tex, _)) = cached
                .frames
                .get(self.frame_idx.get())
                .or_else(|| cached.frames.first())
            else {
                return;
            };

            let clip_rect = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
            gtk_snap.push_clip(&clip_rect);
            if self.draw_checkerboard.get() && cached.has_transparency {
                super::append_checkerboard_repeat(gtk_snap, width, height);
            }
            let (dx, dy, dw, dh) = if cached.top_cropped {
                let tw = tex.width().max(1) as f64;
                let th = tex.height().max(1) as f64;
                (0.0, 0.0, width, width * (th / tw))
            } else {
                let iw = if cached.intrinsic_width > 0 {
                    cached.intrinsic_width as f32
                } else {
                    tex.width().max(1) as f32
                };
                let ih = if cached.intrinsic_height > 0 {
                    cached.intrinsic_height as f32
                } else {
                    tex.height().max(1) as f32
                };
                SmartImageDisplayStrategy::default().compute_draw_rect(
                    iw,
                    ih,
                    width as f32,
                    height as f32,
                )
            };
            gtk_snap.append_texture(
                tex,
                &graphene::Rect::new(dx as f32, dy as f32, dw as f32, dh as f32),
            );
            gtk_snap.pop();
        }
    }
}

glib::wrapper! {
    /// Pure-GPU `gdk::Paintable` rendering [`CachedCardImage`] directly from uploaded
    /// `gdk::Texture` frames with `SmartImageDisplayStrategy` alignment, optional GPU-tiled
    /// checkerboard (only for transparent images), and viewport-gated GIF/WebP animation.
    struct SmartImagePaintable(ObjectSubclass<smart_image_paintable_imp::SmartImagePaintable>)
        @implements gdk::Paintable;
}

impl SmartImagePaintable {
    fn new(cached: CachedCardImage, draw_checkerboard: bool) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        *imp.cached.borrow_mut() = Some(cached);
        imp.draw_checkerboard.set(draw_checkerboard);
        obj
    }

    fn set_animating(&self, active: bool) {
        let imp = self.imp();
        imp.animating.set(active);
        if !active {
            if let Some(id) = imp.timer.borrow_mut().take() {
                id.remove();
            }
            return;
        }
        let is_animated = imp
            .cached
            .borrow()
            .as_ref()
            .is_some_and(CachedCardImage::is_animated);
        if !is_animated || imp.timer.borrow().is_some() {
            return;
        }
        self.schedule_next_frame();
    }

    fn schedule_next_frame(&self) {
        let imp = self.imp();
        if !imp.animating.get() {
            return;
        }
        let (frame_count, delay) = {
            let borrowed = imp.cached.borrow();
            let Some(cached) = borrowed.as_ref() else {
                return;
            };
            let count = cached.frames.len();
            if count <= 1 {
                return;
            }
            let delay = cached
                .frames
                .get(imp.frame_idx.get())
                .map(|(_, d)| *d)
                .unwrap_or(Duration::from_millis(100));
            (count, delay)
        };

        let weak = self.downgrade();
        let source = glib::timeout_add_local_once(delay, move || {
            let Some(paintable) = weak.upgrade() else {
                return;
            };
            let imp = paintable.imp();
            imp.timer.borrow_mut().take();
            if !imp.animating.get() {
                return;
            }
            let next = (imp.frame_idx.get() + 1) % frame_count;
            imp.frame_idx.set(next);
            paintable.invalidate_contents();
            paintable.schedule_next_frame();
        });
        *imp.timer.borrow_mut() = Some(source);
    }
}

fn build_smart_image_picture(
    cached: CachedCardImage,
    draw_checkerboard: bool,
    viewport_active: bool,
) -> (gtk4::Picture, SmartImagePaintable) {
    let paintable = SmartImagePaintable::new(cached, draw_checkerboard);
    paintable.set_animating(viewport_active);
    let picture = gtk4::Picture::for_paintable(&paintable);
    picture.set_can_shrink(true);
    #[allow(deprecated)]
    picture.set_keep_aspect_ratio(false);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    let paintable_unmap = paintable.downgrade();
    picture.connect_unmap(move |_| {
        if let Some(p) = paintable_unmap.upgrade() {
            p.set_animating(false);
        }
    });
    (picture, paintable)
}

/// Maximum Unicode scalar values passed to single-line/compact `gtk4::Label` widgets.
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

/// Helper invoked from the single-threaded Xvfb GTK4 test harness in `ui::tests`.
#[cfg(test)]
pub(super) fn assert_xvfb_source_icon_canvas_layout() {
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
pub(super) fn assert_xvfb_card_drag_preview_paintable() {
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

#[cfg(test)]
mod tests {
    use super::*;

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
            min_metrics.card_title_height + multi_slot_h + FILE_BOTTOM_BAR_HEIGHT
                <= inner_card_budget,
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
}
