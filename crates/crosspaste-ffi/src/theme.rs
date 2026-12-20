use crosspaste_ui_core as ui;

use crate::history::PasteKind;
use crate::settings::ThemeMode;

// MARK: - Unified CrossPaste Theme Palette

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ThemeColorScheme {
    pub primary: u32,
    pub on_primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub secondary: u32,
    pub on_secondary: u32,
    pub secondary_container: u32,
    pub on_secondary_container: u32,
    pub tertiary: u32,
    pub on_tertiary: u32,
    pub tertiary_container: u32,
    pub on_tertiary_container: u32,
    pub error: u32,
    pub on_error: u32,
    pub error_container: u32,
    pub on_error_container: u32,
    pub background: u32,
    pub on_background: u32,
    pub surface: u32,
    pub on_surface: u32,
    pub surface_variant: u32,
    pub on_surface_variant: u32,
    pub outline: u32,
    pub outline_variant: u32,
    pub scrim: u32,
    pub inverse_surface: u32,
    pub inverse_on_surface: u32,
    pub inverse_primary: u32,
    pub surface_dim: u32,
    pub surface_bright: u32,
    pub surface_container_lowest: u32,
    pub surface_container_low: u32,
    pub surface_container: u32,
    pub surface_container_high: u32,
    pub surface_container_highest: u32,
}

