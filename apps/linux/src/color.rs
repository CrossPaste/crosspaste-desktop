//! Linux GTK4 adapter over shared `crosspaste_ui_core::color` utilities (ARGB formatting/parsing,
//! WCAG 2.0 contrast, Oklab interpolation, and dominant icon color extraction).

use crosspaste_ui_core::color as core_color;

/// Packed 8-bit channel sRGB color (`0xAARRGGBB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArgbColor {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// Foreground text color plus optional high-contrast backdrop pill for labels painted over a
/// color swatch (including translucent colors over a two-tone checkerboard).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckerboardTextStyle {
    pub text: ArgbColor,
    pub backdrop_pill: Option<ArgbColor>,
}

impl ArgbColor {
    pub const BLACK: Self = Self::from_u32(core_color::BLACK_ARGB);
    pub const WHITE: Self = Self::from_u32(core_color::WHITE_ARGB);

    pub const fn new(a: u8, r: u8, g: u8, b: u8) -> Self {
        Self { a, r, g, b }
    }

    pub const fn from_u32(argb: u32) -> Self {
        Self {
            a: ((argb >> 24) & 0xFF) as u8,
            r: ((argb >> 16) & 0xFF) as u8,
            g: ((argb >> 8) & 0xFF) as u8,
            b: (argb & 0xFF) as u8,
        }
    }

    pub const fn from_argb_i32(argb: i32) -> Self {
        Self::from_u32(argb as u32)
    }

    pub const fn from_argb_i64(argb: i64) -> Self {
        Self::from_u32((argb as u64 & 0xFFFF_FFFF) as u32)
    }

