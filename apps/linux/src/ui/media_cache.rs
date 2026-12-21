//! Off-UI-thread media decoding, animated GIF/WebP frame extraction, source icon color
//! extraction, and file metadata / video thumbnail resolution for GTK4 Paste Cards.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use gtk4::gdk;
use gtk4::gdk_pixbuf;
use gtk4::glib;
use gtk4::prelude::*;
use image::AnimationDecoder;
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;

use crate::card_helpers::{SmartImageDisplayStrategy, is_animated_image_path, is_video_file_path};
use crate::color::{ArgbColor, extract_dominant_icon_color_from_rgba};
use crate::source_icon_cropper::{crop_for_side_card, rgba_to_cairo_argb32};

/// Minimum animation frame duration (`20 ms`) matching Kotlin `SkiaAnimatedImageView` / macOS / Windows.
pub const MIN_ANIMATION_FRAME_MS: u64 = 20;
/// Maximum animated frames decoded per card to bound memory usage.
const MAX_ANIMATED_FRAMES: usize = 120;
/// Maximum total decoded thumbnail bytes retained for a single animated image (16 MiB).
const MAX_ANIMATED_DECODED_BYTES: usize = 16 * 1024 * 1024;
/// Maximum pixel dimension allowed for off-thread decoded card images (unified 2048 px cap).
const MAX_DECODE_DIM: u32 = crosspaste_ui_core::SMART_IMAGE_CARD_DECODE_MAX_CAP;
/// Minimum target edge (`64 px`) when clamping card image decode targets.
const MIN_DECODE_DIM: u32 = crosspaste_ui_core::SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX;
/// Maximum inactive image entries retained in the card image cache.
const MAX_INACTIVE_CACHE: usize = 32;
/// Maximum total decoded pixel bytes retained across card images (24 MiB).
const MAX_IMAGE_CACHE_BYTES: usize = 24 * 1024 * 1024;
/// Maximum cropped source app icon entries retained in the dedicated source-icon cache
/// (isolated from thumbnail eviction, matching macOS `ImageCache` and Windows `CardImageCache`).
const MAX_SOURCE_ICON_CACHE: usize = 128;
/// Maximum cached file metadata / video thumbnail resolution records.
const MAX_FILE_META_CACHE: usize = 256;

/// Decoded RGBA image frame ready to upload to a `gdk::MemoryTexture` on the GTK main thread.
#[derive(Clone)]
pub struct DecodedRgbaFrame {
    pub width: i32,
    pub height: i32,
    pub rowstride: usize,
    pub pixels: Vec<u8>,
    pub delay: Duration,
}

/// Decoded static or animated image payload.
pub struct DecodedCardImage {
    pub intrinsic_width: u32,
    pub intrinsic_height: u32,
    pub file_size_bytes: u64,
    pub has_transparency: bool,
    /// True when a tall `FillWidth` screenshot was pre-cropped to its visible top slice during
    /// decode so `SmartImagePaintable` renders the slice at its actual aspect ratio (top-aligned,
    /// full-width) instead of stretching it to the full `intrinsic_height`.
    pub top_cropped: bool,
    pub frames: Vec<DecodedRgbaFrame>,
}

/// Uploaded GPU-ready static or animated image cached on the GTK main thread.
#[derive(Clone)]
pub struct CachedCardImage {
    pub intrinsic_width: u32,
    pub intrinsic_height: u32,
    pub file_size_bytes: u64,
    pub has_transparency: bool,
    pub top_cropped: bool,
    pub estimated_bytes: usize,
    pub frames: Vec<(gdk::Texture, Duration)>,
}

impl CachedCardImage {
    pub fn first_texture(&self) -> Option<&gdk::Texture> {
        self.frames.first().map(|(t, _)| t)
    }

    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
}

/// Cached cropped source app icon surface + extracted dominant header color.
#[derive(Clone)]
pub struct CachedSourceIcon {
    pub surface: Option<gtk4::cairo::ImageSurface>,
    pub width: i32,
    pub height: i32,
    pub dominant_color: Option<ArgbColor>,
}

#[derive(Clone)]
struct CachedSourceIconSurface {
    surface: gtk4::cairo::ImageSurface,
    width: i32,
    height: i32,
}

/// Off-thread decoded source app icon payload.
pub struct DecodedSourceIcon {
    pub frame: Option<DecodedRgbaFrame>,
    pub dominant_color: Option<ArgbColor>,
}

/// Off-thread probed file metadata for File cards (`FilesSidePreviewView.kt`).
#[derive(Debug, Clone)]
pub struct FileCardMeta {
    pub is_dir: bool,
    pub is_single_video: bool,
    pub file_size_bytes: u64,
    pub video_thumb_path: Option<String>,
}

/// Request sent to the background media worker pool.
pub enum MediaRequest {
    CardImage {
        path: String,
        target_w: u32,
        target_h: u32,
        allow_animation: bool,
    },
    SourceIcon {
        path: String,
        request_size_px: u32,
    },
    FileMeta {
        paste_id: i64,
        primary_path: String,
        file_count: u32,
    },
    VideoThumb {
        paste_id: i64,
        video_path: String,
    },
}

/// Completed result delivered back onto the GTK main thread.
pub enum MediaResult {
    CardImage {
        path: String,
        target_w: u32,
        target_h: u32,
        decoded: Option<DecodedCardImage>,
    },
    SourceIcon {
        path: String,
        request_size_px: u32,
        decoded: DecodedSourceIcon,
    },
    FileMeta {
        paste_id: i64,
        meta: FileCardMeta,
    },
    VideoThumb {
        paste_id: i64,
        video_thumb_path: Option<String>,
    },
}

struct QueuedMediaRequest {
    generation: u64,
    req: MediaRequest,
}

/// Two-lane background media worker:
/// - `fast_tx` handles lightweight source icons, static thumbnails, and `stat`-only file metadata.
/// - `slow_tx` handles animated GIF/WebP multi-frame decodes and `ffmpeg`/`ffmpegthumbnailer`
///   video thumbnail extraction so slow media never head-of-line blocks fast icons/images.
///
/// Supports O(1) generation-based cancellation so stale queued requests are skipped immediately
/// when the Search Window hides or resets.
pub struct MediaWorker {
    fast_tx: mpsc::Sender<QueuedMediaRequest>,
    slow_tx: mpsc::Sender<QueuedMediaRequest>,
    generation: Arc<AtomicU64>,
}

impl MediaWorker {
    pub fn spawn<F>(on_result: F) -> Self
    where
        F: Fn(MediaResult) + Send + Sync + 'static,
    {
        let on_result = Arc::new(on_result);
        let generation = Arc::new(AtomicU64::new(1));
        let (fast_tx, fast_rx) = mpsc::channel::<QueuedMediaRequest>();
        let (slow_tx, slow_rx) = mpsc::channel::<QueuedMediaRequest>();

        Self::spawn_lane(
            "crosspaste-media-fast",
            fast_rx,
            generation.clone(),
            on_result.clone(),
        );
        Self::spawn_lane(
            "crosspaste-media-slow",
            slow_rx,
            generation.clone(),
            on_result,
        );

        Self {
            fast_tx,
            slow_tx,
            generation,
        }
    }

