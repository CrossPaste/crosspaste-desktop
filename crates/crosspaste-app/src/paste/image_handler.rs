//! Port of Kotlin `DesktopImageHandler.writeImage`: a copied image written in the format of its
//! file extension. The platform's codecs write the common formats; WebP, Kotlin's one special
//! writer (`WebpImageWriter`), is encoded here with libwebp from the decoded pixels, as Kotlin
//! configures it: lossy at the default quality, compressed alpha, and sharp YUV conversion.
//! Kotlin's image bytes come from the JDK's encoders, so neither matches them byte for byte.

use std::path::Path;
use std::sync::Arc;

use crosspaste_platform::image::{ImageWriter, RgbaImage};
use tracing::warn;

pub struct DesktopImageHandler {
    writer: Arc<dyn ImageWriter>,
}

impl DesktopImageHandler {
    pub fn new(writer: Arc<dyn ImageWriter>) -> Self {
        Self { writer }
    }

    /// Writes `data` to `path` as `format` (a file extension, any case). `false` when the image
    /// cannot be decoded or written, or the format is not one Kotlin writes.
    pub fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
        let format = format.to_ascii_lowercase();
        if format != "webp" {
            return self.writer.write_image(data, &format, path);
        }
        let Some(webp) = self.writer.decode_rgba(data).as_ref().and_then(encode_webp) else {
            return false;
        };
        if let Some(parent) = path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            warn!("Failed to create {}: {e}", parent.display());
            return false;
        }
        match std::fs::write(path, webp) {
            Ok(()) => true,
            Err(e) => {
                warn!("Failed to write image to webp {}: {e}", path.display());
                false
            }
        }
    }

    /// Reads the image file at `path` and encodes it as PNG bytes for clipboard writes.
    /// Returns `None` when the file cannot be read or decoded.
    ///
    /// Falls back to the bundled libwebp decoder when the platform codec cannot decode WebP (for
    /// example, Windows hosts without the optional Microsoft Store WebP Image Extension).
    pub fn read_image_png(&self, path: &Path) -> Option<Vec<u8>> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                warn!("Failed to read image {}: {e}", path.display());
                return None;
            }
        };
        self.writer.encode_png(&bytes).or_else(|| {
            let rgba = decode_webp(&bytes)?;
            self.writer.encode_rgba_png(&rgba)
        })
    }

    /// Decodes encoded image bytes (PNG, JPEG, GIF, BMP, TIFF, WebP) and atomically writes a PNG
    /// to `path`. Used for OpenGraph preview thumbnails where web servers commonly serve WebP or
    /// JPEG and UI readers may observe the directory concurrently.
    pub fn write_png_atomic(&self, data: &[u8], path: &Path) -> bool {
        let Some(png) = self.writer.encode_png(data).or_else(|| {
            let rgba = decode_webp(data)?;
            self.writer.encode_rgba_png(&rgba)
        }) else {
            return false;
        };
        let Some(parent) = path.parent() else {
            return false;
        };
        if let Err(e) = std::fs::create_dir_all(parent) {
            warn!("Failed to create {}: {e}", parent.display());
            return false;
        }
        let mut temp = match tempfile::NamedTempFile::new_in(parent) {
            Ok(temp) => temp,
            Err(e) => {
                warn!("Failed to create temp file in {}: {e}", parent.display());
                return false;
            }
        };
        if let Err(e) = std::io::Write::write_all(&mut temp, &png) {
            warn!("Failed to write PNG preview {}: {e}", path.display());
            return false;
        }
        match temp.persist(path) {
            Ok(_) => true,
            Err(e) => {
                warn!(
                    "Failed to persist PNG preview {}: {}",
                    path.display(),
                    e.error
                );
                false
            }
        }
    }
}

/// Maximum pixels decoded via bundled libwebp (16384 x 16384, matching the platform codecs).
const MAX_WEBP_PIXELS: usize = 16384 * 16384;

