//! Image decoding and encoding through Apple's ImageIO framework (`CGImageSource`,
//! `CGImageDestination`).
//!
//! The formats follow the JDK's ImageIO writers that Kotlin's `DesktopImageHandler` uses: PNG,
//! JPEG, GIF, BMP, and TIFF (WebP is encoded by the capture layer from
//! [`ImageWriter::decode_rgba`]). JPEG and BMP have no alpha, so, as Kotlin
//! redraws such an image on an opaque RGB image, transparent pixels are composited over black.
//! HEIC, HEIF, and SVG are not written, matching Kotlin's ImageIO behavior.
//! The image is decoded at its pixel size; AWT scales a TIFF by its resolution, which this does
//! not (see `docs/rewrite/divergences/capture.md`).

use std::ffi::c_void;
use std::path::Path;

use objc2_core_foundation::{
    CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFURL, CFURLPathStyle,
    CGAffineTransform, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGColorSpaceModel, CGContext,
    CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGInterpolationQuality, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
    kCGImagePropertyDPIHeight, kCGImagePropertyDPIWidth, kCGImagePropertyOrientation,
    kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
};
use tracing::warn;

use crate::image::{ImageWriter, RgbaImage};

struct DecodedImage {
    image: CFRetained<CGImage>,
    frame_count: usize,
    was_reoriented: bool,
    dpi: Option<(f64, f64)>,
}

fn srgb_color_space() -> Option<CFRetained<CGColorSpace>> {
    // SAFETY: `kCGColorSpaceSRGB` is a static CoreGraphics CFString constant.
    CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .or_else(CGColorSpace::new_device_rgb)
}

fn cf_number_u64(dict: &CFDictionary, key: &CFString) -> Option<u64> {
    let key_ptr: *const c_void = std::ptr::from_ref(key).cast();
    // SAFETY: `dict` is a valid CFDictionary and `key` is a valid CFString.
    let val_ptr = unsafe { dict.value(key_ptr) };
    if val_ptr.is_null() {
        return None;
    }
    // SAFETY: ImageIO numeric property values are CFNumber instances.
    let num: &CFNumber = unsafe { &*val_ptr.cast::<CFNumber>() };
    num.as_i64().and_then(|v| u64::try_from(v).ok())
}

fn cf_number_f64(dict: &CFDictionary, key: &CFString) -> Option<f64> {
    let key_ptr: *const c_void = std::ptr::from_ref(key).cast();
    // SAFETY: `dict` is a valid CFDictionary and `key` is a valid CFString.
    let val_ptr = unsafe { dict.value(key_ptr) };
    if val_ptr.is_null() {
        return None;
    }
    // SAFETY: ImageIO numeric property values are CFNumber instances.
    let num: &CFNumber = unsafe { &*val_ptr.cast::<CFNumber>() };
    num.as_f64()
        .or_else(|| num.as_i64().map(|v| v as f64))
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn extract_orientation_and_dpi(props: Option<&CFDictionary>) -> (u32, Option<(f64, f64)>) {
    let Some(props) = props else {
        return (1, None);
    };
    // SAFETY: ImageIO property keys are static CFString constants.
    let (orientation, dpi_w, dpi_h) = unsafe {
        (
            cf_number_u64(props, kCGImagePropertyOrientation)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|v| (1..=8).contains(v))
                .unwrap_or(1),
            cf_number_f64(props, kCGImagePropertyDPIWidth),
            cf_number_f64(props, kCGImagePropertyDPIHeight),
        )
    };
    let dpi = match (dpi_w, dpi_h) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => None,
    };
    (orientation, dpi)
}

/// Applies EXIF orientation `2..=8` to `image` in sRGB color space, returning the oriented image.
/// Orientation `1` (or unrecognized values) returns `None` to indicate no rotation was needed.
fn apply_exif_orientation(image: &CGImage, orientation: u32) -> Option<CFRetained<CGImage>> {
    if !(2..=8).contains(&orientation) {
        return None;
    }
    let src_w = CGImage::width(Some(image));
    let src_h = CGImage::height(Some(image));
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let (dst_w, dst_h) = if orientation >= 5 {
        (src_h, src_w)
    } else {
        (src_w, src_h)
    };
    let pixel_count = dst_w.checked_mul(dst_h)?;
    if pixel_count > MAX_PIXELS {
        return None;
    }
    let len = pixel_count.checked_mul(4)?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0u8);

    let opaque = !cg_image_has_alpha(image);
    let alpha = if opaque {
        CGImageAlphaInfo::NoneSkipLast
    } else {
        CGImageAlphaInfo::PremultipliedLast
    };
    let space = srgb_color_space()?;
    // SAFETY: `pixels` holds `dst_h` rows of `dst_w * 4` bytes and outlives `context`.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            dst_w,
            dst_h,
            8,
            dst_w * 4,
            Some(&space),
            alpha.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }?;
    if opaque {
        CGContext::set_rgb_fill_color(Some(&context), 0.0, 0.0, 0.0, 1.0);
        CGContext::fill_rect(Some(&context), rect(dst_w, dst_h));
    }

    let w = src_w as f64;
    let h = src_h as f64;
    let transform = match orientation {
        // Flip horizontal
        2 => CGAffineTransform {
            a: -1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: w,
            ty: 0.0,
        },
        // Rotate 180°
        3 => CGAffineTransform {
            a: -1.0,
            b: 0.0,
            c: 0.0,
            d: -1.0,
            tx: w,
            ty: h,
        },
        // Flip vertical
        4 => CGAffineTransform {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: -1.0,
            tx: 0.0,
            ty: h,
        },
        // Transpose (flip horizontal + rotate 90° CCW)
        5 => CGAffineTransform {
            a: 0.0,
            b: -1.0,
            c: -1.0,
            d: 0.0,
            tx: h,
            ty: w,
        },
        // Rotate 90° CW
        6 => CGAffineTransform {
            a: 0.0,
            b: -1.0,
            c: 1.0,
            d: 0.0,
            tx: 0.0,
            ty: w,
        },
        // Transverse (flip horizontal + rotate 90° CW)
        7 => CGAffineTransform {
            a: 0.0,
            b: 1.0,
            c: 1.0,
            d: 0.0,
            tx: 0.0,
            ty: 0.0,
        },
        // Rotate 90° CCW
        8 => CGAffineTransform {
            a: 0.0,
            b: 1.0,
            c: -1.0,
            d: 0.0,
            tx: h,
            ty: 0.0,
        },
        _ => unreachable!(),
    };
    CGContext::concat_ctm(Some(&context), transform);
    CGContext::draw_image(Some(&context), rect(src_w, src_h), Some(image));
    CGBitmapContextCreateImage(Some(&context))
}

