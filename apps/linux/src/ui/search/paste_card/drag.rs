//! Card drag-and-drop preview paintable and GDK content provider helpers.

use super::*;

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

pub(crate) fn build_card_drag_preview_paintable(
    widget: &gtk4::Widget,
    preview_width: i32,
    preview_height: i32,
    opacity: f64,
) -> gdk::Paintable {
    let snapshot_paintable = gtk4::WidgetPaintable::new(Some(widget)).current_image();
    CardDragPreviewPaintable::new(snapshot_paintable, preview_width, preview_height, opacity)
        .upcast()
}

/// X11 XDND text MIME targets advertised for dragged plain text.
///
/// GTK4's X11 drag backend (`gdkdrag-x11.c`) advertises only the MIME types directly present on
/// the `GdkContentProvider`, unlike its X11 clipboard path which synthesizes `UTF8_STRING`
/// automatically. Using `ContentProvider::for_value(&str)` causes GTK4 to omit `UTF8_STRING` and
/// serialize `text/plain` with ASCII `\XX` fallback escapes; Chromium on X11 prefers `UTF8_STRING`
/// first and otherwise falls back to `text/plain` (decoded as Latin-1) ahead of
/// `text/plain;charset=utf-8`, producing `\E6\B5\8B...` mojibake for non-ASCII text.
const DRAG_PLAIN_TEXT_MIMES: &[&str] = &["UTF8_STRING", "text/plain;charset=utf-8", "text/plain"];

fn push_plain_text_drag_providers(providers: &mut Vec<gdk::ContentProvider>, text: &str) {
    if text.is_empty() {
        return;
    }
    let bytes = glib::Bytes::from_owned(text.as_bytes().to_vec());
    for &mime in DRAG_PLAIN_TEXT_MIMES {
        providers.push(gdk::ContentProvider::for_bytes(mime, &bytes));
    }
}

pub(super) fn format_url_uri_list(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(format!("{trimmed}\r\n"))
    } else {
        None
    }
}

pub(crate) fn build_drag_content_provider(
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
            push_plain_text_drag_providers(&mut providers, plain);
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
            push_plain_text_drag_providers(&mut providers, plain);
            combine_content_providers(providers)
        }
        PasteKind::Url => {
            let text = detail
                .and_then(|d| d.url.as_deref())
                .filter(|s| !s.is_empty())
                .or_else(|| card.url_raw.as_deref().filter(|s| !s.is_empty()))
                .unwrap_or(&card.preview);
            let mut providers = Vec::new();
            if let Some(uri_list) = format_url_uri_list(text) {
                let bytes = glib::Bytes::from_owned(uri_list.into_bytes());
                providers.push(gdk::ContentProvider::for_bytes("text/uri-list", &bytes));
            }
            push_plain_text_drag_providers(&mut providers, text);
            combine_content_providers(providers)
        }
        _ => {
            let text = detail
                .and_then(|d| d.full_text.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&card.preview);
            let mut providers = Vec::new();
            push_plain_text_drag_providers(&mut providers, text);
            combine_content_providers(providers)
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