    pub const fn to_u32(self) -> u32 {
        ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub const fn to_argb_i32(self) -> i32 {
        self.to_u32() as i32
    }

    /// Converts RGB channels to `(hue_deg: 0..360, saturation: 0..=1, value: 0..=1)`.
    pub fn to_hsv(self) -> (f64, f64, f64) {
        let [h, s, v] = core_color::rgb_to_hsv(self.r, self.g, self.b);
        (f64::from(h), f64::from(s), f64::from(v))
    }

    /// Constructs a color from HSV (`h: 0..360`, `s: 0..=1`, `v: 0..=1`) and 8-bit alpha.
    pub fn from_hsv(h: f64, s: f64, v: f64, a: u8) -> Self {
        let [r, g, b] = core_color::hsv_to_rgb(h as f32, s as f32, v as f32);
        Self::new(a, r, g, b)
    }

    /// Parses `#RRGGBB`, `#RRGGBBAA`, `#RGB`, or `#RGBA` (with optional leading `#`).
    pub fn parse_hex(input: &str) -> Option<Self> {
        core_color::parse_hex_color_flexible(input).map(Self::from_argb_i32)
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        Self::from_u32(crosspaste_ui_core::with_alpha(self.to_u32(), alpha))
    }

    /// Formats as `#RRGGBB` when opaque or `#AARRGGBB` when translucent.
    pub fn to_hex_string(self) -> String {
        core_color::format_argb_hex(self.to_argb_i32())
    }

    /// Formats as `#RRGGBBAA` uppercase matching Kotlin `PasteColor.toHexString()`.
    pub fn to_rrggbbaa_hex(self) -> String {
        core_color::format_kotlin_rgba_hex(self.to_argb_i32())
    }

    /// Formats a CSS `rgba(...)` value suitable for GTK CSS providers.
    pub fn to_css_rgba(self) -> String {
        let alpha = f64::from(self.a) / 255.0;
        format!("rgba({}, {}, {}, {:.3})", self.r, self.g, self.b, alpha)
    }

    /// Alpha-composites `self` (foreground) over `background`, matching Compose `Color.compositeOver`.
    pub fn composite_over(self, background: Self) -> Self {
        Self::from_u32(core_color::composite_over(
            self.to_u32(),
            background.to_u32(),
        ))
    }

    /// Interpolates two sRGB ARGB colors in the Oklab color space.
    pub fn lerp_oklab(self, stop: Self, fraction: f64) -> Self {
        Self::from_u32(core_color::lerp_oklab(
            self.to_u32(),
            stop.to_u32(),
            fraction,
        ))
    }

    /// Relative sRGB luminance matching WCAG 2.0 / Compose `Color.luminance()`.
    pub fn luminance(self) -> f32 {
        core_color::relative_luminance(self.to_u32()) as f32
    }

    /// Returns `true` when luminance is below `0.5` (matching `ColorAccessibility.isDarkColor`).
    pub fn is_dark(self) -> bool {
        core_color::is_dark_color(self.to_u32())
    }

    /// WCAG 2.0 contrast ratio between two colors (`1.0..=21.0`).
    pub fn contrast_ratio(self, other: Self) -> f32 {
        core_color::contrast_ratio(self.to_u32(), other.to_u32()) as f32
    }

    /// Returns the best readable foreground text color on `self`.
    pub fn best_text_color(self) -> Self {
        Self::from_u32(core_color::best_text_color_argb(self.to_u32()))
    }

    /// Resolves a readable foreground text color (and optional backdrop pill) for labels painted
    /// over `self` on a two-tone checkerboard (`light_tile` / `dark_tile`).
    pub fn resolve_checkerboard_text_style(
        self,
        light_tile: Self,
        dark_tile: Self,
    ) -> CheckerboardTextStyle {
        let style = core_color::resolve_checkerboard_text_style_for_tiles(
            self.to_argb_i32(),
            light_tile.to_u32(),
            dark_tile.to_u32(),
        );
        CheckerboardTextStyle {
            text: Self::from_u32(style.text_argb),
            backdrop_pill: style.badge_background_argb.map(Self::from_u32),
        }
    }
}

pub fn format_argb_hex(argb: i32) -> String {
    core_color::format_argb_hex(argb)
}

pub fn format_css_u32(argb: u32) -> String {
    ArgbColor::from_u32(argb).to_css_rgba()
}

/// Extracts an adaptive dominant header background color from encoded image bytes (PNG/JPEG/etc.),
/// matching Kotlin `DesktopIconColorExtractor.extractColorFromBytes`.
pub fn extract_dominant_icon_color_from_bytes(bytes: &[u8]) -> Option<ArgbColor> {
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(extract_dominant_icon_color_from_rgba(
        rgba.as_raw(),
        width as usize,
        height as usize,
    ))
}

/// Extracts an adaptive dominant header background color from tightly packed RGBA8888 pixels.
pub fn extract_dominant_icon_color_from_rgba(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> ArgbColor {
    core_color::extract_dominant_icon_color_from_pixels(
        rgba,
        width as u32,
        height as u32,
        false,
        false,
    )
    .or_else(|| {
        core_color::extract_dominant_icon_color_from_pixels(&[0, 0, 0, 0], 1, 1, false, false)
    })
    .map(ArgbColor::from_u32)
    .unwrap_or(ArgbColor::new(0xFF, 0xCC, 0x51, 0x51))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_css_and_delegated_color_helpers() {
        let opaque_blue = 0xFF1A_2B3Cu32 as i32;
        assert_eq!(format_argb_hex(opaque_blue), "#1A2B3C");
        let c = ArgbColor::from_argb_i32(opaque_blue);
        assert_eq!(c.to_rrggbbaa_hex(), "#1A2B3CFF");
        assert_eq!(c.to_css_rgba(), "rgba(26, 43, 60, 1.000)");
        assert_eq!(ArgbColor::WHITE.best_text_color(), ArgbColor::BLACK);

        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            rgba.extend_from_slice(&[40, 110, 220, 255]);
        }
        let color = extract_dominant_icon_color_from_rgba(&rgba, 16, 16);
        assert_eq!(color.a, 0xFF);
        assert!(color.b > color.r && color.b > color.g);
    }
}
