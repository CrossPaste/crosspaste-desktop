//! Image decoding and encoding through Windows Imaging Component (WIC).
//!
//! Matches `MacosImageWriter` and Kotlin's `DesktopImageHandler`: writes PNG, JPEG, GIF, BMP, and
//! TIFF (WebP is encoded by `crosspaste-app` via libwebp from [`ImageWriter::decode_rgba`]).
//! Formats without alpha (JPEG and BMP) are composited over opaque black before encoding.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use tracing::warn;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatGif,
    GUID_ContainerFormatJpeg, GUID_ContainerFormatPng, GUID_ContainerFormatTiff,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppPBGRA,
    GUID_WICPixelFormat32bppPRGBA, GUID_WICPixelFormat32bppRGBA, GUID_WICPixelFormat64bppBGRA,
    GUID_WICPixelFormat64bppPBGRA, GUID_WICPixelFormat64bppPRGBA, GUID_WICPixelFormat64bppRGBA,
    GUID_WICPixelFormat128bppPRGBAFloat, GUID_WICPixelFormat128bppRGBAFloat, IWICBitmapDecoder,
    IWICBitmapFrameDecode, IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapInterpolationModeLinear, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, IStream, STATFLAG_NONAME,
    STATSTG, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{GUID, PCWSTR};

use crate::image::{ImageWriter, RgbaImage};

use super::com::ComGuard;

/// Maximum pixels decoded or allocated (16384 x 16384, 1 GiB RGBA), matching `MacosImageWriter`.
const MAX_PIXELS: usize = 16384 * 16384;

/// The Windows [`ImageWriter`] backed by WIC.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsImageWriter;

impl ImageWriter for WindowsImageWriter {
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
        let _com = ComGuard::init(COINIT_MULTITHREADED)?;
        let factory = create_factory()?;
        let frame = decode_first_frame(&factory, data)?;
        frame_to_rgba(&factory, &frame)
    }

    fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
        let _com = ComGuard::init(COINIT_MULTITHREADED)?;
        let factory = create_factory()?;
        let frame = decode_first_frame(&factory, data)?;
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(data.to_vec());
        }
        let rgba = frame_to_rgba(&factory, &frame)?;
        encode_rgba_with_factory(&factory, &rgba, "png")
    }

    fn encode_rgba_png(&self, image: &RgbaImage) -> Option<Vec<u8>> {
        encode_rgba_to_png(image)
    }

    fn encode_mcp_image(
        &self,
        path: &Path,
        max_edge: u32,
        max_source_pixels: u64,
        _jpeg_quality: f32,
    ) -> Option<(Vec<u8>, &'static str)> {
        encode_mcp_image_windows(path, max_edge, max_source_pixels)
    }

    fn encode_jpeg_thumbnail(
        &self,
        path: &Path,
        max_edge: u32,
        max_source_pixels: u64,
        _jpeg_quality: f32,
    ) -> Option<Vec<u8>> {
        encode_jpeg_thumbnail_windows(path, max_edge, max_source_pixels)
    }

    fn encode_rgba_jpeg(&self, image: &RgbaImage, _jpeg_quality: f32) -> Option<Vec<u8>> {
        let _com = ComGuard::init(COINIT_MULTITHREADED)?;
        let factory = create_factory()?;
        encode_rgba_with_factory(&factory, image, "jpeg")
    }
}

