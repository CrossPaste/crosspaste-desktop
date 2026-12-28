//! Progressive image thumbnail encoding for CrossPaste Cloud (`CloudItemPayloadV1.thumbnailBase64`).
//!
//! Produces lightweight previews (`<= 480px` longest edge, `<= 40 KiB` JPEG/WebP) with a strict
//! header pixel-count check (`<= MAX_IMAGE_PIXELS` = `16384 * 16384`) performed BEFORE decoding
//! full pixel buffers to defend against decompression/pixel bombs (`CLAUDE.md` invariant).

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use crosspaste_crypto::cloud_envelope::MAX_THUMBNAIL_BYTES;
use crosspaste_platform::image::{ImageWriter, MAX_IMAGE_PIXELS, RgbaImage};
use tracing::warn;

/// Default longest-edge ceiling for inline cloud image thumbnails (480 px).
pub const DEFAULT_THUMBNAIL_MAX_DIMENSION: u32 = 480;
/// Default byte ceiling for inline cloud image thumbnails (40 KiB).
pub const DEFAULT_THUMBNAIL_MAX_BYTES: usize = MAX_THUMBNAIL_BYTES;

/// File name prefix used for locally persisted inline cloud thumbnail previews before full-res
/// originals land from R2.
pub const CLOUD_THUMB_FILE_PREFIX: &str = ".cloud_thumb.";
pub const CLOUD_THUMB_JPG_NAME: &str = ".cloud_thumb.jpg";

const QUALITY_LADDER: [f32; 5] = [0.80, 0.65, 0.50, 0.35, 0.22];
const HEADER_SNIFF_BYTES: usize = 64 * 1024;

/// Encoder producing a compact inline preview image (`<= max_dimension` longest edge,
/// `<= max_bytes` bytes) from a local image file.
pub trait CloudImageThumbnailEncoder: Send + Sync {
    fn encode_thumbnail(
        &self,
        image_path: &Path,
        max_dimension: u32,
        max_bytes: usize,
    ) -> Option<Vec<u8>>;
}

/// No-op thumbnail encoder used in tests that do not exercise real image codecs.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoOpCloudImageThumbnailEncoder;

impl CloudImageThumbnailEncoder for NoOpCloudImageThumbnailEncoder {
    fn encode_thumbnail(&self, _: &Path, _: u32, _: usize) -> Option<Vec<u8>> {
        None
    }
}

/// Production desktop thumbnail encoder backed by [`ImageWriter`] (macOS ImageIO / Windows WIC /
/// Linux `image` crate) plus bundled `libwebp` fallback for WebP sources and high-entropy fallback.
pub struct DesktopCloudImageThumbnailEncoder {
    writer: Arc<dyn ImageWriter>,
}

impl DesktopCloudImageThumbnailEncoder {
    pub fn new(writer: Arc<dyn ImageWriter>) -> Self {
        Self { writer }
    }
}

impl CloudImageThumbnailEncoder for DesktopCloudImageThumbnailEncoder {
    fn encode_thumbnail(
        &self,
        image_path: &Path,
        max_dimension: u32,
        max_bytes: usize,
    ) -> Option<Vec<u8>> {
        if max_dimension == 0 || max_bytes == 0 {
            return None;
        }
        let meta = fs::symlink_metadata(image_path).ok()?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return None;
        }

        // Strict pre-decode header pixel-bomb guard across PNG/JPEG/GIF/BMP/WebP before touching
        // any platform decoder (defense-in-depth alongside platform codec header checks).
        let header = read_header_prefix(image_path)?;
        if let Some((w, h)) = sniff_header_dimensions(&header) {
            let pixels = u64::from(w).saturating_mul(u64::from(h));
            if pixels == 0 || pixels > MAX_IMAGE_PIXELS {
                warn!(
                    path = %image_path.display(),
                    width = w,
                    height = h,
                    max_pixels = MAX_IMAGE_PIXELS,
                    "Cloud thumbnail encoder rejected image exceeding MAX_IMAGE_PIXELS"
                );
                return None;
            }
        }

        let mut dimension_ladder = vec![
            max_dimension,
            (max_dimension.saturating_mul(2) / 3).max(96),
            (max_dimension / 2).max(96),
            96,
        ];
        dimension_ladder.dedup();

        // Primary path: native platform JPEG encoder (100% interop with Android/iOS `.cloud_thumb.jpg`).
        for &dim in &dimension_ladder {
            for &quality in &QUALITY_LADDER {
                if let Some(bytes) =
                    self.writer
                        .encode_jpeg_thumbnail(image_path, dim, MAX_IMAGE_PIXELS, quality)
                    && !bytes.is_empty()
                    && bytes.len() <= max_bytes
                {
                    return Some(bytes);
                }
            }
        }

