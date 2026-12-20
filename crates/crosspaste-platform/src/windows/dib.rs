//! Windows Device-Independent Bitmap (`CF_DIB` / `CF_DIBV5`) helpers for clipboard image
//! reading and writing.

use crate::image::RgbaImage;

const BITMAPINFOHEADER_SIZE: u32 = 40;
const BITMAPV4HEADER_SIZE: u32 = 108;
const BITMAPV5HEADER_SIZE: u32 = 124;
const BITMAPFILEHEADER_SIZE: u32 = 14;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const LCS_SRGB: u32 = 0x7352_4742; // 'sRGB'
const LCS_GM_IMAGES: u32 = 4;

/// Maximum pixels decoded from a clipboard DIB (16384 x 16384, matching `WindowsImageWriter`).
const MAX_PIXELS: usize = 16384 * 16384;

/// Decodes an uncompressed 32-bit `CF_DIB` or `CF_DIBV5` payload directly into straight RGBA.
///
/// Windows applications frequently place 32-bit `BI_RGB` bitmaps on the clipboard whose alpha
/// bytes are all `0` (representing opaque `BGRX`). When no pixel carries a non-zero alpha value,
/// or when `a_mask == 0`, every pixel's alpha is normalized to `255` so screenshots remain visible.
///
/// Returns `None` for non-32bpp or compressed DIBs (which callers should wrap with
/// [`dib_to_bmp_file`] and pass to WIC).
pub fn decode_dib_32bpp(dib: &[u8]) -> Option<RgbaImage> {
    if dib.len() < BITMAPINFOHEADER_SIZE as usize {
        return None;
    }
    let header_size = read_u32_le(dib, 0)?;
    if header_size < BITMAPINFOHEADER_SIZE || (header_size as usize) > dib.len() {
        return None;
    }
    let width = read_i32_le(dib, 4)?;
    let raw_height = read_i32_le(dib, 8)?;
    let bit_count = read_u16_le(dib, 14)?;
    let compression = read_u32_le(dib, 16)?;
    let clr_used = read_u32_le(dib, 32)?;

    if width <= 0 || raw_height == 0 || bit_count != 32 {
        return None;
    }
    if compression != BI_RGB && compression != BI_BITFIELDS {
        return None;
    }

    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs();
    let width_u32 = u32::try_from(width).ok()?;
    let pixel_count = (width_u32 as usize).checked_mul(height as usize)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS {
        return None;
    }

    // Standard BGRA layout defaults for BI_RGB. Only apply the all-zero-alpha -> opaque heuristic
    // to legacy headers without an explicit `BI_BITFIELDS` alpha mask (such as 40-byte `BI_RGB`
    // DIBs); `BITMAPV4HEADER`/`BITMAPV5HEADER` bitmaps declaring a non-zero alpha mask carry true
    // alpha, including fully transparent pixels.
    let (r_mask, g_mask, b_mask, a_mask, extra_mask_bytes, has_explicit_alpha_mask) =
        if compression == BI_BITFIELDS {
            if header_size == BITMAPINFOHEADER_SIZE {
                let r = read_u32_le(dib, 40)?;
                let g = read_u32_le(dib, 44)?;
                let b = read_u32_le(dib, 48)?;
                (r, g, b, 0u32, 12usize, false)
            } else if header_size >= 56 {
                let r = read_u32_le(dib, 40)?;
                let g = read_u32_le(dib, 44)?;
                let b = read_u32_le(dib, 48)?;
                let a = read_u32_le(dib, 52)?;
                (r, g, b, a, 0usize, a != 0)
            } else if header_size >= 52 {
                let r = read_u32_le(dib, 40)?;
                let g = read_u32_le(dib, 44)?;
                let b = read_u32_le(dib, 48)?;
                (r, g, b, 0u32, 0usize, false)
            } else {
                return None;
            }
        } else {
            let a_mask = if header_size >= BITMAPV4HEADER_SIZE {
                read_u32_le(dib, 52).unwrap_or(0xFF00_0000)
            } else {
                0xFF00_0000
            };
            (
                0x00FF_0000u32,
                0x0000_FF00u32,
                0x0000_00FFu32,
                a_mask,
                0usize,
                false,
            )
        };

    let color_table_bytes = (clr_used as usize).checked_mul(4)?;
    let pixel_offset = (header_size as usize)
        .checked_add(extra_mask_bytes)?
        .checked_add(color_table_bytes)?;
    let row_bytes = (width_u32 as usize).checked_mul(4)?;
    let total_pixel_bytes = row_bytes.checked_mul(height as usize)?;
    let src = dib.get(pixel_offset..pixel_offset.checked_add(total_pixel_bytes)?)?;

    let mut pixels = Vec::new();
    pixels.try_reserve_exact(total_pixel_bytes).ok()?;
    pixels.resize(total_pixel_bytes, 0);

    let r_shift = mask_shift(r_mask);
    let g_shift = mask_shift(g_mask);
    let b_shift = mask_shift(b_mask);
    let a_shift = mask_shift(a_mask);

    let mut any_nonzero_alpha = false;
    for dst_y in 0..(height as usize) {
        let src_y = if top_down {
            dst_y
        } else {
            (height as usize) - 1 - dst_y
        };
        let src_row = &src[src_y * row_bytes..(src_y + 1) * row_bytes];
        let dst_row = &mut pixels[dst_y * row_bytes..(dst_y + 1) * row_bytes];
        for (src_px, dst_px) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            let word = u32::from_le_bytes(*src_px);
            dst_px[0] = extract_channel(word, r_mask, r_shift);
            dst_px[1] = extract_channel(word, g_mask, g_shift);
            dst_px[2] = extract_channel(word, b_mask, b_shift);
            let alpha = if a_mask != 0 {
                extract_channel(word, a_mask, a_shift)
            } else {
                255
            };
            if alpha != 0 {
                any_nonzero_alpha = true;
            }
            dst_px[3] = alpha;
        }
    }

    if a_mask == 0 || (!has_explicit_alpha_mask && !any_nonzero_alpha) {
        for px in pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    Some(RgbaImage {
        width: width_u32,
        height,
        pixels,
    })
}