fn frame_has_alpha(factory: &IWICImagingFactory, frame: &IWICBitmapFrameDecode) -> bool {
    const ALPHA_PIXEL_FORMATS: &[GUID] = &[
        GUID_WICPixelFormat32bppBGRA,
        GUID_WICPixelFormat32bppRGBA,
        GUID_WICPixelFormat32bppPBGRA,
        GUID_WICPixelFormat32bppPRGBA,
        GUID_WICPixelFormat64bppBGRA,
        GUID_WICPixelFormat64bppRGBA,
        GUID_WICPixelFormat64bppPBGRA,
        GUID_WICPixelFormat64bppPRGBA,
        GUID_WICPixelFormat128bppRGBAFloat,
        GUID_WICPixelFormat128bppPRGBAFloat,
    ];
    // SAFETY: `frame` is a valid WIC COM pointer.
    let Ok(pixel_format) = (unsafe { frame.GetPixelFormat() }) else {
        return false;
    };
    if ALPHA_PIXEL_FORMATS.contains(&pixel_format) {
        return true;
    }
    // Check palette transparency for indexed formats (GIF / indexed PNG).
    // SAFETY: `factory` and `frame` are valid WIC COM pointers.
    unsafe {
        if let Ok(palette) = factory.CreatePalette()
            && frame.CopyPalette(&palette).is_ok()
            && let Ok(has_alpha) = palette.HasAlpha()
        {
            return has_alpha.as_bool();
        }
    }
    false
}

fn bitmap_source_to_rgba(
    factory: &IWICImagingFactory,
    source: &IWICBitmapSource,
    width: u32,
    height: u32,
) -> Option<RgbaImage> {
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS {
        return None;
    }
    let stride = width.checked_mul(4)?;
    let len = pixel_count.checked_mul(4)?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0u8);

    // SAFETY: `factory` and `source` are valid COM pointers; `pixels` holds `height * stride` bytes.
    unsafe {
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                source,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        converter
            .CopyPixels(ptr::null(), stride, &mut pixels)
            .ok()?;
    }

    Some(RgbaImage {
        width,
        height,
        pixels,
    })
}

fn decode_first_frame_from_file(
    factory: &IWICImagingFactory,
    path: &Path,
) -> Option<IWICBitmapFrameDecode> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.is_empty() || wide.contains(&0) {
        return None;
    }
    wide.push(0);
    // SAFETY: `factory` is a valid COM pointer and `wide` is a NUL-terminated UTF-16 path.
    let decoder: IWICBitmapDecoder = unsafe {
        factory.CreateDecoderFromFilename(
            PCWSTR(wide.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    }
    .ok()?;
    let frame_count = unsafe { decoder.GetFrameCount() }.ok()?;
    if frame_count == 0 {
        return None;
    }
    unsafe { decoder.GetFrame(0) }.ok()
}

fn encode_mcp_image_windows(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
) -> Option<(Vec<u8>, &'static str)> {
    let _com = ComGuard::init(COINIT_MULTITHREADED)?;
    let factory = create_factory()?;
    // Open via WIC file decoder so header dimensions are checked before reading pixel data.
    let frame = decode_first_frame_from_file(&factory, path)?;

    // Check header dimensions BEFORE decoding pixels (decompression-bomb guard).
    let (mut src_w, mut src_h) = (0u32, 0u32);
    // SAFETY: `frame` is a valid WIC COM pointer.
    unsafe { frame.GetSize(&mut src_w, &mut src_h) }.ok()?;
    let total_pixels = u64::from(src_w).saturating_mul(u64::from(src_h));
    if src_w == 0 || src_h == 0 || total_pixels > max_source_pixels {
        return None;
    }

    let has_alpha = frame_has_alpha(&factory, &frame);
    let longest = src_w.max(src_h);
    let scale = (f64::from(max_edge.max(1)) / f64::from(longest)).min(1.0);
    let dst_w = ((f64::from(src_w) * scale).round() as u32).max(1);
    let dst_h = ((f64::from(src_h) * scale).round() as u32).max(1);

    let rgba = if dst_w != src_w || dst_h != src_h {
        // SAFETY: `factory` and `frame` are valid WIC COM pointers.
        let scaler = unsafe { factory.CreateBitmapScaler() }.ok()?;
        unsafe { scaler.Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeLinear) }
            .ok()?;
        bitmap_source_to_rgba(&factory, &scaler, dst_w, dst_h)?
    } else {
        frame_to_rgba(&factory, &frame)?
    };

    let (format, mime) = if has_alpha {
        ("png", "image/png")
    } else {
        ("jpeg", "image/jpeg")
    };
    let encoded = encode_rgba_with_factory(&factory, &rgba, format)?;
    Some((encoded, mime))
}