        // Secondary path: if source is WebP (e.g. Windows host without optional WIC WebP codec) or
        // platform JPEG exceeded budget on a fixed-quality codec, decode bounded WebP / RGBA,
        // downscale, and try JPEG or WebP quality ladder.
        if is_webp_header(&header) {
            let raw = fs::read(image_path).ok()?;
            let decoded = decode_bounded_webp(&raw, MAX_IMAGE_PIXELS)?;
            for &dim in &dimension_ladder {
                let scaled = downscale_rgba(&decoded, dim);
                for &quality in &QUALITY_LADDER {
                    if let Some(jpeg) = self.writer.encode_rgba_jpeg(&scaled, quality)
                        && !jpeg.is_empty()
                        && jpeg.len() <= max_bytes
                    {
                        return Some(jpeg);
                    }
                    if let Some(webp_bytes) = encode_lossy_webp(&scaled, quality * 100.0)
                        && !webp_bytes.is_empty()
                        && webp_bytes.len() <= max_bytes
                    {
                        return Some(webp_bytes);
                    }
                }
            }
        }

        None
    }
}

/// Returns the local file name for persisted inline cloud thumbnail bytes based on magic bytes.
pub fn thumbnail_file_name_for_bytes(bytes: &[u8]) -> &'static str {
    if is_webp_header(bytes) {
        ".cloud_thumb.webp"
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ".cloud_thumb.png"
    } else {
        CLOUD_THUMB_JPG_NAME
    }
}

/// Returns `true` when `file_name` is a locally persisted inline cloud thumbnail preview file.
pub fn is_cloud_thumb_file_name(file_name: &str) -> bool {
    file_name.starts_with(CLOUD_THUMB_FILE_PREFIX)
}

fn read_header_prefix(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(4096);
    file.by_ref()
        .take(HEADER_SNIFF_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    Some(buf)
}

fn is_webp_header(data: &[u8]) -> bool {
    data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP"
}

/// Lightweight header-only `(width, height)` parser for PNG, GIF, BMP, WebP, and JPEG SOF frames.
pub(crate) fn sniff_header_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    parse_png(data)
        .or_else(|| parse_gif(data))
        .or_else(|| parse_bmp(data))
        .or_else(|| parse_webp(data))
        .or_else(|| parse_jpeg(data))
}

