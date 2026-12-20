//! Lightweight header-only image dimension reader (PNG, JPEG, GIF, BMP, WebP).
//!
//! Avoids decoding full image bitmaps when populating on-demand paste detail metadata.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MAX_HEADER_READ_BYTES: usize = 64 * 1024;
const MAX_TIFF_IFD_ENTRIES: usize = 1024;

/// Reads pixel `(width, height)` from an image file header without decoding the full bitmap.
pub fn read_image_size(path: &Path) -> Option<(u32, u32)> {
    let mut file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(4096);
    file.by_ref()
        .take(MAX_HEADER_READ_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    parse_image_size(&buf).or_else(|| read_tiff_size_from_file(&mut file, &buf))
}

pub(crate) fn parse_image_size(data: &[u8]) -> Option<(u32, u32)> {
    parse_png(data)
        .or_else(|| parse_gif(data))
        .or_else(|| parse_webp(data))
        .or_else(|| parse_bmp(data))
        .or_else(|| parse_tiff(data))
        .or_else(|| parse_jpeg(data))
}

fn parse_png(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || &data[0..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(data[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn parse_gif(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 10 || (&data[0..6] != b"GIF87a" && &data[0..6] != b"GIF89a") {
        return None;
    }
    let width = u32::from(u16::from_le_bytes(data[6..8].try_into().ok()?));
    let height = u32::from(u16::from_le_bytes(data[8..10].try_into().ok()?));
    (width > 0 && height > 0).then_some((width, height))
}

fn parse_bmp(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 26 || &data[0..2] != b"BM" {
        return None;
    }
    let width = i32::from_le_bytes(data[18..22].try_into().ok()?).unsigned_abs();
    let height = i32::from_le_bytes(data[22..26].try_into().ok()?).unsigned_abs();
    (width > 0 && height > 0).then_some((width, height))
}

fn parse_webp(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 30 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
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
            (width > 0 && height > 0).then_some((width, height))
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

fn parse_tiff(data: &[u8]) -> Option<(u32, u32)> {
    let (little_endian, ifd_offset) = parse_tiff_header(data)?;
    let ifd_offset = usize::try_from(ifd_offset).ok()?;
    let ifd_slice = data.get(ifd_offset..)?;
    parse_tiff_ifd(ifd_slice, little_endian)
}

/// Seeks directly to IFD0 when a TIFF stores pixel data before its directory (for example,
/// Apple ImageIO uncompressed TIFFs whose IFD sits past the initial 64 KiB header read).
fn read_tiff_size_from_file(file: &mut File, header: &[u8]) -> Option<(u32, u32)> {
    let (little_endian, ifd_offset) = parse_tiff_header(header)?;
    let file_len = file.metadata().ok()?.len();
    if u64::from(ifd_offset) + 2 > file_len {
        return None;
    }
    file.seek(SeekFrom::Start(u64::from(ifd_offset))).ok()?;
    let mut count_bytes = [0u8; 2];
    file.read_exact(&mut count_bytes).ok()?;
    let raw_count = if little_endian {
        u16::from_le_bytes(count_bytes)
    } else {
        u16::from_be_bytes(count_bytes)
    };
    let entry_count = usize::from(raw_count).min(MAX_TIFF_IFD_ENTRIES);
    let entries_len = entry_count.checked_mul(12)?;
    let mut ifd_buf = vec![0u8; 2 + entries_len];
    ifd_buf[0..2].copy_from_slice(&count_bytes);
    file.read_exact(&mut ifd_buf[2..]).ok()?;
    parse_tiff_ifd(&ifd_buf, little_endian)
}

fn parse_tiff_header(data: &[u8]) -> Option<(bool, u32)> {
    if data.len() < 8 {
        return None;
    }
    let little_endian = match &data[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let magic = if little_endian {
        u16::from_le_bytes([data[2], data[3]])
    } else {
        u16::from_be_bytes([data[2], data[3]])
    };
    if magic != 42 {
        return None;
    }
    let ifd_offset = if little_endian {
        u32::from_le_bytes([data[4], data[5], data[6], data[7]])
    } else {
        u32::from_be_bytes([data[4], data[5], data[6], data[7]])
    };
    Some((little_endian, ifd_offset))
}

fn orientation_swaps_dimensions(orientation: u32) -> bool {
    (5..=8).contains(&orientation)
}

fn parse_tiff_ifd(ifd: &[u8], little_endian: bool) -> Option<(u32, u32)> {
    let read_u16 = |offset: usize| -> Option<u16> {
        let bytes: [u8; 2] = ifd.get(offset..offset + 2)?.try_into().ok()?;
        Some(if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let read_u32 = |offset: usize| -> Option<u32> {
        let bytes: [u8; 4] = ifd.get(offset..offset + 4)?.try_into().ok()?;
        Some(if little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };

    let entry_count = usize::from(read_u16(0)?).min(MAX_TIFF_IFD_ENTRIES);
    let mut width = None;
    let mut height = None;
    let mut orientation = None;

    for idx in 0..entry_count {
        let entry_offset = 2usize.checked_add(idx.checked_mul(12)?)?;
        if entry_offset + 12 > ifd.len() {
            break;
        }
        let tag = read_u16(entry_offset)?;
        let field_type = read_u16(entry_offset + 2)?;
        let count = read_u32(entry_offset + 4)?;
        if count != 1 {
            continue;
        }
        let value = match field_type {
            3 => u32::from(read_u16(entry_offset + 8)?), // SHORT
            4 => read_u32(entry_offset + 8)?,            // LONG
            _ => continue,
        };
        match tag {
            256 => width = Some(value),       // ImageWidth
            257 => height = Some(value),      // ImageLength
            274 => orientation = Some(value), // Orientation
            _ => {}
        }
        if width.is_some() && height.is_some() && orientation.is_some() {
            break;
        }
    }
    let (w, h) = (width?, height?);
    if w == 0 || h == 0 {
        return None;
    }
    if orientation.is_some_and(orientation_swaps_dimensions) {
        Some((h, w))
    } else {
        Some((w, h))
    }
}

fn parse_exif_orientation(exif_payload: &[u8]) -> Option<u32> {
    let tiff = exif_payload.strip_prefix(b"Exif\0\0")?;
    let (little_endian, ifd_offset) = parse_tiff_header(tiff)?;
    let ifd_offset = usize::try_from(ifd_offset).ok()?;
    let ifd = tiff.get(ifd_offset..)?;

    let read_u16 = |offset: usize| -> Option<u16> {
        let bytes: [u8; 2] = ifd.get(offset..offset + 2)?.try_into().ok()?;
        Some(if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let read_u32 = |offset: usize| -> Option<u32> {
        let bytes: [u8; 4] = ifd.get(offset..offset + 4)?.try_into().ok()?;
        Some(if little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };

    let entry_count = usize::from(read_u16(0)?).min(MAX_TIFF_IFD_ENTRIES);
    for idx in 0..entry_count {
        let entry_offset = 2usize.checked_add(idx.checked_mul(12)?)?;
        if entry_offset + 12 > ifd.len() {
            break;
        }
        let tag = read_u16(entry_offset)?;
        if tag != 274 {
            continue;
        }
        let field_type = read_u16(entry_offset + 2)?;
        let count = read_u32(entry_offset + 4)?;
        if count != 1 {
            continue;
        }
        return match field_type {
            3 => Some(u32::from(read_u16(entry_offset + 8)?)),
            4 => Some(read_u32(entry_offset + 8)?),
            _ => None,
        };
    }
    None
}

fn parse_jpeg(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    let mut dimensions: Option<(u32, u32)> = None;
    let mut orientation: Option<u32> = None;

    while i + 1 < data.len() {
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
        // Standalone markers without a length field.
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > data.len() {
            break;
        }
        let seg_len = usize::from(u16::from_be_bytes([data[i], data[i + 1]]));
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }
        if marker == 0xE1 && orientation.is_none() {
            let payload = &data[i + 2..i + seg_len];
            orientation = parse_exif_orientation(payload);
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && dimensions.is_none() && seg_len >= 7 {
            let height = u32::from(u16::from_be_bytes([data[i + 3], data[i + 4]]));
            let width = u32::from(u16::from_be_bytes([data[i + 5], data[i + 6]]));
            if width > 0 && height > 0 {
                dimensions = Some((width, height));
            }
        }
        if dimensions.is_some() && orientation.is_some() {
            break;
        }
        i += seg_len;
    }

    let (width, height) = dimensions?;
    if orientation.is_some_and(orientation_swaps_dimensions) {
        Some((height, width))
    } else {
        Some((width, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_png_header_dimensions() {
        let mut header = vec![0u8; 24];
        header[0..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        header[12..16].copy_from_slice(b"IHDR");
        header[16..20].copy_from_slice(&1920u32.to_be_bytes());
        header[20..24].copy_from_slice(&1080u32.to_be_bytes());
        assert_eq!(parse_image_size(&header), Some((1920, 1080)));
    }

    #[test]
    fn parses_gif_header_dimensions() {
        let mut header = vec![0u8; 10];
        header[0..6].copy_from_slice(b"GIF89a");
        header[6..8].copy_from_slice(&640u16.to_le_bytes());
        header[8..10].copy_from_slice(&480u16.to_le_bytes());
        assert_eq!(parse_image_size(&header), Some((640, 480)));
    }

    #[test]
    fn parses_jpeg_sof0_dimensions() {
        let data = [
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, // APP0
            0xFF, 0xC0, 0x00, 0x0B, 0x08, // SOF0
            0x02, 0x00, // height = 512
            0x03, 0x20, // width = 800
            0x01, 0x00, 0x00, 0x00,
        ];
        assert_eq!(parse_image_size(&data), Some((800, 512)));
    }

    #[test]
    fn parses_webp_vp8x_dimensions() {
        let mut data = vec![0u8; 30];
        data[0..4].copy_from_slice(b"RIFF");
        data[8..12].copy_from_slice(b"WEBP");
        data[12..16].copy_from_slice(b"VP8X");
        // width - 1 = 1023, height - 1 = 767
        data[24..27].copy_from_slice(&1023u32.to_le_bytes()[0..3]);
        data[27..30].copy_from_slice(&767u32.to_le_bytes()[0..3]);
        assert_eq!(parse_image_size(&data), Some((1024, 768)));
    }

    #[test]
    fn parses_little_and_big_endian_tiff_dimensions() {
        // Minimal little-endian TIFF (II, magic 42, IFD at offset 8, 2 entries: 13x7).
        let mut le = Vec::new();
        le.extend_from_slice(b"II");
        le.extend_from_slice(&42u16.to_le_bytes());
        le.extend_from_slice(&8u32.to_le_bytes());
        le.extend_from_slice(&2u16.to_le_bytes());
        // Tag 256 (ImageWidth), SHORT (3), count 1, value 13
        le.extend_from_slice(&256u16.to_le_bytes());
        le.extend_from_slice(&3u16.to_le_bytes());
        le.extend_from_slice(&1u32.to_le_bytes());
        le.extend_from_slice(&13u16.to_le_bytes());
        le.extend_from_slice(&0u16.to_le_bytes());
        // Tag 257 (ImageLength), LONG (4), count 1, value 7
        le.extend_from_slice(&257u16.to_le_bytes());
        le.extend_from_slice(&4u16.to_le_bytes());
        le.extend_from_slice(&1u32.to_le_bytes());
        le.extend_from_slice(&7u32.to_le_bytes());
        assert_eq!(parse_image_size(&le), Some((13, 7)));

        // Minimal big-endian TIFF (MM, magic 42, IFD at offset 8, 2 entries: 640x480).
        let mut be = Vec::new();
        be.extend_from_slice(b"MM");
        be.extend_from_slice(&42u16.to_be_bytes());
        be.extend_from_slice(&8u32.to_be_bytes());
        be.extend_from_slice(&2u16.to_be_bytes());
        be.extend_from_slice(&256u16.to_be_bytes());
        be.extend_from_slice(&3u16.to_be_bytes());
        be.extend_from_slice(&1u32.to_be_bytes());
        be.extend_from_slice(&640u16.to_be_bytes());
        be.extend_from_slice(&0u16.to_be_bytes());
        be.extend_from_slice(&257u16.to_be_bytes());
        be.extend_from_slice(&3u16.to_be_bytes());
        be.extend_from_slice(&1u32.to_be_bytes());
        be.extend_from_slice(&480u16.to_be_bytes());
        be.extend_from_slice(&0u16.to_be_bytes());
        assert_eq!(parse_image_size(&be), Some((640, 480)));
    }

    #[test]
    fn reads_tiff_with_ifd_past_64kib_header_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tail_ifd.tiff");
        let ifd_offset: u32 = 131_072; // 128 KiB, well past MAX_HEADER_READ_BYTES
        let mut bytes = Vec::with_capacity(ifd_offset as usize + 64);
        bytes.extend_from_slice(b"II");
        bytes.extend_from_slice(&42u16.to_le_bytes());
        bytes.extend_from_slice(&ifd_offset.to_le_bytes());
        bytes.resize(ifd_offset as usize, 0);
        bytes.extend_from_slice(&2u16.to_le_bytes());
        // Tag 256 (ImageWidth) = 640
        bytes.extend_from_slice(&256u16.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&640u32.to_le_bytes());
        // Tag 257 (ImageLength) = 640
        bytes.extend_from_slice(&257u16.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&640u32.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();

        assert_eq!(read_image_size(&path), Some((640, 640)));
    }

    fn jpeg_with_exif_orientation(
        width: u16,
        height: u16,
        orientation: u16,
        little_endian: bool,
    ) -> Vec<u8> {
        let mut exif = Vec::new();
        exif.extend_from_slice(b"Exif\0\0");
        if little_endian {
            exif.extend_from_slice(b"II");
            exif.extend_from_slice(&42u16.to_le_bytes());
            exif.extend_from_slice(&8u32.to_le_bytes());
            exif.extend_from_slice(&1u16.to_le_bytes());
            exif.extend_from_slice(&274u16.to_le_bytes());
            exif.extend_from_slice(&3u16.to_le_bytes());
            exif.extend_from_slice(&1u32.to_le_bytes());
            exif.extend_from_slice(&orientation.to_le_bytes());
            exif.extend_from_slice(&0u16.to_le_bytes());
        } else {
            exif.extend_from_slice(b"MM");
            exif.extend_from_slice(&42u16.to_be_bytes());
            exif.extend_from_slice(&8u32.to_be_bytes());
            exif.extend_from_slice(&1u16.to_be_bytes());
            exif.extend_from_slice(&274u16.to_be_bytes());
            exif.extend_from_slice(&3u16.to_be_bytes());
            exif.extend_from_slice(&1u32.to_be_bytes());
            exif.extend_from_slice(&orientation.to_be_bytes());
            exif.extend_from_slice(&0u16.to_be_bytes());
        }

        let mut jpeg = Vec::new();
        jpeg.extend_from_slice(&[0xFF, 0xD8]); // SOI
        jpeg.extend_from_slice(&[0xFF, 0xE1]); // APP1
        let app1_len = u16::try_from(exif.len() + 2).unwrap();
        jpeg.extend_from_slice(&app1_len.to_be_bytes());
        jpeg.extend_from_slice(&exif);
        // SOF0
        jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        jpeg.extend_from_slice(&height.to_be_bytes());
        jpeg.extend_from_slice(&width.to_be_bytes());
        jpeg.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);
        jpeg
    }

    #[test]
    fn jpeg_swaps_dimensions_for_rotated_exif_orientations() {
        for orientation in 1..=4 {
            let le = jpeg_with_exif_orientation(4032, 3024, orientation, true);
            assert_eq!(
                parse_image_size(&le),
                Some((4032, 3024)),
                "LE orientation {orientation}"
            );
        }
        for orientation in 5..=8 {
            let le = jpeg_with_exif_orientation(4032, 3024, orientation, true);
            assert_eq!(
                parse_image_size(&le),
                Some((3024, 4032)),
                "LE orientation {orientation}"
            );
            let be = jpeg_with_exif_orientation(4032, 3024, orientation, false);
            assert_eq!(
                parse_image_size(&be),
                Some((3024, 4032)),
                "BE orientation {orientation}"
            );
        }
    }

    #[test]
    fn tiff_swaps_dimensions_for_rotated_orientation() {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        // Tag 256 (ImageWidth) = 1920
        tiff.extend_from_slice(&256u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&1920u32.to_le_bytes());
        // Tag 257 (ImageLength) = 1080
        tiff.extend_from_slice(&257u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&1080u32.to_le_bytes());
        // Tag 274 (Orientation) = 6 (Rotate 90 CW)
        tiff.extend_from_slice(&274u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&6u16.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());

        assert_eq!(parse_image_size(&tiff), Some((1080, 1920)));
    }
}
