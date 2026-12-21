//! Shared color formatting/parsing, WCAG 2.0 contrast accessibility, Oklab interpolation,
//! deterministic K-means source icon dominant-color extraction, and source icon alpha-trim /
//! side-card bleed-crop math for all three native desktop shells.
//!
//! Kotlin references:
//! - `app/src/commonMain/kotlin/com/crosspaste/utils/ColorAccessibility.kt`
//! - `app/src/commonMain/kotlin/com/crosspaste/utils/ColorConversion.kt`
//! - `app/src/desktopMain/kotlin/com/crosspaste/image/DesktopIconColorExtractor.kt`
//! - `app/src/desktopMain/kotlin/com/crosspaste/image/AppSourceIconAlphaTrim.kt`
//! - `app/src/desktopMain/kotlin/com/crosspaste/image/AppSourceIconCropTransformation.kt`
//! - `app/src/desktopMain/kotlin/com/crosspaste/image/AppSourceIconTrimTransformation.kt`
//! - `app/src/commonMain/kotlin/com/crosspaste/ui/paste/RichTextSidePreviewView.kt`

use std::cmp::Ordering;

use crate::theme::{ArgbColor, with_alpha};

pub const BLACK_ARGB: ArgbColor = 0xFF00_0000;
pub const WHITE_ARGB: ArgbColor = 0xFFFF_FFFF;
pub const ENHANCED_DARK_TEXT_ARGB: ArgbColor = 0xFF1A_1A1A;
pub const ENHANCED_LIGHT_TEXT_ARGB: ArgbColor = 0xFFF5_F5F5;
pub const BOTTOM_GRADIENT_DEFAULT_TEXT_ARGB: ArgbColor = 0x8A8A_8A8A;

/// Pixels whose alpha byte is at or below this value are treated as transparent.
/// Kept low so anti-aliased edge pixels survive the trim.
pub const SOURCE_ICON_ALPHA_THRESHOLD_BYTE: u8 = 4;
/// Safety margin kept around the alpha bounding box so subtle shadows or glow pixels at the border
/// of an icon are not clipped.
pub const SOURCE_ICON_MARGIN_RATIO: f32 = 0.025;
/// Trim thinner than this ratio of the shorter side is ignored.
pub const SOURCE_ICON_MIN_TRIM_RATIO: f32 = 0.02;
/// Typical transparent padding on each side of a desktop icon, used to over-request decode size.
pub const SOURCE_ICON_TYPICAL_PADDING_RATIO: f32 = 0.075;
pub const SOURCE_ICON_CROP_TOP: f32 = 0.12;
pub const SOURCE_ICON_CROP_BOTTOM: f32 = 0.12;
pub const SOURCE_ICON_CROP_LEFT: f32 = 0.0;
pub const SOURCE_ICON_CROP_RIGHT: f32 = 0.12;
/// Over-request 2x of the post-trim target for pure alpha-trim icons.
pub const SOURCE_ICON_TRIM_OVERSAMPLE_FACTOR: f32 = 2.0;

/// Text foreground and optional high-contrast pill backdrop for labels painted over a checkerboard
/// color swatch preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorCheckerboardTextStyle {
    pub text_argb: ArgbColor,
    pub badge_background_argb: Option<ArgbColor>,
}

/// Resolved background and foreground ARGB colors for a rich-text card preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedRichTextColors {
    pub background_argb: ArgbColor,
    pub text_argb: ArgbColor,
}

/// Pixel-space rectangle inside a raster source icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconCropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Logical rendered width and height for a source icon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconDisplaySize {
    pub width: f64,
    pub height: f64,
}

// ============================================================================
// Hex Formatting & Parsing
// ============================================================================

/// Formats a signed 32-bit ARGB integer (`0xAARRGGBB`) as `#RRGGBB` when opaque or `#AARRGGBB`
/// when translucent.
pub fn format_argb_hex(argb: i32) -> String {
    let bits = argb as u32;
    let a = (bits >> 24) & 0xFF;
    let r = (bits >> 16) & 0xFF;
    let g = (bits >> 8) & 0xFF;
    let b = bits & 0xFF;
    if a == 0xFF {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{a:02X}{r:02X}{g:02X}{b:02X}")
    }
}

/// Formats a signed 32-bit ARGB integer (`0xAARRGGBB`) in CSS / Kotlin CLI `#RRGGBB` (opaque) or
/// `#RRGGBBAA` (alpha last) notation.
pub fn format_rgba_hex(argb: i32) -> String {
    let bits = argb as u32;
    let a = (bits >> 24) & 0xFF;
    let r = (bits >> 16) & 0xFF;
    let g = (bits >> 8) & 0xFF;
    let b = bits & 0xFF;
    if a == 0xFF {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

/// Formats a signed 32-bit ARGB integer (`0xAARRGGBB`) identically to Kotlin
/// `PasteColor.toHexString()`: always 8 uppercase hex digits `#RRGGBBAA` (alpha last).
pub fn format_kotlin_rgba_hex(argb: i32) -> String {
    let bits = argb as u32;
    let a = (bits >> 24) & 0xFF;
    let r = (bits >> 16) & 0xFF;
    let g = (bits >> 8) & 0xFF;
    let b = bits & 0xFF;
    format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
}

/// Parses `#RRGGBB` (alpha = `0xFF`) or `#RRGGBBAA` (alpha last) into a signed 32-bit ARGB
/// integer, matching Kotlin `PasteContentEditor.parseColorHex`.
pub fn parse_hex_color(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        6 => {
            let r = u32::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u32::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u32::from_str_radix(&hex[4..6], 16).ok()?;
            Some(((0xFFu32 << 24) | (r << 16) | (g << 8) | b) as i32)
        }
        8 => {
            let r = u32::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u32::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u32::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u32::from_str_radix(&hex[6..8], 16).ok()?;
            Some(((a << 24) | (r << 16) | (g << 8) | b) as i32)
        }
        _ => None,
    }
}

/// Parses `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA` (with optional leading `#`) into a signed
/// 32-bit ARGB integer.
pub fn parse_hex_color_flexible(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let r = u32::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u32::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u32::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(((0xFFu32 << 24) | (r << 16) | (g << 8) | b) as i32)
        }
        4 => {
            let r = u32::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u32::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u32::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u32::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some(((a << 24) | (r << 16) | (g << 8) | b) as i32)
        }
        6 | 8 => parse_hex_color(raw),
        _ => None,
    }
}

// ============================================================================
// Color Space Conversion, Compositing & Oklab Lerp
// ============================================================================

