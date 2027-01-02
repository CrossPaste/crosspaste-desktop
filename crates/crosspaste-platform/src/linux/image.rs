//! Linux image decoding and encoding backed by the pure-Rust `image` crate.
//!
//! Matches `MacosImageWriter`, `WindowsImageWriter`, and Kotlin's `DesktopImageHandler`:
//! writes PNG, JPEG, GIF, BMP, and TIFF (WebP is encoded by `crosspaste-app` via libwebp from
//! [`ImageWriter::decode_rgba`]). Formats without alpha (JPEG and BMP) composite transparent
//! pixels over opaque black before encoding.

use std::fs::OpenOptions;
use std::io::{Cursor, Read as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    ColorType, DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits, RgbImage,
};
use tracing::warn;

use crate::image::{ImageWriter, RgbaImage};

/// Maximum pixels decoded or allocated (16384 x 16384, 1 GiB RGBA), matching macOS and Windows.
const MAX_PIXELS: usize = 16384 * 16384;

/// Maximum input file size read for MCP inline image encoding (64 MiB, aligned with CLI).
const MAX_MCP_IMAGE_SOURCE_BYTES: u64 = 64 * 1024 * 1024;

/// Default JPEG quality (0..=100) for `write_image(..., "jpg" | "jpeg", ...)`.
const DEFAULT_JPEG_QUALITY: u8 = 85;

/// The Linux [`ImageWriter`] backed by pure-Rust codecs.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxImageWriter;

impl ImageWriter for LinuxImageWriter {
    fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
        let Some(encoded) = transcode(data, format) else {
            return false;
        };
        if let Some(parent) = path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            warn!("Failed to create {}: {e}", parent.display());
            return false;
        }
        match std::fs::write(path, encoded) {
            Ok(()) => true,
            Err(e) => {
                warn!("Failed to write image {}: {e}", path.display());
                false
            }
        }
    }

    fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage> {
        let decoded = decode_bounded_with_meta(data, MAX_PIXELS as u64)?;
        let rgba = decoded.image.to_rgba8();
        let (width, height) = rgba.dimensions();
        Some(RgbaImage {
            width,
            height,
            pixels: rgba.into_raw(),
        })
    }

    fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
        let decoded = decode_bounded_with_meta(data, MAX_PIXELS as u64)?;
        if should_passthrough_png(data, &decoded) {
            return Some(data.to_vec());
        }
        encode_dynamic_png_preserving_phys(&decoded.image, data, decoded.swaps_axes)
    }

    fn encode_rgba_png(&self, image: &RgbaImage) -> Option<Vec<u8>> {
        encode_rgba_to_png(image)
    }

    fn encode_mcp_image(
        &self,
        path: &Path,
        max_edge: u32,
        max_source_pixels: u64,
        jpeg_quality: f32,
    ) -> Option<(Vec<u8>, &'static str)> {
        encode_mcp_image_linux(path, max_edge, max_source_pixels, jpeg_quality)
    }

    fn encode_jpeg_thumbnail(
        &self,
        path: &Path,
        max_edge: u32,
        max_source_pixels: u64,
        jpeg_quality: f32,
    ) -> Option<Vec<u8>> {
        encode_jpeg_thumbnail_linux(path, max_edge, max_source_pixels, jpeg_quality)
    }

    fn encode_rgba_jpeg(&self, image: &RgbaImage, jpeg_quality: f32) -> Option<Vec<u8>> {
        encode_rgba_jpeg_linux(image, jpeg_quality)
    }
}

/// Checks whether `data` can be decoded as a bounded image without overflowing `MAX_PIXELS`.
pub(crate) fn can_decode(data: &[u8]) -> bool {
    decode_bounded_with_meta(data, MAX_PIXELS as u64).is_some()
}