fn color_space_needs_srgb_normalization(space: &CGColorSpace) -> bool {
    match CGColorSpace::model(Some(space)) {
        // Keep untagged/standard grayscale PNGs intact (both 8-bit and 16-bit).
        CGColorSpaceModel::Monochrome => false,
        CGColorSpaceModel::RGB => {
            if let Some(name) = CGColorSpace::name(Some(space)) {
                // SAFETY: `kCGColorSpaceSRGB` is a static CoreGraphics CFString constant.
                return &*name != unsafe { kCGColorSpaceSRGB };
            }
            space.is_wide_gamut_rgb() || CGColorSpace::icc_data(Some(space)).is_some()
        }
        CGColorSpaceModel::Indexed => CGColorSpace::base_color_space(Some(space))
            .is_some_and(|base| color_space_needs_srgb_normalization(&base)),
        CGColorSpaceModel::CMYK
        | CGColorSpaceModel::Lab
        | CGColorSpaceModel::DeviceN
        | CGColorSpaceModel::XYZ => true,
        _ => false,
    }
}

fn needs_srgb_normalization(image: &CGImage) -> bool {
    CGImage::color_space(Some(image))
        .is_some_and(|space| color_space_needs_srgb_normalization(&space))
}

/// Validates `kCGImagePropertyPixelWidth * kCGImagePropertyPixelHeight` from an ImageIO
/// properties dictionary before decoding pixels (decompression-bomb guard).
fn header_dimensions_within_limit(props: &CFDictionary, max_pixels: u64) -> Option<(u64, u64)> {
    // SAFETY: `kCGImagePropertyPixelWidth` / `Height` are static ImageIO CFStrings.
    let (width, height) = unsafe {
        (
            cf_number_u64(props, kCGImagePropertyPixelWidth)?,
            cf_number_u64(props, kCGImagePropertyPixelHeight)?,
        )
    };
    if width == 0 || height == 0 || width.saturating_mul(height) > max_pixels {
        warn!(
            width,
            height, max_pixels, "macOS ImageIO rejected image exceeding pixel limit"
        );
        return None;
    }
    Some((width, height))
}

fn decode_with_metadata(data: &[u8]) -> Option<DecodedImage> {
    decode_with_metadata_bounded(data, MAX_PIXELS)
}

fn decode_with_metadata_bounded(data: &[u8], max_pixels: usize) -> Option<DecodedImage> {
    let data = CFData::from_bytes(data);
    // SAFETY: no options dictionary is passed.
    unsafe {
        let source = CGImageSource::with_data(&data, None)?;
        let frame_count = source.count();
        if frame_count == 0 {
            return None;
        }
        // Check pixel dimensions from the header BEFORE decoding pixels (decompression-bomb guard),
        // matching `encode_mcp_image_macos`.
        let props = source.properties_at_index(0, None)?;
        header_dimensions_within_limit(&props, max_pixels as u64)?;
        let (orientation, raw_dpi) = extract_orientation_and_dpi(Some(&props));
        let raw_image = source.image_at_index(0, None)?;
        let decoded_pixels =
            CGImage::width(Some(&raw_image)).checked_mul(CGImage::height(Some(&raw_image)))?;
        if decoded_pixels == 0 || decoded_pixels > max_pixels {
            warn!(
                width = CGImage::width(Some(&raw_image)),
                height = CGImage::height(Some(&raw_image)),
                max_pixels,
                "macOS ImageIO rejected decoded image exceeding pixel limit"
            );
            return None;
        }
        if (2..=8).contains(&orientation) {
            let rotated = apply_exif_orientation(&raw_image, orientation)?;
            let dpi = raw_dpi.map(|(w, h)| if orientation >= 5 { (h, w) } else { (w, h) });
            Some(DecodedImage {
                image: rotated,
                frame_count,
                was_reoriented: true,
                dpi,
            })
        } else {
            Some(DecodedImage {
                image: raw_image,
                frame_count,
                was_reoriented: false,
                dpi: raw_dpi,
            })
        }
    }
}

fn should_passthrough_png(data: &[u8], decoded: &DecodedImage) -> bool {
    data.starts_with(b"\x89PNG\r\n\x1a\n")
        && (decoded.frame_count > 1
            || (!decoded.was_reoriented && !needs_srgb_normalization(&decoded.image)))
}

/// Decodes the first image of `data`, applying any EXIF orientation transform.
pub fn decode(data: &[u8]) -> Option<CFRetained<CGImage>> {
    decode_with_metadata(data).map(|decoded| decoded.image)
}

/// The display-oriented pixel width and height of the first image of `data`.
#[cfg(test)]
pub(crate) fn image_size(data: &[u8]) -> Option<(usize, usize)> {
    objc2::rc::autoreleasepool(|_| {
        let image = decode(data)?;
        Some((CGImage::width(Some(&image)), CGImage::height(Some(&image))))
    })
}

/// The uniform type identifier ImageIO writes for a file extension, or `None` for the formats
/// Kotlin's ImageIO does not write (HEIC, HEIF, SVG) and WebP.
fn type_identifier(format: &str) -> Option<&'static str> {
    Some(match format {
        "png" => "public.png",
        "jpg" | "jpeg" => "public.jpeg",
        "gif" => "com.compuserve.gif",
        "bmp" => "com.microsoft.bmp",
        "tiff" => "public.tiff",
        _ => return None,
    })
}

fn has_alpha(format: &str) -> bool {
    !matches!(format, "jpg" | "jpeg" | "bmp")
}

fn rect(width: usize, height: usize) -> CGRect {
    CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    )
}

/// The most pixels [`draw`] allocates a bitmap for (16384 x 16384, 1 GiB of RGBA); a larger
/// image is not drawn.
const MAX_PIXELS: usize = 16384 * 16384;