fn encode_jpeg_thumbnail_windows(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
) -> Option<Vec<u8>> {
    if max_edge == 0 {
        return None;
    }
    let _com = ComGuard::init(COINIT_MULTITHREADED)?;
    let factory = create_factory()?;
    let frame = decode_first_frame_from_file(&factory, path)?;

    // Check header dimensions BEFORE decoding pixels (decompression-bomb guard).
    let (mut src_w, mut src_h) = (0u32, 0u32);
    // SAFETY: `frame` is a valid WIC COM pointer.
    unsafe { frame.GetSize(&mut src_w, &mut src_h) }.ok()?;
    let total_pixels = u64::from(src_w).saturating_mul(u64::from(src_h));
    let cap = max_source_pixels.min(MAX_PIXELS as u64);
    if src_w == 0 || src_h == 0 || total_pixels > cap {
        return None;
    }

    let longest = src_w.max(src_h);
    let scale = (f64::from(max_edge) / f64::from(longest)).min(1.0);
    let dst_w = ((f64::from(src_w) * scale).round() as u32).max(1);
    let dst_h = ((f64::from(src_h) * scale).round() as u32).max(1);

    let rgba = if dst_w != src_w || dst_h != src_h {
        // SAFETY: `factory` and `frame` are valid COM pointers.
        let scaler = unsafe { factory.CreateBitmapScaler() }.ok()?;
        unsafe { scaler.Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeLinear) }
            .ok()?;
        bitmap_source_to_rgba(&factory, &scaler, dst_w, dst_h)?
    } else {
        frame_to_rgba(&factory, &frame)?
    };

    encode_rgba_with_factory(&factory, &rgba, "jpeg")
}

/// Checks whether WIC can decode the first frame of `data`.
pub(crate) fn can_decode(data: &[u8]) -> bool {
    let Some(_com) = ComGuard::init(COINIT_MULTITHREADED) else {
        return false;
    };
    let Some(factory) = create_factory() else {
        return false;
    };
    decode_first_frame(&factory, data).is_some()
}

/// Encodes straight 8-bit RGBA pixels directly to PNG bytes via WIC.
pub(crate) fn encode_rgba_to_png(image: &RgbaImage) -> Option<Vec<u8>> {
    let _com = ComGuard::init(COINIT_MULTITHREADED)?;
    let factory = create_factory()?;
    encode_rgba_with_factory(&factory, image, "png")
}

/// Pixel dimensions of the first frame of `data`.
#[cfg(test)]
pub(crate) fn image_size(data: &[u8]) -> Option<(u32, u32)> {
    let _com = ComGuard::init(COINIT_MULTITHREADED)?;
    let factory = create_factory()?;
    let frame = decode_first_frame(&factory, data)?;
    let (mut w, mut h) = (0u32, 0u32);
    // SAFETY: `frame` is a valid WIC COM interface pointer.
    unsafe { frame.GetSize(&mut w, &mut h) }.ok()?;
    Some((w, h))
}

fn transcode(data: &[u8], format: &str) -> Option<Vec<u8>> {
    container_format(format)?;
    let _com = ComGuard::init(COINIT_MULTITHREADED)?;
    let factory = create_factory()?;
    let frame = decode_first_frame(&factory, data)?;
    let rgba = frame_to_rgba(&factory, &frame)?;
    encode_rgba_with_factory(&factory, &rgba, format)
}

fn container_format(format: &str) -> Option<GUID> {
    Some(match format {
        "png" => GUID_ContainerFormatPng,
        "jpg" | "jpeg" => GUID_ContainerFormatJpeg,
        "gif" => GUID_ContainerFormatGif,
        "bmp" => GUID_ContainerFormatBmp,
        "tiff" => GUID_ContainerFormatTiff,
        _ => return None,
    })
}

fn has_alpha(format: &str) -> bool {
    !matches!(format, "jpg" | "jpeg" | "bmp")
}

fn create_factory() -> Option<IWICImagingFactory> {
    // SAFETY: COM is initialized on the current thread by `ComGuard`.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()
}