/// Converts an X11 `_NET_WM_ICON` ARGB32 frame (`0xAARRGGBB` in host byte order) into PNG bytes.
pub(crate) fn encode_argb_icon_png(
    width: u32,
    height: u32,
    argb_pixels: &[u32],
) -> Option<Vec<u8>> {
    let pixel_count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS || argb_pixels.len() != pixel_count {
        return None;
    }
    let len = pixel_count.checked_mul(4)?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(len).ok()?;
    for &argb in argb_pixels {
        let a = ((argb >> 24) & 0xff) as u8;
        let r = ((argb >> 16) & 0xff) as u8;
        let g = ((argb >> 8) & 0xff) as u8;
        let b = (argb & 0xff) as u8;
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    encode_rgba_to_png(&RgbaImage {
        width,
        height,
        pixels: rgba,
    })
}

/// Encodes straight 8-bit RGBA pixels as PNG bytes.
pub(crate) fn encode_rgba_to_png(image: &RgbaImage) -> Option<Vec<u8>> {
    let width = usize::try_from(image.width).ok()?;
    let height = usize::try_from(image.height).ok()?;
    let pixel_count = width.checked_mul(height)?;
    let byte_len = pixel_count.checked_mul(4)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS || image.pixels.len() != byte_len {
        return None;
    }
    let mut out = Vec::new();
    let encoder = PngEncoder::new(&mut out);
    encoder
        .write_image(
            &image.pixels,
            image.width,
            image.height,
            ColorType::Rgba8.into(),
        )
        .ok()?;
    Some(out)
}

fn target_format(format: &str) -> Option<ImageFormat> {
    Some(match format {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "bmp" => ImageFormat::Bmp,
        "tiff" => ImageFormat::Tiff,
        _ => return None,
    })
}

struct DecodedLinuxImage {
    image: DynamicImage,
    was_reoriented: bool,
    swaps_axes: bool,
}

fn is_png(data: &[u8]) -> bool {
    data.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// Scans PNG chunks safely without decoding pixel data.
fn png_chunks(data: &[u8]) -> impl Iterator<Item = (&[u8; 4], &[u8])> {
    let mut pos = if is_png(data) { 8 } else { data.len() };
    std::iter::from_fn(move || {
        let len_bytes: [u8; 4] = data.get(pos..pos + 4)?.try_into().ok()?;
        let len = u32::from_be_bytes(len_bytes) as usize;
        let kind: &[u8; 4] = data.get(pos + 4..pos + 8)?.try_into().ok()?;
        let payload_start = pos + 8;
        let payload_end = payload_start.checked_add(len)?;
        let crc_end = payload_end.checked_add(4)?;
        if crc_end > data.len() {
            pos = data.len();
            return None;
        }
        let payload = &data[payload_start..payload_end];
        pos = crc_end;
        Some((kind, payload))
    })
}

fn png_has_actl_chunk(data: &[u8]) -> bool {
    png_chunks(data).any(|(kind, _)| kind == b"acTL")
}

fn extract_png_phys_chunk(data: &[u8]) -> Option<[u8; 9]> {
    for (kind, payload) in png_chunks(data) {
        if kind == b"pHYs" && payload.len() == 9 {
            return payload.try_into().ok();
        }
    }
    None
}

fn crc32_ieee(parts: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for part in parts {
        for &byte in *part {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
            }
        }
    }
    !crc
}

/// Inserts a `pHYs` chunk directly after `IHDR` (preserving DPI metadata when re-encoding PNGs).
fn inject_png_phys_chunk(png: &[u8], phys: [u8; 9]) -> Vec<u8> {
    if !is_png(png) || png.len() < 8 + 12 {
        return png.to_vec();
    }
    let ihdr_len = u32::from_be_bytes([png[8], png[9], png[10], png[11]]) as usize;
    let Some(insert_at) = 8usize
        .checked_add(4 + 4 + 4)
        .and_then(|v| v.checked_add(ihdr_len))
    else {
        return png.to_vec();
    };
    if insert_at > png.len() || &png[12..16] != b"IHDR" {
        return png.to_vec();
    }
    let crc = crc32_ieee(&[b"pHYs", &phys]);
    let mut out = Vec::with_capacity(png.len() + 4 + 4 + 9 + 4);
    out.extend_from_slice(&png[..insert_at]);
    out.extend_from_slice(&9u32.to_be_bytes());
    out.extend_from_slice(b"pHYs");
    out.extend_from_slice(&phys);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&png[insert_at..]);
    out
}