/// An 8-bit RGBA bitmap of `image`'s size, drawn over opaque black when `opaque`, and its
/// pixels (premultiplied when not opaque).
fn draw(image: &CGImage, opaque: bool) -> Option<(CFRetained<CGContext>, Vec<u8>)> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    let pixel_count = width.checked_mul(height)?;
    if pixel_count > MAX_PIXELS {
        return None;
    }
    // An allocation failure aborts the process, so it is tried first.
    let len = pixel_count.checked_mul(4)?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0u8);
    let alpha = if opaque {
        CGImageAlphaInfo::NoneSkipLast
    } else {
        CGImageAlphaInfo::PremultipliedLast
    };
    let space = srgb_color_space()?;
    // SAFETY: `pixels` holds `height` rows of `width * 4` bytes and outlives the context, which
    // is only used inside this function and by the caller while `pixels` is alive.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            alpha.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }?;
    if opaque {
        CGContext::set_rgb_fill_color(Some(&context), 0.0, 0.0, 0.0, 1.0);
        CGContext::fill_rect(Some(&context), rect(width, height));
    }
    CGContext::draw_image(Some(&context), rect(width, height), Some(image));
    Some((context, pixels))
}

fn rgba(image: &CGImage) -> Option<RgbaImage> {
    let (_context, mut pixels) = draw(image, false)?;
    unpremultiply(&mut pixels);
    Some(RgbaImage {
        width: u32::try_from(CGImage::width(Some(image))).ok()?,
        height: u32::try_from(CGImage::height(Some(image))).ok()?,
        pixels,
    })
}

fn dpi_properties(dpi: Option<(f64, f64)>) -> Option<CFRetained<CFDictionary<CFString, CFNumber>>> {
    let (dpi_w, dpi_h) = dpi?;
    if !dpi_w.is_finite() || !dpi_h.is_finite() || dpi_w <= 0.0 || dpi_h <= 0.0 {
        return None;
    }
    let w_num = CFNumber::new_f64(dpi_w);
    let h_num = CFNumber::new_f64(dpi_h);
    // SAFETY: `kCGImagePropertyDPIWidth` and `kCGImagePropertyDPIHeight` are static CFStrings.
    Some(unsafe {
        CFDictionary::from_slices(
            &[kCGImagePropertyDPIWidth, kCGImagePropertyDPIHeight],
            &[&*w_num, &*h_num],
        )
    })
}

fn encode(image: &CGImage, format: &str, dpi: Option<(f64, f64)>) -> Option<Vec<u8>> {
    let identifier = type_identifier(format)?;
    let converted;
    let image = if !has_alpha(format) {
        let (context, _pixels) = draw(image, true)?;
        converted = CGBitmapContextCreateImage(Some(&context))?;
        &converted
    } else if needs_srgb_normalization(image) {
        let (context, _pixels) = draw(image, !cg_image_has_alpha(image))?;
        converted = CGBitmapContextCreateImage(Some(&context))?;
        &converted
    } else {
        image
    };
    let output = CFMutableData::new(None, 0)?;
    let props = dpi_properties(dpi);
    // SAFETY: destination and optional properties dictionary are valid CoreFoundation objects.
    unsafe {
        let destination = CGImageDestination::with_data(
            &output,
            &CFString::from_static_str(identifier),
            1,
            None,
        )?;
        destination.add_image(image, props.as_deref().map(CFDictionary::as_opaque));
        if !destination.finalize() {
            return None;
        }
    }
    Some(output.to_vec())
}

/// Straight alpha from premultiplied RGBA, in place.
fn unpremultiply(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha == 0 || alpha == 255 {
            continue;
        }
        for channel in &mut pixel[..3] {
            *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
        }
    }
}

/// The macOS [`ImageWriter`].
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosImageWriter;

impl ImageWriter for MacosImageWriter {
    fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage> {
        objc2::rc::autoreleasepool(|_| rgba(&*decode(data)?))
    }

    fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
        objc2::rc::autoreleasepool(|_| {
            let decoded = decode_with_metadata(data)?;
            if should_passthrough_png(data, &decoded) {
                return Some(data.to_vec());
            }
            encode(&decoded.image, "png", decoded.dpi)
        })
    }

    fn encode_rgba_png(&self, image: &RgbaImage) -> Option<Vec<u8>> {
        objc2::rc::autoreleasepool(|_| {
            let width = usize::try_from(image.width).ok()?;
            let height = usize::try_from(image.height).ok()?;
            let pixel_count = width.checked_mul(height)?;
            if pixel_count == 0 || pixel_count > MAX_PIXELS || image.pixels.len() != pixel_count * 4
            {
                return None;
            }
            let mut premultiplied = Vec::new();
            premultiplied.try_reserve_exact(image.pixels.len()).ok()?;
            for px in image.pixels.as_chunks::<4>().0 {
                let a = u32::from(px[3]);
                premultiplied.push(((u32::from(px[0]) * a + 127) / 255) as u8);
                premultiplied.push(((u32::from(px[1]) * a + 127) / 255) as u8);
                premultiplied.push(((u32::from(px[2]) * a + 127) / 255) as u8);
                premultiplied.push(px[3]);
            }
            let space = srgb_color_space()?;
            // SAFETY: `premultiplied` holds `height` rows of `width * 4` bytes and outlives
            // `context`.
            let context = unsafe {
                CGBitmapContextCreate(
                    premultiplied.as_mut_ptr().cast::<c_void>(),
                    width,
                    height,
                    8,
                    width * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }?;
            let cg_image = CGBitmapContextCreateImage(Some(&context))?;
            encode(&cg_image, "png", None)
        })
    }

    fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
        let encoded = objc2::rc::autoreleasepool(|_| {
            let decoded = decode_with_metadata(data)?;
            if format == "png" && should_passthrough_png(data, &decoded) {
                return Some(data.to_vec());
            }
            encode(&decoded.image, format, decoded.dpi)
        });
        let Some(encoded) = encoded else {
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

    fn encode_mcp_image(
        &self,
        path: &Path,
        max_edge: u32,
        max_source_pixels: u64,
        jpeg_quality: f32,
    ) -> Option<(Vec<u8>, &'static str)> {
        objc2::rc::autoreleasepool(|_| {
            encode_mcp_image_macos(path, max_edge, max_source_pixels, jpeg_quality)
        })
    }

    fn encode_jpeg_thumbnail(
        &self,
        path: &Path,
        max_edge: u32,
        max_source_pixels: u64,
        jpeg_quality: f32,
    ) -> Option<Vec<u8>> {
        objc2::rc::autoreleasepool(|_| {
            encode_jpeg_thumbnail_macos(path, max_edge, max_source_pixels, jpeg_quality)
        })
    }

    fn encode_rgba_jpeg(&self, image: &RgbaImage, jpeg_quality: f32) -> Option<Vec<u8>> {
        objc2::rc::autoreleasepool(|_| encode_rgba_jpeg_macos(image, jpeg_quality))
    }
}

fn cg_image_has_alpha(image: &CGImage) -> bool {
    !matches!(
        CGImage::alpha_info(Some(image)),
        CGImageAlphaInfo::None | CGImageAlphaInfo::NoneSkipLast | CGImageAlphaInfo::NoneSkipFirst
    )
}

fn downscale_cg_image(image: &CGImage, max_edge: u32, opaque: bool) -> Option<CFRetained<CGImage>> {
    let src_w = CGImage::width(Some(image));
    let src_h = CGImage::height(Some(image));
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let longest = src_w.max(src_h) as f64;
    let scale = (f64::from(max_edge) / longest).min(1.0);
    let dst_w = ((src_w as f64 * scale).round() as usize).max(1);
    let dst_h = ((src_h as f64 * scale).round() as usize).max(1);
    let pixel_count = dst_w.checked_mul(dst_h)?;
    if pixel_count > MAX_PIXELS {
        return None;
    }
    let len = pixel_count.checked_mul(4)?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0u8);
    let alpha = if opaque {
        CGImageAlphaInfo::NoneSkipLast
    } else {
        CGImageAlphaInfo::PremultipliedLast
    };
    let space = srgb_color_space()?;
    // SAFETY: `pixels` holds `dst_h` rows of `dst_w * 4` bytes and outlives `context`.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            dst_w,
            dst_h,
            8,
            dst_w * 4,
            Some(&space),
            alpha.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }?;
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::Medium);
    if opaque {
        CGContext::set_rgb_fill_color(Some(&context), 0.0, 0.0, 0.0, 1.0);
        CGContext::fill_rect(Some(&context), rect(dst_w, dst_h));
    }
    CGContext::draw_image(Some(&context), rect(dst_w, dst_h), Some(image));
    CGBitmapContextCreateImage(Some(&context))
}