    /// Invalidates all previously queued requests so worker lanes skip stale work immediately.
    pub fn bump_generation(&self) -> u64 {
        self.generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    fn spawn_lane<F>(
        name: &str,
        rx: mpsc::Receiver<QueuedMediaRequest>,
        generation: Arc<AtomicU64>,
        on_result: Arc<F>,
    ) where
        F: Fn(MediaResult) + Send + Sync + 'static,
    {
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                while let Ok(queued) = rx.recv() {
                    if queued.generation != generation.load(Ordering::Acquire) {
                        continue;
                    }
                    let result = match queued.req {
                        MediaRequest::CardImage {
                            path,
                            target_w,
                            target_h,
                            allow_animation,
                        } => {
                            let decoded = decode_card_image(
                                Path::new(&path),
                                target_w,
                                target_h,
                                allow_animation,
                            );
                            MediaResult::CardImage {
                                path,
                                target_w,
                                target_h,
                                decoded,
                            }
                        }
                        MediaRequest::SourceIcon {
                            path,
                            request_size_px,
                        } => {
                            let decoded = decode_source_icon(Path::new(&path), request_size_px);
                            MediaResult::SourceIcon {
                                path,
                                request_size_px,
                                decoded,
                            }
                        }
                        MediaRequest::FileMeta {
                            paste_id,
                            primary_path,
                            file_count,
                        } => {
                            let meta = probe_file_meta_fast(Path::new(&primary_path), file_count);
                            MediaResult::FileMeta { paste_id, meta }
                        }
                        MediaRequest::VideoThumb {
                            paste_id,
                            video_path,
                        } => {
                            let video_thumb_path =
                                generate_video_thumbnail_if_supported(Path::new(&video_path));
                            MediaResult::VideoThumb {
                                paste_id,
                                video_thumb_path,
                            }
                        }
                    };
                    if queued.generation != generation.load(Ordering::Acquire) {
                        continue;
                    }
                    on_result(result);
                }
            })
            .expect("failed to spawn CrossPaste media worker thread");
    }

    pub fn request(&self, req: MediaRequest) {
        let is_slow = match &req {
            MediaRequest::VideoThumb { .. } => true,
            MediaRequest::CardImage {
                path,
                allow_animation,
                ..
            } => *allow_animation && is_animated_image_path(Path::new(path)),
            MediaRequest::SourceIcon { .. } | MediaRequest::FileMeta { .. } => false,
        };
        let queued = QueuedMediaRequest {
            generation: self.generation.load(Ordering::Acquire),
            req,
        };
        if is_slow {
            let _ = self.slow_tx.send(queued);
        } else {
            let _ = self.fast_tx.send(queued);
        }
    }
}

/// Main-thread media cache storing uploaded textures, extracted colors, and file metadata
/// with deterministic byte & entry budgets.
pub struct MediaCache {
    images: HashMap<(String, u32, u32), Option<CachedCardImage>>,
    image_order: VecDeque<(String, u32, u32)>,
    images_in_flight: HashSet<(String, u32, u32)>,
    active_image_keys: HashSet<(String, u32, u32)>,
    total_image_bytes: usize,
    max_image_bytes: usize,

    source_icons: HashMap<(String, u32), Option<CachedSourceIconSurface>>,
    source_icon_order: VecDeque<(String, u32)>,
    source_icons_in_flight: HashSet<(String, u32)>,
    active_source_icon_keys: HashSet<(String, u32)>,
    source_icon_colors: HashMap<String, Option<ArgbColor>>,
    source_icon_color_order: VecDeque<String>,
    active_source_icon_paths: HashSet<String>,

    file_meta: HashMap<i64, FileCardMeta>,
    file_meta_order: VecDeque<i64>,
    file_meta_in_flight: HashSet<i64>,
    video_thumb_in_flight: HashSet<i64>,
    video_thumb_resolved: HashSet<i64>,
}

impl Default for MediaCache {
    fn default() -> Self {
        Self::with_image_byte_budget(MAX_IMAGE_CACHE_BYTES)
    }
}

impl MediaCache {
    pub fn with_image_byte_budget(max_image_bytes: usize) -> Self {
        Self {
            images: HashMap::new(),
            image_order: VecDeque::new(),
            images_in_flight: HashSet::new(),
            active_image_keys: HashSet::new(),
            total_image_bytes: 0,
            max_image_bytes,
            source_icons: HashMap::new(),
            source_icon_order: VecDeque::new(),
            source_icons_in_flight: HashSet::new(),
            active_source_icon_keys: HashSet::new(),
            source_icon_colors: HashMap::new(),
            source_icon_color_order: VecDeque::new(),
            active_source_icon_paths: HashSet::new(),
            file_meta: HashMap::new(),
            file_meta_order: VecDeque::new(),
            file_meta_in_flight: HashSet::new(),
            video_thumb_in_flight: HashSet::new(),
            video_thumb_resolved: HashSet::new(),
        }
    }

    /// Drops all cached textures, Cairo surfaces, file metadata, and in-flight trackers when
    /// the Search Window hides so resident GPU/RAM usage drops immediately.
    pub fn clear_transient(&mut self) {
        self.images.clear();
        self.images.shrink_to_fit();
        self.image_order.clear();
        self.image_order.shrink_to_fit();
        self.images_in_flight.clear();
        self.active_image_keys.clear();
        self.total_image_bytes = 0;

        self.source_icons.clear();
        self.source_icons.shrink_to_fit();
        self.source_icon_order.clear();
        self.source_icon_order.shrink_to_fit();
        self.source_icons_in_flight.clear();
        self.active_source_icon_keys.clear();
        self.source_icon_colors.clear();
        self.source_icon_colors.shrink_to_fit();
        self.source_icon_color_order.clear();
        self.source_icon_color_order.shrink_to_fit();
        self.active_source_icon_paths.clear();

        self.file_meta.clear();
        self.file_meta.shrink_to_fit();
        self.file_meta_order.clear();
        self.file_meta_order.shrink_to_fit();
        self.file_meta_in_flight.clear();
        self.video_thumb_in_flight.clear();
        self.video_thumb_resolved.clear();
    }

    pub fn total_image_bytes(&self) -> usize {
        self.total_image_bytes
    }

    pub fn set_active_image_keys(&mut self, keys: HashSet<(String, u32, u32)>) {
        self.active_image_keys = keys;
        self.evict_inactive_images();
    }

    /// Looks up a card image by exact `(path, target_w, target_h)` key without falling back to
    /// other scale/size entries.
    pub fn get_image_exact(
        &self,
        path: &str,
        target_w: u32,
        target_h: u32,
    ) -> Option<Option<&CachedCardImage>> {
        self.images
            .get(&(path.to_owned(), target_w, target_h))
            .map(|opt| opt.as_ref())
    }

    /// Looks up a card image for `(path, target_w, target_h)`, falling back smoothly to the
    /// closest cached non-empty variant for `path` while a new display scale or size decodes.
    pub fn get_image(
        &self,
        path: &str,
        target_w: u32,
        target_h: u32,
    ) -> Option<Option<&CachedCardImage>> {
        if let Some(exact) = self.get_image_exact(path, target_w, target_h) {
            return Some(exact);
        }
        self.images
            .iter()
            .filter_map(|((cached_path, cached_w, cached_h), entry)| {
                if cached_path == path {
                    entry.as_ref().map(|img| {
                        let diff = cached_w
                            .abs_diff(target_w)
                            .saturating_add(cached_h.abs_diff(target_h));
                        (diff, img)
                    })
                } else {
                    None
                }
            })
            .min_by_key(|(diff, _)| *diff)
            .map(|(_, img)| Some(img))
    }

    /// Returns the highest-resolution cached card image for `path` (used as an initial detail
    /// preview before the full uncropped decode completes).
    pub fn get_best_image_for_path(&self, path: &str) -> Option<&CachedCardImage> {
        self.images
            .iter()
            .filter_map(|((cached_path, cached_w, cached_h), entry)| {
                if cached_path == path {
                    entry
                        .as_ref()
                        .map(|img| (u64::from(*cached_w) * u64::from(*cached_h), img))
                } else {
                    None
                }
            })
            .max_by_key(|(area, _)| *area)
            .map(|(_, img)| img)
    }