fn should_passthrough_png(data: &[u8], decoded: &DecodedLinuxImage) -> bool {
    is_png(data) && (png_has_actl_chunk(data) || !decoded.was_reoriented)
}

fn encode_dynamic_png_preserving_phys(
    img: &DynamicImage,
    source_data: &[u8],
    swaps_axes: bool,
) -> Option<Vec<u8>> {
    let encoded = encode_dynamic_png(img)?;
    let Some(mut phys) = extract_png_phys_chunk(source_data) else {
        return Some(encoded);
    };
    if swaps_axes {
        let mut swapped = [0u8; 9];
        swapped[0..4].copy_from_slice(&phys[4..8]);
        swapped[4..8].copy_from_slice(&phys[0..4]);
        swapped[8] = phys[8];
        phys = swapped;
    }
    Some(inject_png_phys_chunk(&encoded, phys))
}

fn decode_bounded_with_meta(data: &[u8], max_pixels: u64) -> Option<DecodedLinuxImage> {
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    // Match `MAX_PIXELS` (1 GiB RGBA) with headroom for 16-bit/intermediate buffers instead of
    // `image`'s default 512 MiB cap, while still enforcing `pixel_count <= cap` below.
    limits.max_alloc = Some((MAX_PIXELS as u64).saturating_mul(8));
    reader.limits(limits);

    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let pixel_count = u64::from(w).checked_mul(u64::from(h))?;
    let cap = max_pixels.min(MAX_PIXELS as u64);
    if pixel_count == 0 || pixel_count > cap {
        return None;
    }

    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    let was_reoriented = orientation != Orientation::NoTransforms;
    let swaps_axes = matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    if was_reoriented {
        image.apply_orientation(orientation);
    }

    Some(DecodedLinuxImage {
        image,
        was_reoriented,
        swaps_axes,
    })
}

/// Composites straight RGBA over opaque black (`(0, 0, 0)`), matching macOS/Windows/Kotlin.
fn flatten_over_black(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = Vec::with_capacity((w as usize).saturating_mul(h as usize).saturating_mul(3));
    for px in rgba.as_raw().as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        if a == 255 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        } else if a == 0 {
            rgb.extend_from_slice(&[0, 0, 0]);
        } else {
            rgb.push(((u32::from(px[0]) * a + 127) / 255) as u8);
            rgb.push(((u32::from(px[1]) * a + 127) / 255) as u8);
            rgb.push(((u32::from(px[2]) * a + 127) / 255) as u8);
        }
    }
    RgbImage::from_raw(w, h, rgb).expect("RGB buffer length matches dimensions")
}

fn encode_dynamic_png(img: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    PngEncoder::new(&mut out)
        .write_image(rgba.as_raw(), w, h, ColorType::Rgba8.into())
        .ok()?;
    Some(out)
}

fn encode_rgb_jpeg(rgb: &RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ColorType::Rgb8.into(),
        )
        .ok()?;
    Some(out)
}

fn transcode(data: &[u8], format: &str) -> Option<Vec<u8>> {
    let target = target_format(format)?;
    let decoded = decode_bounded_with_meta(data, MAX_PIXELS as u64)?;
    match target {
        ImageFormat::Png => {
            if should_passthrough_png(data, &decoded) {
                return Some(data.to_vec());
            }
            encode_dynamic_png_preserving_phys(&decoded.image, data, decoded.swaps_axes)
        }
        ImageFormat::Jpeg => {
            let rgb = flatten_over_black(&decoded.image);
            encode_rgb_jpeg(&rgb, DEFAULT_JPEG_QUALITY)
        }
        ImageFormat::Bmp => {
            let rgb = DynamicImage::ImageRgb8(flatten_over_black(&decoded.image));
            let mut out = Cursor::new(Vec::new());
            rgb.write_to(&mut out, ImageFormat::Bmp).ok()?;
            Some(out.into_inner())
        }
        ImageFormat::Gif | ImageFormat::Tiff => {
            let mut out = Cursor::new(Vec::new());
            decoded.image.write_to(&mut out, target).ok()?;
            Some(out.into_inner())
        }
        _ => None,
    }
}