fn encode_mcp_image_macos(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
    jpeg_quality: f32,
) -> Option<(Vec<u8>, &'static str)> {
    let path_str = path.to_str()?;
    let cf_path = CFString::from_str(path_str);
    let url = CFURL::with_file_system_path(
        None,
        Some(&cf_path),
        CFURLPathStyle::CFURLPOSIXPathStyle,
        false,
    )?;
    // SAFETY: URL is valid; no options dictionary is passed.
    let source = unsafe { CGImageSource::with_url(&url, None)? };
    // SAFETY: source is valid.
    if unsafe { source.count() } == 0 {
        return None;
    }
    // Check pixel dimensions from the header BEFORE decoding pixels (decompression-bomb guard).
    // SAFETY: source is valid; no options dictionary is passed.
    let props = unsafe { source.properties_at_index(0, None)? };
    header_dimensions_within_limit(&props, max_source_pixels)?;
    let (orientation, _dpi) = extract_orientation_and_dpi(Some(&props));
    // SAFETY: source is valid; header dimensions are within limit.
    let raw_image = unsafe { source.image_at_index(0, None)? };
    let decoded_pixels = u64::try_from(CGImage::width(Some(&raw_image)))
        .ok()?
        .saturating_mul(u64::try_from(CGImage::height(Some(&raw_image))).ok()?);
    if decoded_pixels == 0 || decoded_pixels > max_source_pixels {
        return None;
    }
    let image = if (2..=8).contains(&orientation) {
        apply_exif_orientation(&raw_image, orientation)?
    } else {
        raw_image
    };
    let has_alpha = cg_image_has_alpha(&image);
    let scaled = downscale_cg_image(&image, max_edge, !has_alpha)?;

    let output = CFMutableData::new(None, 0)?;
    let (uti, mime) = if has_alpha {
        ("public.png", "image/png")
    } else {
        ("public.jpeg", "image/jpeg")
    };
    // SAFETY: destination and options are valid CoreFoundation objects.
    unsafe {
        let destination =
            CGImageDestination::with_data(&output, &CFString::from_static_str(uti), 1, None)?;
        if has_alpha {
            destination.add_image(&scaled, None);
        } else {
            let quality_num = CFNumber::new_f32(jpeg_quality);
            let opts = CFDictionary::from_slices(
                &[kCGImageDestinationLossyCompressionQuality],
                &[&*quality_num],
            );
            destination.add_image(&scaled, Some(opts.as_opaque()));
        }
        if !destination.finalize() {
            return None;
        }
    }
    Some((output.to_vec(), mime))
}

fn encode_cg_image_jpeg(image: &CGImage, jpeg_quality: f32) -> Option<Vec<u8>> {
    let quality = if jpeg_quality.is_finite() {
        jpeg_quality.clamp(0.05, 1.0)
    } else {
        0.75
    };
    let output = CFMutableData::new(None, 0)?;
    // SAFETY: destination and options are valid CoreFoundation objects.
    unsafe {
        let destination = CGImageDestination::with_data(
            &output,
            &CFString::from_static_str("public.jpeg"),
            1,
            None,
        )?;
        let quality_num = CFNumber::new_f32(quality);
        let opts = CFDictionary::from_slices(
            &[kCGImageDestinationLossyCompressionQuality],
            &[&*quality_num],
        );
        destination.add_image(image, Some(opts.as_opaque()));
        if !destination.finalize() {
            return None;
        }
    }
    Some(output.to_vec())
}

