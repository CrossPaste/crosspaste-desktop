//! Shared card visual helpers: BottomGradient, CheckerboardPaintable, and SmartImagePaintable.

use super::*;
use crate::ui::theme_css::bottom_gradient_css;
use gtk4::graphene;
use gtk4::gsk;
use std::cell::OnceCell;

// ============================================================================
// Shared Visual Helpers (BottomGradient, Checkerboard, SmartImage Canvas)
// ============================================================================

pub(super) fn build_bottom_gradient(text: &str, background: ArgbColor) -> gtk4::Box {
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
    pub struct SmartImagePaintable {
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
    pub struct SmartImagePaintable(ObjectSubclass<smart_image_paintable_imp::SmartImagePaintable>)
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

    pub(super) fn set_animating(&self, active: bool) {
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

pub(super) fn build_smart_image_picture(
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