fn read_bounded_regular_file(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > max_bytes {
        return None;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let open_meta = file.metadata().ok()?;
    if !open_meta.file_type().is_file() || open_meta.len() == 0 || open_meta.len() > max_bytes {
        return None;
    }
    let mut data = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut data).ok()?;
    if data.is_empty() || (data.len() as u64) > max_bytes {
        return None;
    }
    Some(data)
}

fn encode_mcp_image_linux(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
    jpeg_quality: f32,
) -> Option<(Vec<u8>, &'static str)> {
    encode_mcp_image_linux_bounded(
        path,
        max_edge,
        max_source_pixels,
        jpeg_quality,
        MAX_MCP_IMAGE_SOURCE_BYTES,
    )
}

fn encode_mcp_image_linux_bounded(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
    jpeg_quality: f32,
    max_source_bytes: u64,
) -> Option<(Vec<u8>, &'static str)> {
    let data = read_bounded_regular_file(path, max_source_bytes)?;
    let decoded = decode_bounded_with_meta(&data, max_source_pixels)?;
    let img = decoded.image;
    let (src_w, src_h) = (img.width(), img.height());
    let has_alpha = img.color().has_alpha();

    let resized = if max_edge > 0 && src_w.max(src_h) > max_edge {
        let longest = f64::from(src_w.max(src_h));
        let scale = (f64::from(max_edge) / longest).min(1.0);
        let dst_w = ((f64::from(src_w) * scale).round() as u32).max(1);
        let dst_h = ((f64::from(src_h) * scale).round() as u32).max(1);
        img.resize_exact(dst_w, dst_h, FilterType::Triangle)
    } else {
        img
    };

    if has_alpha {
        let bytes = encode_dynamic_png(&resized)?;
        Some((bytes, "image/png"))
    } else {
        let quality = if jpeg_quality.is_finite() {
            (jpeg_quality.clamp(0.0, 1.0) * 100.0)
                .round()
                .clamp(1.0, 100.0) as u8
        } else {
            DEFAULT_JPEG_QUALITY
        };
        let rgb = flatten_over_black(&resized);
        let bytes = encode_rgb_jpeg(&rgb, quality)?;
        Some((bytes, "image/jpeg"))
    }
}