    pub fn mark_image_in_flight(&mut self, path: &str, target_w: u32, target_h: u32) -> bool {
        let key = (path.to_owned(), target_w, target_h);
        if self.images.contains_key(&key) {
            return false;
        }
        self.images_in_flight.insert(key)
    }

    pub fn insert_decoded_image(
        &mut self,
        path: String,
        target_w: u32,
        target_h: u32,
        decoded: Option<DecodedCardImage>,
    ) {
        let key = (path, target_w, target_h);
        self.images_in_flight.remove(&key);
        let cached = decoded.map(|img| {
            let mut estimated_bytes = 0usize;
            let frames = img
                .frames
                .into_iter()
                .map(|frame| {
                    estimated_bytes = estimated_bytes.saturating_add(frame.pixels.len());
                    let delay = frame.delay;
                    (frame_to_texture(frame), delay)
                })
                .collect();
            CachedCardImage {
                intrinsic_width: img.intrinsic_width,
                intrinsic_height: img.intrinsic_height,
                file_size_bytes: img.file_size_bytes,
                has_transparency: img.has_transparency,
                top_cropped: img.top_cropped,
                estimated_bytes,
                frames,
            }
        });
        let new_bytes = cached.as_ref().map_or(0, |c| c.estimated_bytes);
        let is_active = self.active_image_keys.contains(&key);
        let prev_bytes = self
            .images
            .get(&key)
            .and_then(|opt| opt.as_ref())
            .map_or(0, |c| c.estimated_bytes);

        if !is_active && new_bytes > 0 {
            let projected_without_prev = self.total_image_bytes.saturating_sub(prev_bytes);
            if projected_without_prev.saturating_add(new_bytes) > self.max_image_bytes {
                let net_incoming = new_bytes.saturating_sub(prev_bytes);
                self.evict_inactive_images_for_headroom(net_incoming, Some(&key));
                let after_evict = self.total_image_bytes.saturating_sub(prev_bytes);
                if after_evict.saturating_add(new_bytes) > self.max_image_bytes {
                    if let Some(removed) = self.images.remove(&key) {
                        let removed_bytes = removed.as_ref().map_or(0, |c| c.estimated_bytes);
                        self.total_image_bytes =
                            self.total_image_bytes.saturating_sub(removed_bytes);
                        self.image_order.retain(|k| k != &key);
                    }
                    return;
                }
            }
        }

        if let Some(prev) = self.images.insert(key.clone(), cached) {
            let prev_bytes = prev.as_ref().map_or(0, |c| c.estimated_bytes);
            self.total_image_bytes = self.total_image_bytes.saturating_sub(prev_bytes);
            self.image_order.retain(|k| k != &key);
        }
        self.total_image_bytes = self.total_image_bytes.saturating_add(new_bytes);
        self.image_order.push_back(key);
        self.evict_inactive_images();
    }

    pub fn set_active_source_icons(
        &mut self,
        active_keys: HashSet<(String, u32)>,
        active_paths: HashSet<String>,
    ) {
        self.active_source_icon_keys = active_keys;
        self.active_source_icon_paths = active_paths;
        self.evict_inactive_source_icons();
        self.evict_inactive_source_icon_colors();
    }

    pub fn get_source_icon(&self, path: &str, request_size_px: u32) -> Option<CachedSourceIcon> {
        let dominant_color = self.source_icon_colors.get(path).copied().flatten();
        let exact_key = (path.to_owned(), request_size_px);
        if let Some(entry) = self.source_icons.get(&exact_key) {
            return Some(match entry {
                Some(icon) => CachedSourceIcon {
                    surface: Some(icon.surface.clone()),
                    width: icon.width,
                    height: icon.height,
                    dominant_color,
                },
                None => CachedSourceIcon {
                    surface: None,
                    width: 0,
                    height: 0,
                    dominant_color,
                },
            });
        }

        // Smooth transition across window resize / DPI changes: reuse the closest cached cropped
        // size for the same icon path while the new `request_size_px` decodes asynchronously.
        let fallback_icon = self
            .source_icons
            .iter()
            .filter_map(|((cached_path, cached_size), entry)| {
                if cached_path == path {
                    entry
                        .as_ref()
                        .map(|icon| (cached_size.abs_diff(request_size_px), icon))
                } else {
                    None
                }
            })
            .min_by_key(|(diff, _)| *diff)
            .map(|(_, icon)| icon);

        if let Some(icon) = fallback_icon {
            return Some(CachedSourceIcon {
                surface: Some(icon.surface.clone()),
                width: icon.width,
                height: icon.height,
                dominant_color,
            });
        }

        dominant_color.map(|color| CachedSourceIcon {
            surface: None,
            width: 0,
            height: 0,
            dominant_color: Some(color),
        })
    }

    pub fn mark_source_icon_in_flight(&mut self, path: &str, request_size_px: u32) -> bool {
        let key = (path.to_owned(), request_size_px);
        if self.source_icons.contains_key(&key) {
            return false;
        }
        self.source_icons_in_flight.insert(key)
    }

    pub fn insert_decoded_source_icon(
        &mut self,
        path: String,
        request_size_px: u32,
        decoded: DecodedSourceIcon,
    ) {
        let key = (path.clone(), request_size_px);
        self.source_icons_in_flight.remove(&key);

        if decoded.dominant_color.is_some() || !self.source_icon_colors.contains_key(&path) {
            let is_new_color = !self.source_icon_colors.contains_key(&path);
            self.source_icon_colors
                .insert(path.clone(), decoded.dominant_color);
            if is_new_color {
                self.source_icon_color_order.push_back(path);
            }
            self.evict_inactive_source_icon_colors();
        }

        let cached_surface = decoded.frame.and_then(frame_to_cairo_surface);
        let is_new = !self.source_icons.contains_key(&key);
        self.source_icons.insert(key.clone(), cached_surface);
        if is_new {
            self.source_icon_order.push_back(key);
        }
        self.evict_inactive_source_icons();
    }

    pub fn get_file_meta(&self, paste_id: i64) -> Option<&FileCardMeta> {
        self.file_meta.get(&paste_id)
    }

    pub fn mark_file_meta_in_flight(&mut self, paste_id: i64) -> bool {
        if self.file_meta.contains_key(&paste_id) {
            return false;
        }
        self.file_meta_in_flight.insert(paste_id)
    }

    pub fn insert_file_meta(&mut self, paste_id: i64, meta: FileCardMeta) {
        self.file_meta_in_flight.remove(&paste_id);
        if meta.video_thumb_path.is_some() || !meta.is_single_video {
            self.video_thumb_resolved.insert(paste_id);
        }
        let is_new = !self.file_meta.contains_key(&paste_id);
        self.file_meta.insert(paste_id, meta);
        if is_new {
            self.file_meta_order.push_back(paste_id);
        }
        while self.file_meta.len() > MAX_FILE_META_CACHE {
            let Some(oldest) = self.file_meta_order.pop_front() else {
                break;
            };
            self.file_meta.remove(&oldest);
            self.video_thumb_resolved.remove(&oldest);
        }
    }

    pub fn mark_video_thumb_in_flight(&mut self, paste_id: i64) -> bool {
        if self.video_thumb_resolved.contains(&paste_id) {
            return false;
        }
        self.video_thumb_in_flight.insert(paste_id)
    }

    pub fn insert_video_thumb(&mut self, paste_id: i64, thumb_path: Option<String>) {
        self.video_thumb_in_flight.remove(&paste_id);
        self.video_thumb_resolved.insert(paste_id);
        if let Some(meta) = self.file_meta.get_mut(&paste_id) {
            meta.video_thumb_path = thumb_path;
        }
    }

    fn evict_inactive_images(&mut self) {
        self.evict_inactive_images_for_headroom(0, None);
    }