/// Wraps a raw `CF_DIB` / `CF_DIBV5` buffer with a 14-byte `BITMAPFILEHEADER` so standard BMP
/// decoders (including WIC) can decode 1/4/8/16/24/32-bit and RLE bitmaps.
pub fn dib_to_bmp_file(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < BITMAPINFOHEADER_SIZE as usize {
        return None;
    }
    let header_size = read_u32_le(dib, 0)?;
    if header_size < BITMAPINFOHEADER_SIZE || (header_size as usize) > dib.len() {
        return None;
    }
    let bit_count = read_u16_le(dib, 14)?;
    let compression = read_u32_le(dib, 16)?;
    let clr_used = read_u32_le(dib, 32)?;

    let mask_bytes: u32 = if header_size == BITMAPINFOHEADER_SIZE && compression == BI_BITFIELDS {
        12
    } else {
        0
    };
    let palette_entries: u32 = if clr_used != 0 {
        clr_used
    } else if bit_count <= 8 {
        1u32.checked_shl(u32::from(bit_count))?
    } else {
        0
    };
    let palette_bytes = palette_entries.checked_mul(4)?;
    let pixel_offset = BITMAPFILEHEADER_SIZE
        .checked_add(header_size)?
        .checked_add(mask_bytes)?
        .checked_add(palette_bytes)?;
    let file_size = u32::try_from(dib.len())
        .ok()?
        .checked_add(BITMAPFILEHEADER_SIZE)?;

    let mut bmp = Vec::new();
    bmp.try_reserve_exact(file_size as usize).ok()?;
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes()); // bfReserved1 + bfReserved2
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