fn encode_jpeg_thumbnail_linux(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
    jpeg_quality: f32,
) -> Option<Vec<u8>> {
    if max_edge == 0 {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    let decoded = decode_bounded_with_meta(&data, max_source_pixels)?;
    let img = decoded.image;
    let (src_w, src_h) = (img.width(), img.height());

    let resized = if src_w.max(src_h) > max_edge {
        let longest = f64::from(src_w.max(src_h));
        let scale = (f64::from(max_edge) / longest).min(1.0);
        let dst_w = ((f64::from(src_w) * scale).round() as u32).max(1);
        let dst_h = ((f64::from(src_h) * scale).round() as u32).max(1);
        img.resize_exact(dst_w, dst_h, FilterType::Triangle)
    } else {
        img
    };

    let quality = if jpeg_quality.is_finite() {
        (jpeg_quality.clamp(0.0, 1.0) * 100.0)
            .round()
            .clamp(1.0, 100.0) as u8
    } else {
        DEFAULT_JPEG_QUALITY
    };
    let rgb = flatten_over_black(&resized);
    encode_rgb_jpeg(&rgb, quality)
}

fn encode_rgba_jpeg_linux(image: &RgbaImage, jpeg_quality: f32) -> Option<Vec<u8>> {
    let pixel_count = usize::try_from(image.width)
        .ok()?
        .checked_mul(usize::try_from(image.height).ok()?)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS || image.pixels.len() != pixel_count * 4 {
        return None;
    }
    let dynamic = DynamicImage::ImageRgba8(image::RgbaImage::from_raw(
        image.width,
        image.height,
        image.pixels.clone(),
    )?);
    let quality = if jpeg_quality.is_finite() {
        (jpeg_quality.clamp(0.0, 1.0) * 100.0)
            .round()
            .clamp(1.0, 100.0) as u8
    } else {
        DEFAULT_JPEG_QUALITY
    };
    let rgb = flatten_over_black(&dynamic);
    encode_rgb_jpeg(&rgb, quality)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rgba_png(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
        encode_rgba_to_png(&RgbaImage {
            width,
            height,
            pixels: pixels.to_vec(),
        })
        .expect("encode sample PNG")
    }

    #[test]
    fn write_image_supports_all_desktop_formats_and_rejects_others() {
        let dir = tempfile::tempdir().unwrap();
        let png = sample_rgba_png(&[255, 0, 0, 255, 0, 255, 0, 255], 2, 1);
        let writer = LinuxImageWriter;

        for ext in ["png", "jpg", "jpeg", "gif", "bmp", "tiff"] {
            let out = dir.path().join("nested").join(format!("sample.{ext}"));
            assert!(writer.write_image(&png, ext, &out), "failed for {ext}");
            let written = std::fs::read(&out).unwrap();
            assert!(!written.is_empty(), "empty output for {ext}");
            assert!(can_decode(&written), "cannot decode written {ext}");
        }

        for unsupported in ["webp", "svg", "heic", "heif", "unknown"] {
            let out = dir.path().join(format!("skip.{unsupported}"));
            assert!(
                !writer.write_image(&png, unsupported, &out),
                "should reject {unsupported}"
            );
            assert!(!out.exists());
        }
    }

    #[test]
    fn transparent_pixels_composite_over_black_for_bmp() {
        let dir = tempfile::tempdir().unwrap();
        // 2x1: left pixel half-transparent white, right pixel fully transparent red.
        let png = sample_rgba_png(&[255, 255, 255, 128, 255, 0, 0, 0], 2, 1);
        let out = dir.path().join("flat.bmp");
        assert!(LinuxImageWriter.write_image(&png, "bmp", &out));

        let decoded = LinuxImageWriter
            .decode_rgba(&std::fs::read(&out).unwrap())
            .unwrap();
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 1);
        // 255 * 128 / 255 == 128, alpha 255
        assert_eq!(&decoded.pixels[0..4], &[128, 128, 128, 255]);
        // Fully transparent -> opaque black
        assert_eq!(&decoded.pixels[4..8], &[0, 0, 0, 255]);
    }

    #[test]
    fn encode_png_preserves_png_and_converts_bmp() {
        let dir = tempfile::tempdir().unwrap();
        let png = sample_rgba_png(&[10, 20, 30, 255], 1, 1);
        assert_eq!(LinuxImageWriter.encode_png(&png).unwrap(), png);

        let bmp_path = dir.path().join("in.bmp");
        assert!(LinuxImageWriter.write_image(&png, "bmp", &bmp_path));
        let bmp_bytes = std::fs::read(&bmp_path).unwrap();
        let reencoded = LinuxImageWriter.encode_png(&bmp_bytes).unwrap();
        assert!(reencoded.starts_with(b"\x89PNG\r\n\x1a\n"));
        let rgba = LinuxImageWriter.decode_rgba(&reencoded).unwrap();
        assert_eq!(rgba.pixels, vec![10, 20, 30, 255]);
    }

    #[test]
    fn encode_mcp_image_respects_alpha_downscale_and_pixel_limit() {
        let dir = tempfile::tempdir().unwrap();

        // Opaque JPEG input -> downscaled JPEG output
        let mut opaque_pixels = Vec::with_capacity(200 * 100 * 4);
        for _ in 0..(200 * 100) {
            opaque_pixels.extend_from_slice(&[64, 128, 192, 255]);
        }
        let opaque_png = sample_rgba_png(&opaque_pixels, 200, 100);
        let jpg_path = dir.path().join("opaque.jpg");
        assert!(LinuxImageWriter.write_image(&opaque_png, "jpg", &jpg_path));

        let (bytes, mime) = LinuxImageWriter
            .encode_mcp_image(&jpg_path, 100, 50_000, 0.8)
            .unwrap();
        assert_eq!(mime, "image/jpeg");
        let decoded = LinuxImageWriter.decode_rgba(&bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (100, 50));

        // Pixel limit rejects oversized image
        assert!(
            LinuxImageWriter
                .encode_mcp_image(&jpg_path, 100, 10_000, 0.8)
                .is_none()
        );

        // Alpha PNG input -> PNG output
        let alpha_path = dir.path().join("alpha.png");
        std::fs::write(&alpha_path, &opaque_png).unwrap();
        let (bytes, mime) = LinuxImageWriter
            .encode_mcp_image(&alpha_path, 50, 50_000, 0.8)
            .unwrap();
        assert_eq!(mime, "image/png");
        let decoded = LinuxImageWriter.decode_rgba(&bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (50, 25));
    }

    #[test]
    fn encode_mcp_image_rejects_oversized_files_symlinks_and_special_files() {
        let dir = tempfile::tempdir().unwrap();
        let png = sample_rgba_png(&[255, 0, 0, 255, 0, 255, 0, 255], 2, 1);
        let valid_path = dir.path().join("valid.png");
        std::fs::write(&valid_path, &png).unwrap();

        // Rejects a valid image when its byte size exceeds the configured read cap.
        let tight_cap = (png.len() as u64).saturating_sub(1);
        assert!(encode_mcp_image_linux_bounded(&valid_path, 100, 50_000, 0.8, tight_cap).is_none());
        assert!(
            encode_mcp_image_linux_bounded(&valid_path, 100, 50_000, 0.8, png.len() as u64)
                .is_some()
        );

        // Rejects files larger than MAX_MCP_IMAGE_SOURCE_BYTES (64 MiB) without reading them
        // into memory (sparse file occupies zero disk blocks).
        let huge_path = dir.path().join("huge.png");
        let huge = std::fs::File::create(&huge_path).unwrap();
        huge.set_len(MAX_MCP_IMAGE_SOURCE_BYTES + 1).unwrap();
        drop(huge);
        assert!(
            LinuxImageWriter
                .encode_mcp_image(&huge_path, 100, 50_000, 0.8)
                .is_none()
        );

        // Rejects empty files.
        let empty_path = dir.path().join("empty.png");
        std::fs::write(&empty_path, b"").unwrap();
        assert!(
            LinuxImageWriter
                .encode_mcp_image(&empty_path, 100, 50_000, 0.8)
                .is_none()
        );

        // Rejects symlinks to valid images.
        let link_path = dir.path().join("link.png");
        std::os::unix::fs::symlink(&valid_path, &link_path).unwrap();
        assert!(
            LinuxImageWriter
                .encode_mcp_image(&link_path, 100, 50_000, 0.8)
                .is_none()
        );

        // Rejects named pipes (FIFOs) immediately without blocking.
        let fifo_path = dir.path().join("fifo.png");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("mkfifo should be available on Linux");
        assert!(status.success());
        assert!(
            LinuxImageWriter
                .encode_mcp_image(&fifo_path, 100, 50_000, 0.8)
                .is_none()
        );
    }

    #[test]
    fn encode_argb_icon_png_converts_channel_order() {
        // ARGB: alpha=0x80, red=0x11, green=0x22, blue=0x33
        let argb = [0x8011_2233u32];
        let png = encode_argb_icon_png(1, 1, &argb).unwrap();
        let decoded = LinuxImageWriter.decode_rgba(&png).unwrap();
        assert_eq!(decoded.pixels, vec![0x11, 0x22, 0x33, 0x80]);
    }

    fn inject_png_chunk_after_ihdr(png: &[u8], kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let ihdr_len = u32::from_be_bytes([png[8], png[9], png[10], png[11]]) as usize;
        let insert_at = 8 + 12 + ihdr_len;
        let crc = crc32_ieee(&[kind, payload]);
        let mut out = Vec::with_capacity(png.len() + 12 + payload.len());
        out.extend_from_slice(&png[..insert_at]);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out.extend_from_slice(&crc.to_be_bytes());
        out.extend_from_slice(&png[insert_at..]);
        out
    }

    /// Minimal little-endian TIFF EXIF payload with a single Orientation tag (`0x0112`).
    fn exif_orientation_tiff(orientation: u16) -> Vec<u8> {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II"); // little-endian
        tiff.extend_from_slice(&42u16.to_le_bytes()); // TIFF magic
        tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset
        tiff.extend_from_slice(&1u16.to_le_bytes()); // 1 IFD entry
        tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // Tag: Orientation
        tiff.extend_from_slice(&3u16.to_le_bytes()); // Type: SHORT
        tiff.extend_from_slice(&1u32.to_le_bytes()); // Count: 1
        tiff.extend_from_slice(&orientation.to_le_bytes()); // Value
        tiff.extend_from_slice(&0u16.to_le_bytes()); // Padding
        tiff.extend_from_slice(&0u32.to_le_bytes()); // Next IFD offset
        tiff
    }

    #[test]
    fn write_image_png_preserves_phys_dpi_and_applies_exif_orientation() {
        let dir = tempfile::tempdir().unwrap();
        // 2x1 PNG: left pixel red, right pixel blue.
        let base_png = sample_rgba_png(&[255, 0, 0, 255, 0, 0, 255, 255], 2, 1);

        // 144 DPI = 5669 px/m (unit=1 meter) on X, 2835 px/m (72 DPI) on Y.
        let mut phys = [0u8; 9];
        phys[0..4].copy_from_slice(&5669u32.to_be_bytes());
        phys[4..8].copy_from_slice(&2835u32.to_be_bytes());
        phys[8] = 1;
        let dpi_png = inject_png_phys_chunk(&base_png, phys);

        // Unrotated PNG passes through verbatim, preserving pHYs DPI metadata.
        let out_passthrough = dir.path().join("dpi.png");
        assert!(LinuxImageWriter.write_image(&dpi_png, "png", &out_passthrough));
        let written = std::fs::read(&out_passthrough).unwrap();
        assert_eq!(extract_png_phys_chunk(&written), Some(phys));

        // Add EXIF Orientation = 6 (Rotate 90° CW): 2x1 becomes 1x2 (top red, bottom blue)
        // and pHYs X/Y axes swap.
        let exif = exif_orientation_tiff(6);
        let oriented_png = inject_png_chunk_after_ihdr(&dpi_png, b"eXIf", &exif);

        let decoded = LinuxImageWriter.decode_rgba(&oriented_png).unwrap();
        assert_eq!((decoded.width, decoded.height), (1, 2));
        assert_eq!(&decoded.pixels[0..4], &[255, 0, 0, 255]);
        assert_eq!(&decoded.pixels[4..8], &[0, 0, 255, 255]);

        let reencoded = LinuxImageWriter.encode_png(&oriented_png).unwrap();
        assert_ne!(reencoded, oriented_png);
        let decoded_reencoded = LinuxImageWriter.decode_rgba(&reencoded).unwrap();
        assert_eq!((decoded_reencoded.width, decoded_reencoded.height), (1, 2));
        let mut expected_swapped_phys = [0u8; 9];
        expected_swapped_phys[0..4].copy_from_slice(&2835u32.to_be_bytes());
        expected_swapped_phys[4..8].copy_from_slice(&5669u32.to_be_bytes());
        expected_swapped_phys[8] = 1;
        assert_eq!(
            extract_png_phys_chunk(&reencoded),
            Some(expected_swapped_phys)
        );
    }
}
