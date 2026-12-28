//! The platform half of writing a copied image to a file (Kotlin `ImageHandler.writeImage`).
//!
//! Each platform decodes the pasteboard's image data with its own codecs and encodes the formats
//! they write, so an image copied from a web page pastes into a file manager as a file of its
//! extension. WebP, which the native codecs do not write everywhere, is encoded by the capture
//! layer from [`ImageWriter::decode_rgba`]'s pixels.

use std::path::Path;
use std::sync::Arc;

/// Maximum pixels decoded or allocated across all platform image codecs (`16384 x 16384`).
/// Must be validated from image headers BEFORE decoding full pixel buffers (pixel-bomb guard).
pub const MAX_IMAGE_PIXELS: u64 = 16384 * 16384;

/// An image's pixels: rows of straight (not premultiplied) 8-bit RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// One platform's image codecs.
pub trait ImageWriter: Send + Sync {
    /// Decodes `data` (as the pasteboard holds it) and writes it to `path` in `format` (a
    /// lowercase file extension), creating the parent directories. `false` when the data cannot
    /// be decoded, the platform does not write the format, or the file cannot be created.
    fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool;

    /// The pixels of the first image of `data`.
    fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage>;

    /// Decodes `data` and encodes the first image as PNG bytes (for clipboard writes).
    fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>>;

    /// Encodes straight 8-bit RGBA pixels directly as PNG bytes (for clipboard writes when a
    /// format such as WebP was decoded by a bundled codec rather than the platform codec).
    fn encode_rgba_png(&self, _image: &RgbaImage) -> Option<Vec<u8>> {
        None
    }

    /// Encodes an image file on disk for MCP `ImageContent` (matching Kotlin `McpImageEncoder`):
    /// checks header dimensions against `max_source_pixels` before decoding pixels, downscales
    /// so the longest edge is at most `max_edge`, and writes JPEG (`jpeg_quality`) for opaque
    /// images or PNG for images with an alpha channel.
    ///
    /// Returns `(encoded_bytes, mime_type)` (`"image/jpeg"` or `"image/png"`), or `None` when
    /// the file cannot be decoded or exceeds `max_source_pixels`.
    fn encode_mcp_image(
        &self,
        _path: &Path,
        _max_edge: u32,
        _max_source_pixels: u64,
        _jpeg_quality: f32,
    ) -> Option<(Vec<u8>, &'static str)> {
        None
    }

    /// Encodes an image file on disk as an opaque JPEG thumbnail for CrossPaste Cloud progressive
    /// preview: checks image header dimensions against `max_source_pixels` BEFORE decoding pixels
    /// (decompression-bomb guard), applies EXIF orientation, downscales so the longest edge is at
    /// most `max_edge`, composites alpha over black, and writes JPEG at `jpeg_quality` (`0.0..=1.0`).
    fn encode_jpeg_thumbnail(
        &self,
        _path: &Path,
        _max_edge: u32,
        _max_source_pixels: u64,
        _jpeg_quality: f32,
    ) -> Option<Vec<u8>> {
        None
    }

    /// Encodes straight 8-bit RGBA pixels directly as opaque JPEG bytes at `jpeg_quality`
    /// (`0.0..=1.0`, compositing alpha over black). Used when a bundled decoder (such as libwebp)
    /// decoded the source pixels before downscaling.
    fn encode_rgba_jpeg(&self, _image: &RgbaImage, _jpeg_quality: f32) -> Option<Vec<u8>> {
        None
    }
}

/// Returns this platform's native image codec adapter, or a no-op fallback on unsupported targets.
pub fn system_image_writer() -> Arc<dyn ImageWriter> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(crate::macos::image::MacosImageWriter)
    }
    #[cfg(windows)]
    {
        Arc::new(crate::windows::image::WindowsImageWriter)
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(crate::linux::image::LinuxImageWriter)
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        struct NoImageWriter;
        impl ImageWriter for NoImageWriter {
            fn write_image(&self, _: &[u8], _: &str, _: &Path) -> bool {
                false
            }

            fn decode_rgba(&self, _: &[u8]) -> Option<RgbaImage> {
                None
            }

            fn encode_png(&self, _: &[u8]) -> Option<Vec<u8>> {
                None
            }
        }
        Arc::new(NoImageWriter)
    }
}