    fn evict_inactive_images_for_headroom(
        &mut self,
        incoming_bytes: usize,
        exclude_key: Option<&(String, u32, u32)>,
    ) {
        let mut inactive = self
            .images
            .keys()
            .filter(|k| !self.active_image_keys.contains(*k))
            .count();
        if inactive == 0
            || (inactive <= MAX_INACTIVE_CACHE
                && self.total_image_bytes.saturating_add(incoming_bytes) <= self.max_image_bytes)
        {
            return;
        }
        let mut retained = VecDeque::with_capacity(self.image_order.len());
        while let Some(key) = self.image_order.pop_front() {
            let over_budget = inactive > MAX_INACTIVE_CACHE
                || self.total_image_bytes.saturating_add(incoming_bytes) > self.max_image_bytes;
            let can_evict =
                !self.active_image_keys.contains(&key) && exclude_key.is_none_or(|ex| ex != &key);
            if over_budget && can_evict {
                if let Some(removed) = self.images.remove(&key) {
                    let removed_bytes = removed.as_ref().map_or(0, |c| c.estimated_bytes);
                    self.total_image_bytes = self.total_image_bytes.saturating_sub(removed_bytes);
                    inactive -= 1;
                }
            } else if self.images.contains_key(&key) {
                retained.push_back(key);
            }
        }
        self.image_order = retained;
    }

    fn evict_inactive_source_icons(&mut self) {
        let mut inactive = self
            .source_icons
            .keys()
            .filter(|k| !self.active_source_icon_keys.contains(*k))
            .count();
        if inactive <= MAX_SOURCE_ICON_CACHE {
            return;
        }
        let mut retained = VecDeque::with_capacity(self.source_icon_order.len());
        while let Some(key) = self.source_icon_order.pop_front() {
            if inactive > MAX_SOURCE_ICON_CACHE && !self.active_source_icon_keys.contains(&key) {
                if self.source_icons.remove(&key).is_some() {
                    inactive -= 1;
                }
            } else if self.source_icons.contains_key(&key) {
                retained.push_back(key);
            }
        }
        self.source_icon_order = retained;
    }

    fn evict_inactive_source_icon_colors(&mut self) {
        let mut inactive = self
            .source_icon_colors
            .keys()
            .filter(|k| !self.active_source_icon_paths.contains(k.as_str()))
            .count();
        if inactive <= MAX_SOURCE_ICON_CACHE {
            return;
        }
        let mut retained = VecDeque::with_capacity(self.source_icon_color_order.len());
        while let Some(key) = self.source_icon_color_order.pop_front() {
            if inactive > MAX_SOURCE_ICON_CACHE
                && !self.active_source_icon_paths.contains(key.as_str())
            {
                if self.source_icon_colors.remove(&key).is_some() {
                    inactive -= 1;
                }
            } else if self.source_icon_colors.contains_key(&key) {
                retained.push_back(key);
            }
        }
        self.source_icon_color_order = retained;
    }
}

fn frame_to_cairo_surface(frame: DecodedRgbaFrame) -> Option<CachedSourceIconSurface> {
    if frame.width <= 0 || frame.height <= 0 {
        return None;
    }
    let width = frame.width as u32;
    let height = frame.height as u32;
    let stride = gtk4::cairo::Format::ARgb32.stride_for_width(width).ok()? as usize;
    let argb32 = rgba_to_cairo_argb32(&frame.pixels, width, height, stride);
    let surface = gtk4::cairo::ImageSurface::create_for_data(
        argb32,
        gtk4::cairo::Format::ARgb32,
        frame.width,
        frame.height,
        stride as i32,
    )
    .ok()?;
    Some(CachedSourceIconSurface {
        surface,
        width: frame.width,
        height: frame.height,
    })
}

pub(crate) fn frame_to_texture(frame: DecodedRgbaFrame) -> gdk::Texture {
    let bytes = glib::Bytes::from_owned(frame.pixels);
    gdk::MemoryTexture::new(
        frame.width,
        frame.height,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        frame.rowstride,
    )
    .upcast::<gdk::Texture>()
}

pub(crate) fn decode_card_image(
    path: &Path,
    target_w: u32,
    target_h: u32,
    allow_animation: bool,
) -> Option<DecodedCardImage> {
    decode_card_image_inner(path, target_w, target_h, allow_animation, true)
}

pub(crate) fn decode_card_image_uncropped(
    path: &Path,
    target_w: u32,
    target_h: u32,
    allow_animation: bool,
) -> Option<DecodedCardImage> {
    decode_card_image_inner(path, target_w, target_h, allow_animation, false)
}

fn decode_card_image_inner(
    path: &Path,
    target_w: u32,
    target_h: u32,
    allow_animation: bool,
    crop_tall_top: bool,
) -> Option<DecodedCardImage> {
    if !path.is_file() {
        return None;
    }
    let file_size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    // SVG fallback via gdk_pixbuf (which supports librsvg when installed).
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    {
        return decode_via_pixbuf(path, target_w, target_h, file_size_bytes);
    }

    // Animated GIF / WebP support.
    if allow_animation
        && is_animated_image_path(path)
        && let Some(animated) = decode_animated_frames(path, target_w, target_h, file_size_bytes)
    {
        return Some(animated);
    }

    // Static decode with image crate (PNG, JPEG, GIF, BMP, TIFF, WebP).
    if let Ok(reader) = image::ImageReader::open(path).and_then(|r| r.with_guessed_format())
        && let Ok(mut decoder) = reader.into_decoder()
    {
        use image::ImageDecoder;
        let orientation = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        if let Ok(mut img) = image::DynamicImage::from_decoder(decoder) {
            img.apply_orientation(orientation);
            let intrinsic_width = img.width();
            let intrinsic_height = img.height();
            let clamped_target_w = target_w.clamp(MIN_DECODE_DIM, MAX_DECODE_DIM);
            let clamped_target_h = target_h.clamp(MIN_DECODE_DIM, MAX_DECODE_DIM);
            let core_strategy = crosspaste_ui_core::SmartImageDisplayStrategy::default();
            // Cap tall FillWidth screenshots to their visible top slice using the shared Core plan
            // so a 1000x12000 long screenshot decodes only the visible top band instead of a
            // multi-megapixel texture, while preserving centered cropping for ordinary images.
            let slice_plan = if crop_tall_top {
                core_strategy.compute_long_screenshot_top_slice_plan(
                    intrinsic_width,
                    intrinsic_height,
                    intrinsic_width,
                    intrinsic_height,
                    true, // EXIF orientation already applied to `img` above.
                    clamped_target_w,
                    clamped_target_h,
                    MAX_DECODE_DIM,
                    u32::MAX,
                )
            } else {
                None
            };
            let (resized, top_cropped) = if let Some(plan) = slice_plan {
                let crop_src_h = (((f64::from(intrinsic_height) * f64::from(plan.slice_height))
                    / f64::from(plan.scaled_height))
                .ceil() as u32)
                    .clamp(1, intrinsic_height);
                let cropped = img.crop_imm(0, 0, intrinsic_width, crop_src_h);
                let scaled = if plan.needs_scaling
                    || plan.slice_width != cropped.width()
                    || plan.slice_height != cropped.height()
                {
                    cropped.resize_exact(
                        plan.slice_width.max(1),
                        plan.slice_height.max(1),
                        FilterType::Triangle,
                    )
                } else {
                    cropped
                };
                (scaled, true)
            } else {
                let (req_w, req_h) = core_strategy.compute_bounded_decode_size(
                    f64::from(intrinsic_width),
                    f64::from(intrinsic_height),
                    f64::from(clamped_target_w),
                    f64::from(clamped_target_h),
                );
                // Enforce MAX_DECODE_DIM even on uncropped tall images (e.g. detail dialog).
                let (req_w, req_h) = if req_w > MAX_DECODE_DIM || req_h > MAX_DECODE_DIM {
                    let scale = f64::from(MAX_DECODE_DIM) / f64::from(req_w.max(req_h));
                    (
                        (f64::from(req_w) * scale).round().max(1.0) as u32,
                        (f64::from(req_h) * scale).round().max(1.0) as u32,
                    )
                } else {
                    (req_w, req_h)
                };
                if req_w < intrinsic_width || req_h < intrinsic_height {
                    (
                        img.resize_exact(req_w.max(1), req_h.max(1), FilterType::Triangle),
                        false,
                    )
                } else {
                    (img, false)
                }
            };
            let rgba = resized.to_rgba8();
            let (w, h) = rgba.dimensions();
            let pixels = rgba.into_raw();
            let has_transparency = rgba_has_transparency(&pixels);
            return Some(DecodedCardImage {
                intrinsic_width,
                intrinsic_height,
                file_size_bytes,
                has_transparency,
                top_cropped,
                frames: vec![DecodedRgbaFrame {
                    width: w as i32,
                    height: h as i32,
                    rowstride: (w as usize) * 4,
                    pixels,
                    delay: Duration::from_millis(100),
                }],
            });
        }
    }

    // Fallback to gdk_pixbuf for other system-supported formats.
    decode_via_pixbuf(path, target_w, target_h, file_size_bytes)
}