fn encode_jpeg_thumbnail_macos(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
    jpeg_quality: f32,
) -> Option<Vec<u8>> {
    if max_edge == 0 {
        return None;
    }
    let path_str = path.to_str()?;
    let cf_path = CFString::from_str(path_str);
    let url = CFURL::with_file_system_path(
        None,
        Some(&cf_path),
        CFURLPathStyle::CFURLPOSIXPathStyle,
        false,
    )?;
    // SAFETY: URL is valid; no options dictionary is passed.
    let source = unsafe { CGImageSource::with_url(&url, None)? };
    // SAFETY: source is valid.
    if unsafe { source.count() } == 0 {
        return None;
    }
    // Check pixel dimensions from the header BEFORE decoding pixels (decompression-bomb guard).
    // SAFETY: source is valid; no options dictionary is passed.
    let props = unsafe { source.properties_at_index(0, None)? };
    let cap = max_source_pixels.min(MAX_PIXELS as u64);
    header_dimensions_within_limit(&props, cap)?;
    let (orientation, _dpi) = extract_orientation_and_dpi(Some(&props));
    // SAFETY: source is valid; header dimensions are within limit.
    let raw_image = unsafe { source.image_at_index(0, None)? };
    let decoded_pixels = u64::try_from(CGImage::width(Some(&raw_image)))
        .ok()?
        .saturating_mul(u64::try_from(CGImage::height(Some(&raw_image))).ok()?);
    if decoded_pixels == 0 || decoded_pixels > cap {
        return None;
    }
    let image = if (2..=8).contains(&orientation) {
        apply_exif_orientation(&raw_image, orientation)?
    } else {
        raw_image
    };
    let scaled = downscale_cg_image(&image, max_edge, true)?;
    encode_cg_image_jpeg(&scaled, jpeg_quality)
}