fn decode_webp(data: &[u8]) -> Option<RgbaImage> {
    let features = webp::BitstreamFeatures::new(data)?;
    if features.has_animation() {
        return None;
    }
    let width = features.width();
    let height = features.height();
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if pixel_count == 0 || pixel_count > MAX_WEBP_PIXELS {
        return None;
    }

    let decoded = webp::Decoder::new(data).decode()?;
    let pixels = if decoded.is_alpha() {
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
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(pixel_count.checked_mul(4)?).ok()?;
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

fn encode_webp(image: &RgbaImage) -> Option<Vec<u8>> {
    let encoder = webp::Encoder::from_rgba(&image.pixels, image.width, image.height);
    let mut config = webp::WebPConfig::new().ok()?;
    config.lossless = 0;
    config.quality = 75.0;
    config.alpha_compression = 1;
    config.use_sharp_yuv = 1;
    encoder
        .encode_advanced(&config)
        .ok()
        .map(|memory| memory.to_vec())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;

    const FORMATS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "bmp", "tiff"];

    /// Records the formats it is asked to write, writes deterministic bytes for the formats
    /// Kotlin's ImageIO supports, and decodes non-empty input to one 2x2 image.
    #[derive(Default)]
    pub(crate) struct Recorder(pub(crate) Mutex<Vec<String>>);

    impl ImageWriter for Recorder {
        fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
            self.0.lock().unwrap().push(format.to_owned());
            if data.is_empty() || !FORMATS.contains(&format) {
                return false;
            }
            if let Some(parent) = path.parent()
                && std::fs::create_dir_all(parent).is_err()
            {
                return false;
            }
            std::fs::write(path, format!("{format}:{}", data.len())).is_ok()
        }

        fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage> {
            (!data.is_empty()).then(|| RgbaImage {
                width: 2,
                height: 2,
                pixels: vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 9, 9, 9, 255],
            })
        }

        fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
            (!data.is_empty()).then(|| data.to_vec())
        }
    }

    #[test]
    fn webp_is_encoded_here_and_the_rest_by_the_platform() {
        let recorder = Arc::new(Recorder::default());
        let handler = DesktopImageHandler::new(recorder.clone());
        let dir = tempfile::tempdir().unwrap();
        assert!(handler.write_image(b"x", "JPEG", &dir.path().join("a.JPEG")));
        assert_eq!(*recorder.0.lock().unwrap(), ["jpeg"]);

        let path = dir.path().join("sub/b.webp");
        assert!(handler.write_image(b"x", "WebP", &path));
        let webp = std::fs::read(path).unwrap();
        assert_eq!((&webp[..4], &webp[8..12]), (&b"RIFF"[..], &b"WEBP"[..]));
        assert!(!handler.write_image(b"", "webp", &dir.path().join("c.webp")));
        assert!(!handler.write_image(b"x", "heic", &dir.path().join("d.heic")));
        assert_eq!(*recorder.0.lock().unwrap(), ["jpeg", "heic"]);
    }

    #[test]
    fn read_image_png_decodes_webp_with_and_without_alpha_via_fallback_encoder() {
        #[derive(Default)]
        struct CapturingFallbackWriter(Mutex<Vec<RgbaImage>>);

        impl ImageWriter for CapturingFallbackWriter {
            fn write_image(&self, _: &[u8], _: &str, _: &Path) -> bool {
                false
            }

            fn decode_rgba(&self, _: &[u8]) -> Option<RgbaImage> {
                None
            }

            fn encode_png(&self, _: &[u8]) -> Option<Vec<u8>> {
                None
            }

            fn encode_rgba_png(&self, image: &RgbaImage) -> Option<Vec<u8>> {
                self.0.lock().unwrap().push(image.clone());
                Some(format!("png:{}x{}", image.width, image.height).into_bytes())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let writer = Arc::new(CapturingFallbackWriter::default());
        let handler = DesktopImageHandler::new(writer.clone());

        let alpha_path = dir.path().join("alpha.webp");
        let alpha_source = RgbaImage {
            width: 2,
            height: 2,
            pixels: vec![
                255, 0, 0, 255, // red
                0, 255, 0, 128, // semi-transparent green
                0, 0, 255, 0, // transparent blue
                255, 255, 255, 255, // white
            ],
        };
        std::fs::write(&alpha_path, encode_webp(&alpha_source).unwrap()).unwrap();
        assert_eq!(
            handler.read_image_png(&alpha_path).as_deref(),
            Some(&b"png:2x2"[..])
        );

        let opaque_path = dir.path().join("opaque.webp");
        let opaque_source = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 0, 255, 255],
        };
        std::fs::write(&opaque_path, encode_webp(&opaque_source).unwrap()).unwrap();
        assert_eq!(
            handler.read_image_png(&opaque_path).as_deref(),
            Some(&b"png:2x1"[..])
        );

        let captured = writer.0.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert_eq!(
            (
                captured[0].width,
                captured[0].height,
                captured[0].pixels.len()
            ),
            (2, 2, 16)
        );
        assert_eq!(
            (
                captured[1].width,
                captured[1].height,
                captured[1].pixels.len()
            ),
            (2, 1, 8)
        );
        assert_eq!(captured[1].pixels[3], 255);
        assert_eq!(captured[1].pixels[7], 255);
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn read_image_png_falls_back_to_bundled_libwebp_when_platform_lacks_webp_decoder() {
        struct NoWebpPlatformWriter(Arc<dyn ImageWriter>);

        impl ImageWriter for NoWebpPlatformWriter {
            fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
                self.0.write_image(data, format, path)
            }

            fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage> {
                self.0.decode_rgba(data)
            }

            fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
                // Simulate a Windows host without the optional Microsoft Store WebP WIC codec.
                if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
                    return None;
                }
                self.0.encode_png(data)
            }

            fn encode_rgba_png(&self, image: &RgbaImage) -> Option<Vec<u8>> {
                self.0.encode_rgba_png(image)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let webp_path = dir.path().join("sample.webp");

        // Write a real WebP (with alpha) using the bundled libwebp encoder.
        let rgba_source = RgbaImage {
            width: 2,
            height: 2,
            pixels: vec![
                255, 0, 0, 255, // red
                0, 255, 0, 128, // semi-transparent green
                0, 0, 255, 0, // transparent blue
                255, 255, 255, 255, // white
            ],
        };
        let webp_bytes = encode_webp(&rgba_source).expect("libwebp encode should succeed");
        std::fs::write(&webp_path, &webp_bytes).unwrap();

        let platform_writer = crate::paste::system_image_writer();
        let handler =
            DesktopImageHandler::new(Arc::new(NoWebpPlatformWriter(platform_writer.clone())));

        let png = handler
            .read_image_png(&webp_path)
            .expect("WebP should decode via bundled libwebp fallback and encode as PNG");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = platform_writer
            .decode_rgba(&png)
            .expect("fallback PNG should decode cleanly");
        assert_eq!((decoded.width, decoded.height), (2, 2));

        // Also exercise the non-alpha RGB WebP decode path.
        let opaque_source = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 0, 255, 255],
        };
        let opaque_webp_path = dir.path().join("opaque.webp");
        std::fs::write(&opaque_webp_path, encode_webp(&opaque_source).unwrap()).unwrap();
        let opaque_png = handler
            .read_image_png(&opaque_webp_path)
            .expect("opaque WebP should decode via bundled libwebp fallback");
        assert!(opaque_png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded_opaque = platform_writer.decode_rgba(&opaque_png).unwrap();
        assert_eq!((decoded_opaque.width, decoded_opaque.height), (2, 1));
    }
}