fn decode_animated_frames(
    path: &Path,
    target_w: u32,
    target_h: u32,
    file_size_bytes: u64,
) -> Option<DecodedCardImage> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    match ext.as_str() {
        "gif" => {
            let decoder = GifDecoder::new(reader).ok()?;
            stream_scale_animated_frames(
                decoder.into_frames(),
                target_w,
                target_h,
                file_size_bytes,
                MAX_ANIMATED_DECODED_BYTES,
            )
        }
        "webp" => {
            let decoder = WebPDecoder::new(reader).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            stream_scale_animated_frames(
                decoder.into_frames(),
                target_w,
                target_h,
                file_size_bytes,
                MAX_ANIMATED_DECODED_BYTES,
            )
        }
        _ => None,
    }
}

/// Streams animation frames one at a time, immediately downscaling and dropping each full-size
/// frame before decoding the next, and falls back to static first-frame decoding (`None`) when
/// scaled frames exceed `max_total_bytes` or only a single frame is present.
fn stream_scale_animated_frames<I>(
    iter: I,
    target_w: u32,
    target_h: u32,
    file_size_bytes: u64,
    max_total_bytes: usize,
) -> Option<DecodedCardImage>
where
    I: IntoIterator<Item = image::ImageResult<image::Frame>>,
{
    let mut frames: Vec<DecodedRgbaFrame> = Vec::new();
    let mut intrinsic_dims: Option<(u32, u32)> = None;
    let mut target_dims: Option<(u32, u32)> = None;
    let mut total_bytes = 0usize;
    let mut has_transparency = false;

    for frame_res in iter.into_iter().take(MAX_ANIMATED_FRAMES) {
        let Ok(frame) = frame_res else {
            continue;
        };
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay_ms = if denom == 0 {
            100
        } else {
            u64::from(numer) / u64::from(denom)
        };
        let delay = Duration::from_millis(delay_ms.max(MIN_ANIMATION_FRAME_MS));
        let buf = frame.into_buffer();
        let (iw, ih) = *intrinsic_dims.get_or_insert_with(|| (buf.width(), buf.height()));
        let (req_w, req_h) = *target_dims.get_or_insert_with(|| {
            SmartImageDisplayStrategy::default().compute_request_size(
                iw as f32,
                ih as f32,
                target_w.clamp(MIN_DECODE_DIM, MAX_DECODE_DIM) as f32,
                target_h.clamp(MIN_DECODE_DIM, MAX_DECODE_DIM) as f32,
            )
        });

        let rgba = if req_w < buf.width() || req_h < buf.height() {
            image::DynamicImage::ImageRgba8(buf)
                .resize_exact(req_w.max(1), req_h.max(1), FilterType::Triangle)
                .to_rgba8()
        } else {
            buf
        };
        let (w, h) = rgba.dimensions();
        let pixels = rgba.into_raw();
        if !has_transparency && rgba_has_transparency(&pixels) {
            has_transparency = true;
        }
        total_bytes = total_bytes.saturating_add(pixels.len());
        if total_bytes > max_total_bytes {
            // Fall back to static first-frame decoding when animation exceeds memory budget.
            return None;
        }
        frames.push(DecodedRgbaFrame {
            width: w as i32,
            height: h as i32,
            rowstride: (w as usize) * 4,
            pixels,
            delay,
        });
    }

    if frames.len() <= 1 {
        return None;
    }

    let (intrinsic_width, intrinsic_height) = intrinsic_dims?;
    Some(DecodedCardImage {
        intrinsic_width,
        intrinsic_height,
        file_size_bytes,
        has_transparency,
        top_cropped: false,
        frames,
    })
}

fn decode_via_pixbuf(
    path: &Path,
    target_w: u32,
    target_h: u32,
    file_size_bytes: u64,
) -> Option<DecodedCardImage> {
    let pixbuf = gdk_pixbuf::Pixbuf::from_file_at_scale(
        path,
        target_w.clamp(MIN_DECODE_DIM, MAX_DECODE_DIM) as i32,
        target_h.clamp(MIN_DECODE_DIM, MAX_DECODE_DIM) as i32,
        true,
    )
    .ok()?;
    let width = pixbuf.width();
    let height = pixbuf.height();
    let rowstride = usize::try_from(pixbuf.rowstride()).ok()?;
    let has_alpha = pixbuf.has_alpha();
    let raw = pixbuf.read_pixel_bytes();
    let pixels = if has_alpha {
        tighten_rgba(&raw, width as usize, height as usize, rowstride)
    } else {
        rgb_to_rgba(&raw, width as usize, height as usize, rowstride)
    };
    let has_transparency = has_alpha && rgba_has_transparency(&pixels);
    Some(DecodedCardImage {
        intrinsic_width: width as u32,
        intrinsic_height: height as u32,
        file_size_bytes,
        has_transparency,
        top_cropped: false,
        frames: vec![DecodedRgbaFrame {
            width,
            height,
            rowstride: (width as usize) * 4,
            pixels,
            delay: Duration::from_millis(100),
        }],
    })
}

fn decode_source_icon(path: &Path, request_size_px: u32) -> DecodedSourceIcon {
    let req = request_size_px.clamp(1, MAX_DECODE_DIM);
    if let Ok(bytes) = fs::read(path) {
        let decoded = decode_source_icon_from_bytes(&bytes, req);
        if decoded.frame.is_some() {
            return decoded;
        }
    }

    // Fallback to gdk_pixbuf for SVG or other system-supported icon formats.
    if let Ok(pixbuf) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, req as i32, req as i32, true)
        && let Ok(rowstride) = usize::try_from(pixbuf.rowstride())
    {
        let width = pixbuf.width().max(0) as u32;
        let height = pixbuf.height().max(0) as u32;
        if width > 0 && height > 0 {
            let raw = pixbuf.read_pixel_bytes();
            let rgba = if pixbuf.has_alpha() {
                tighten_rgba(&raw, width as usize, height as usize, rowstride)
            } else {
                rgb_to_rgba(&raw, width as usize, height as usize, rowstride)
            };
            let dominant_color = Some(extract_dominant_icon_color_from_rgba(
                &rgba,
                width as usize,
                height as usize,
            ));
            let (cropped, out_w, out_h) = crop_for_side_card(&rgba, width, height);
            return DecodedSourceIcon {
                frame: Some(DecodedRgbaFrame {
                    width: out_w as i32,
                    height: out_h as i32,
                    rowstride: (out_w as usize) * 4,
                    pixels: cropped,
                    delay: Duration::ZERO,
                }),
                dominant_color,
            };
        }
    }

    DecodedSourceIcon {
        frame: None,
        dominant_color: None,
    }
}