/// Converts RGB channels (`0..=255`) to `[hue_deg: 0..360, saturation: 0..=1, value: 0..=1]`,
/// matching Kotlin `ColorConversion.rgbToHsv`.
pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> [f32; 3] {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let mut h = if delta == 0.0 {
        0.0
    } else if (max - rf).abs() < f32::EPSILON {
        ((gf - bf) / delta) % 6.0
    } else if (max - gf).abs() < f32::EPSILON {
        (bf - rf) / delta + 2.0
    } else {
        (rf - gf) / delta + 4.0
    } * 60.0;

    if h < 0.0 {
        h += 360.0;
    }
    let s = if max == 0.0 { 0.0 } else { delta / max };
    [h, s, max]
}

/// Converts HSV (`h: 0..360`, `s: 0..=1`, `v: 0..=1`) to `[r, g, b]` bytes, matching Kotlin
/// `ColorConversion.hsvToRgb`.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// Alpha-composites `foreground_argb` over `background_argb`, matching Jetpack Compose
/// `Color.compositeOver`.
pub fn composite_over(foreground_argb: ArgbColor, background_argb: ArgbColor) -> ArgbColor {
    let fa = f64::from((foreground_argb >> 24) & 0xFF) / 255.0;
    if fa >= 1.0 {
        return foreground_argb;
    }
    if fa <= 0.0 {
        return background_argb;
    }

    let fr = f64::from((foreground_argb >> 16) & 0xFF) / 255.0;
    let fg = f64::from((foreground_argb >> 8) & 0xFF) / 255.0;
    let fb = f64::from(foreground_argb & 0xFF) / 255.0;

    let ba = f64::from((background_argb >> 24) & 0xFF) / 255.0;
    let br = f64::from((background_argb >> 16) & 0xFF) / 255.0;
    let bg = f64::from((background_argb >> 8) & 0xFF) / 255.0;
    let bb = f64::from(background_argb & 0xFF) / 255.0;

    let out_a = fa + ba * (1.0 - fa);
    if out_a <= 0.0 {
        return 0;
    }

    let out_r = (fr * fa + br * ba * (1.0 - fa)) / out_a;
    let out_g = (fg * fa + bg * ba * (1.0 - fa)) / out_a;
    let out_b = (fb * fa + bb * ba * (1.0 - fa)) / out_a;

    let a = (out_a.clamp(0.0, 1.0) * 255.0).round() as u32;
    let r = (out_r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (out_g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (out_b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

#[inline]
fn srgb_to_linear(channel: f64) -> f64 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(channel: f64) -> f64 {
    let clamped = channel.clamp(0.0, 1.0);
    if clamped <= 0.0031308 {
        12.92 * clamped
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    }
}

/// Interpolates two sRGB ARGB colors in the Oklab color space, matching Jetpack Compose's
/// `androidx.compose.ui.graphics.lerp(start, stop, fraction)`.
pub fn lerp_oklab(start_argb: ArgbColor, stop_argb: ArgbColor, fraction: f64) -> ArgbColor {
    fn srgb_to_oklab(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
        let lr = srgb_to_linear(r);
        let lg = srgb_to_linear(g);
        let lb = srgb_to_linear(b);

        let l = 0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb;
        let m = 0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb;
        let s = 0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb;

        let l_cube = l.cbrt();
        let m_cube = m.cbrt();
        let s_cube = s.cbrt();

        let ok_l = 0.210_454_255_3 * l_cube + 0.793_617_785_0 * m_cube - 0.004_072_046_8 * s_cube;
        let ok_a = 1.977_998_495_1 * l_cube - 2.428_592_205_0 * m_cube + 0.450_593_709_9 * s_cube;
        let ok_b = 0.025_904_037_1 * l_cube + 0.782_771_766_2 * m_cube - 0.808_675_766_0 * s_cube;
        (ok_l, ok_a, ok_b)
    }

    fn oklab_to_srgb(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
        let l_cube = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
        let m_cube = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
        let s_cube = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;

        let l_lin = l_cube * l_cube * l_cube;
        let m_lin = m_cube * m_cube * m_cube;
        let s_lin = s_cube * s_cube * s_cube;

        let lr = 4.076_741_662_1 * l_lin - 3.307_711_591_3 * m_lin + 0.230_969_929_2 * s_lin;
        let lg = -1.268_438_004_6 * l_lin + 2.609_757_401_1 * m_lin - 0.341_319_396_5 * s_lin;
        let lb = -0.004_196_086_3 * l_lin - 0.703_418_614_7 * m_lin + 1.707_614_701_0 * s_lin;
        (linear_to_srgb(lr), linear_to_srgb(lg), linear_to_srgb(lb))
    }

    let t = fraction.clamp(0.0, 1.0);
    let sa = f64::from((start_argb >> 24) & 0xFF) / 255.0;
    let ea = f64::from((stop_argb >> 24) & 0xFF) / 255.0;

    let (sl, sa_lab, sb_lab) = srgb_to_oklab(
        f64::from((start_argb >> 16) & 0xFF) / 255.0,
        f64::from((start_argb >> 8) & 0xFF) / 255.0,
        f64::from(start_argb & 0xFF) / 255.0,
    );
    let (el, ea_lab, eb_lab) = srgb_to_oklab(
        f64::from((stop_argb >> 16) & 0xFF) / 255.0,
        f64::from((stop_argb >> 8) & 0xFF) / 255.0,
        f64::from(stop_argb & 0xFF) / 255.0,
    );

    let (r, g, b) = oklab_to_srgb(
        sl + (el - sl) * t,
        sa_lab + (ea_lab - sa_lab) * t,
        sb_lab + (eb_lab - sb_lab) * t,
    );
    let alpha = sa + (ea - sa) * t;

    let out_a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    let out_r = (r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let out_g = (g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let out_b = (b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (out_a << 24) | (out_r << 16) | (out_g << 8) | out_b
}

// ============================================================================
// WCAG 2.0 Color Accessibility
// ============================================================================

/// Relative sRGB luminance matching Jetpack Compose `Color.luminance()`.
pub fn relative_luminance(argb: ArgbColor) -> f64 {
    let r = f64::from((argb >> 16) & 0xFF) / 255.0;
    let g = f64::from((argb >> 8) & 0xFF) / 255.0;
    let b = f64::from(argb & 0xFF) / 255.0;
    0.2126 * srgb_to_linear(r) + 0.7152 * srgb_to_linear(g) + 0.0722 * srgb_to_linear(b)
}

/// Returns `true` when luminance is below `0.5` (matching Kotlin `ColorAccessibility.isDarkColor`).
pub fn is_dark_color(argb: ArgbColor) -> bool {
    relative_luminance(argb) < 0.5
}

/// WCAG 2.0 contrast ratio between two opaque ARGB colors (`1.0..=21.0`).
pub fn contrast_ratio(argb1: ArgbColor, argb2: ArgbColor) -> f64 {
    let lum1 = relative_luminance(argb1);
    let lum2 = relative_luminance(argb2);
    let brightest = lum1.max(lum2);
    let darkest = lum1.min(lum2);
    (brightest + 0.05) / (darkest + 0.05)
}

/// Returns the best readable foreground text ARGB color on `background_argb`, matching
/// Kotlin `ColorAccessibility.getBestTextColor()`.
pub fn best_text_color_argb(background_argb: ArgbColor) -> ArgbColor {
    let bg_luminance = relative_luminance(background_argb);
    let base_text_color = if bg_luminance > 0.5 {
        BLACK_ARGB
    } else {
        WHITE_ARGB
    };

    if (0.4..=0.6).contains(&bg_luminance) {
        let contrast_black = contrast_ratio(background_argb, BLACK_ARGB);
        let contrast_white = contrast_ratio(background_argb, WHITE_ARGB);
        const MIN_CONTRAST: f64 = 4.5;

        return if contrast_black >= MIN_CONTRAST && contrast_white >= MIN_CONTRAST {
            if contrast_black > contrast_white {
                BLACK_ARGB
            } else {
                WHITE_ARGB
            }
        } else if contrast_black >= MIN_CONTRAST {
            BLACK_ARGB
        } else if contrast_white >= MIN_CONTRAST {
            WHITE_ARGB
        } else if bg_luminance > 0.5 {
            ENHANCED_DARK_TEXT_ARGB
        } else {
            ENHANCED_LIGHT_TEXT_ARGB
        };
    }

    base_text_color
}

/// Composites translucent swatch colors over `backdrop_argb` before computing WCAG contrast text
/// color for Color paste cards.
pub fn resolve_color_card_text_argb(color_argb: i32, backdrop_argb: ArgbColor) -> ArgbColor {
    let raw_bits = color_argb as u32;
    let composited = if ((raw_bits >> 24) & 0xFF) == 0xFF {
        raw_bits
    } else {
        composite_over(raw_bits, backdrop_argb)
    };
    best_text_color_argb(composited)
}

/// Evaluates WCAG contrast independently against both the composited light (`white @ 0.90`) and
/// dark (`gray @ 0.28`) checkerboard tiles over `surface_argb`. When neither black nor white text
/// achieves at least 4.5:1 contrast across both tiles (e.g., a transparent color over a dark-theme
/// checkerboard), returns an opaque pill backdrop matching `surface_argb`.
pub fn resolve_checkerboard_text_style(
    color_argb: i32,
    surface_argb: ArgbColor,
) -> ColorCheckerboardTextStyle {
    const MIN_CONTRAST: f64 = 4.5;
    let opaque_surface = surface_argb | 0xFF00_0000;
    let light_tile = composite_over(0xE6FF_FFFF, opaque_surface);
    let dark_tile = composite_over(0x4780_8080, opaque_surface);

    let raw_bits = color_argb as u32;
    let is_opaque = ((raw_bits >> 24) & 0xFF) == 0xFF;
    let over_light = if is_opaque {
        raw_bits
    } else {
        composite_over(raw_bits, light_tile)
    };
    let over_dark = if is_opaque {
        raw_bits
    } else {
        composite_over(raw_bits, dark_tile)
    };

    let black_min_contrast =
        contrast_ratio(over_light, BLACK_ARGB).min(contrast_ratio(over_dark, BLACK_ARGB));
    let white_min_contrast =
        contrast_ratio(over_light, WHITE_ARGB).min(contrast_ratio(over_dark, WHITE_ARGB));

    if black_min_contrast.max(white_min_contrast) >= MIN_CONTRAST {
        let text_argb = if black_min_contrast >= white_min_contrast {
            BLACK_ARGB
        } else {
            WHITE_ARGB
        };
        return ColorCheckerboardTextStyle {
            text_argb,
            badge_background_argb: None,
        };
    }

    if is_opaque {
        return ColorCheckerboardTextStyle {
            text_argb: best_text_color_argb(raw_bits),
            badge_background_argb: None,
        };
    }

    ColorCheckerboardTextStyle {
        text_argb: best_text_color_argb(opaque_surface),
        badge_background_argb: Some(opaque_surface),
    }
}

/// Evaluates WCAG contrast against explicit `light_tile_argb` and `dark_tile_argb` checkerboard
/// tiles, emitting a translucent dark/light pill backdrop when neither black nor white reaches
/// 4.5:1 across both tiles.
pub fn resolve_checkerboard_text_style_for_tiles(
    color_argb: i32,
    light_tile_argb: ArgbColor,
    dark_tile_argb: ArgbColor,
) -> ColorCheckerboardTextStyle {
    const MIN_CONTRAST: f64 = 4.5;
    let raw_bits = color_argb as u32;
    if ((raw_bits >> 24) & 0xFF) == 0xFF {
        return ColorCheckerboardTextStyle {
            text_argb: best_text_color_argb(raw_bits),
            badge_background_argb: None,
        };
    }

    let over_light = composite_over(raw_bits, light_tile_argb);
    let over_dark = composite_over(raw_bits, dark_tile_argb);

    let min_black =
        contrast_ratio(over_light, BLACK_ARGB).min(contrast_ratio(over_dark, BLACK_ARGB));
    let min_white =
        contrast_ratio(over_light, WHITE_ARGB).min(contrast_ratio(over_dark, WHITE_ARGB));

    let (text_argb, worst_contrast) = if min_black >= min_white {
        (BLACK_ARGB, min_black)
    } else {
        (WHITE_ARGB, min_white)
    };

    let badge_background_argb = if worst_contrast < MIN_CONTRAST {
        if text_argb == WHITE_ARGB {
            Some(0xB000_0000)
        } else {
            Some(0xCCFF_FFFF)
        }
    } else {
        None
    };

    ColorCheckerboardTextStyle {
        text_argb,
        badge_background_argb,
    }
}

/// Exact 1:1 port of Kotlin `RichTextSidePreviewView.kt`: composites translucent extracted
/// background over `theme_background_argb` and selects `theme_on_background_argb` when dark
/// polarity matches `theme_is_dark`, or `theme_background_argb` when inverted.
pub fn resolve_rich_text_colors(
    rich_background_argb: Option<i32>,
    theme_background_argb: ArgbColor,
    theme_on_background_argb: ArgbColor,
    theme_is_dark: bool,
) -> ResolvedRichTextColors {
    let item_bg = match rich_background_argb {
        Some(raw_bg) => {
            let raw_bits = raw_bg as u32;
            let alpha = (raw_bits >> 24) & 0xFF;
            if alpha == 0 {
                theme_background_argb
            } else if alpha == 0xFF {
                raw_bits
            } else {
                composite_over(raw_bits, theme_background_argb)
            }
        }
        None => theme_background_argb,
    };

    let text_argb = if is_dark_color(item_bg) == theme_is_dark {
        theme_on_background_argb
    } else {
        theme_background_argb
    };

    ResolvedRichTextColors {
        background_argb: item_bg,
        text_argb,
    }
}

/// Preserves Kotlin's exact `0x8A8A8A8A` character-count ink on standard light/dark cards while
/// boosting legibility on mid-gray extracted HTML backgrounds (`0.18..=0.45` luminance).
pub fn resolve_bottom_gradient_text_argb(background_argb: ArgbColor) -> ArgbColor {
    let lum = relative_luminance(background_argb);
    if (0.18..=0.45).contains(&lum) {
        with_alpha(best_text_color_argb(background_argb), 0.72)
    } else {
        BOTTOM_GRADIENT_DEFAULT_TEXT_ARGB
    }
}

// ============================================================================
// Dominant Icon Color Extraction (1:1 port of Kotlin DesktopIconColorExtractor)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct PixelColor {
    r: i32,
    g: i32,
    b: i32,
}

#[derive(Debug, Clone, Copy)]
struct ColorCluster {
    r: i32,
    g: i32,
    b: i32,
    count: i32,
}

/// Extracts an adaptive dominant header background ARGB color from a tightly packed 4-byte-per-pixel
/// top-down image buffer, matching Kotlin `DesktopIconColorExtractor.kt` and `ColorConversion.kt`.
///
/// - Set `is_bgra = false` for RGBA8888 (macOS CGContext / Linux `image`) or `true` for BGRA8888
///   (Windows WIC / WinUI).
/// - Set `is_premultiplied = true` when RGB channels are premultiplied by alpha.
pub fn extract_dominant_icon_color_from_pixels(
    pixels: &[u8],
    width: u32,
    height: u32,
    is_bgra: bool,
    is_premultiplied: bool,
) -> Option<ArgbColor> {
    let w = width as usize;
    let h = height as usize;
    let expected_len = w.checked_mul(h)?.checked_mul(4)?;
    if w == 0 || h == 0 || pixels.len() < expected_len {
        return None;
    }

    let clusters = extract_colors_with_kmeans(pixels, w, h, is_bgra, is_premultiplied, 5);
    Some(select_best_background_color(&clusters))
}

#[inline]
fn is_near_white_or_black(r: i32, g: i32, b: i32) -> bool {
    let brightness = (r + g + b) / 3;
    !(30..=225).contains(&brightness)
}

#[inline]
fn color_distance(p: PixelColor, c: ColorCluster) -> f64 {
    let dr = f64::from(p.r - c.r);
    let dg = f64::from(p.g - c.g);
    let db = f64::from(p.b - c.b);
    (dr * dr + dg * dg + db * db).sqrt()
}

/// Exact port of Kotlin's `kotlin.random.Random(seed: Int)` (`XorWowRandom`, based on Marsaglia's
/// xorwow generator) so K-means++ initialization produces the exact same sampling sequence as Kotlin
/// `DesktopIconColorExtractor.kt`.
struct KotlinXorWowRng {
    x: u32,
    y: u32,
    z: u32,
    w: u32,
    v: u32,
    addend: u32,
}

impl KotlinXorWowRng {
    fn new(seed: i32) -> Self {
        let seed1 = seed as u32;
        let seed2 = (seed >> 31) as u32;
        let mut rng = Self {
            x: seed1,
            y: seed2,
            z: 0,
            w: 0,
            v: !seed1,
            addend: (seed1 << 10) ^ (seed2 >> 4),
        };
        for _ in 0..64 {
            let _ = rng.next_u32();
        }
        rng
    }

    fn next_u32(&mut self) -> u32 {
        let mut t = self.x;
        t ^= t >> 2;
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        let v0 = self.v;
        self.w = v0;
        t = (t ^ (t << 1)) ^ v0 ^ (v0 << 4);
        self.v = t;
        self.addend = self.addend.wrapping_add(362_437);
        t.wrapping_add(self.addend)
    }

    fn next_bits(&mut self, bit_count: u32) -> u32 {
        debug_assert!((1..=31).contains(&bit_count));
        self.next_u32() >> (32 - bit_count)
    }

    fn next_f64(&mut self) -> f64 {
        let hi26 = u64::from(self.next_bits(26));
        let lo27 = u64::from(self.next_bits(27));
        ((hi26 << 27) + lo27) as f64 / ((1u64 << 53) as f64)
    }
}

fn extract_colors_with_kmeans(
    pixels_buf: &[u8],
    width: usize,
    height: usize,
    is_bgra: bool,
    is_premultiplied: bool,
    cluster_count: usize,
) -> Vec<ColorCluster> {
    let mut sampled = Vec::new();
    let sample_step = (width.min(height) / 50).max(1);

    let mut x = 0;
    while x < width {
        let mut y = 0;
        while y < height {
            let offset = (y * width + x) * 4;
            let a = i32::from(pixels_buf[offset + 3]);
            if a >= 128 {
                let (raw_r, raw_g, raw_b) = if is_bgra {
                    (
                        i32::from(pixels_buf[offset + 2]),
                        i32::from(pixels_buf[offset + 1]),
                        i32::from(pixels_buf[offset]),
                    )
                } else {
                    (
                        i32::from(pixels_buf[offset]),
                        i32::from(pixels_buf[offset + 1]),
                        i32::from(pixels_buf[offset + 2]),
                    )
                };

                let (r, g, b) = if is_premultiplied {
                    (
                        (raw_r * 255 / a.max(1)).min(255),
                        (raw_g * 255 / a.max(1)).min(255),
                        (raw_b * 255 / a.max(1)).min(255),
                    )
                } else {
                    (raw_r, raw_g, raw_b)
                };

                if !is_near_white_or_black(r, g, b) {
                    let brightness = (r + g + b) / 3;
                    let hsv = rgb_to_hsv(r as u8, g as u8, b as u8);
                    if (40..=230).contains(&brightness) && hsv[1] >= 0.2 {
                        sampled.push(PixelColor { r, g, b });
                    }
                }
            }
            y += sample_step;
        }
        x += sample_step;
    }

    if sampled.is_empty() {
        return vec![ColorCluster {
            r: 128,
            g: 128,
            b: 128,
            count: 1,
        }];
    }

    let initial = kmeans_plus_plus(&sampled, cluster_count.min(sampled.len()));
    let final_clusters = perform_stable_kmeans(&sampled, &initial);

    let mut weighted: Vec<ColorCluster> = final_clusters
        .into_iter()
        .map(|cluster| {
            let hsv = rgb_to_hsv(cluster.r as u8, cluster.g as u8, cluster.b as u8);
            let weight = modern_color_weight(hsv[0]);
            ColorCluster {
                count: (cluster.count as f32 * weight) as i32,
                ..cluster
            }
        })
        .collect();
    weighted.sort_by_key(|a| std::cmp::Reverse(a.count));
    weighted
}

fn kmeans_plus_plus(pixels: &[PixelColor], k: usize) -> Vec<ColorCluster> {
    let mut clusters = Vec::with_capacity(k);
    let seed = pixels.iter().fold(0i32, |acc, p| {
        acc ^ p
            .r
            .wrapping_mul(31)
            .wrapping_add(p.g.wrapping_mul(37))
            .wrapping_add(p.b.wrapping_mul(41))
    });
    let mut rng = KotlinXorWowRng::new(seed);

    let mut sorted = pixels.to_vec();
    sorted.sort_by_key(|p| (p.r + p.g + p.b) / 3);
    let first = sorted[sorted.len() / 2];
    clusters.push(ColorCluster {
        r: first.r,
        g: first.g,
        b: first.b,
        count: 0,
    });

    for _ in 1..k {
        let distances: Vec<f64> = pixels
            .iter()
            .map(|p| {
                clusters
                    .iter()
                    .map(|c| color_distance(*p, *c))
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        let total: f64 = distances.iter().sum();
        let chosen_idx = if total <= 0.0 {
            0
        } else {
            let target = rng.next_f64() * total;
            let mut acc = 0.0;
            let mut found = distances.len() - 1;
            for (idx, d) in distances.iter().enumerate() {
                acc += d;
                if target <= acc {
                    found = idx;
                    break;
                }
            }
            found
        };
        let chosen = pixels[chosen_idx];
        clusters.push(ColorCluster {
            r: chosen.r,
            g: chosen.g,
            b: chosen.b,
            count: 0,
        });
    }

    clusters
}

fn perform_stable_kmeans(pixels: &[PixelColor], initial: &[ColorCluster]) -> Vec<ColorCluster> {
    let mut clusters = initial.to_vec();
    const MAX_ITERATIONS: usize = 30;
    const CONVERGENCE_THRESHOLD: f64 = 0.01;

    for _ in 0..MAX_ITERATIONS {
        for c in &mut clusters {
            c.count = 0;
        }
        let mut sums = vec![
            ColorCluster {
                r: 0,
                g: 0,
                b: 0,
                count: 0,
            };
            clusters.len()
        ];

        for &pixel in pixels {
            let mut best_idx = 0;
            let mut best_dist = f64::INFINITY;
            for (i, c) in clusters.iter().enumerate() {
                let d = color_distance(pixel, *c);
                if d < best_dist {
                    best_dist = d;
                    best_idx = i;
                }
            }
            sums[best_idx].r += pixel.r;
            sums[best_idx].g += pixel.g;
            sums[best_idx].b += pixel.b;
            sums[best_idx].count += 1;
        }

        let mut total_movement = 0.0;
        for (i, sum) in sums.iter().enumerate() {
            if sum.count > 0 {
                let old = clusters[i];
                let nr = sum.r / sum.count;
                let ng = sum.g / sum.count;
                let nb = sum.b / sum.count;
                let dr = f64::from(old.r - nr);
                let dg = f64::from(old.g - ng);
                let db = f64::from(old.b - nb);
                total_movement += (dr * dr + dg * dg + db * db).sqrt();
                clusters[i] = ColorCluster {
                    r: nr,
                    g: ng,
                    b: nb,
                    count: sum.count,
                };
            }
        }

        if total_movement < CONVERGENCE_THRESHOLD {
            break;
        }
    }

    clusters.sort_by_key(|a| std::cmp::Reverse(a.count));
    clusters
}

fn modern_color_weight(hue: f32) -> f32 {
    if (220.0..=260.0).contains(&hue) {
        1.3
    } else if (180.0..=220.0).contains(&hue) || (260.0..=300.0).contains(&hue) {
        1.25
    } else if (10.0..=30.0).contains(&hue)
        || (140.0..=180.0).contains(&hue)
        || (300.0..=340.0).contains(&hue)
    {
        1.2
    } else if (80.0..=140.0).contains(&hue)
        || (0.0..=10.0).contains(&hue)
        || (340.0..=360.0).contains(&hue)
    {
        1.1
    } else if (40.0..=80.0).contains(&hue) {
        0.9
    } else {
        1.0
    }
}

fn hue_prefer_rank(h: f32) -> i32 {
    if (200.0..=260.0).contains(&h) {
        1
    } else if (80.0..=160.0).contains(&h) {
        2
    } else if (0.0..=40.0).contains(&h) || h >= 320.0 {
        3
    } else if (40.0..=80.0).contains(&h) {
        4
    } else {
        5
    }
}

fn cluster_saturation(c: ColorCluster) -> f32 {
    let max = c.r.max(c.g).max(c.b) as f32;
    let min = c.r.min(c.g).min(c.b) as f32;
    if max == 0.0 { 0.0 } else { (max - min) / max }
}

fn select_best_background_color(clusters: &[ColorCluster]) -> ArgbColor {
    let filtered: Vec<ColorCluster> = clusters
        .iter()
        .copied()
        .filter(|c| (60..=200).contains(&((c.r + c.g + c.b) / 3)))
        .collect();
    let mut candidates = if filtered.is_empty() {
        clusters.to_vec()
    } else {
        filtered
    };

    candidates.sort_by(|a, b| {
        let ha = hue_prefer_rank(rgb_to_hsv(a.r as u8, a.g as u8, a.b as u8)[0]);
        let hb = hue_prefer_rank(rgb_to_hsv(b.r as u8, b.g as u8, b.b as u8)[0]);
        ha.cmp(&hb)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| {
                cluster_saturation(*b)
                    .partial_cmp(&cluster_saturation(*a))
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| {
                let ka = a.r * 1_000_000 + a.g * 1_000 + a.b;
                let kb = b.r * 1_000_000 + b.g * 1_000 + b.b;
                ka.cmp(&kb)
            })
    });

    let best = candidates[0];
    enhance_color_for_background(best.r as u8, best.g as u8, best.b as u8)
}

fn enhance_color_for_background(r: u8, g: u8, b: u8) -> ArgbColor {
    let mut hsv = rgb_to_hsv(r, g, b);
    hsv[1] = hsv[1].clamp(0.6, 0.7);
    hsv[2] = hsv[2].clamp(0.8, 0.9);
    let [nr, ng, nb] = hsv_to_rgb(hsv[0], hsv[1], hsv[2]);
    (0xFFu32 << 24) | (u32::from(nr) << 16) | (u32::from(ng) << 8) | u32::from(nb)
}

// ============================================================================
// Source Icon Alpha Trim & Side-Card Bleed Crop
// ============================================================================

/// Over-requested decode size for `SideAppSourceIcon`
/// (`AppSourceIconCropTransformation.requestSize`).
pub fn source_icon_side_card_request_size(size_px: u32) -> u32 {
    if size_px == 0 {
        return 1;
    }
    let trim_factor = 1.0 - 2.0 * SOURCE_ICON_TYPICAL_PADDING_RATIO;
    let crop_factor = 1.0 - SOURCE_ICON_CROP_TOP - SOURCE_ICON_CROP_BOTTOM;
    ((size_px as f32) / (trim_factor * crop_factor))
        .round()
        .max(1.0) as u32
}

/// Over-requested decode size for `AppSourceIcon`
/// (`AppSourceIconTrimTransformation.requestSize`).
pub fn source_icon_trim_request_size(size_px: u32) -> u32 {
    if size_px == 0 {
        return 1;
    }
    let trim_factor = 1.0 - 2.0 * SOURCE_ICON_TYPICAL_PADDING_RATIO;
    ((size_px as f32) * SOURCE_ICON_TRIM_OVERSAMPLE_FACTOR / trim_factor)
        .round()
        .max(1.0) as u32
}

/// Computes the rendered logical size for a side-card source icon inside `title_height` while
/// capping horizontal width at `max_width` so wide/panoramic icons cannot crowd out the card title.
pub fn source_icon_side_card_display_size(
    image_width: f64,
    image_height: f64,
    title_height: f64,
    max_width: f64,
) -> IconDisplaySize {
    let clamped_max_width = max_width.max(1.0);
    let clamped_height = title_height.max(1.0);
    if !image_width.is_finite()
        || !image_height.is_finite()
        || image_width <= 0.0
        || image_height <= 0.0
    {
        return IconDisplaySize {
            width: clamped_height.min(clamped_max_width),
            height: clamped_height,
        };
    }

    let natural_width = clamped_height * (image_width / image_height);
    if natural_width <= clamped_max_width {
        IconDisplaySize {
            width: natural_width,
            height: clamped_height,
        }
    } else {
        IconDisplaySize {
            width: clamped_max_width,
            height: clamped_max_width * (image_height / image_width),
        }
    }
}

/// Detects uniform symmetric transparent padding around an icon's opaque pixels.
///
/// Accepts tightly packed 4-byte-per-pixel RGBA8888 or BGRA8888 (top-down row order, alpha at
/// byte offset 3).
pub fn source_icon_detect_symmetric_trim(pixels: &[u8], width: u32, height: u32) -> u32 {
    let w = width as usize;
    let h = height as usize;
    let Some(expected_len) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return 0;
    };
    if w == 0 || h == 0 || pixels.len() < expected_len {
        return 0;
    }

    let Some(bounds) = find_content_bounds(pixels, w, h) else {
        return 0;
    };

    let min_padding = bounds
        .left
        .min(bounds.top)
        .min(w - 1 - bounds.right)
        .min(h - 1 - bounds.bottom) as u32;
    resolve_trim(min_padding, width.min(height))
}

/// Computes the crop rectangle for `AppSourceIconTrimTransformation`, or `None` when no trim
/// applies.
pub fn source_icon_trim_crop_rect(width: u32, height: u32, trim: u32) -> Option<IconCropRect> {
    if width < 4 || height < 4 || trim == 0 {
        return None;
    }
    let trimmed_width = width.checked_sub(trim.checked_mul(2)?)?;
    let trimmed_height = height.checked_sub(trim.checked_mul(2)?)?;
    if trimmed_width == 0 || trimmed_height == 0 {
        return None;
    }
    Some(IconCropRect {
        x: trim,
        y: trim,
        width: trimmed_width,
        height: trimmed_height,
    })
}

/// Computes the side-card bleed-crop rectangle after applying symmetric alpha trim:
/// crops top 12%, bottom 12%, left 0%, right 12%.
pub fn source_icon_side_card_crop_rect(width: u32, height: u32, trim: u32) -> Option<IconCropRect> {
    if width < 4 || height < 4 {
        return None;
    }
    let trimmed_width = width.checked_sub(trim.checked_mul(2)?)?;
    let trimmed_height = height.checked_sub(trim.checked_mul(2)?)?;
    if trimmed_width == 0 || trimmed_height == 0 {
        return None;
    }

    let left = trim + ((trimmed_width as f32) * SOURCE_ICON_CROP_LEFT).round() as u32;
    let top = trim + ((trimmed_height as f32) * SOURCE_ICON_CROP_TOP).round() as u32;
    let right = (trim + trimmed_width)
        .saturating_sub(((trimmed_width as f32) * SOURCE_ICON_CROP_RIGHT).round() as u32);
    let bottom = (trim + trimmed_height)
        .saturating_sub(((trimmed_height as f32) * SOURCE_ICON_CROP_BOTTOM).round() as u32);

    let out_width = right.saturating_sub(left).max(1);
    let out_height = bottom.saturating_sub(top).max(1);
    Some(IconCropRect {
        x: left,
        y: top,
        width: out_width,
        height: out_height,
    })
}

/// Extracts the sub-rectangle `crop_rect` from a tightly packed 4-byte-per-pixel top-down
/// RGBA8888 or BGRA8888 pixel buffer.
pub fn source_icon_crop_pixels(
    pixels: &[u8],
    width: u32,
    height: u32,
    crop_rect: IconCropRect,
) -> Vec<u8> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let w = width as usize;
    let h = height as usize;
    let x = (crop_rect.x as usize).min(w.saturating_sub(1));
    let y = (crop_rect.y as usize).min(h.saturating_sub(1));
    let out_w = (crop_rect.width as usize).clamp(1, (w - x).max(1));
    let out_h = (crop_rect.height as usize).clamp(1, (h - y).max(1));

    let src_row_stride = w * 4;
    let dst_row_stride = out_w * 4;
    let mut output = vec![0u8; dst_row_stride * out_h];

    for row in 0..out_h {
        let src_offset = (y + row) * src_row_stride + x * 4;
        let dst_offset = row * dst_row_stride;
        if src_offset + dst_row_stride <= pixels.len() {
            output[dst_offset..dst_offset + dst_row_stride]
                .copy_from_slice(&pixels[src_offset..src_offset + dst_row_stride]);
        }
    }

    output
}

#[derive(Debug, Clone, Copy)]
struct ContentBounds {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

fn find_content_bounds(pixels: &[u8], width: usize, height: usize) -> Option<ContentBounds> {
    let mut top = 0;
    while top < height && is_row_transparent(pixels, width, top) {
        top += 1;
    }
    if top == height {
        return None;
    }

    let mut bottom = height - 1;
    while bottom > top && is_row_transparent(pixels, width, bottom) {
        bottom -= 1;
    }

    let mut left = 0;
    while left < width && is_column_transparent(pixels, width, left, top, bottom) {
        left += 1;
    }

    let mut right = width - 1;
    while right > left && is_column_transparent(pixels, width, right, top, bottom) {
        right -= 1;
    }

    Some(ContentBounds {
        left,
        top,
        right,
        bottom,
    })
}

fn is_row_transparent(pixels: &[u8], width: usize, y: usize) -> bool {
    let mut offset = y * width * 4 + 3;
    for _ in 0..width {
        if pixels[offset] > SOURCE_ICON_ALPHA_THRESHOLD_BYTE {
            return false;
        }
        offset += 4;
    }
    true
}

fn is_column_transparent(
    pixels: &[u8],
    width: usize,
    x: usize,
    y_start: usize,
    y_end: usize,
) -> bool {
    let row_stride = width * 4;
    let mut offset = (y_start * width + x) * 4 + 3;
    for _ in y_start..=y_end {
        if pixels[offset] > SOURCE_ICON_ALPHA_THRESHOLD_BYTE {
            return false;
        }
        offset += row_stride;
    }
    true
}

fn resolve_trim(min_padding: u32, short_side: u32) -> u32 {
    let margin_px = ((short_side as f32) * SOURCE_ICON_MARGIN_RATIO).round() as u32;
    let min_trim_px = (((short_side as f32) * SOURCE_ICON_MIN_TRIM_RATIO).round() as u32).max(1);
    let applied_trim = min_padding.saturating_sub(margin_px);
    if applied_trim < min_trim_px {
        0
    } else {
        applied_trim
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_hex_strings_in_argb_rgba_and_kotlin_rrggbbaa_forms() {
        let opaque = 0xFF1A_2B3Cu32 as i32;
        assert_eq!(format_argb_hex(opaque), "#1A2B3C");
        assert_eq!(format_rgba_hex(opaque), "#1A2B3C");
        assert_eq!(format_kotlin_rgba_hex(opaque), "#1A2B3CFF");

        let translucent = 0x801A_2B3Cu32 as i32;
        assert_eq!(format_argb_hex(translucent), "#801A2B3C");
        assert_eq!(format_rgba_hex(translucent), "#1A2B3C80");
        assert_eq!(format_kotlin_rgba_hex(translucent), "#1A2B3C80");

        assert_eq!(format_kotlin_rgba_hex(0), "#00000000");
        assert_eq!(format_kotlin_rgba_hex(-1), "#FFFFFFFF");
    }

    #[test]
    fn parse_hex_color_strict_and_flexible_handle_valid_and_invalid_inputs() {
        let opaque = 0xFF1A_2B3Cu32 as i32;
        let translucent = 0x801A_2B3Cu32 as i32;

        assert_eq!(parse_hex_color("#1a2b3c"), Some(opaque));
        assert_eq!(parse_hex_color(" 1A2B3C "), Some(opaque));
        assert_eq!(parse_hex_color("#1a2b3c80"), Some(translucent));
        assert_eq!(parse_hex_color("1A2B3C80"), Some(translucent));
        assert_eq!(parse_hex_color("#F0A"), None);
        assert_eq!(parse_hex_color("#1234"), None);
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#GGGGGG"), None);
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(parse_hex_color("中文"), None);
        assert_eq!(parse_hex_color("😀😀"), None);

        assert_eq!(
            parse_hex_color_flexible(" #F0A "),
            Some(0xFFFF_00AAu32 as i32)
        );
        assert_eq!(
            parse_hex_color_flexible("#F0A8"),
            Some(0x88FF_00AAu32 as i32)
        );
        assert_eq!(parse_hex_color_flexible("#1A2B3C"), Some(opaque));
        assert_eq!(parse_hex_color_flexible("中"), None);
    }

    #[test]
    fn hsv_round_trips_and_composite_over_and_oklab_lerp_work() {
        for expected in [
            [0x35u8, 0x88, 0xFC],
            [0x3B, 0x82, 0xF6],
            [0x1A, 0x2B, 0x3C],
            [0x12, 0x34, 0x56],
            [0xFF, 0x3B, 0x30],
        ] {
            let [h, s, v] = rgb_to_hsv(expected[0], expected[1], expected[2]);
            assert_eq!(hsv_to_rgb(h, s, v), expected);
        }

        let over_white = composite_over(0x8000_0000, WHITE_ARGB);
        assert_eq!((over_white >> 24) & 0xFF, 0xFF);
        let r_blend = (over_white >> 16) & 0xFF;
        assert!((126..=129).contains(&r_blend));

        assert_eq!(lerp_oklab(0xFF00_7AFF, WHITE_ARGB, 0.0), 0xFF00_7AFF);
        assert_eq!(lerp_oklab(0xFF00_7AFF, WHITE_ARGB, 1.0), WHITE_ARGB);
        let mid = lerp_oklab(0xFF00_7AFF, WHITE_ARGB, 0.35);
        assert_eq!((mid >> 24) & 0xFF, 0xFF);
        assert_ne!(mid, 0xFF00_7AFF);
        assert_ne!(mid, WHITE_ARGB);
    }

    #[test]
    fn wcag_accessibility_and_checkerboard_and_rich_text_match_kotlin() {
        assert!((relative_luminance(BLACK_ARGB) - 0.0).abs() < 1e-4);
        assert!((relative_luminance(WHITE_ARGB) - 1.0).abs() < 1e-4);
        assert!(is_dark_color(0xFF1E_1E1E));
        assert!(!is_dark_color(0xFFF5_F5F5));

        assert_eq!(best_text_color_argb(WHITE_ARGB), BLACK_ARGB);
        assert_eq!(best_text_color_argb(BLACK_ARGB), WHITE_ARGB);
        assert_eq!(best_text_color_argb(0xFF2C_5F9A), WHITE_ARGB);
        assert_eq!(best_text_color_argb(0xFFFB_EF92), BLACK_ARGB);
        assert_eq!(best_text_color_argb(0xFFB4_B4B4), BLACK_ARGB);

        // Checkerboard surface style: light transparent -> black without pill; dark transparent -> pill.
        let light_transparent = resolve_checkerboard_text_style(0x0000_0000, WHITE_ARGB);
        assert_eq!(light_transparent.text_argb, BLACK_ARGB);
        assert_eq!(light_transparent.badge_background_argb, None);

        let dark_transparent = resolve_checkerboard_text_style(0x0000_0000, 0xFF1F_1F1F);
        assert_eq!(dark_transparent.text_argb, WHITE_ARGB);
        assert_eq!(dark_transparent.badge_background_argb, Some(0xFF1F_1F1F));

        // Checkerboard explicit tiles: extreme contrast tiles emit pill backdrop.
        let tile_style =
            resolve_checkerboard_text_style_for_tiles(0x4080_8080, WHITE_ARGB, 0xFF40_4040);
        assert!(tile_style.badge_background_argb.is_some());

        // Rich-text polarity resolution.
        let dark_in_light =
            resolve_rich_text_colors(Some(0xFF1E_1E1Eu32 as i32), WHITE_ARGB, BLACK_ARGB, false);
        assert_eq!(dark_in_light.background_argb, 0xFF1E_1E1E);
        assert_eq!(dark_in_light.text_argb, WHITE_ARGB);

        // Bottom gradient ink keeps default on pure light/dark and boosts on mid-gray.
        assert_eq!(
            resolve_bottom_gradient_text_argb(WHITE_ARGB),
            BOTTOM_GRADIENT_DEFAULT_TEXT_ARGB
        );
        assert_eq!(
            resolve_bottom_gradient_text_argb(0xFF1C_1B1F),
            BOTTOM_GRADIENT_DEFAULT_TEXT_ARGB
        );
        assert_ne!(
            resolve_bottom_gradient_text_argb(0xFF80_8080),
            BOTTOM_GRADIENT_DEFAULT_TEXT_ARGB
        );
    }

    #[test]
    fn extracts_dominant_blue_color_deterministically_for_rgba_and_bgra() {
        let size = 32u32;
        let mut rgba = Vec::with_capacity((size * size * 4) as usize);
        let mut bgra = Vec::with_capacity((size * size * 4) as usize);
        for _ in 0..(size * size) {
            rgba.extend_from_slice(&[35, 110, 210, 255]);
            bgra.extend_from_slice(&[210, 110, 35, 255]);
        }

        let from_rgba = extract_dominant_icon_color_from_pixels(&rgba, size, size, false, false)
            .expect("rgba color");
        let from_bgra = extract_dominant_icon_color_from_pixels(&bgra, size, size, true, true)
            .expect("bgra color");
        assert_eq!(from_rgba, from_bgra);
        assert_eq!((from_rgba >> 24) & 0xFF, 0xFF);
        let r = (from_rgba >> 16) & 0xFF;
        let g = (from_rgba >> 8) & 0xFF;
        let b = from_rgba & 0xFF;
        assert!(b > g && g > r);

        assert_eq!(
            extract_dominant_icon_color_from_pixels(&[], 0, 0, false, false),
            None
        );
    }

    #[test]
    fn kotlin_xor_wow_rng_matches_kotlin_stdlib_bit_for_bit() {
        let golden: &[(i32, [u64; 4])] = &[
            (
                0,
                [
                    0x3fe1_9698_429f_f572,
                    0x3feb_29d2_f54a_7358,
                    0x3fe5_175f_217e_63df,
                    0x3f80_5bfa_60c1_d1c0,
                ],
            ),
            (
                1,
                [
                    0x3fc1_e295_1496_20b4,
                    0x3fec_1269_0d05_b19b,
                    0x3feb_f749_4a21_6123,
                    0x3fee_c1d6_ec3b_69e9,
                ],
            ),
            (
                42,
                [
                    0x3fcc_f7e6_0cf7_e408,
                    0x3fec_f567_ffca_398e,
                    0x3fd1_539c_426b_daa2,
                    0x3fef_0e41_2fd2_4066,
                ],
            ),
            (
                -1,
                [
                    0x3fed_e98d_adeb_e1c5,
                    0x3fe0_2f45_0a96_c2c2,
                    0x3fd4_a9a2_0258_323c,
                    0x3fd9_a76b_2e9d_dcaa,
                ],
            ),
            (
                -123_456_789,
                [
                    0x3fe1_5f4b_f3a8_a5d7,
                    0x3fd2_d8c3_fda0_2176,
                    0x3fb4_563d_365c_5df0,
                    0x3fc8_b3c0_375f_41a4,
                ],
            ),
            (
                0x1234_5678,
                [
                    0x3feb_d67d_170e_2f6c,
                    0x3fe7_4d7d_bffc_4795,
                    0x3fe0_2991_1928_9b45,
                    0x3fcc_ba1d_e7fd_4d8c,
                ],
            ),
        ];

        for &(seed, expected_bits) in golden {
            let mut rng = KotlinXorWowRng::new(seed);
            for expected in expected_bits {
                assert_eq!(
                    rng.next_f64().to_bits(),
                    expected,
                    "Kotlin Random({seed}) mismatch"
                );
            }
        }
    }

    #[test]
    fn extracts_exact_kotlin_rgb_for_multi_color_six_band_icon() {
        let size = 64u32;
        let bands: [[u8; 3]; 6] = [
            [220, 60, 50],  // red
            [230, 140, 40], // orange
            [210, 200, 50], // yellow
            [60, 185, 80],  // green
            [45, 165, 200], // cyan
            [155, 75, 210], // purple
        ];
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        let mut bgra = vec![0u8; (size * size * 4) as usize];
        for y in 0..size {
            for x in 0..size {
                let band = ((x as usize * bands.len()) / size as usize).min(bands.len() - 1);
                let [r, g, b] = bands[band];
                let off = ((y * size + x) * 4) as usize;
                rgba[off] = r;
                rgba[off + 1] = g;
                rgba[off + 2] = b;
                rgba[off + 3] = 255;

                bgra[off] = b;
                bgra[off + 1] = g;
                bgra[off + 2] = r;
                bgra[off + 3] = 255;
            }
        }

        // Exact Kotlin `DesktopIconColorExtractor` output for this 6-band icon (`#42CC58`).
        let expected = 0xFF42_CC58u32;
        assert_eq!(
            extract_dominant_icon_color_from_pixels(&rgba, size, size, false, false),
            Some(expected)
        );
        assert_eq!(
            extract_dominant_icon_color_from_pixels(&bgra, size, size, true, true),
            Some(expected)
        );
    }

    #[test]
    fn source_icon_request_sizes_trim_crop_and_display_size_match_kotlin() {
        assert_eq!(source_icon_side_card_request_size(60), 93);
        assert_eq!(source_icon_side_card_request_size(120), 186);
        assert_eq!(source_icon_side_card_request_size(0), 1);

        assert_eq!(source_icon_trim_request_size(24), 56);
        assert_eq!(source_icon_trim_request_size(28), 66);
        assert_eq!(source_icon_trim_request_size(0), 1);

        let mut pixels = vec![0u8; 100 * 100 * 4];
        for y in 10..90 {
            for x in 10..90 {
                let off = (y * 100 + x) * 4;
                pixels[off] = x as u8;
                pixels[off + 1] = y as u8;
                pixels[off + 2] = 99;
                pixels[off + 3] = 255;
            }
        }
        assert_eq!(source_icon_detect_symmetric_trim(&pixels, 100, 100), 7);
        assert_eq!(
            source_icon_trim_crop_rect(100, 100, 7),
            Some(IconCropRect {
                x: 7,
                y: 7,
                width: 86,
                height: 86
            })
        );
        let side_rect = source_icon_side_card_crop_rect(100, 100, 7).expect("side rect");
        assert_eq!(
            side_rect,
            IconCropRect {
                x: 7,
                y: 17,
                width: 76,
                height: 66
            }
        );
        let cropped = source_icon_crop_pixels(&pixels, 100, 100, side_rect);
        assert_eq!(cropped.len(), 76 * 66 * 4);
        assert_eq!(&cropped[0..4], &[0, 0, 0, 0]); // (7, 17) is in 3px safety margin

        let max_w = 252.0 * 0.45;
        let sq = source_icon_side_card_display_size(88.0, 76.0, 60.0, max_w);
        assert!((sq.height - 60.0).abs() < 1e-6);
        assert!(sq.width < max_w);

        let wide = source_icon_side_card_display_size(300.0, 50.0, 60.0, max_w);
        assert!((wide.width - max_w).abs() < 1e-6);
        assert!(wide.height < 60.0);
    }
}
