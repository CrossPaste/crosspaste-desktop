//! Shared raw-RGBA image DTO and bounds for `GET /cli/paste/{id}/image`.

/// Server-side ceiling for the requested display box, per axis.
pub const MAX_BOX_PX: u32 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliRawImage {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha RGBA8888, row-major, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}