/// Decodes an in-memory source app icon image, extracts its dominant header background color from
/// the uncropped pixels, downscales (without upscaling) to `request_size_px`, and applies the
/// Kotlin `AppSourceIconCropTransformation` (symmetric alpha trim + 12% top/bottom/right bleed).
fn decode_source_icon_from_bytes(bytes: &[u8], request_size_px: u32) -> DecodedSourceIcon {
    let Ok(img) = image::load_from_memory(bytes) else {
        return DecodedSourceIcon {
            frame: None,
            dominant_color: None,
        };
    };

    let req = request_size_px.clamp(1, MAX_DECODE_DIM);
    let orig_w = img.width();
    let orig_h = img.height();
    if orig_w == 0 || orig_h == 0 {
        return DecodedSourceIcon {
            frame: None,
            dominant_color: None,
        };
    }

    // Downscale before dominant-color extraction so 512x512/1024x1024 app icons never allocate
    // a full-resolution intermediate RGBA buffer or run O(W*H) histogramming at native size.
    let scaled = if orig_w > req || orig_h > req {
        img.resize(req, req, FilterType::Lanczos3).to_rgba8()
    } else {
        img.to_rgba8()
    };
    let (sw, sh) = scaled.dimensions();
    let dominant_color = Some(extract_dominant_icon_color_from_rgba(
        scaled.as_raw(),
        sw as usize,
        sh as usize,
    ));
    let (cropped, out_w, out_h) = crop_for_side_card(scaled.as_raw(), sw, sh);

    DecodedSourceIcon {
        frame: Some(DecodedRgbaFrame {
            width: out_w as i32,
            height: out_h as i32,
            rowstride: (out_w as usize) * 4,
            pixels: cropped,
            delay: Duration::ZERO,
        }),
        dominant_color,
    }
}

fn rgba_has_transparency(pixels: &[u8]) -> bool {
    pixels.as_chunks::<4>().0.iter().any(|px| px[3] < 0xFF)
}

fn cached_video_thumbnail_path(video_path: &Path) -> Option<String> {
    let dest = video_thumb_cache_dir().join(format!("{:016x}.png", simple_path_hash(video_path)));
    dest.is_file().then(|| dest.to_string_lossy().into_owned())
}

/// Fast-lane file metadata probe (`stat` + cached disk thumbnail check only; never spawns
/// `ffmpeg`/`ffmpegthumbnailer` so icons and thumbnails are never blocked behind video probes).
fn probe_file_meta_fast(path: &Path, file_count: u32) -> FileCardMeta {
    let meta = fs::metadata(path).ok();
    let is_dir = meta.as_ref().is_some_and(fs::Metadata::is_dir);
    let file_size_bytes = meta.as_ref().map_or(0, fs::Metadata::len);
    let is_single_video = file_count == 1 && !is_dir && is_video_file_path(path);
    let video_thumb_path = if is_single_video {
        cached_video_thumbnail_path(path)
    } else {
        None
    };
    FileCardMeta {
        is_dir,
        is_single_video,
        file_size_bytes,
        video_thumb_path,
    }
}

/// Best-effort local video thumbnail generation via `ffmpegthumbnailer` or `ffmpeg` (cached in
/// `$XDG_CACHE_HOME/crosspaste/video-thumbs`). Gracefully returns `None` when neither tool is
/// installed, falling back to the file icon + play badge overlay.
fn generate_video_thumbnail_if_supported(video_path: &Path) -> Option<String> {
    let cache_dir = video_thumb_cache_dir();
    let _ = fs::create_dir_all(&cache_dir);
    let key = simple_path_hash(video_path);
    let dest = cache_dir.join(format!("{key:016x}.png"));
    if dest.is_file() {
        return Some(dest.to_string_lossy().into_owned());
    }

    if Command::new("ffmpegthumbnailer")
        .arg("-i")
        .arg(video_path)
        .arg("-o")
        .arg(&dest)
        .arg("-s")
        .arg("320")
        .status()
        .is_ok_and(|s| s.success())
        && dest.is_file()
    {
        return Some(dest.to_string_lossy().into_owned());
    }

    if Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-ss", "00:00:00.5", "-i"])
        .arg(video_path)
        .args(["-frames:v", "1", "-vf", "scale=320:-1"])
        .arg(&dest)
        .status()
        .is_ok_and(|s| s.success())
        && dest.is_file()
    {
        return Some(dest.to_string_lossy().into_owned());
    }

    None
}

fn video_thumb_cache_dir() -> PathBuf {
    if let Some(cache) = std::env::var_os("XDG_CACHE_HOME")
        && let Some(cache_str) = cache.to_str()
        && Path::new(cache_str).is_absolute()
    {
        return PathBuf::from(cache_str)
            .join("crosspaste")
            .join("video-thumbs");
    }
    if let Some(home) = std::env::var_os("HOME")
        && let Some(home_str) = home.to_str()
        && Path::new(home_str).is_absolute()
    {
        return PathBuf::from(home_str)
            .join(".cache")
            .join("crosspaste")
            .join("video-thumbs");
    }
    std::env::temp_dir().join("crosspaste-video-thumbs")
}

fn simple_path_hash(path: &Path) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

fn tighten_rgba(src: &[u8], width: usize, height: usize, rowstride: usize) -> Vec<u8> {
    let row_bytes = width * 4;
    let mut out = Vec::with_capacity(row_bytes * height);
    for y in 0..height {
        let start = y * rowstride;
        if start + row_bytes <= src.len() {
            out.extend_from_slice(&src[start..start + row_bytes]);
        }
    }
    out
}

