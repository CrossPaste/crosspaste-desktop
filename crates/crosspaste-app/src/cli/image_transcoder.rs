//! Decodes stored paste images and aspect-fit downscales them to straight-alpha RGBA8888
//! for `GET /cli/paste/{id}/image` (1:1 port of Kotlin `CliImageTranscoder.kt`).

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crosspaste_platform::image::{ImageWriter, RgbaImage};

/// Server-side ceiling for the requested display box, per axis.
pub const MAX_BOX_PX: u32 = 1000;

/// Decompression-bomb guard: refuse images above 64M pixels.
pub const MAX_SOURCE_PIXELS: u64 = 64_000_000;

/// Maximum input file size read for CLI image transcoding (64 MiB).
pub const CLI_IMAGE_MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliRawImage {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha RGBA8888, row-major, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

/// Reads at most `limit` bytes from `path`; returns `None` for empty, oversized, or unreadable files.
pub fn read_image_bytes_bounded(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut limited = file.take((limit as u64).saturating_add(1));
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.len() > limit {
        return None;
    }
    Some(bytes)
}

/// Decodes encoded image bytes via `writer` (falling back to bundled libwebp) and aspect-fit
/// downscales into `max_width x max_height` without upscaling.
pub fn transcode_image(
    writer: &dyn ImageWriter,
    bytes: &[u8],
    max_width: u32,
    max_height: u32,
) -> Option<CliRawImage> {
    let box_width = max_width.clamp(1, MAX_BOX_PX);
    let box_height = max_height.clamp(1, MAX_BOX_PX);

    let decoded = writer.decode_rgba(bytes).or_else(|| decode_webp(bytes))?;
    if decoded.width == 0 || decoded.height == 0 {
        return None;
    }
    let pixel_count = u64::from(decoded.width).checked_mul(u64::from(decoded.height))?;
    if pixel_count > MAX_SOURCE_PIXELS {
        return None;
    }
    let expected_len = (pixel_count as usize).checked_mul(4)?;
    if decoded.pixels.len() != expected_len {
        return None;
    }

    let scale = (box_width as f64 / decoded.width as f64)
        .min(box_height as f64 / decoded.height as f64)
        .min(1.0);
    let out_width = ((decoded.width as f64 * scale) as u32).max(1);
    let out_height = ((decoded.height as f64 * scale) as u32).max(1);

    if out_width == decoded.width && out_height == decoded.height {
        return Some(CliRawImage {
            width: decoded.width,
            height: decoded.height,
            rgba: decoded.pixels,
        });
    }

    let rgba = resize_bilinear_rgba(&decoded, out_width, out_height);
    Some(CliRawImage {
        width: out_width,
        height: out_height,
        rgba,
    })
}

fn decode_webp(data: &[u8]) -> Option<RgbaImage> {
    let features = webp::BitstreamFeatures::new(data)?;
    if features.has_animation() {
        return None;
    }
    let width = features.width();
    let height = features.height();
    let pixel_count = u64::from(width).checked_mul(u64::from(height))?;
    if pixel_count == 0 || pixel_count > MAX_SOURCE_PIXELS {
        return None;
    }
    let decoded = webp::Decoder::new(data).decode()?;
    let raw: &[u8] = &decoded;
    let pixels = if decoded.is_alpha() {
        if raw.len() != (pixel_count as usize).checked_mul(4)? {
            return None;
        }
        raw.to_vec()
    } else {
        if raw.len() != (pixel_count as usize).checked_mul(3)? {
            return None;
        }
        let mut rgba = Vec::with_capacity((pixel_count as usize).checked_mul(4)?);
        for px in raw.as_chunks::<3>().0 {
            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        rgba
    };
    Some(RgbaImage {
        width: decoded.width(),
        height: decoded.height(),
        pixels,
    })
}

fn resize_bilinear_rgba(src: &RgbaImage, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];

    let x_ratio = sw as f64 / dw as f64;
    let y_ratio = sh as f64 / dh as f64;

    for dy in 0..dh {
        let sy = ((dy as f64 + 0.5) * y_ratio - 0.5).clamp(0.0, (sh - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = sy - y0 as f64;

        for dx in 0..dw {
            let sx = ((dx as f64 + 0.5) * x_ratio - 0.5).clamp(0.0, (sw - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = sx - x0 as f64;

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;
            let dst_idx = (dy * dw + dx) * 4;

            for c in 0..4 {
                let top = src.pixels[i00 + c] as f64 * (1.0 - wx) + src.pixels[i10 + c] as f64 * wx;
                let bot = src.pixels[i01 + c] as f64 * (1.0 - wx) + src.pixels[i11 + c] as f64 * wx;
                let val = top * (1.0 - wy) + bot * wy;
                out[dst_idx + c] = val.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeImageWriter {
        img: RgbaImage,
    }

    impl ImageWriter for FakeImageWriter {
        fn write_image(&self, _data: &[u8], _format: &str, _path: &Path) -> bool {
            false
        }
        fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage> {
            (!data.is_empty()).then(|| self.img.clone())
        }
        fn encode_png(&self, _data: &[u8]) -> Option<Vec<u8>> {
            None
        }
    }

    #[test]
    fn downscales_preserving_aspect_ratio_without_upscaling() {
        let writer = FakeImageWriter {
            img: RgbaImage {
                width: 40,
                height: 20,
                pixels: vec![128; 40 * 20 * 4],
            },
        };
        let scaled = transcode_image(&writer, b"img", 10, 10).unwrap();
        assert_eq!((scaled.width, scaled.height), (10, 5));
        assert_eq!(scaled.rgba.len(), 10 * 5 * 4);

        let unchanged = transcode_image(&writer, b"img", 100, 100).unwrap();
        assert_eq!((unchanged.width, unchanged.height), (40, 20));
    }
}