fn parse_png(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || &data[0..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(data[20..24].try_into().ok()?);
    Some((width, height))
}

fn parse_gif(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 10 || (&data[0..6] != b"GIF87a" && &data[0..6] != b"GIF89a") {
        return None;
    }
    let width = u32::from(u16::from_le_bytes(data[6..8].try_into().ok()?));
    let height = u32::from(u16::from_le_bytes(data[8..10].try_into().ok()?));
    Some((width, height))
}

fn parse_bmp(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 26 || &data[0..2] != b"BM" {
        return None;
    }
    let width = i32::from_le_bytes(data[18..22].try_into().ok()?).unsigned_abs();
    let height = i32::from_le_bytes(data[22..26].try_into().ok()?).unsigned_abs();
    Some((width, height))
}

fn parse_webp(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 30 || !is_webp_header(data) {
        return None;
    }
    match &data[12..16] {
        b"VP8X" => {
            let w_minus_1 = u32::from_le_bytes([data[24], data[25], data[26], 0]);
            let h_minus_1 = u32::from_le_bytes([data[27], data[28], data[29], 0]);
            Some((w_minus_1 + 1, h_minus_1 + 1))
        }
        b"VP8 " => {
            if data[23..26] != [0x9d, 0x01, 0x2a] {
                return None;
            }
            let width = u32::from(u16::from_le_bytes(data[26..28].try_into().ok()?) & 0x3FFF);
            let height = u32::from(u16::from_le_bytes(data[28..30].try_into().ok()?) & 0x3FFF);
            Some((width, height))
        }
        b"VP8L" => {
            if data[20] != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes(data[21..25].try_into().ok()?);
            let width = (bits & 0x3FFF) + 1;
            let height = ((bits >> 14) & 0x3FFF) + 1;
            Some((width, height))
        }
        _ => None,
    }
}

fn parse_jpeg(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 <= data.len() {
        while i < data.len() && data[i] != 0xFF {
            i += 1;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if i + 2 > data.len() {
            break;
        }
        let seg_len = usize::from(u16::from_be_bytes([data[i], data[i + 1]]));
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let height = u32::from(u16::from_be_bytes([data[i + 3], data[i + 4]]));
            let width = u32::from(u16::from_be_bytes([data[i + 5], data[i + 6]]));
            return Some((width, height));
        }
        i += seg_len;
    }
    None
}

fn decode_bounded_webp(data: &[u8], max_pixels: u64) -> Option<RgbaImage> {
    let features = webp::BitstreamFeatures::new(data)?;
    if features.has_animation() {
        return None;
    }
    let width = features.width();
    let height = features.height();
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels == 0 || pixels > max_pixels {
        return None;
    }
    let decoded = webp::Decoder::new(data).decode()?;
    let pixel_count = usize::try_from(pixels).ok()?;
    let rgba = if decoded.is_alpha() {
        let raw: &[u8] = &decoded;
        if raw.len() != pixel_count.checked_mul(4)? {
            return None;
        }
        raw.to_vec()
    } else {
        let raw: &[u8] = &decoded;
        if raw.len() != pixel_count.checked_mul(3)? {
            return None;
        }
        let mut out = Vec::new();
        out.try_reserve_exact(pixel_count.checked_mul(4)?).ok()?;
        for px in raw.as_chunks::<3>().0 {
            out.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        out
    };
    Some(RgbaImage {
        width: decoded.width(),
        height: decoded.height(),
        pixels: rgba,
    })
}

fn downscale_rgba(src: &RgbaImage, max_edge: u32) -> RgbaImage {
    let longest = src.width.max(src.height);
    if longest <= max_edge || longest == 0 {
        return src.clone();
    }
    let scale = f64::from(max_edge) / f64::from(longest);
    let dst_w = ((f64::from(src.width) * scale).round() as u32).max(1);
    let dst_h = ((f64::from(src.height) * scale).round() as u32).max(1);
    let mut pixels = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let src_w = src.width as usize;
    let src_h = src.height as usize;
    for y in 0..(dst_h as usize) {
        let sy = ((y as f64 + 0.5) * (src_h as f64) / f64::from(dst_h) - 0.5)
            .clamp(0.0, (src_h - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = sy - y0 as f64;
        for x in 0..(dst_w as usize) {
            let sx = ((x as f64 + 0.5) * (src_w as f64) / f64::from(dst_w) - 0.5)
                .clamp(0.0, (src_w - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = sx - x0 as f64;

            let i00 = (y0 * src_w + x0) * 4;
            let i10 = (y0 * src_w + x1) * 4;
            let i01 = (y1 * src_w + x0) * 4;
            let i11 = (y1 * src_w + x1) * 4;
            let dst = (y * (dst_w as usize) + x) * 4;
            for c in 0..4 {
                let top = f64::from(src.pixels[i00 + c]) * (1.0 - fx)
                    + f64::from(src.pixels[i10 + c]) * fx;
                let bot = f64::from(src.pixels[i01 + c]) * (1.0 - fx)
                    + f64::from(src.pixels[i11 + c]) * fx;
                pixels[dst + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    RgbaImage {
        width: dst_w,
        height: dst_h,
        pixels,
    }
}

fn encode_lossy_webp(image: &RgbaImage, quality: f32) -> Option<Vec<u8>> {
    let encoder = webp::Encoder::from_rgba(&image.pixels, image.width, image.height);
    let mut config = webp::WebPConfig::new().ok()?;
    config.lossless = 0;
    config.quality = quality.clamp(10.0, 95.0);
    config.alpha_compression = 1;
    encoder
        .encode_advanced(&config)
        .ok()
        .map(|mem| mem.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_bomb_png_header_is_rejected_before_decoding() {
        let dir = tempfile::tempdir().unwrap();
        let bomb_path = dir.path().join("bomb.png");
        // Valid PNG signature + IHDR claiming 16385 x 16384 (> MAX_IMAGE_PIXELS).
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&16385u32.to_be_bytes());
        png.extend_from_slice(&16384u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        fs::write(&bomb_path, &png).unwrap();

        let encoder = DesktopCloudImageThumbnailEncoder::new(crate::paste::system_image_writer());
        assert!(
            encoder
                .encode_thumbnail(
                    &bomb_path,
                    DEFAULT_THUMBNAIL_MAX_DIMENSION,
                    DEFAULT_THUMBNAIL_MAX_BYTES
                )
                .is_none()
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[test]
    fn real_large_dimension_image_encodes_within_480px_and_40kib() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("photo.png");
        let w = 1200u32;
        let h = 800u32;
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                pixels.push(((x * 255) / w) as u8);
                pixels.push(((y * 255) / h) as u8);
                pixels.push((((x + y) * 127) / (w + h)) as u8);
                pixels.push(255);
            }
        }
        let writer = crate::paste::system_image_writer();
        let png = writer
            .encode_rgba_png(&RgbaImage {
                width: w,
                height: h,
                pixels,
            })
            .expect("encode source PNG");
        fs::write(&src_path, &png).unwrap();

        let encoder = DesktopCloudImageThumbnailEncoder::new(writer);
        let thumb = encoder
            .encode_thumbnail(
                &src_path,
                DEFAULT_THUMBNAIL_MAX_DIMENSION,
                DEFAULT_THUMBNAIL_MAX_BYTES,
            )
            .expect("thumbnail should encode");
        assert!(thumb.len() <= DEFAULT_THUMBNAIL_MAX_BYTES);
        let (tw, th) = sniff_header_dimensions(&thumb).expect("parse thumbnail dimensions");
        assert!(tw.max(th) <= DEFAULT_THUMBNAIL_MAX_DIMENSION);
        assert_eq!(thumbnail_file_name_for_bytes(&thumb), CLOUD_THUMB_JPG_NAME);
    }
}