fn rgb_to_rgba(src: &[u8], width: usize, height: usize, rowstride: usize) -> Vec<u8> {
    let row_bytes = width * 3;
    let mut out = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let start = y * rowstride;
        if start + row_bytes <= src.len() {
            for px in src[start..start + row_bytes].as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 0xFF]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_frame(w: u32, h: u32, delay_ms: u32) -> image::ImageResult<image::Frame> {
        let buf = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
        Ok(image::Frame::from_parts(
            buf,
            0,
            0,
            image::Delay::from_numer_denom_ms(delay_ms, 1),
        ))
    }

    #[test]
    fn stream_scale_animated_frames_downscales_and_enforces_byte_budget() {
        let frames = vec![
            make_solid_frame(400, 400, 10),
            make_solid_frame(400, 400, 50),
        ];
        let decoded = stream_scale_animated_frames(frames, 100, 100, 1024, 1024 * 1024)
            .expect("should produce downscaled animated frames");
        assert_eq!(decoded.intrinsic_width, 400);
        assert_eq!(decoded.intrinsic_height, 400);
        assert_eq!(decoded.frames.len(), 2);
        assert_eq!(decoded.frames[0].width, 100);
        assert_eq!(decoded.frames[0].height, 100);
        // Enforces 20 ms minimum delay floor.
        assert_eq!(decoded.frames[0].delay, Duration::from_millis(20));
        assert_eq!(decoded.frames[1].delay, Duration::from_millis(50));

        // Exceeding byte budget falls back cleanly to static decode (`None`).
        let over_budget = vec![
            make_solid_frame(200, 200, 40),
            make_solid_frame(200, 200, 40),
        ];
        assert!(stream_scale_animated_frames(over_budget, 100, 100, 1024, 1024).is_none());
    }

    fn encode_padded_blue_png(size: u32, pad: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::from_pixel(size, size, image::Rgba([0, 0, 0, 0]));
        for y in pad..(size - pad) {
            for x in pad..(size - pad) {
                img.put_pixel(x, y, image::Rgba([35, 110, 220, 255]));
            }
        }
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");
        cursor.into_inner()
    }

    #[test]
    fn decode_source_icon_trims_crops_extracts_color_and_avoids_upscaling() {
        // 200x200 icon with 20px transparent padding requested at 100px:
        // Downscaled to 100x100 -> ~10px padding -> symmetric trim + 12% top/bottom/right crop.
        let large_png = encode_padded_blue_png(200, 20);
        let decoded = decode_source_icon_from_bytes(&large_png, 100);
        let frame = decoded.frame.expect("cropped source icon frame");
        let color = decoded.dominant_color.expect("extracted dominant color");
        assert!(color.b > color.r && color.b > color.g);
        // Cropped width > height because left is 0% while right/top/bottom are 12% (~0.88/0.76).
        assert!(
            frame.width > frame.height,
            "expected landscape cropped aspect, got {}x{}",
            frame.width,
            frame.height
        );
        assert!(frame.width <= 88 && frame.height <= 76);

        // Small 64x64 full-bleed icon requested at 186px must NOT be upscaled before cropping.
        let small_png = encode_padded_blue_png(64, 0);
        let small_decoded = decode_source_icon_from_bytes(&small_png, 186);
        let small_frame = small_decoded.frame.expect("small cropped frame");
        // 64 * 0.88 = 56.32 -> 64 - 8 = 56; 64 * 0.76 -> 64 - 16 = 48
        assert_eq!((small_frame.width, small_frame.height), (56, 48));
    }

    #[test]
    fn source_icon_cache_isolates_from_thumbnails_and_bridges_resize_smoothly() {
        let mut cache = MediaCache::default();
        let png = encode_padded_blue_png(128, 12);
        let decoded_1x = decode_source_icon_from_bytes(&png, 93);

        assert!(cache.mark_source_icon_in_flight("/icons/app.png", 93));
        // Singleflight deduplicates repeated requests for the same (path, request_size_px).
        assert!(!cache.mark_source_icon_in_flight("/icons/app.png", 93));

        cache.insert_decoded_source_icon("/icons/app.png".into(), 93, decoded_1x);
        // Cached key is no longer marked in flight.
        assert!(!cache.mark_source_icon_in_flight("/icons/app.png", 93));

        let exact = cache
            .get_source_icon("/icons/app.png", 93)
            .expect("cached 1x icon");
        assert!(exact.surface.is_some());
        assert!(exact.dominant_color.is_some());

        // Switching to 2x (186px) triggers a new decode while still returning the cached icon &
        // color as a flicker-free transitional fallback.
        assert!(cache.mark_source_icon_in_flight("/icons/app.png", 186));
        let transitional = cache
            .get_source_icon("/icons/app.png", 186)
            .expect("transitional fallback icon");
        assert!(transitional.surface.is_some());
        assert_eq!(transitional.dominant_color, exact.dominant_color);

        // Thumbnail eviction never removes source icons.
        cache.set_active_image_keys(HashSet::new());
        assert!(cache.get_source_icon("/icons/app.png", 93).is_some());
    }

    #[test]
    fn source_icon_cache_protects_active_entries_above_capacity_and_evicts_inactive() {
        let mut cache = MediaCache::default();
        let png = encode_padded_blue_png(64, 4);
        let total = MAX_SOURCE_ICON_CACHE + 4; // 260 active icons (> 256)
        let paths: Vec<String> = (0..total).map(|i| format!("/icons/app-{i}.png")).collect();
        let active_keys: HashSet<(String, u32)> = paths.iter().map(|p| (p.clone(), 93)).collect();
        let active_paths: HashSet<String> = paths.iter().cloned().collect();

        cache.set_active_source_icons(active_keys, active_paths);

        for path in &paths {
            assert!(cache.mark_source_icon_in_flight(path, 93));
            let decoded = decode_source_icon_from_bytes(&png, 93);
            cache.insert_decoded_source_icon(path.clone(), 93, decoded);
        }

        // All 260 active icons and their colors must survive without triggering re-decode loops.
        for path in &paths {
            assert!(
                !cache.mark_source_icon_in_flight(path, 93),
                "active source icon {path} should not be evicted or re-queued"
            );
            let entry = cache
                .get_source_icon(path, 93)
                .expect("active icon must stay cached");
            assert!(entry.surface.is_some());
            assert!(entry.dominant_color.is_some());
        }

        // Once cards leave the active strip, inactive entries beyond MAX_SOURCE_ICON_CACHE evict FIFO.
        cache.set_active_source_icons(HashSet::new(), HashSet::new());
        assert_eq!(cache.source_icons.len(), MAX_SOURCE_ICON_CACHE);
        assert_eq!(cache.source_icon_colors.len(), MAX_SOURCE_ICON_CACHE);
        assert!(cache.get_source_icon(&paths[0], 93).is_none());
        assert!(cache.get_source_icon(&paths[total - 1], 93).is_some());
    }

    #[test]
    fn transparency_detection_skips_checkerboard_for_opaque_images() {
        let opaque = vec![10, 20, 30, 255, 40, 50, 60, 255];
        assert!(!rgba_has_transparency(&opaque));

        let translucent = vec![10, 20, 30, 255, 40, 50, 60, 128];
        assert!(rgba_has_transparency(&translucent));
    }

    #[test]
    fn video_thumb_in_flight_singleflight_tracks_resolution() {
        let mut cache = MediaCache::default();
        assert!(cache.mark_file_meta_in_flight(42));
        cache.insert_file_meta(
            42,
            FileCardMeta {
                is_dir: false,
                is_single_video: true,
                file_size_bytes: 1024,
                video_thumb_path: None,
            },
        );
        assert!(cache.mark_video_thumb_in_flight(42));
        assert!(!cache.mark_video_thumb_in_flight(42));
        cache.insert_video_thumb(42, Some("/tmp/thumb.png".into()));
        assert!(!cache.mark_video_thumb_in_flight(42));
        assert_eq!(
            cache
                .get_file_meta(42)
                .and_then(|m| m.video_thumb_path.as_deref()),
            Some("/tmp/thumb.png")
        );
    }

    #[test]
    fn decode_card_image_crops_tall_screenshot_top_slice_and_preserves_intrinsic_dims() {
        let path = std::env::temp_dir().join(format!(
            "crosspaste-long-screenshot-{}.png",
            std::process::id()
        ));
        let mut img = image::RgbaImage::from_pixel(400, 4800, image::Rgba([20, 40, 60, 255]));
        // Paint top band bright red to confirm the top slice is retained.
        for y in 0..400 {
            for x in 0..400 {
                img.put_pixel(x, y, image::Rgba([220, 20, 20, 255]));
            }
        }
        img.save(&path).expect("save long screenshot");

        let decoded = decode_card_image(&path, 252, 200, false).expect("decoded long screenshot");
        let _ = fs::remove_file(&path);
        assert_eq!(
            (decoded.intrinsic_width, decoded.intrinsic_height),
            (400, 4800)
        );
        assert!(decoded.top_cropped);
        assert_eq!(decoded.frames.len(), 1);
        let frame = &decoded.frames[0];
        assert!(frame.width <= 252 && frame.height <= 252);
        // Top-left pixel should reflect the red top band.
        assert!(frame.pixels[0] > 180 && frame.pixels[1] < 60);
    }

    #[test]
    fn decode_card_image_uncropped_enforces_unified_2048_decode_cap() {
        assert_eq!(MAX_DECODE_DIM, 2048);
        let path = std::env::temp_dir().join(format!(
            "crosspaste-uncropped-long-{}.png",
            std::process::id()
        ));
        let img = image::RgbaImage::from_pixel(400, 4800, image::Rgba([20, 40, 60, 255]));
        img.save(&path).expect("save long screenshot");

        let decoded =
            decode_card_image_uncropped(&path, 504, 400, false).expect("decoded uncropped image");
        let _ = fs::remove_file(&path);
        assert!(!decoded.top_cropped);
        let frame = &decoded.frames[0];
        assert!(frame.width <= MAX_DECODE_DIM as i32);
        assert!(frame.height <= MAX_DECODE_DIM as i32);
        assert_eq!(frame.height, MAX_DECODE_DIM as i32);
    }

    #[test]
    fn image_cache_enforces_byte_budget_and_clear_transient_releases_all() {
        // Budget allows ~2 images of 100x100 RGBA (40 KB each -> 80 KB total).
        let mut cache = MediaCache::with_image_byte_budget(90_000);
        let make_decoded = || DecodedCardImage {
            intrinsic_width: 100,
            intrinsic_height: 100,
            file_size_bytes: 1024,
            has_transparency: false,
            top_cropped: false,
            frames: vec![DecodedRgbaFrame {
                width: 100,
                height: 100,
                rowstride: 400,
                pixels: vec![0xAA; 100 * 100 * 4],
                delay: Duration::from_millis(100),
            }],
        };

        cache.insert_decoded_image("/a.png".into(), 252, 192, Some(make_decoded()));
        cache.insert_decoded_image("/b.png".into(), 252, 192, Some(make_decoded()));
        assert_eq!(cache.total_image_bytes(), 80_000);

        // Third inactive image pushes total to 120 KB > 90 KB; oldest `/a.png` must evict.
        cache.insert_decoded_image("/c.png".into(), 252, 192, Some(make_decoded()));
        assert!(cache.total_image_bytes() <= 90_000);
        assert!(cache.get_image_exact("/a.png", 252, 192).is_none());
        assert!(cache.get_image_exact("/b.png", 252, 192).is_some());
        assert!(cache.get_image_exact("/c.png", 252, 192).is_some());

        // File meta cache is also bounded to MAX_FILE_META_CACHE.
        for id in 0..(MAX_FILE_META_CACHE as i64 + 10) {
            cache.insert_file_meta(
                id,
                FileCardMeta {
                    is_dir: false,
                    is_single_video: false,
                    file_size_bytes: 1,
                    video_thumb_path: None,
                },
            );
        }
        assert_eq!(cache.file_meta.len(), MAX_FILE_META_CACHE);
        assert!(cache.get_file_meta(0).is_none());

        cache.clear_transient();
        assert_eq!(cache.total_image_bytes(), 0);
        assert!(cache.images.is_empty());
        assert!(cache.file_meta.is_empty());
        assert!(cache.source_icons.is_empty());
    }

    #[test]
    fn decode_card_image_preserves_center_crop_for_ordinary_portrait_images() {
        let path =
            std::env::temp_dir().join(format!("crosspaste-crop-center-{}.png", std::process::id()));
        let img = image::RgbaImage::from_pixel(1000, 1050, image::Rgba([40, 80, 120, 255]));
        img.save(&path).expect("save crop-center image");

        let decoded = decode_card_image(&path, 504, 384, false).expect("decoded portrait image");
        let _ = fs::remove_file(&path);
        assert_eq!(
            (decoded.intrinsic_width, decoded.intrinsic_height),
            (1000, 1050)
        );
        assert!(
            !decoded.top_cropped,
            "ordinary CropCenter image must not be top-cropped"
        );
        let frame = &decoded.frames[0];
        assert!(frame.height > 504);
    }

    #[test]
    fn image_cache_rejects_prefetched_entry_that_exceeds_byte_budget_with_mounted_entry() {
        // 24 MiB budget with two 16 MiB animations: mounted stays pinned, prefetched is rejected.
        let mut cache = MediaCache::with_image_byte_budget(24 * 1024 * 1024);
        let make_16mb_anim = || DecodedCardImage {
            intrinsic_width: 400,
            intrinsic_height: 400,
            file_size_bytes: 512_000,
            has_transparency: false,
            top_cropped: false,
            frames: (0..25)
                .map(|_| DecodedRgbaFrame {
                    width: 400,
                    height: 400,
                    rowstride: 1600,
                    pixels: vec![0x55; 400 * 400 * 4],
                    delay: Duration::from_millis(50),
                })
                .collect(),
        };

        cache.set_active_image_keys(HashSet::from([("/mounted.gif".to_owned(), 504, 384)]));
        cache.insert_decoded_image("/mounted.gif".into(), 504, 384, Some(make_16mb_anim()));
        assert_eq!(cache.total_image_bytes(), 16_000_000);

        // Prefetched GIF is not in active (mounted) set and would push total to 32 MB > 24 MiB.
        cache.insert_decoded_image("/prefetched.gif".into(), 504, 384, Some(make_16mb_anim()));
        assert!(cache.total_image_bytes() <= 24 * 1024 * 1024);
        assert!(cache.get_image_exact("/mounted.gif", 504, 384).is_some());
        assert!(cache.get_image_exact("/prefetched.gif", 504, 384).is_none());
    }

    #[test]
    fn image_cache_keys_by_target_size_so_scale_switch_triggers_fresh_2x_decode() {
        let mut cache = MediaCache::with_image_byte_budget(4 * 1024 * 1024);
        let make_decoded = |w: i32, h: i32| DecodedCardImage {
            intrinsic_width: 1000,
            intrinsic_height: 800,
            file_size_bytes: 1024,
            has_transparency: false,
            top_cropped: false,
            frames: vec![DecodedRgbaFrame {
                width: w,
                height: h,
                rowstride: (w as usize) * 4,
                pixels: vec![0xBB; (w as usize) * (h as usize) * 4],
                delay: Duration::from_millis(100),
            }],
        };

        // 1x decode populates (path, 252, 192).
        assert!(cache.mark_image_in_flight("/photo.png", 252, 192));
        cache.insert_decoded_image("/photo.png".into(), 252, 192, Some(make_decoded(252, 192)));
        assert!(!cache.mark_image_in_flight("/photo.png", 252, 192));

        // Moving to a 2x display requests (path, 504, 384): must NOT be blocked by the 1x cache entry,
        // while `get_image` still returns the 1x entry as a flicker-free fallback until 2x completes.
        assert!(cache.mark_image_in_flight("/photo.png", 504, 384));
        assert!(cache.get_image_exact("/photo.png", 504, 384).is_none());
        let fallback = cache
            .get_image("/photo.png", 504, 384)
            .flatten()
            .expect("1x fallback while 2x decodes");
        assert_eq!(fallback.first_texture().unwrap().width(), 252);

        // Once 2x finishes, exact lookup returns the crisp 504px texture.
        cache.insert_decoded_image("/photo.png".into(), 504, 384, Some(make_decoded(504, 384)));
        let hi_dpi = cache
            .get_image_exact("/photo.png", 504, 384)
            .flatten()
            .expect("2x decoded texture");
        assert_eq!(hi_dpi.first_texture().unwrap().width(), 504);
        assert_eq!(
            cache
                .get_best_image_for_path("/photo.png")
                .and_then(|c| c.first_texture())
                .map(|t| t.width()),
            Some(504)
        );
    }

    #[cfg(unix)]
    #[test]
    fn simple_path_hash_distinguishes_non_utf8_paths() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let path_a = Path::new(OsStr::from_bytes(b"/tmp/video-\x80.mp4"));
        let path_b = Path::new(OsStr::from_bytes(b"/tmp/video-\x81.mp4"));
        assert_ne!(simple_path_hash(path_a), simple_path_hash(path_b));
    }
}