fn encode_rgba_jpeg_macos(image: &RgbaImage, jpeg_quality: f32) -> Option<Vec<u8>> {
    let width = usize::try_from(image.width).ok()?;
    let height = usize::try_from(image.height).ok()?;
    let pixel_count = width.checked_mul(height)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS || image.pixels.len() != pixel_count * 4 {
        return None;
    }
    // Composite straight RGBA over opaque black into RGBX (`NoneSkipLast`).
    let mut rgbx = Vec::new();
    rgbx.try_reserve_exact(image.pixels.len()).ok()?;
    for px in image.pixels.as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        rgbx.push(((u32::from(px[0]) * a + 127) / 255) as u8);
        rgbx.push(((u32::from(px[1]) * a + 127) / 255) as u8);
        rgbx.push(((u32::from(px[2]) * a + 127) / 255) as u8);
        rgbx.push(255);
    }
    let space = srgb_color_space()?;
    // SAFETY: `rgbx` holds `height` rows of `width * 4` bytes and outlives `context`.
    let context = unsafe {
        CGBitmapContextCreate(
            rgbx.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }?;
    let cg_image = CGBitmapContextCreateImage(Some(&context))?;
    encode_cg_image_jpeg(&cg_image, jpeg_quality)
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// A 2x1 image, an opaque red pixel and a fully transparent one, encoded as `format`.
    pub fn sample(format: &str) -> Vec<u8> {
        let space = srgb_color_space().unwrap();
        let mut raw = [255u8, 0, 0, 255, 0, 0, 0, 0];
        // SAFETY: `raw` is one row of two RGBA pixels and outlives the context.
        let context = unsafe {
            CGBitmapContextCreate(
                raw.as_mut_ptr().cast(),
                2,
                1,
                8,
                8,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
        }
        .unwrap();
        let image = CGBitmapContextCreateImage(Some(&context)).unwrap();
        encode(&image, format, None).unwrap()
    }

    /// Produces a valid RFC 1950/1951 fixed-Huffman zlib stream that decompresses to `len` zero
    /// bytes without requiring any extra compression dependency.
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
        put(1, 1); // BFINAL = 1
        put(1, 2); // BTYPE = 01 (fixed Huffman)
        if len > 0 {
            put(0x0C, 8); // literal 0x00 (code 0x30 bit-reversed)
            let mut rem = len - 1;
            while rem >= 258 {
                put(0xA3, 8); // length 258 = symbol 285 (code 0xC5 bit-reversed)
                put(0x00, 5); // distance 1 = symbol 0
                rem -= 258;
            }
            for _ in 0..rem {
                put(0x0C, 8);
            }
        }
        put(0x00, 7); // end-of-block = symbol 256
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

    fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        let crc = crc32_ieee(&[kind, payload]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    /// A valid 1-bit grayscale PNG of `width x height` black pixels (~211 KiB for 16385 x 16384),
    /// accepted by ImageIO header parsing so decompression-bomb tests exercise the pixel-count
    /// guard rather than failing earlier on corrupt framing.
    pub fn valid_zero_png(width: u32, height: u32) -> Vec<u8> {
        let row_bytes = 1usize + (width as usize).div_ceil(8);
        let raw_len = row_bytes.checked_mul(height as usize).unwrap();
        let idat = zlib_zeros(raw_len);
        let mut out = Vec::with_capacity(idat.len() + 64);
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[1, 0, 0, 0, 0]); // 1-bit grayscale, non-interlaced
        push_png_chunk(&mut out, b"IHDR", &ihdr);
        push_png_chunk(&mut out, b"IDAT", &idat);
        push_png_chunk(&mut out, b"IEND", &[]);
        out
    }

    /// A minimal truncated PNG declaring `width x height` in `IHDR` with an empty zlib stream,
    /// used to verify fail-closed rejection when ImageIO omits header dimensions.
    pub fn truncated_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        push_png_chunk(&mut out, b"IHDR", &ihdr);
        push_png_chunk(&mut out, b"IDAT", &zlib_zeros(0));
        push_png_chunk(&mut out, b"IEND", &[]);
        out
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
            MacosImageWriter.write_image(&sample_png(), format, &path),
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
        assert_eq!(&written("tiff")[..2], b"MM");
        let dir = tempfile::tempdir().unwrap();
        assert!(!MacosImageWriter.write_image(&sample_png(), "webp", &dir.path().join("x")));
        let rgba = MacosImageWriter.decode_rgba(&sample_png()).unwrap();
        assert_eq!((rgba.width, rgba.height), (2, 1));
        assert_eq!(rgba.pixels, [255, 0, 0, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn heic_svg_and_undecodable_data_are_not_written() {
        let dir = tempfile::tempdir().unwrap();
        for format in ["heic", "heif", "svg", "txt"] {
            assert!(!MacosImageWriter.write_image(&sample_png(), format, &dir.path().join("x")));
        }
        assert!(!MacosImageWriter.write_image(&[1, 2, 3], "png", &dir.path().join("y")));
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn formats_without_alpha_composite_over_black() {
        let image = decode(&written("bmp")).unwrap();
        let (_context, pixels) = draw(&image, false).unwrap();
        assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
        assert_eq!(&pixels[4..8], &[0, 0, 0, 255]);
        let image = decode(&written("png")).unwrap();
        let (_context, pixels) = draw(&image, false).unwrap();
        assert_eq!(pixels[7], 0, "PNG keeps the transparent pixel");
    }

    #[test]
    fn unpremultiplies() {
        let mut pixels = [64, 32, 0, 128, 10, 10, 10, 0, 1, 2, 3, 255];
        unpremultiply(&mut pixels);
        assert_eq!(pixels, [128, 64, 0, 128, 10, 10, 10, 0, 1, 2, 3, 255]);
    }

    #[test]
    fn encodes_supported_formats_to_png_and_rejects_corrupt_data() {
        let png = sample_png();
        assert_eq!(
            MacosImageWriter.encode_png(&png).as_deref(),
            Some(png.as_slice())
        );

        for format in ["jpeg", "gif", "bmp", "tiff"] {
            let encoded = MacosImageWriter.encode_png(&written(format)).expect(format);
            assert_eq!(&encoded[..4], b"\x89PNG", "{format}");
            assert_eq!(image_size(&encoded), Some((2, 1)), "{format}");
        }

        assert_eq!(MacosImageWriter.encode_png(b"not an image"), None);
        assert_eq!(
            MacosImageWriter.encode_png(b"\x89PNG\r\n\x1a\ncorrupt"),
            None
        );
    }

    fn encode_with_props(
        image: &CGImage,
        uti: &'static str,
        orientation: Option<i32>,
        dpi: Option<(f64, f64)>,
    ) -> Vec<u8> {
        let output = CFMutableData::new(None, 0).unwrap();
        let mut keys: Vec<&CFString> = Vec::new();
        let mut nums: Vec<CFRetained<CFNumber>> = Vec::new();
        // SAFETY: ImageIO property keys are static CFString constants.
        unsafe {
            if let Some(o) = orientation {
                keys.push(kCGImagePropertyOrientation);
                nums.push(CFNumber::new_i32(o));
            }
            if let Some((w, h)) = dpi {
                keys.push(kCGImagePropertyDPIWidth);
                nums.push(CFNumber::new_f64(w));
                keys.push(kCGImagePropertyDPIHeight);
                nums.push(CFNumber::new_f64(h));
            }
            let vals: Vec<&CFNumber> = nums.iter().map(|n| &**n).collect();
            let props = if keys.is_empty() {
                None
            } else {
                Some(CFDictionary::from_slices(&keys, &vals))
            };
            let dest =
                CGImageDestination::with_data(&output, &CFString::from_static_str(uti), 1, None)
                    .unwrap();
            dest.add_image(image, props.as_deref().map(CFDictionary::as_opaque));
            assert!(dest.finalize());
        }
        output.to_vec()
    }

    fn make_asymmetric_3x2_image() -> CFRetained<CGImage> {
        // 3x2 RGBA image (row 0 = top, row 1 = bottom):
        // Row 0: TL=Red(255,0,0), TM=White(255,255,255), TR=Green(0,255,0)
        // Row 1: BL=Blue(0,0,255), BM=Gray(128,128,128), BR=Yellow(255,255,0)
        let mut raw: [u8; 3 * 2 * 4] = [
            255, 0, 0, 255, 255, 255, 255, 255, 0, 255, 0, 255, // top row
            0, 0, 255, 255, 128, 128, 128, 255, 255, 255, 0, 255, // bottom row
        ];
        let space = srgb_color_space().unwrap();
        // SAFETY: `raw` is 2 rows of 12 bytes and outlives the context.
        let context = unsafe {
            CGBitmapContextCreate(
                raw.as_mut_ptr().cast(),
                3,
                2,
                8,
                3 * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
        }
        .unwrap();
        CGBitmapContextCreateImage(Some(&context)).unwrap()
    }

    fn pixel_at(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width + x) * 4) as usize;
        [
            img.pixels[i],
            img.pixels[i + 1],
            img.pixels[i + 2],
            img.pixels[i + 3],
        ]
    }

    fn read_raw_orientation_and_dpi(data: &[u8]) -> (u32, Option<(f64, f64)>) {
        let cf_data = CFData::from_bytes(data);
        // SAFETY: no options dictionary is passed.
        unsafe {
            let source = CGImageSource::with_data(&cf_data, None).unwrap();
            let props = source.properties_at_index(0, None);
            extract_orientation_and_dpi(props.as_deref())
        }
    }

    #[test]
    fn applies_all_exif_orientations_and_swaps_dpi_for_transposed_orientations() {
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];
        let yellow = [255, 255, 0, 255];

        struct ExifCase {
            orientation: i32,
            width: u32,
            height: u32,
            tl: [u8; 4],
            tr: [u8; 4],
            bl: [u8; 4],
            br: [u8; 4],
        }

        let cases = [
            ExifCase {
                orientation: 2,
                width: 3,
                height: 2,
                tl: green,
                tr: red,
                bl: yellow,
                br: blue,
            },
            ExifCase {
                orientation: 3,
                width: 3,
                height: 2,
                tl: yellow,
                tr: blue,
                bl: green,
                br: red,
            },
            ExifCase {
                orientation: 4,
                width: 3,
                height: 2,
                tl: blue,
                tr: yellow,
                bl: red,
                br: green,
            },
            ExifCase {
                orientation: 5,
                width: 2,
                height: 3,
                tl: red,
                tr: blue,
                bl: green,
                br: yellow,
            },
            ExifCase {
                orientation: 6,
                width: 2,
                height: 3,
                tl: blue,
                tr: red,
                bl: yellow,
                br: green,
            },
            ExifCase {
                orientation: 7,
                width: 2,
                height: 3,
                tl: yellow,
                tr: green,
                bl: blue,
                br: red,
            },
            ExifCase {
                orientation: 8,
                width: 2,
                height: 3,
                tl: green,
                tr: yellow,
                bl: red,
                br: blue,
            },
        ];

        let base = make_asymmetric_3x2_image();
        for ExifCase {
            orientation,
            width: exp_w,
            height: exp_h,
            tl: exp_tl,
            tr: exp_tr,
            bl: exp_bl,
            br: exp_br,
        } in cases
        {
            let tiff =
                encode_with_props(&base, "public.tiff", Some(orientation), Some((144.0, 72.0)));
            assert_eq!(
                image_size(&tiff),
                Some((exp_w as usize, exp_h as usize)),
                "orientation {orientation}"
            );

            let png = MacosImageWriter.encode_png(&tiff).unwrap();
            let (out_orientation, out_dpi) = read_raw_orientation_and_dpi(&png);
            assert_eq!(out_orientation, 1, "orientation {orientation} normalized");
            let (dpi_w, dpi_h) = out_dpi.expect("DPI preserved");
            let (exp_dpi_w, exp_dpi_h) = if orientation >= 5 {
                (72.0, 144.0)
            } else {
                (144.0, 72.0)
            };
            assert!(
                (dpi_w - exp_dpi_w).abs() < 1.0 && (dpi_h - exp_dpi_h).abs() < 1.0,
                "orientation {orientation}: expected DPI ({exp_dpi_w}, {exp_dpi_h}), got ({dpi_w}, {dpi_h})"
            );

            let rgba = MacosImageWriter.decode_rgba(&png).unwrap();
            assert_eq!((rgba.width, rgba.height), (exp_w, exp_h));
            assert_eq!(
                pixel_at(&rgba, 0, 0),
                exp_tl,
                "orientation {orientation} TL"
            );
            assert_eq!(
                pixel_at(&rgba, exp_w - 1, 0),
                exp_tr,
                "orientation {orientation} TR"
            );
            assert_eq!(
                pixel_at(&rgba, 0, exp_h - 1),
                exp_bl,
                "orientation {orientation} BL"
            );
            assert_eq!(
                pixel_at(&rgba, exp_w - 1, exp_h - 1),
                exp_br,
                "orientation {orientation} BR"
            );
        }
    }

    #[test]
    fn normalizes_display_p3_and_linear_rgb_to_srgb_and_preserves_144_dpi_phys() {
        // SAFETY: CoreGraphics color space name constants are static CFStrings.
        let p3 =
            CGColorSpace::with_name(Some(unsafe { objc2_core_graphics::kCGColorSpaceDisplayP3 }))
                .unwrap();
        let mut raw = [255u8, 64, 32, 255, 32, 200, 64, 255];
        // SAFETY: `raw` holds 2 RGBA pixels and outlives the context.
        let ctx = unsafe {
            CGBitmapContextCreate(
                raw.as_mut_ptr().cast(),
                2,
                1,
                8,
                8,
                Some(&p3),
                CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
        }
        .unwrap();
        let p3_image = CGBitmapContextCreateImage(Some(&ctx)).unwrap();
        assert!(needs_srgb_normalization(&p3_image));

        let p3_png = encode_with_props(&p3_image, "public.png", None, Some((144.0, 144.0)));
        let normalized_png = MacosImageWriter.encode_png(&p3_png).unwrap();
        assert_ne!(
            normalized_png, p3_png,
            "Display P3 PNG must be re-encoded into sRGB instead of passed through raw"
        );
        // Verify PNG contains a pHYs chunk and ImageIO reads ~144 DPI.
        assert!(
            normalized_png.windows(4).any(|w| w == b"pHYs"),
            "normalized PNG must preserve pHYs chunk"
        );
        let (_, out_dpi) = read_raw_orientation_and_dpi(&normalized_png);
        let (dpi_w, dpi_h) = out_dpi.expect("144 DPI preserved");
        assert!((dpi_w - 144.0).abs() < 1.0 && (dpi_h - 144.0).abs() < 1.0);

        let decoded_out = decode(&normalized_png).unwrap();
        assert!(
            !needs_srgb_normalization(&decoded_out),
            "normalized output must be sRGB"
        );
        let out_space = CGImage::color_space(Some(&decoded_out)).unwrap();
        assert!(!out_space.is_wide_gamut_rgb());

        // Also test Linear RGB -> sRGB conversion (mid-gray 128 linear -> ~187 sRGB).
        let linear = CGColorSpace::with_name(Some(unsafe {
            objc2_core_graphics::kCGColorSpaceGenericRGBLinear
        }))
        .unwrap();
        let mut linear_raw = [128u8, 128, 128, 255];
        // SAFETY: `linear_raw` holds 1 RGBA pixel and outlives the context.
        let linear_ctx = unsafe {
            CGBitmapContextCreate(
                linear_raw.as_mut_ptr().cast(),
                1,
                1,
                8,
                4,
                Some(&linear),
                CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
        }
        .unwrap();
        let linear_img = CGBitmapContextCreateImage(Some(&linear_ctx)).unwrap();
        let linear_png = encode_with_props(&linear_img, "public.png", None, None);
        let srgb_png = MacosImageWriter.encode_png(&linear_png).unwrap();
        let rgba = MacosImageWriter.decode_rgba(&srgb_png).unwrap();
        assert!(
            (180..=195).contains(&rgba.pixels[0]),
            "linear 128 should map near sRGB 187, got {}",
            rgba.pixels[0]
        );
    }

    #[test]
    fn preserves_untagged_8bit_and_16bit_grayscale_pngs_intact() {
        let gray = CGColorSpace::new_device_gray().unwrap();

        // 8-bit grayscale PNG
        let mut raw8 = [0u8, 64, 192, 255];
        // SAFETY: `raw8` holds 4 8-bit gray pixels and outlives the context.
        let ctx8 = unsafe {
            CGBitmapContextCreate(
                raw8.as_mut_ptr().cast(),
                4,
                1,
                8,
                4,
                Some(&gray),
                CGImageAlphaInfo::None.0,
            )
        }
        .unwrap();
        let img8 = CGBitmapContextCreateImage(Some(&ctx8)).unwrap();
        let png8 = encode_with_props(&img8, "public.png", None, None);
        let out8 = MacosImageWriter.encode_png(&png8).unwrap();
        assert_eq!(out8, png8, "untagged 8-bit grayscale PNG kept intact");
        let dec8 = decode(&out8).unwrap();
        assert_eq!(
            CGColorSpace::model(CGImage::color_space(Some(&dec8)).as_deref()),
            CGColorSpaceModel::Monochrome
        );
        assert_eq!(CGImage::bits_per_component(Some(&dec8)), 8);

        // 16-bit grayscale PNG
        let mut raw16: [u16; 2] = [0x1234, 0xABCD];
        // SAFETY: `raw16` holds 2 16-bit gray pixels (4 bytes) and outlives the context.
        let ctx16 = unsafe {
            CGBitmapContextCreate(
                raw16.as_mut_ptr().cast(),
                2,
                1,
                16,
                4,
                Some(&gray),
                CGImageAlphaInfo::None.0 | CGImageByteOrderInfo::Order16Host.0,
            )
        }
        .unwrap();
        let img16 = CGBitmapContextCreateImage(Some(&ctx16)).unwrap();
        let png16 = encode_with_props(&img16, "public.png", None, None);
        let out16 = MacosImageWriter.encode_png(&png16).unwrap();
        assert_eq!(out16, png16, "untagged 16-bit grayscale PNG kept intact");
        let dec16 = decode(&out16).unwrap();
        assert_eq!(
            CGColorSpace::model(CGImage::color_space(Some(&dec16)).as_deref()),
            CGColorSpaceModel::Monochrome
        );
        assert_eq!(CGImage::bits_per_component(Some(&dec16)), 16);
    }

    #[test]
    fn preserves_multiframe_display_p3_apng_frames() {
        // SAFETY: `kCGColorSpaceDisplayP3` is a static CoreGraphics CFString constant.
        let p3 =
            CGColorSpace::with_name(Some(unsafe { objc2_core_graphics::kCGColorSpaceDisplayP3 }))
                .unwrap();
        let make_frame = |mut raw: [u8; 8]| {
            // SAFETY: `raw` holds two RGBA pixels and outlives the context.
            let ctx = unsafe {
                CGBitmapContextCreate(
                    raw.as_mut_ptr().cast(),
                    2,
                    1,
                    8,
                    8,
                    Some(&p3),
                    CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }
            .unwrap();
            CGBitmapContextCreateImage(Some(&ctx)).unwrap()
        };
        let frame0 = make_frame([255, 0, 0, 255, 255, 0, 0, 255]);
        let frame1 = make_frame([0, 255, 0, 255, 0, 255, 0, 255]);
        assert!(needs_srgb_normalization(&frame0));

        let output = CFMutableData::new(None, 0).unwrap();
        // SAFETY: destination and frame images are valid CoreFoundation objects.
        unsafe {
            let dest = CGImageDestination::with_data(
                &output,
                &CFString::from_static_str("public.png"),
                2,
                None,
            )
            .unwrap();
            dest.add_image(&frame0, None);
            dest.add_image(&frame1, None);
            assert!(dest.finalize());
        }
        let apng = output.to_vec();

        let frame_count = |bytes: &[u8]| -> usize {
            let cf_data = CFData::from_bytes(bytes);
            // SAFETY: no options dictionary is passed.
            unsafe { CGImageSource::with_data(&cf_data, None).unwrap().count() }
        };
        assert_eq!(frame_count(&apng), 2);

        let encoded = MacosImageWriter.encode_png(&apng).unwrap();
        assert_eq!(encoded, apng, "multi-frame Display P3 APNG passed through");
        assert_eq!(frame_count(&encoded), 2);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anim.png");
        assert!(MacosImageWriter.write_image(&apng, "png", &path));
        let written = std::fs::read(&path).unwrap();
        assert_eq!(written, apng);
        assert_eq!(frame_count(&written), 2);
    }

    #[test]
    fn decode_rejects_pixel_bomb_headers_before_decoding() {
        // 1. Direct boundary check on `decode_with_metadata_bounded` with a real 2x1 PNG & TIFF.
        let png = sample_png();
        assert!(decode_with_metadata_bounded(&png, 2).is_some());
        assert!(decode_with_metadata_bounded(&png, 1).is_none());

        let tiff = tests_support::sample("tiff");
        assert!(decode_with_metadata_bounded(&tiff, 2).is_some());
        assert!(decode_with_metadata_bounded(&tiff, 1).is_none());

        // 2. Real valid PNG bombs exceeding `MAX_PIXELS` (16384 x 16384 = 268,435,456):
        //    - 16385 x 16384 (268,451,840 pixels, just above MAX_PIXELS)
        //    - 65536 x 4097 (268,500,992 pixels, wide aspect ratio)
        let bombs: [(&str, u32, u32, Vec<u8>); 2] = [
            (
                "png-16385x16384",
                16_385,
                16_384,
                tests_support::valid_zero_png(16_385, 16_384),
            ),
            (
                "png-65536x4097",
                65_536,
                4_097,
                tests_support::valid_zero_png(65_536, 4_097),
            ),
        ];

        let dir = tempfile::tempdir().unwrap();
        for (label, exp_w, exp_h, data) in bombs {
            // Confirm ImageIO actually parses the oversized header dimensions so the test proves
            // rejection happens inside `header_dimensions_within_limit`, not due to corrupt framing.
            let cf_data = CFData::from_bytes(&data);
            let parsed_dims = unsafe {
                let source = CGImageSource::with_data(&cf_data, None).expect(label);
                assert!(source.count() > 0, "{label}: expected ImageIO frame");
                let props = source.properties_at_index(0, None).expect(label);
                (
                    cf_number_u64(&props, kCGImagePropertyPixelWidth),
                    cf_number_u64(&props, kCGImagePropertyPixelHeight),
                )
            };
            assert_eq!(
                parsed_dims,
                (Some(u64::from(exp_w)), Some(u64::from(exp_h))),
                "{label}: ImageIO should report declared pixel dimensions in header"
            );

            assert!(decode(&data).is_none(), "{label}: decode must reject bomb");
            assert!(
                MacosImageWriter.encode_png(&data).is_none(),
                "{label}: encode_png must reject bomb without PNG passthrough"
            );
            assert!(
                MacosImageWriter.decode_rgba(&data).is_none(),
                "{label}: decode_rgba must reject bomb"
            );
            let out_path = dir.path().join(format!("{label}.png"));
            assert!(
                !MacosImageWriter.write_image(&data, "png", &out_path),
                "{label}: write_image must reject bomb"
            );
            assert!(!out_path.exists(), "{label}: must not write output file");

            let in_path = dir.path().join(format!("{label}.in"));
            std::fs::write(&in_path, &data).unwrap();
            assert!(
                MacosImageWriter
                    .encode_mcp_image(&in_path, 1568, MAX_PIXELS as u64, 0.85)
                    .is_none(),
                "{label}: encode_mcp_image must reject bomb"
            );
        }

        // 3. Truncated/overflowing header where ImageIO omits pixel dimensions must fail closed.
        let truncated_bomb = tests_support::truncated_png_header(65_536, 65_536);
        assert!(decode(&truncated_bomb).is_none());
        assert!(MacosImageWriter.encode_png(&truncated_bomb).is_none());
    }
}
