//! Linux GTK4/Cairo adapter over shared `crosspaste_ui_core::color` source-icon alpha-trim and
//! side-card bleed-crop math.

use crosspaste_ui_core::color as core_color;

pub use core_color::{
    IconCropRect as PixelRect, SOURCE_ICON_ALPHA_THRESHOLD_BYTE as ALPHA_THRESHOLD_BYTE,
    SOURCE_ICON_CROP_BOTTOM as CROP_BOTTOM, SOURCE_ICON_CROP_LEFT as CROP_LEFT,
    SOURCE_ICON_CROP_RIGHT as CROP_RIGHT, SOURCE_ICON_CROP_TOP as CROP_TOP,
    SOURCE_ICON_MARGIN_RATIO as MARGIN_RATIO, SOURCE_ICON_MIN_TRIM_RATIO as MIN_TRIM_RATIO,
    SOURCE_ICON_TRIM_OVERSAMPLE_FACTOR as TRIM_OVERSAMPLE_FACTOR,
    SOURCE_ICON_TYPICAL_PADDING_RATIO as TYPICAL_PADDING_RATIO,
};

pub fn side_card_request_size(size_px: u32) -> u32 {
    core_color::source_icon_side_card_request_size(size_px)
}

pub fn trim_request_size(size_px: u32) -> u32 {
    core_color::source_icon_trim_request_size(size_px)
}

pub fn side_card_display_size(
    image_width: f64,
    image_height: f64,
    title_height: f64,
    max_width: f64,
) -> (f64, f64) {
    let size = core_color::source_icon_side_card_display_size(
        image_width,
        image_height,
        title_height,
        max_width,
    );
    (size.width, size.height)
}

pub fn detect_symmetric_trim(rgba_pixels: &[u8], width: u32, height: u32) -> u32 {
    core_color::source_icon_detect_symmetric_trim(rgba_pixels, width, height)
}

pub fn trim_crop_rect(width: u32, height: u32, trim: u32) -> Option<PixelRect> {
    core_color::source_icon_trim_crop_rect(width, height, trim)
}

pub fn side_card_crop_rect(width: u32, height: u32, trim: u32) -> Option<PixelRect> {
    core_color::source_icon_side_card_crop_rect(width, height, trim)
}

pub fn crop_rgba_pixels(
    rgba_pixels: &[u8],
    width: u32,
    height: u32,
    crop_rect: PixelRect,
) -> Vec<u8> {
    core_color::source_icon_crop_pixels(rgba_pixels, width, height, crop_rect)
}

/// Applies symmetric alpha trim followed by the side-card 12% top/bottom/right bleed crop
/// (`AppSourceIconCropTransformation.transform`) to tightly packed RGBA8888 pixels.
pub fn crop_for_side_card(rgba_pixels: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let trim = detect_symmetric_trim(rgba_pixels, width, height);
    if let Some(rect) = side_card_crop_rect(width, height, trim) {
        let cropped = crop_rgba_pixels(rgba_pixels, width, height, rect);
        (cropped, rect.width, rect.height)
    } else {
        (rgba_pixels.to_vec(), width, height)
    }
}

/// Converts tightly packed straight-alpha RGBA8888 pixels into native-endian premultiplied
/// `CAIRO_FORMAT_ARGB32` bytes using `dst_stride`.
pub fn rgba_to_cairo_argb32(
    rgba_pixels: &[u8],
    width: u32,
    height: u32,
    dst_stride: usize,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; dst_stride * h];
    for y in 0..h {
        let src_row = y * w * 4;
        let dst_row = y * dst_stride;
        for x in 0..w {
            let s = src_row + x * 4;
            if s + 3 >= rgba_pixels.len() {
                break;
            }
            let r = u16::from(rgba_pixels[s]);
            let g = u16::from(rgba_pixels[s + 1]);
            let b = u16::from(rgba_pixels[s + 2]);
            let a = u16::from(rgba_pixels[s + 3]);

            let (pr, pg, pb) = if a == 255 {
                (r as u8, g as u8, b as u8)
            } else if a == 0 {
                (0, 0, 0)
            } else {
                (
                    ((r * a + 127) / 255) as u8,
                    ((g * a + 127) / 255) as u8,
                    ((b * a + 127) / 255) as u8,
                )
            };

            let px: u32 = (u32::from(a as u8) << 24)
                | (u32::from(pr) << 16)
                | (u32::from(pg) << 8)
                | u32::from(pb);
            let d = dst_row + x * 4;
            out[d..d + 4].copy_from_slice(&px.to_ne_bytes());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_for_side_card_and_cairo_conversion_work() {
        let width = 100u32;
        let height = 100u32;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let off = ((y * width + x) * 4) as usize;
                pixels[off] = x as u8;
                pixels[off + 1] = y as u8;
                pixels[off + 2] = 99;
                pixels[off + 3] = 255;
            }
        }

        let (cropped, out_w, out_h) = crop_for_side_card(&pixels, width, height);
        assert_eq!((out_w, out_h), (88, 76));
        assert_eq!(&cropped[0..4], &[0, 12, 99, 255]);

        let rgba = [255, 0, 0, 255, 0, 100, 200, 128];
        let stride = 12;
        let argb = rgba_to_cairo_argb32(&rgba, 2, 1, stride);
        assert_eq!(argb.len(), 12);
        assert_eq!(
            u32::from_ne_bytes(argb[0..4].try_into().unwrap()),
            0xFFFF_0000
        );
        let expected_g = ((100u16 * 128 + 127) / 255) as u32;
        let expected_b = ((200u16 * 128 + 127) / 255) as u32;
        assert_eq!(
            u32::from_ne_bytes(argb[4..8].try_into().unwrap()),
            (0x80 << 24) | (expected_g << 8) | expected_b
        );
        assert_eq!(&argb[8..12], &[0, 0, 0, 0]);
    }
}