fn decode_first_frame(factory: &IWICImagingFactory, data: &[u8]) -> Option<IWICBitmapFrameDecode> {
    if data.is_empty() {
        return None;
    }
    // SAFETY: `SHCreateMemStream` copies `data` into an owned COM stream.
    let stream = unsafe { SHCreateMemStream(Some(data)) }?;
    // SAFETY: `factory` and `stream` are valid COM pointers.
    let decoder: IWICBitmapDecoder = unsafe {
        factory.CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnDemand)
    }
    .ok()?;
    let frame_count = unsafe { decoder.GetFrameCount() }.ok()?;
    if frame_count == 0 {
        return None;
    }
    let frame = unsafe { decoder.GetFrame(0) }.ok()?;
    let (mut width, mut height) = (0u32, 0u32);
    // SAFETY: `frame` is a valid WIC COM pointer.
    unsafe { frame.GetSize(&mut width, &mut height) }.ok()?;
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS {
        return None;
    }
    Some(frame)
}

fn frame_to_rgba(factory: &IWICImagingFactory, frame: &IWICBitmapFrameDecode) -> Option<RgbaImage> {
    let (mut width, mut height) = (0u32, 0u32);
    // SAFETY: `frame` is a valid WIC COM pointer.
    unsafe { frame.GetSize(&mut width, &mut height) }.ok()?;
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS {
        return None;
    }
    let stride = width.checked_mul(4)?;
    let len = pixel_count.checked_mul(4)?;

    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0u8);

    // SAFETY: `factory` and `frame` are valid COM pointers; `pixels` holds `height * stride` bytes.
    unsafe {
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        converter
            .CopyPixels(ptr::null(), stride, &mut pixels)
            .ok()?;
    }

    Some(RgbaImage {
        width,
        height,
        pixels,
    })
}

fn encode_rgba_with_factory(
    factory: &IWICImagingFactory,
    image: &RgbaImage,
    format: &str,
) -> Option<Vec<u8>> {
    let container = container_format(format)?;
    let pixel_count = (image.width as usize).checked_mul(image.height as usize)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS || image.pixels.len() != pixel_count * 4 {
        return None;
    }

    let (pixel_format, stride, buffer) = if has_alpha(format) {
        let stride = image.width.checked_mul(4)?;
        let mut bgra = Vec::new();
        bgra.try_reserve_exact(pixel_count * 4).ok()?;
        for px in image.pixels.as_chunks::<4>().0 {
            bgra.push(px[2]); // B
            bgra.push(px[1]); // G
            bgra.push(px[0]); // R
            bgra.push(px[3]); // A
        }
        (GUID_WICPixelFormat32bppBGRA, stride, bgra)
    } else {
        // Composite straight RGBA over opaque black into 24-bit BGR.
        let stride = image.width.checked_mul(3)?;
        let mut bgr = Vec::new();
        bgr.try_reserve_exact(pixel_count * 3).ok()?;
        for px in image.pixels.as_chunks::<4>().0 {
            let a = u32::from(px[3]);
            let r = ((u32::from(px[0]) * a + 127) / 255) as u8;
            let g = ((u32::from(px[1]) * a + 127) / 255) as u8;
            let b = ((u32::from(px[2]) * a + 127) / 255) as u8;
            bgr.push(b);
            bgr.push(g);
            bgr.push(r);
        }
        (GUID_WICPixelFormat24bppBGR, stride, bgr)
    };

    // SAFETY: `SHCreateMemStream(None)` allocates an empty in-memory COM stream.
    let stream = unsafe { SHCreateMemStream(None) }?;
    // SAFETY: `factory`, `stream`, `bitmap`, `encoder`, and `frame` are valid COM pointers.
    unsafe {
        let bitmap = factory
            .CreateBitmapFromMemory(image.width, image.height, &pixel_format, stride, &buffer)
            .ok()?;
        let encoder = factory.CreateEncoder(&container, ptr::null()).ok()?;
        encoder
            .Initialize(
                &stream,
                windows::Win32::Graphics::Imaging::WICBitmapEncoderNoCache,
            )
            .ok()?;

        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, ptr::null_mut()).ok()?;
        let frame = frame?;
        frame.Initialize(None).ok()?;
        frame.SetSize(image.width, image.height).ok()?;
        frame.WriteSource(&bitmap, ptr::null()).ok()?;
        frame.Commit().ok()?;
        encoder.Commit().ok()?;
    }

    read_all_stream(&stream)
}