impl From<ui::ThemeColorScheme> for ThemeColorScheme {
    fn from(s: ui::ThemeColorScheme) -> Self {
        Self {
            primary: s.primary,
            on_primary: s.on_primary,
            primary_container: s.primary_container,
            on_primary_container: s.on_primary_container,
            secondary: s.secondary,
            on_secondary: s.on_secondary,
            secondary_container: s.secondary_container,
            on_secondary_container: s.on_secondary_container,
            tertiary: s.tertiary,
            on_tertiary: s.on_tertiary,
            tertiary_container: s.tertiary_container,
            on_tertiary_container: s.on_tertiary_container,
            error: s.error,
            on_error: s.on_error,
            error_container: s.error_container,
            on_error_container: s.on_error_container,
            background: s.background,
            on_background: s.on_background,
            surface: s.surface,
            on_surface: s.on_surface,
            surface_variant: s.surface_variant,
            on_surface_variant: s.on_surface_variant,
            outline: s.outline,
            outline_variant: s.outline_variant,
            scrim: s.scrim,
            inverse_surface: s.inverse_surface,
            inverse_on_surface: s.inverse_on_surface,
            inverse_primary: s.inverse_primary,
            surface_dim: s.surface_dim,
            surface_bright: s.surface_bright,
            surface_container_lowest: s.surface_container_lowest,
            surface_container_low: s.surface_container_low,
            surface_container: s.surface_container,
            surface_container_high: s.surface_container_high,
            surface_container_highest: s.surface_container_highest,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct AppUiColors {
    pub app_background: u32,
    pub content_background: u32,
    pub section_card_background: u32,
    pub sidebar_background: u32,
    pub section_card_border: u32,
    pub section_title_color: u32,
    pub general_background: u32,
    pub light_border_color: u32,
    pub important_color: u32,
    pub menu_background: u32,
    pub paste_background: u32,
    pub paste_shimmer_color: u32,
    pub selected_menu_background: u32,
    pub top_background: u32,
}

impl From<ui::AppUiColors> for AppUiColors {
    fn from(c: ui::AppUiColors) -> Self {
        Self {
            app_background: c.app_background,
            content_background: c.content_background,
            section_card_background: c.section_card_background,
            sidebar_background: c.sidebar_background,
            section_card_border: c.section_card_border,
            section_title_color: c.section_title_color,
            general_background: c.general_background,
            light_border_color: c.light_border_color,
            important_color: c.important_color,
            menu_background: c.menu_background,
            paste_background: c.paste_background,
            paste_shimmer_color: c.paste_shimmer_color,
            selected_menu_background: c.selected_menu_background,
            top_background: c.top_background,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct SemanticColorGroup {
    pub color: u32,
    pub on_color: u32,
    pub container: u32,
    pub on_container: u32,
    pub surface: u32,
}

impl From<ui::SemanticColorGroup> for SemanticColorGroup {
    fn from(g: ui::SemanticColorGroup) -> Self {
        Self {
            color: g.color,
            on_color: g.on_color,
            container: g.container,
            on_container: g.on_container,
            surface: g.surface,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct IconColorPair {
    pub bg_color: u32,
    pub color: u32,
}

impl From<ui::IconColorPair> for IconColorPair {
    fn from(p: ui::IconColorPair) -> Self {
        Self {
            bg_color: p.bg_color,
            color: p.color,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct IconColorSet {
    pub amber: IconColorPair,
    pub blue: IconColorPair,
    pub cyan: IconColorPair,
    pub green: IconColorPair,
    pub indigo: IconColorPair,
    pub purple: IconColorPair,
    pub red: IconColorPair,
    pub rose: IconColorPair,
    pub violet: IconColorPair,
    pub yellow: IconColorPair,
}

impl From<ui::IconColorSet> for IconColorSet {
    fn from(s: ui::IconColorSet) -> Self {
        Self {
            amber: s.amber.into(),
            blue: s.blue.into(),
            cyan: s.cyan.into(),
            green: s.green.into(),
            indigo: s.indigo.into(),
            purple: s.purple.into(),
            red: s.red.into(),
            rose: s.rose.into(),
            violet: s.violet.into(),
            yellow: s.yellow.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PasteTypeIconColorSet {
    pub text: IconColorPair,
    pub image: IconColorPair,
    pub file: IconColorPair,
    pub url: IconColorPair,
    pub color: IconColorPair,
    pub html: IconColorPair,
    pub rtf: IconColorPair,
}

impl From<ui::PasteTypeIconColorSet> for PasteTypeIconColorSet {
    fn from(s: ui::PasteTypeIconColorSet) -> Self {
        Self {
            text: s.text.into(),
            image: s.image.into(),
            file: s.file.into(),
            url: s.url.into(),
            color: s.color.into(),
            html: s.html.into(),
            rtf: s.rtf.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PasteTypeColorSet {
    pub color: u32,
    pub file: u32,
    pub html: u32,
    pub image: u32,
    pub rtf: u32,
    pub text: u32,
    pub url: u32,
}

impl From<ui::PasteTypeColorSet> for PasteTypeColorSet {
    fn from(s: ui::PasteTypeColorSet) -> Self {
        Self {
            color: s.color,
            file: s.file,
            html: s.html,
            image: s.image,
            rtf: s.rtf,
            text: s.text,
            url: s.url,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct BrandGradient {
    pub top: u32,
    pub middle: u32,
    pub bottom: u32,
}

impl From<ui::BrandGradient> for BrandGradient {
    fn from(g: ui::BrandGradient) -> Self {
        Self {
            top: g.top,
            middle: g.middle,
            bottom: g.bottom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub scheme: ThemeColorScheme,
    pub ui: AppUiColors,
    pub success: SemanticColorGroup,
    pub info: SemanticColorGroup,
    pub neutral: SemanticColorGroup,
    pub warning: SemanticColorGroup,
    pub icon_colors: IconColorSet,
    pub paste_type_icons: PasteTypeIconColorSet,
    pub paste_type_side_bar: PasteTypeColorSet,
    pub paste_type_side_icon: PasteTypeColorSet,
    pub brand_gradient: BrandGradient,
    pub muted_text: u32,
}

impl From<ui::ThemePalette> for ThemePalette {
    fn from(p: ui::ThemePalette) -> Self {
        Self {
            is_dark: p.is_dark,
            scheme: p.scheme.into(),
            ui: p.ui.into(),
            success: p.success.into(),
            info: p.info.into(),
            neutral: p.neutral.into(),
            warning: p.warning.into(),
            icon_colors: p.icon_colors.into(),
            paste_type_icons: p.paste_type_icons.into(),
            paste_type_side_bar: p.paste_type_side_bar.into(),
            paste_type_side_icon: p.paste_type_side_icon.into(),
            brand_gradient: p.brand_gradient.into(),
            muted_text: p.muted_text,
        }
    }
}

#[uniffi::export]
pub fn resolve_is_dark(theme_mode: ThemeMode, is_system_dark: bool) -> bool {
    ui::resolve_is_dark(theme_mode.into(), is_system_dark)
}

#[uniffi::export]
pub fn theme_palette(is_dark: bool) -> ThemePalette {
    ui::theme_palette(is_dark).into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FallbackCardHeaderStyle {
    pub bg_top: u32,
    pub bg_bottom: u32,
    pub title_color: u32,
    pub subtitle_color: u32,
    pub divider_color: u32,
    pub badge_bg_top: u32,
    pub badge_bg_bottom: u32,
    pub badge_border: u32,
    pub badge_icon_color: u32,
}

impl From<ui::FallbackCardHeaderStyle> for FallbackCardHeaderStyle {
    fn from(s: ui::FallbackCardHeaderStyle) -> Self {
        Self {
            bg_top: s.bg_top,
            bg_bottom: s.bg_bottom,
            title_color: s.title_color,
            subtitle_color: s.subtitle_color,
            divider_color: s.divider_color,
            badge_bg_top: s.badge_bg_top,
            badge_bg_bottom: s.badge_bg_bottom,
            badge_border: s.badge_border,
            badge_icon_color: s.badge_icon_color,
        }
    }
}

#[uniffi::export]
pub fn resolve_theme_palette(theme_mode: ThemeMode, is_system_dark: bool) -> ThemePalette {
    ui::resolve_theme_palette(theme_mode.into(), is_system_dark).into()
}

#[uniffi::export]
pub fn fallback_card_header_style(kind: PasteKind, is_dark: bool) -> FallbackCardHeaderStyle {
    ui::fallback_card_header_style(kind.into(), is_dark).into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct SourceCardHeaderTextColors {
    pub title_color: u32,
    pub subtitle_color: u32,
}

impl From<ui::SourceCardHeaderTextColors> for SourceCardHeaderTextColors {
    fn from(value: ui::SourceCardHeaderTextColors) -> Self {
        Self {
            title_color: value.title_color,
            subtitle_color: value.subtitle_color,
        }
    }
}

#[uniffi::export]
pub fn source_card_header_text_colors(
    background_argb: u32,
    preferred_subtitle_alpha: f64,
) -> SourceCardHeaderTextColors {
    ui::source_card_header_text_colors(background_argb, preferred_subtitle_alpha).into()
}

// MARK: - Color Formatting, Accessibility, Icon Extraction & Source Icon Cropping

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ColorCheckerboardTextStyle {
    pub text_argb: u32,
    pub badge_background_argb: Option<u32>,
}

impl From<ui::ColorCheckerboardTextStyle> for ColorCheckerboardTextStyle {
    fn from(value: ui::ColorCheckerboardTextStyle) -> Self {
        Self {
            text_argb: value.text_argb,
            badge_background_argb: value.badge_background_argb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ResolvedRichTextColors {
    pub background_argb: u32,
    pub text_argb: u32,
}

impl From<ui::ResolvedRichTextColors> for ResolvedRichTextColors {
    fn from(value: ui::ResolvedRichTextColors) -> Self {
        Self {
            background_argb: value.background_argb,
            text_argb: value.text_argb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct IconCropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl From<ui::IconCropRect> for IconCropRect {
    fn from(value: ui::IconCropRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

impl From<IconCropRect> for ui::IconCropRect {
    fn from(value: IconCropRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct IconDisplaySize {
    pub width: f64,
    pub height: f64,
}

impl From<ui::IconDisplaySize> for IconDisplaySize {
    fn from(value: ui::IconDisplaySize) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[uniffi::export]
pub fn format_argb_hex(argb: i32) -> String {
    ui::format_argb_hex(argb)
}

#[uniffi::export]
pub fn format_rgba_hex(argb: i32) -> String {
    ui::format_rgba_hex(argb)
}

#[uniffi::export]
pub fn format_kotlin_rgba_hex(argb: i32) -> String {
    ui::format_kotlin_rgba_hex(argb)
}

#[uniffi::export]
pub fn parse_hex_color(raw: String) -> Option<i32> {
    ui::parse_hex_color(&raw)
}

#[uniffi::export]
pub fn composite_over_argb(foreground_argb: u32, background_argb: u32) -> u32 {
    ui::composite_over(foreground_argb, background_argb)
}

#[uniffi::export]
pub fn lerp_oklab_argb(start_argb: u32, stop_argb: u32, fraction: f64) -> u32 {
    ui::lerp_oklab(start_argb, stop_argb, fraction)
}

#[uniffi::export]
pub fn color_relative_luminance(argb: u32) -> f64 {
    ui::relative_luminance(argb)
}

#[uniffi::export]
pub fn color_is_dark(argb: u32) -> bool {
    ui::is_dark_color(argb)
}

#[uniffi::export]
pub fn color_contrast_ratio(argb1: u32, argb2: u32) -> f64 {
    ui::contrast_ratio(argb1, argb2)
}

#[uniffi::export]
pub fn color_best_text_argb(background_argb: u32) -> u32 {
    ui::best_text_color_argb(background_argb)
}

#[uniffi::export]
pub fn resolve_color_card_text_argb(color_argb: i32, backdrop_argb: u32) -> u32 {
    ui::resolve_color_card_text_argb(color_argb, backdrop_argb)
}

#[uniffi::export]
pub fn resolve_checkerboard_text_style(
    color_argb: i32,
    surface_argb: u32,
) -> ColorCheckerboardTextStyle {
    ui::resolve_checkerboard_text_style(color_argb, surface_argb).into()
}

#[uniffi::export]
pub fn resolve_rich_text_colors(
    rich_background_argb: Option<i32>,
    theme_background_argb: u32,
    theme_on_background_argb: u32,
    theme_is_dark: bool,
) -> ResolvedRichTextColors {
    ui::resolve_rich_text_colors(
        rich_background_argb,
        theme_background_argb,
        theme_on_background_argb,
        theme_is_dark,
    )
    .into()
}

#[uniffi::export]
pub fn resolve_bottom_gradient_text_argb(background_argb: u32) -> u32 {
    ui::resolve_bottom_gradient_text_argb(background_argb)
}

#[uniffi::export]
pub fn extract_dominant_icon_color_from_pixels(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    is_bgra: bool,
    is_premultiplied: bool,
) -> Option<u32> {
    ui::extract_dominant_icon_color_from_pixels(&pixels, width, height, is_bgra, is_premultiplied)
}

#[uniffi::export]
pub fn source_icon_side_card_request_size(size_px: u32) -> u32 {
    ui::source_icon_side_card_request_size(size_px)
}

#[uniffi::export]
pub fn source_icon_trim_request_size(size_px: u32) -> u32 {
    ui::source_icon_trim_request_size(size_px)
}

#[uniffi::export]
pub fn source_icon_side_card_display_size(
    image_width: f64,
    image_height: f64,
    title_height: f64,
    max_width: f64,
) -> IconDisplaySize {
    ui::source_icon_side_card_display_size(image_width, image_height, title_height, max_width)
        .into()
}

#[uniffi::export]
pub fn source_icon_detect_symmetric_trim(pixels: Vec<u8>, width: u32, height: u32) -> u32 {
    ui::source_icon_detect_symmetric_trim(&pixels, width, height)
}

#[uniffi::export]
pub fn source_icon_trim_crop_rect(width: u32, height: u32, trim: u32) -> Option<IconCropRect> {
    ui::source_icon_trim_crop_rect(width, height, trim).map(Into::into)
}

#[uniffi::export]
pub fn source_icon_side_card_crop_rect(width: u32, height: u32, trim: u32) -> Option<IconCropRect> {
    ui::source_icon_side_card_crop_rect(width, height, trim).map(Into::into)
}

#[uniffi::export]
pub fn source_icon_crop_pixels(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    crop_rect: IconCropRect,
) -> Vec<u8> {
    ui::source_icon_crop_pixels(&pixels, width, height, crop_rect.into())
}