/// Encodes straight 8-bit RGBA pixels as a bottom-up 32-bit `CF_DIBV5` (`BITMAPV5HEADER` + BGRA
/// pixel rows) suitable for `SetClipboardData(CF_DIBV5, ...)`.
///
/// Windows automatically synthesizes `CF_DIB` and `CF_BITMAP` from `CF_DIBV5` when legacy paste
/// targets request those formats.
pub fn rgba_to_dibv5(image: &RgbaImage) -> Option<Vec<u8>> {
    let width = i32::try_from(image.width).ok()?;
    let height = i32::try_from(image.height).ok()?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let row_bytes = (image.width as usize).checked_mul(4)?;
    let pixel_bytes = row_bytes.checked_mul(image.height as usize)?;
    if image.pixels.len() != pixel_bytes {
        return None;
    }
    let size_image = u32::try_from(pixel_bytes).ok()?;
    let total_size = (BITMAPV5HEADER_SIZE as usize).checked_add(pixel_bytes)?;

    let mut out = Vec::new();
    out.try_reserve_exact(total_size).ok()?;
    out.resize(BITMAPV5HEADER_SIZE as usize, 0);

    write_u32_le(&mut out, 0, BITMAPV5HEADER_SIZE); // bV5Size
    write_i32_le(&mut out, 4, width); // bV5Width
    write_i32_le(&mut out, 8, height); // bV5Height (positive = bottom-up)
    write_u16_le(&mut out, 12, 1); // bV5Planes
    write_u16_le(&mut out, 14, 32); // bV5BitCount
    write_u32_le(&mut out, 16, BI_BITFIELDS); // bV5Compression
    write_u32_le(&mut out, 20, size_image); // bV5SizeImage
    write_u32_le(&mut out, 40, 0x00FF_0000); // bV5RedMask
    write_u32_le(&mut out, 44, 0x0000_FF00); // bV5GreenMask
    write_u32_le(&mut out, 48, 0x0000_00FF); // bV5BlueMask
    write_u32_le(&mut out, 52, 0xFF00_0000); // bV5AlphaMask
    write_u32_le(&mut out, 56, LCS_SRGB); // bV5CSType
    write_u32_le(&mut out, 108, LCS_GM_IMAGES); // bV5Intent

    // Bottom-up BGRA pixel rows.
    for y in (0..(image.height as usize)).rev() {
        let src_row = &image.pixels[y * row_bytes..(y + 1) * row_bytes];
        for px in src_row.as_chunks::<4>().0 {
            out.push(px[2]); // B
            out.push(px[1]); // G
            out.push(px[0]); // R
            out.push(px[3]); // A
        }
    }

    Some(out)
}

fn mask_shift(mask: u32) -> u32 {
    if mask == 0 { 0 } else { mask.trailing_zeros() }
}

fn extract_channel(word: u32, mask: u32, shift: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let value = (word & mask) >> shift;
    let max_val = mask >> shift;
    if max_val == 255 {
        value as u8
    } else if max_val == 0 {
        0
    } else {
        ((u64::from(value) * 255 + u64::from(max_val) / 2) / u64::from(max_val)).min(255) as u8
    }
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn write_u16_le(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32_le(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_i32_le(bytes: &mut [u8], offset: usize, value: i32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dibv5_round_trips_rgba_with_alpha() {
        let image = RgbaImage {
            width: 2,
            height: 2,
            pixels: vec![
                255, 0, 0, 255, // top-left: opaque red
                0, 255, 0, 128, // top-right: semi-transparent green
                0, 0, 255, 0, // bottom-left: transparent blue
                10, 20, 30, 255, // bottom-right: dark opaque
            ],
        };
        let dib = rgba_to_dibv5(&image).unwrap();
        let decoded = decode_dib_32bpp(&dib).unwrap();
        assert_eq!(decoded, image);
    }

    #[test]
    fn dibv5_preserves_fully_transparent_pixels() {
        let image = RgbaImage {
            width: 1,
            height: 1,
            pixels: vec![17, 34, 51, 0],
        };
        let dib = rgba_to_dibv5(&image).unwrap();
        let decoded = decode_dib_32bpp(&dib).unwrap();
        assert_eq!(decoded, image);
    }

    #[test]
    fn dib_32bpp_all_zero_alpha_becomes_opaque() {
        let mut dib = vec![0u8; BITMAPINFOHEADER_SIZE as usize + 8];
        write_u32_le(&mut dib, 0, BITMAPINFOHEADER_SIZE);
        write_i32_le(&mut dib, 4, 2);
        write_i32_le(&mut dib, 8, -1); // top-down
        write_u16_le(&mut dib, 12, 1);
        write_u16_le(&mut dib, 14, 32);
        write_u32_le(&mut dib, 16, BI_RGB);
        // Pixel 0: BGRA = (10, 20, 30, 0), Pixel 1: BGRA = (40, 50, 60, 0)
        dib[40..48].copy_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);

        let decoded = decode_dib_32bpp(&dib).unwrap();
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 1);
        assert_eq!(decoded.pixels, vec![30, 20, 10, 255, 60, 50, 40, 255]);
    }

    #[test]
    fn dib_to_bmp_prepends_valid_file_header() {
        let mut dib = vec![0u8; BITMAPINFOHEADER_SIZE as usize + 4];
        write_u32_le(&mut dib, 0, BITMAPINFOHEADER_SIZE);
        write_i32_le(&mut dib, 4, 1);
        write_i32_le(&mut dib, 8, 1);
        write_u16_le(&mut dib, 12, 1);
        write_u16_le(&mut dib, 14, 24);
        write_u32_le(&mut dib, 16, BI_RGB);

        let bmp = dib_to_bmp_file(&dib).unwrap();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(read_u32_le(&bmp, 2), Some(58));
        assert_eq!(read_u32_le(&bmp, 10), Some(54));
    }
}