fn read_all_stream(stream: &IStream) -> Option<Vec<u8>> {
    let mut stat = STATSTG::default();
    // SAFETY: `stream` is a valid COM `IStream`.
    unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }.ok()?;
    let size = usize::try_from(stat.cbSize).ok()?;
    let mut out = Vec::new();
    out.try_reserve_exact(size).ok()?;
    out.resize(size, 0u8);

    // SAFETY: Seek back to 0 and read up to `size` bytes into `out`.
    unsafe {
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut total = 0usize;
        while total < size {
            let chunk = u32::try_from(size - total).unwrap_or(u32::MAX);
            let mut read = 0u32;
            stream
                .Read(out[total..].as_mut_ptr().cast(), chunk, Some(&mut read))
                .ok()
                .ok()?;
            if read == 0 {
                break;
            }
            total += read as usize;
        }
        out.truncate(total);
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// A 2x1 image: an opaque red pixel and a fully transparent pixel, encoded as `format`.
    pub(crate) fn sample(format: &str) -> Vec<u8> {
        let image = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 0, 0, 0],
        };
        let _com = ComGuard::init(COINIT_MULTITHREADED).unwrap();
        let factory = create_factory().unwrap();
        encode_rgba_with_factory(&factory, &image, format).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png() -> Vec<u8> {
        tests_support::sample("png")
    }

    fn written(format: &str) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join(format!("x.{format}"));
        assert!(
            WindowsImageWriter.write_image(&sample_png(), format, &path),
            "{format}"
        );
        std::fs::read(path).unwrap()
    }

    #[test]
    fn writes_each_format_kotlin_writes() {
        assert_eq!(&written("png")[..4], b"\x89PNG");
        assert_eq!(&written("jpg")[..3], b"\xFF\xD8\xFF");
        assert_eq!(&written("jpeg")[..3], b"\xFF\xD8\xFF");
        assert_eq!(&written("gif")[..4], b"GIF8");
        assert_eq!(&written("bmp")[..2], b"BM");
        let tiff = written("tiff");
        assert!(
            tiff.starts_with(b"II") || tiff.starts_with(b"MM"),
            "expected TIFF header"
        );

        let dir = tempfile::tempdir().unwrap();
        assert!(!WindowsImageWriter.write_image(&sample_png(), "webp", &dir.path().join("x")));

        let rgba = WindowsImageWriter.decode_rgba(&sample_png()).unwrap();
        assert_eq!((rgba.width, rgba.height), (2, 1));
        assert_eq!(rgba.pixels, [255, 0, 0, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn heic_svg_and_undecodable_data_are_not_written() {
        let dir = tempfile::tempdir().unwrap();
        for format in ["heic", "heif", "svg", "txt"] {
            assert!(!WindowsImageWriter.write_image(&sample_png(), format, &dir.path().join("x")));
        }
        assert!(!WindowsImageWriter.write_image(&[1, 2, 3], "png", &dir.path().join("y")));
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn formats_without_alpha_composite_over_black() {
        let bmp = WindowsImageWriter.decode_rgba(&written("bmp")).unwrap();
        assert_eq!(&bmp.pixels[..4], &[255, 0, 0, 255]);
        assert_eq!(&bmp.pixels[4..8], &[0, 0, 0, 255]);

        let png = WindowsImageWriter.decode_rgba(&written("png")).unwrap();
        assert_eq!(png.pixels[7], 0, "PNG keeps the transparent pixel");
    }

    #[test]
    fn encodes_supported_formats_to_png_and_rejects_corrupt_data() {
        let png = sample_png();
        assert_eq!(
            WindowsImageWriter.encode_png(&png).as_deref(),
            Some(png.as_slice())
        );

        for format in ["jpeg", "gif", "bmp", "tiff"] {
            let encoded = WindowsImageWriter
                .encode_png(&written(format))
                .expect(format);
            assert_eq!(&encoded[..4], b"\x89PNG", "{format}");
            assert_eq!(image_size(&encoded), Some((2, 1)), "{format}");
        }

        assert_eq!(WindowsImageWriter.encode_png(b"not an image"), None);
        assert_eq!(
            WindowsImageWriter.encode_png(b"\x89PNG\r\n\x1a\ncorrupt"),
            None
        );
    }

    #[test]
    fn encodes_mcp_images_with_alpha_and_pixel_limit_checks() {
        let dir = tempfile::tempdir().unwrap();
        let png_path = dir.path().join("alpha.png");
        std::fs::write(&png_path, sample_png()).unwrap();
        let (encoded, mime) = WindowsImageWriter
            .encode_mcp_image(&png_path, 1568, 64_000_000, 0.85)
            .expect("alpha png");
        assert_eq!(mime, "image/png");
        assert_eq!(&encoded[..4], b"\x89PNG");

        let jpg_path = dir.path().join("opaque.jpg");
        std::fs::write(&jpg_path, written("jpg")).unwrap();
        let (encoded, mime) = WindowsImageWriter
            .encode_mcp_image(&jpg_path, 1568, 64_000_000, 0.85)
            .expect("opaque jpg");
        assert_eq!(mime, "image/jpeg");
        assert_eq!(&encoded[..3], b"\xFF\xD8\xFF");

        // Header pixel limit rejects oversized images before decoding.
        assert!(
            WindowsImageWriter
                .encode_mcp_image(&png_path, 1568, 1, 0.85)
                .is_none()
        );
    }

    #[test]
    fn rejects_pixel_bomb_header_before_decoding() {
        // Valid 1-bit grayscale PNG declaring 16385 x 16384 pixels (> MAX_PIXELS = 16384^2).
        fn zlib_zeros(len: usize) -> Vec<u8> {
            let mut out = Vec::with_capacity(len / 150 + 64);
            out.extend_from_slice(&[0x78, 0x01]);
            let mut buf: u32 = 0;
            let mut nbits: u32 = 0;
            let mut put = |val: u32, bits: u32| {
                buf |= val << nbits;
                nbits += bits;
                while nbits >= 8 {
                    out.push((buf & 0xFF) as u8);
                    buf >>= 8;
                    nbits -= 8;
                }
            };
            put(1, 1);
            put(1, 2);
            if len > 0 {
                put(0x0C, 8);
                let mut rem = len - 1;
                while rem >= 258 {
                    put(0xA3, 8);
                    put(0x00, 5);
                    rem -= 258;
                }
                for _ in 0..rem {
                    put(0x0C, 8);
                }
            }
            put(0x00, 7);
            if nbits > 0 {
                out.push((buf & 0xFF) as u8);
            }
            let adler = (((len % 65_521) as u32) << 16) | 1;
            out.extend_from_slice(&adler.to_be_bytes());
            out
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

        fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(payload);
            out.extend_from_slice(&crc32_ieee(&[kind, payload]).to_be_bytes());
        }

        let (width, height) = (16_385u32, 16_384u32);
        let idat = zlib_zeros((1 + (width as usize).div_ceil(8)) * height as usize);
        let mut bomb = Vec::with_capacity(idat.len() + 64);
        bomb.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[1, 0, 0, 0, 0]);
        push_chunk(&mut bomb, b"IHDR", &ihdr);
        push_chunk(&mut bomb, b"IDAT", &idat);
        push_chunk(&mut bomb, b"IEND", &[]);

        assert!(!can_decode(&bomb));
        assert!(WindowsImageWriter.encode_png(&bomb).is_none());
        assert!(WindowsImageWriter.decode_rgba(&bomb).is_none());
    }
}
