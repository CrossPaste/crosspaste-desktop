//! Pure stateless layout geometry, window placement, tag chip palette, bubble editor placement,
//! floating paste panel placement, and locale-aware web URL helpers shared across macOS, Windows,
//! and Linux desktop shells.
//!
//! 1:1 port of Kotlin `DesktopAppSize.kt`, `EditableTagChip.kt`, `BubbleWindow.kt`,
//! `PastePanelContent.kt`, `FullscreenStack.kt`, and `CrossPasteWebService.kt`.

use crate::color::{BLACK_ARGB, WHITE_ARGB, composite_over, is_dark_color, lerp_oklab};
use crate::model::{
    DEFAULT_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT, PasteKind,
};
use crate::settings::{PastePanelButtonSize, ThemeMode};

// ---------------------------------------------------------------------------
// Generic geometry primitives
// ---------------------------------------------------------------------------

/// Axis-aligned floating-point rectangle `(x, y, width, height)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LayoutRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn max_x(self) -> f64 {
        self.x + self.width
    }

    pub fn max_y(self) -> f64 {
        self.y + self.height
    }

    pub fn center_x(self) -> f64 {
        self.x + self.width / 2.0
    }

    pub fn center_y(self) -> f64 {
        self.y + self.height / 2.0
    }

    pub fn contains_point(self, px: f64, py: f64) -> bool {
        px >= self.x && px < self.max_x() && py >= self.y && py < self.max_y()
    }
}

/// Logical 2D size `(width, height)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogicalSize {
    pub width: f64,
    pub height: f64,
}

// ---------------------------------------------------------------------------
// Search Window Geometry & Card Typography Scaling
// ---------------------------------------------------------------------------

/// Search window top bar height (`AppUISize.enormous = 64 dp`).
pub const SEARCH_WINDOW_TOP_BAR_HEIGHT: f64 = 64.0;
/// Standard outer/inter-card spacing (`AppUISize.medium = 16 dp`).
pub const SEARCH_WINDOW_PADDING: f64 = 16.0;
/// Kotlin `DesktopAppSize.SIDE_TITLE_HEIGHT_RATIO` (`60 / 252`).
pub const SEARCH_WINDOW_SIDE_TITLE_HEIGHT_RATIO: f64 = 60.0 / 252.0;
/// Default square card size at `DEFAULT_SEARCH_WINDOW_HEIGHT` (`332 - 64 - 16 = 252`).
pub const SEARCH_WINDOW_DEFAULT_CARD_SIZE: f64 =
    (DEFAULT_SEARCH_WINDOW_HEIGHT as f64) - SEARCH_WINDOW_TOP_BAR_HEIGHT - SEARCH_WINDOW_PADDING;
/// Default card header title height at `DEFAULT_SEARCH_WINDOW_HEIGHT` (`60`).
pub const SEARCH_WINDOW_DEFAULT_CARD_TITLE_HEIGHT: f64 =
    SEARCH_WINDOW_DEFAULT_CARD_SIZE * SEARCH_WINDOW_SIDE_TITLE_HEIGHT_RATIO;
/// Default card header title font size (`15`).
pub const SEARCH_WINDOW_DEFAULT_CARD_TITLE_FONT_SIZE: f64 = 15.0;
/// Default card header relative-time font size (`12`).
pub const SEARCH_WINDOW_DEFAULT_CARD_TIME_FONT_SIZE: f64 = 12.0;
/// Default vertical spacing between card title and relative time (`2`).
pub const SEARCH_WINDOW_DEFAULT_CARD_TITLE_SPACING: f64 = 2.0;
/// Card corner radius (`10 dp`).
pub const SEARCH_WINDOW_CARD_CORNER_RADIUS: f64 = 10.0;
/// Selection outline border width (`3 dp`).
pub const SEARCH_WINDOW_SELECTION_BORDER_WIDTH: f64 = 3.0;
/// Bottom status/action bar height (`60 dp`).
pub const SEARCH_WINDOW_BOTTOM_BAR_HEIGHT: f64 = 60.0;
/// Default paste-type side icon corner radius (`tiny2X = 6 dp`).
pub const SEARCH_WINDOW_DEFAULT_SIDE_ICON_CORNER_RADIUS: f64 = 6.0;
/// Default paste-type side icon horizontal padding (`tiny = 8 dp`).
pub const SEARCH_WINDOW_DEFAULT_SIDE_ICON_HORIZONTAL_PADDING: f64 = 8.0;
/// Default paste-type side icon size (`xxxxLarge = 48 dp`).
pub const SEARCH_WINDOW_DEFAULT_SIDE_ICON_SIZE: f64 = 48.0;
/// Maximum fraction of `card_size` a top-right source icon may occupy.
pub const SEARCH_WINDOW_MAX_SIDE_ICON_WIDTH_RATIO: f64 = 0.45;
/// Bleed crop fraction on top, bottom, and trailing edges of the fallback card header squircle
/// icon (`0.12`), matching `SourceIconCropper::side_card_crop_rect` (`88:76` visible footprint).
pub const FALLBACK_HEADER_BLEED_CROP_FRACTION: f64 = 0.12;
/// Visible vertical fraction of the virtual app-icon square (`1 - 2 * 0.12 = 0.76`).
pub const FALLBACK_HEADER_VISIBLE_HEIGHT_RATIO: f64 =
    1.0 - 2.0 * FALLBACK_HEADER_BLEED_CROP_FRACTION;
/// Visible horizontal fraction of the trimmed virtual canvas (`1 - 0.12 = 0.88`).
pub const FALLBACK_HEADER_VISIBLE_WIDTH_RATIO: f64 = 1.0 - FALLBACK_HEADER_BLEED_CROP_FRACTION;
/// Transparent padding inset around the macOS app-icon squircle body inside the trimmed virtual
/// canvas (`0.072`), mirroring real `.icns` assets after `SourceIconCropper`'s symmetric alpha
/// trim so top/bottom bleed trims only ~6% of the squircle body and preserves full macOS corner
/// curvature plus a soft unclipped leading drop shadow.
pub const FALLBACK_HEADER_ICON_INSET_FRACTION: f64 = 0.072;
/// Continuous squircle corner radius ratio relative to the squircle body side (`0.255`), matching
/// modern macOS app icons' full visible corner arc after `sideCardCrop`.
pub const FALLBACK_HEADER_SQUIRCLE_CORNER_RATIO: f64 = 0.255;
/// Optical Material Symbols glyph size ratio relative to `card_title_height` (`32 / 60 ≈ 0.54`).
pub const FALLBACK_HEADER_GLYPH_HEIGHT_RATIO: f64 = 0.54;
/// Fraction of the squircle body's trailing bleed compensated toward the leading edge (`0.45`) so
/// the glyph sits optically centered inside the visible uncropped squircle.
pub const FALLBACK_HEADER_GLYPH_OPTICAL_CENTER_RATIO: f64 = 0.45;
/// Subtle inner rim stroke width for the bleed-cropped fallback header squircle (`1.0 dp`).
pub const FALLBACK_HEADER_ICON_BORDER_WIDTH: f64 = 1.0;
/// Bottom hairline divider thickness separating a quiet tinted fallback header from card body (`0.5 dp`).
pub const FALLBACK_HEADER_DIVIDER_HEIGHT: f64 = 0.5;
/// Preferred subtitle opacity over recognized app-sourced colored card headers (raised
/// automatically by `source_card_header_text_colors` when needed to satisfy WCAG AA 4.5:1).
pub const SOURCE_HEADER_SUBTITLE_ALPHA: f64 = 0.78;
/// Preferred metadata/subtitle opacity over recognized app-sourced colored detail headers.
pub const DETAIL_SOURCE_HEADER_SUBTITLE_ALPHA: f64 = 0.85;
/// Detail dialog floating fallback squircle badge metrics (`32×32`, radius `9`, glyph `19`).
pub const DETAIL_FALLBACK_BADGE_SIZE: f64 = 32.0;
pub const DETAIL_FALLBACK_BADGE_CORNER_RADIUS: f64 = 9.0;
pub const DETAIL_FALLBACK_BADGE_GLYPH_SIZE: f64 = 19.0;
pub const DETAIL_FALLBACK_BADGE_BORDER_WIDTH: f64 = 0.75;
/// Unified pill height for tag chips and the trailing `+` button (`xxLarge = 32 dp`).
pub const TAG_CHIP_HEIGHT: f64 = 32.0;
/// Minimum width for the pill-shaped `+` add-tag button (`44 dp`).
pub const TAG_ADD_CHIP_MIN_WIDTH: f64 = 44.0;

/// Exact Kotlin `PasteTag.colors` ARGB swatch palette.
pub const DEFAULT_TAG_COLORS: [i64; 8] = [
    0xFFFF_3B30,
    0xFFFF_9500,
    0xFFFF_CC00,
    0xFF4C_D964,
    0xFF00_7AFF,
    0xFFAF_52DE,
    0xFFFF_2D55,
    0xFF8E_8E93,
];

/// Canonical order of type filter choices matching Kotlin `PasteSelectionViewModel.pasteTypeChoices`.
pub const TYPE_FILTER_CHOICES: [Option<PasteKind>; 8] = [
    None,
    Some(PasteKind::Text),
    Some(PasteKind::Html),
    Some(PasteKind::Rtf),
    Some(PasteKind::Url),
    Some(PasteKind::Image),
    Some(PasteKind::File),
    Some(PasteKind::Color),
];

/// Derived square card and search window dimensions in logical units (`1 dp`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchWindowLayoutMetrics {
    pub window_height: f64,
    pub top_bar_height: f64,
    pub padding: f64,
    pub card_size: f64,
    pub card_title_height: f64,
    pub card_content_height: f64,
    pub card_title_scale: f64,
    pub card_title_font_size: f64,
    pub card_time_font_size: f64,
    pub card_title_spacing: f64,
    pub card_title_editor_height: f64,
}

/// Clamps search window height to `[MIN_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT]` (`250..=420`).
/// Non-NaN infinities clamp to the corresponding bound; `NaN` falls back to `DEFAULT_SEARCH_WINDOW_HEIGHT`.
pub fn clamp_search_window_height(height: f64) -> f64 {
    if height.is_nan() {
        return f64::from(DEFAULT_SEARCH_WINDOW_HEIGHT);
    }
    height.clamp(
        f64::from(MIN_SEARCH_WINDOW_HEIGHT),
        f64::from(MAX_SEARCH_WINDOW_HEIGHT),
    )
}

/// Computes all derived search window & square card geometry metrics from `search_window_height`.
pub fn compute_search_window_metrics(search_window_height: f64) -> SearchWindowLayoutMetrics {
    let window_height = clamp_search_window_height(search_window_height);
    let card_size = window_height - SEARCH_WINDOW_TOP_BAR_HEIGHT - SEARCH_WINDOW_PADDING;
    let card_title_height = card_size * SEARCH_WINDOW_SIDE_TITLE_HEIGHT_RATIO;
    let card_content_height = card_size - card_title_height;
    let card_title_scale = card_title_height / SEARCH_WINDOW_DEFAULT_CARD_TITLE_HEIGHT;
    let card_title_font_size = SEARCH_WINDOW_DEFAULT_CARD_TITLE_FONT_SIZE * card_title_scale;
    let card_time_font_size = SEARCH_WINDOW_DEFAULT_CARD_TIME_FONT_SIZE * card_title_scale;
    let card_title_spacing = SEARCH_WINDOW_DEFAULT_CARD_TITLE_SPACING * card_title_scale;
    let card_title_editor_height = (card_title_font_size * 1.4).ceil();

    SearchWindowLayoutMetrics {
        window_height,
        top_bar_height: SEARCH_WINDOW_TOP_BAR_HEIGHT,
        padding: SEARCH_WINDOW_PADDING,
        card_size,
        card_title_height,
        card_content_height,
        card_title_scale,
        card_title_font_size,
        card_time_font_size,
        card_title_spacing,
        card_title_editor_height,
    }
}

/// Exact `sideCardCrop`-proportioned bleed squircle metrics for fallback card headers when no
/// recognized source app icon is available, matching `SideAppSourceIcon`'s `88:76` flush footprint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FallbackCardHeaderIconMetrics {
    /// Visible slot width flush against the trailing edge (`round(card_title_height * 88 / 76)`).
    pub slot_width: f64,
    /// Visible slot height (`card_title_height`).
    pub slot_height: f64,
    /// Full uncropped squircle body side inside the trimmed macOS icon canvas
    /// (`(card_title_height / 0.76) * (1 - 2 * 0.072)`).
    pub virtual_size: f64,
    /// Transparent leading margin inside `slot_width` before the squircle body begins, matching
    /// real macOS `.icns` icon padding so the soft drop shadow renders unclipped and the trailing
    /// bleed matches the top/bottom bleed.
    pub leading_inset: f64,
    /// Continuous squircle corner radius (`virtual_size * 0.255`).
    pub corner_radius: f64,
    /// Optical Material Symbols glyph size (`round(card_title_height * 0.54)`).
    pub glyph_size: f64,
    /// Trailing padding inside the squircle body (`2 * body_bleed * 0.45`) so a centered glyph
    /// shifts optically toward the leading edge in both LTR and RTL layouts.
    pub glyph_trailing_padding: f64,
    /// Subtle inner rim stroke width (`1.0`).
    pub border_width: f64,
}

/// Computes `sideCardCrop`-matched fallback card header icon geometry for `card_title_height`
/// (`40.5..=81 dp`) so fallback cards share the exact trailing silhouette, macOS corner curvature,
/// and width of real source-recognized app icons across compact, default, and tall search window
/// heights.
pub fn compute_fallback_header_icon_metrics(
    card_title_height: f64,
) -> FallbackCardHeaderIconMetrics {
    let safe_h = if card_title_height.is_finite() && card_title_height > 0.0 {
        card_title_height
    } else {
        SEARCH_WINDOW_DEFAULT_CARD_TITLE_HEIGHT
    };
    let virtual_canvas = safe_h / FALLBACK_HEADER_VISIBLE_HEIGHT_RATIO;
    let slot_width = (safe_h
        * (FALLBACK_HEADER_VISIBLE_WIDTH_RATIO / FALLBACK_HEADER_VISIBLE_HEIGHT_RATIO))
        .round();
    let virtual_size = virtual_canvas * (1.0 - 2.0 * FALLBACK_HEADER_ICON_INSET_FRACTION);
    let body_bleed = ((virtual_size - safe_h) * 0.5).max(0.0);
    let visible_body_width = virtual_size - body_bleed;
    let leading_inset = (slot_width - visible_body_width).max(0.0);
    let corner_radius = virtual_size * FALLBACK_HEADER_SQUIRCLE_CORNER_RATIO;
    let glyph_size = (safe_h * FALLBACK_HEADER_GLYPH_HEIGHT_RATIO).round();
    let glyph_trailing_padding = body_bleed * FALLBACK_HEADER_GLYPH_OPTICAL_CENTER_RATIO * 2.0;
    FallbackCardHeaderIconMetrics {
        slot_width,
        slot_height: safe_h,
        virtual_size,
        leading_inset,
        corner_radius,
        glyph_size,
        glyph_trailing_padding,
        border_width: FALLBACK_HEADER_ICON_BORDER_WIDTH,
    }
}

/// Symmetric left/right column width and centered search field width for the Search Window top bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TopBarColumnWidths {
    pub side_width: f64,
    pub search_width: f64,
}

/// Computes symmetric left/right column widths and centered search field width for a given
/// search window width. Wide displays match Kotlin's `600..=800` centered search field;
/// narrow displays shrink the search field first so the left quick-paste hints and right tag
/// bar (including existing tags and the `+` button) never collapse to zero width.
pub fn search_window_top_bar_column_widths(total_width: f64) -> TopBarColumnWidths {
    let width = if total_width.is_nan() {
        0.0
    } else {
        total_width.max(0.0)
    };
    let search_width = if width >= 1800.0 {
        (width - 1200.0).min(800.0)
    } else if width >= 1200.0 {
        600.0
    } else {
        let target_side = (width * 0.275).clamp(160.0, 300.0);
        (width - target_side * 2.0).clamp(240.0, 600.0)
    };
    let clamped_search = search_width.min(width);
    let side_width = ((width - clamped_search) / 2.0).max(0.0);
    TopBarColumnWidths {
        side_width,
        search_width: clamped_search,
    }
}

/// Computes the next default tag color from `max_sort_order`, matching Kotlin `PasteTag.createDefaultPasteTag`.
pub fn default_tag_color_for_next_sort_order(max_sort_order: i64) -> i64 {
    let next_order = max_sort_order.saturating_add(1);
    let count = DEFAULT_TAG_COLORS.len() as i64;
    let idx = next_order.rem_euclid(count) as usize;
    DEFAULT_TAG_COLORS[idx]
}

/// Resolved ARGB palette for a tag chip, matching Kotlin `TagChipPalette` / `rememberTagChipPalette`
/// (`EditableTagChip.kt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagChipPaletteColors {
    pub accent_argb: u32,
    pub content_argb: u32,
    pub container_argb: u32,
    pub selected_container_argb: u32,
    pub rest_border_argb: u32,
    pub close_icon_argb: u32,
}

fn with_alpha_f64(argb: u32, alpha: f64) -> u32 {
    let clamped = alpha.clamp(0.0, 1.0);
    let a = (clamped * 255.0).round() as u32;
    (a << 24) | (argb & 0x00FF_FFFF)
}

/// Computes the opaque flattened pastel pill colors for a tag chip in light or dark mode.
pub fn resolve_tag_chip_palette(
    tag_color: i64,
    is_dark: bool,
    surface_argb: u32,
) -> TagChipPaletteColors {
    let accent_argb = tag_color as u32;
    let content_argb = if is_dark {
        lerp_oklab(accent_argb, WHITE_ARGB, 0.35)
    } else {
        lerp_oklab(accent_argb, BLACK_ARGB, 0.50)
    };
    let container_argb = composite_over(
        with_alpha_f64(accent_argb, if is_dark { 0.22 } else { 0.16 }),
        surface_argb,
    );
    let selected_container_argb = composite_over(
        with_alpha_f64(accent_argb, if is_dark { 0.36 } else { 0.28 }),
        surface_argb,
    );
    let rest_border_argb = with_alpha_f64(accent_argb, if is_dark { 0.45 } else { 0.40 });
    let close_icon_argb = with_alpha_f64(content_argb, 0.75);

    TagChipPaletteColors {
        accent_argb,
        content_argb,
        container_argb,
        selected_container_argb,
        rest_border_argb,
        close_icon_argb,
    }
}

/// Default English fallback title for a [`PasteKind`].
pub const fn default_paste_kind_title(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text => "Text",
        PasteKind::Html => "HTML",
        PasteKind::Url => "URL",
        PasteKind::Rtf => "RTF",
        PasteKind::Image => "Image",
        PasteKind::File => "Files",
        PasteKind::Color => "Color",
        PasteKind::Unknown => "Item",
    }
}

/// Returns the Fluent i18n key for an optional [`PasteKind`] (used in type filter menu and cards).
pub const fn paste_kind_i18n_key(kind: Option<PasteKind>) -> &'static str {
    match kind {
        None => "all_types",
        Some(PasteKind::Text) => "text",
        Some(PasteKind::Html) => "html",
        Some(PasteKind::Rtf) => "rtf",
        Some(PasteKind::Url) => "link",
        Some(PasteKind::Image) => "image",
        Some(PasteKind::File) => "file",
        Some(PasteKind::Color) => "color",
        Some(PasteKind::Unknown) => "text",
    }
}

// ---------------------------------------------------------------------------
// Main Window Geometry & Screen Clamping
// ---------------------------------------------------------------------------

pub const MAIN_WINDOW_DEFAULT_WIDTH: f64 = 600.0;
pub const MAIN_WINDOW_DEFAULT_HEIGHT: f64 = 700.0;
pub const MAIN_WINDOW_SIDEBAR_WIDTH: f64 = 160.0;
pub const MAIN_WINDOW_DIVIDER_WIDTH: f64 = 1.0;
pub const MAIN_WINDOW_CONTENT_WIDTH: f64 =
    MAIN_WINDOW_DEFAULT_WIDTH - MAIN_WINDOW_SIDEBAR_WIDTH - MAIN_WINDOW_DIVIDER_WIDTH;
pub const MAIN_WINDOW_DECORATION_HEIGHT: f64 = 64.0;
pub const MAIN_WINDOW_CLAMP_MARGIN: f64 = 32.0;
pub const MAIN_WINDOW_MIN_USABLE_HEIGHT_FOR_CLAMP: f64 = 200.0;

/// Clamps Main Window height to `min(700, max(200, usable_height - 32))` when `usable_height >= 200`.
/// Width stays fixed at `600` because the two-column layout does not reflow.
pub fn main_window_clamped_logical_size(usable_height: f64) -> LogicalSize {
    let height = if usable_height >= MAIN_WINDOW_MIN_USABLE_HEIGHT_FOR_CLAMP {
        (usable_height - MAIN_WINDOW_CLAMP_MARGIN).clamp(
            MAIN_WINDOW_MIN_USABLE_HEIGHT_FOR_CLAMP,
            MAIN_WINDOW_DEFAULT_HEIGHT,
        )
    } else {
        MAIN_WINDOW_DEFAULT_HEIGHT
    };
    LogicalSize {
        width: MAIN_WINDOW_DEFAULT_WIDTH,
        height,
    }
}

/// Computes a centered Main Window frame on `usable` with clamped `600 × H` dimensions.
/// Coordinates are floored to integer logical points (matching macOS `NSRect` centering).
pub fn main_window_centered_rect(usable: LayoutRect) -> LayoutRect {
    let size = main_window_clamped_logical_size(usable.height);
    LayoutRect {
        x: (usable.x + (usable.width - size.width) / 2.0).floor(),
        y: (usable.y + (usable.height - size.height) / 2.0).floor(),
        width: size.width,
        height: size.height,
    }
}

/// Re-clamps Main Window size on re-show while preserving the user's last dragged top-left origin
/// and keeping the window inside `usable`.
///
/// Set `y_axis_up = true` for AppKit coordinates (bottom-left origin, Y pointing up) or `false`
/// for standard top-left origin coordinates (Y pointing down).
pub fn main_window_reclamped_rect(
    previous: LayoutRect,
    usable: LayoutRect,
    y_axis_up: bool,
) -> LayoutRect {
    let size = main_window_clamped_logical_size(usable.height);
    let mut x = previous.x;
    let mut y = if y_axis_up {
        previous.max_y() - size.height
    } else {
        previous.y
    };

    if y_axis_up {
        if x < usable.x {
            x = usable.x;
        }
        if x + size.width > usable.max_x() {
            x = usable.max_x() - size.width;
        }
        if y < usable.y {
            y = usable.y;
        }
        if y + size.height > usable.max_y() {
            y = usable.max_y() - size.height;
        }
    } else {
        if x + size.width > usable.max_x() {
            x = usable.max_x() - size.width;
        }
        if x < usable.x {
            x = usable.x;
        }
        if y + size.height > usable.max_y() {
            y = usable.max_y() - size.height;
        }
        if y < usable.y {
            y = usable.y;
        }
    }

    LayoutRect {
        x: x.floor(),
        y: y.floor(),
        width: size.width,
        height: size.height,
    }
}

// ---------------------------------------------------------------------------
// Bubble Window Geometry & HTML Editor Color Resolution
// ---------------------------------------------------------------------------

pub const BUBBLE_WINDOW_TITLE: &str = "CrossPaste Editor";
pub const BUBBLE_BODY_WIDTH: f64 = 480.0;
pub const BUBBLE_BODY_HEIGHT: f64 = 360.0;
pub const BUBBLE_CORNER_RADIUS: f64 = 12.0;
pub const BUBBLE_TAIL_WIDTH: f64 = 24.0;
pub const BUBBLE_TAIL_HEIGHT: f64 = 12.0;
pub const BUBBLE_WINDOW_HEIGHT: f64 = BUBBLE_BODY_HEIGHT + BUBBLE_TAIL_HEIGHT;
pub const BUBBLE_GAP_ABOVE_CARDS: f64 = 4.0;
pub const BUBBLE_BODY_CONTENT_PADDING: f64 = 8.0;
pub const BUBBLE_EDITOR_HORIZONTAL_PADDING: f64 = 12.0;
pub const BUBBLE_EDITOR_TOP_PADDING: f64 = 12.0;
pub const BUBBLE_EDITOR_BOTTOM_PADDING: f64 = 85.0;
pub const BUBBLE_EDITOR_CORNER_RADIUS: f64 = 16.0;
pub const BUBBLE_ATTENTION_FLASH_MS: u64 = 90;
pub const BUBBLE_ATTENTION_FLASH_STROKE_WIDTH: f64 = 2.0;
pub const BUBBLE_MIN_TAIL_FRACTION: f64 = 0.1;
pub const BUBBLE_MAX_TAIL_FRACTION: f64 = 0.9;
pub const BUBBLE_MAX_EDIT_HISTORY_SIZE: usize = 50;

/// Computed screen rectangle and bottom-tail horizontal alignment fraction for the Bubble Editor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BubblePlacementResult {
    pub rect: LayoutRect,
    pub tail_center_fraction: f64,
}

/// Exact port of Kotlin `bubblePositionX` (`BubbleWindow.kt` & `BubbleWindowPlacementTest.kt`).
pub fn bubble_position_x(
    search_x: f64,
    search_width: f64,
    bubble_width: f64,
    item_center_x: Option<f64>,
) -> f64 {
    let ideal_x = search_x + item_center_x.unwrap_or(search_width / 2.0) - bubble_width / 2.0;
    // An oversized bubble is left-aligned instead of producing an empty clamp range.
    let max_x = search_x.max(search_x + search_width - bubble_width);
    ideal_x.clamp(search_x, max_x)
}

/// Computes horizontal fraction (`0.1..=0.9`) of the tail tip within `bubble_width` so the tail
/// stays pointed at the edited card even when the bubble clamps to a screen edge.
pub fn bubble_tail_center_fraction(
    search_x: f64,
    bubble_x: f64,
    bubble_width: f64,
    item_center_x: Option<f64>,
) -> f64 {
    let Some(center_x) = item_center_x else {
        return 0.5;
    };
    if bubble_width <= 0.0 {
        return 0.5;
    }
    let item_screen_x = search_x + center_x;
    let fraction = (item_screen_x - bubble_x) / bubble_width;
    fraction.clamp(BUBBLE_MIN_TAIL_FRACTION, BUBBLE_MAX_TAIL_FRACTION)
}

/// Computes the horizontal center X of the triangular tail inside `[0, width]`, clamped away from
/// the bottom rounded corners (`BubbleShape.createOutline`).
pub fn bubble_tail_clamped_center_x(
    width: f64,
    corner_radius: f64,
    tail_width: f64,
    tail_center_fraction: f64,
) -> f64 {
    let half_tail = tail_width / 2.0;
    let min_cx = corner_radius + half_tail;
    let max_cx = (width - corner_radius - half_tail).max(min_cx);
    (width * tail_center_fraction).clamp(min_cx, max_cx)
}

/// Computes Bubble Editor placement in AppKit coordinates (bottom-left origin, Y pointing up).
pub fn bubble_placement_y_up(
    search: LayoutRect,
    item_center_x: Option<f64>,
    visible_screen: Option<LayoutRect>,
) -> BubblePlacementResult {
    let bubble_width = BUBBLE_BODY_WIDTH;
    let bubble_height = BUBBLE_WINDOW_HEIGHT;
    let x = bubble_position_x(search.x, search.width, bubble_width, item_center_x);
    let tail_center_fraction =
        bubble_tail_center_fraction(search.x, x, bubble_width, item_center_x);

    let ideal_y = search.max_y() - SEARCH_WINDOW_TOP_BAR_HEIGHT + BUBBLE_GAP_ABOVE_CARDS;
    let y = match visible_screen {
        Some(visible) if visible.height >= bubble_height => {
            let max_y = visible.max_y() - bubble_height;
            ideal_y.clamp(visible.y, max_y)
        }
        _ => ideal_y,
    };

    BubblePlacementResult {
        rect: LayoutRect::new(x, y, bubble_width, bubble_height),
        tail_center_fraction,
    }
}

/// Computes Bubble Editor placement in top-left origin coordinates (Y pointing down), suitable for
/// both Windows physical-pixel placement and Linux logical-pixel placement.
pub fn bubble_placement_y_down(
    search: LayoutRect,
    bubble_width: f64,
    bubble_height: f64,
    top_bar_height: f64,
    gap: f64,
    item_center_x: Option<f64>,
    work_area: Option<LayoutRect>,
) -> BubblePlacementResult {
    let x = bubble_position_x(search.x, search.width, bubble_width, item_center_x);
    let tail_center_fraction =
        bubble_tail_center_fraction(search.x, x, bubble_width, item_center_x);

    let ideal_y = search.y - bubble_height - gap + top_bar_height;
    let y = match work_area {
        Some(work) if work.height >= bubble_height => {
            let max_y = work.max_y() - bubble_height;
            ideal_y.clamp(work.y, max_y)
        }
        _ => ideal_y,
    };

    BubblePlacementResult {
        rect: LayoutRect::new(x, y, bubble_width, bubble_height),
        tail_center_fraction,
    }
}

/// Resolved background and default text ARGB colors for the HTML Bubble Editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedHtmlEditorColors {
    pub background_argb: u32,
    pub default_text_argb: u32,
}

/// Returns `true` when BT.601 sRGB perceived luma (`0.299*R + 0.587*G + 0.114*B`) is below `0.5`.
///
/// Preserves the macOS and Windows Bubble HTML editor brightness threshold so mid-tone backgrounds
/// (e.g. `#A0A0A0`) retain high-contrast dark ink instead of flipping to low-contrast light ink.
pub fn is_dark_srgb_luma(argb: u32) -> bool {
    let r = f64::from((argb >> 16) & 0xFF) / 255.0;
    let g = f64::from((argb >> 8) & 0xFF) / 255.0;
    let b = f64::from(argb & 0xFF) / 255.0;
    (0.299 * r + 0.587 * g + 0.114 * b) < 0.5
}

/// Resolves the HTML editor's effective background and readable default text ink color,
/// matching Kotlin `PasteHtmlEditContentView.kt`.
///
/// When `html_background_argb` is `None` or fully transparent (`alpha == 0`), falls back to
/// `fallback_background_argb`. When `composite_translucent` is `true`, translucent backgrounds
/// (`0 < alpha < 255`) are alpha-composited over `fallback_background_argb` before the brightness
/// check. When `use_wcag_luminance` is `true`, uses linearized WCAG luminance (`is_dark_color`,
/// matching the Linux shell); when `false`, uses BT.601 sRGB luma (`is_dark_srgb_luma`, matching
/// macOS and Windows).
pub fn resolve_html_editor_colors(
    html_background_argb: Option<i32>,
    fallback_background_argb: u32,
    scheme_background_argb: u32,
    scheme_on_background_argb: u32,
    is_theme_dark: bool,
    composite_translucent: bool,
    use_wcag_luminance: bool,
) -> ResolvedHtmlEditorColors {
    let raw_non_transparent = html_background_argb
        .map(|raw| raw as u32)
        .filter(|argb| ((argb >> 24) & 0xFF) > 0);

    let background_argb = match raw_non_transparent {
        Some(bg) if composite_translucent && ((bg >> 24) & 0xFF) < 0xFF => {
            composite_over(bg, fallback_background_argb)
        }
        Some(bg) => bg,
        None => fallback_background_argb,
    };

    let is_bg_dark = if use_wcag_luminance {
        is_dark_color(background_argb)
    } else {
        is_dark_srgb_luma(background_argb)
    };
    let default_text_argb = if is_bg_dark == is_theme_dark {
        scheme_on_background_argb
    } else {
        scheme_background_argb
    };

    ResolvedHtmlEditorColors {
        background_argb,
        default_text_argb,
    }
}

// ---------------------------------------------------------------------------
// Floating Paste Panel Geometry, Fullscreen Stack & Row Title Formatting
// ---------------------------------------------------------------------------

pub const PASTE_PANEL_BUTTON_WINDOW_TITLE: &str = "CrossPaste Paste Panel Button";
pub const PASTE_PANEL_WINDOW_TITLE: &str = "CrossPaste Paste Panel";
pub const PASTE_PANEL_WIDTH: f64 = 300.0;
pub const PASTE_PANEL_HEIGHT: f64 = 420.0;
pub const PASTE_PANEL_ROW_HEIGHT: f64 = 44.0;
pub const PASTE_PANEL_CORNER_RADIUS: f64 = 12.0;
pub const PASTE_PANEL_GAP: f64 = 16.0;
pub const PASTE_PANEL_EDGE_INSET: f64 = 16.0;
pub const PASTE_PANEL_NORMAL_BUTTON_SIZE: f64 = 48.0;
pub const PASTE_PANEL_SMALL_BUTTON_SIZE: f64 = 36.0;
pub const PASTE_PANEL_BUTTON_IDLE_ALPHA: f64 = 0.6;
pub const PASTE_PANEL_BUTTON_GLYPH_FRACTION: f64 = 0.55;
pub const PASTE_PANEL_BUTTON_DRAG_THRESHOLD: f64 = 4.0;
pub const PASTE_PANEL_PAGE_SIZE: u32 = 50;
pub const PASTE_PANEL_LOAD_MORE_THRESHOLD: u32 = 5;
pub const PASTE_PANEL_REPEAT_PRESS_GUARD_MS: u64 = 500;
pub const PASTE_PANEL_FULLSCREEN_POLL_INTERVAL_MS: u64 = 500;
pub const PASTE_PANEL_SCROLLBAR_LINGER_MS: u64 = 1000;

/// Maps [`PastePanelButtonSize`] to logical dip (`48.0` or `36.0`).
pub const fn paste_panel_button_size(setting: PastePanelButtonSize) -> f64 {
    match setting {
        PastePanelButtonSize::Normal => PASTE_PANEL_NORMAL_BUTTON_SIZE,
        PastePanelButtonSize::Small => PASTE_PANEL_SMALL_BUTTON_SIZE,
    }
}

/// Computes the initial floating button rect docked to the right edge of `usable`, vertically
/// centered (`DesktopAppSize.getPastePanelButtonWindowState`).
pub fn paste_panel_default_button_rect(
    usable: LayoutRect,
    button_size: f64,
    edge_inset: f64,
    clamp_to_usable: bool,
) -> LayoutRect {
    let raw_x = (usable.max_x() - button_size - edge_inset).floor();
    let raw_y = (usable.y + (usable.height - button_size) / 2.0).floor();
    let (x, y) = if clamp_to_usable {
        let max_x = usable.x.max(usable.max_x() - button_size);
        let max_y = usable.y.max(usable.max_y() - button_size);
        (raw_x.clamp(usable.x, max_x), raw_y.clamp(usable.y, max_y))
    } else {
        (raw_x, raw_y)
    };
    LayoutRect::new(x, y, button_size, button_size)
}

/// Resizes the floating button while anchoring its visual top-left corner
/// (`DesktopAppWindowManager.resizePastePanelButton`).
pub fn paste_panel_resized_button_rect(
    current: LayoutRect,
    new_size: f64,
    y_axis_up: bool,
) -> LayoutRect {
    let y = if y_axis_up {
        current.max_y() - new_size
    } else {
        current.y
    };
    LayoutRect::new(current.x, y, new_size, new_size)
}

/// Computes the Quick Paste Panel frame beside `button`: to its left when that fits inside
/// `usable`, otherwise to its right; top-aligned with `button` and clamped so the entire panel
/// stays within `usable` (`pastePanelPositionBeside`).
pub fn paste_panel_rect_beside(
    button: LayoutRect,
    usable: LayoutRect,
    panel_width: f64,
    panel_height: f64,
    gap: f64,
    y_axis_up: bool,
) -> LayoutRect {
    let left_of_button = button.x - gap - panel_width;
    let raw_x = if left_of_button >= usable.x {
        left_of_button
    } else {
        button.max_x() + gap
    };
    let max_x = usable.x.max(usable.max_x() - panel_width);
    let x = raw_x.clamp(usable.x, max_x);

    let raw_y = if y_axis_up {
        button.max_y() - panel_height
    } else {
        button.y
    };
    let max_y = usable.y.max(usable.max_y() - panel_height);
    let y = raw_y.clamp(usable.y, max_y);

    LayoutRect::new(x, y, panel_width, panel_height)
}

/// Returns `true` when the center of `rect` lies inside any display rect (`DesktopAppSize.isOnAnyDisplay`).
pub fn is_rect_center_on_any_display(rect: LayoutRect, displays: &[LayoutRect]) -> bool {
    let cx = rect.center_x();
    let cy = rect.center_y();
    displays.iter().any(|d| d.contains_point(cx, cy))
}

/// A top-level window seen while walking the desktop Z-order front-to-back on the floating
/// button's display (`FullscreenStack.kt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackedWindowEntry {
    pub is_fullscreen: bool,
    pub is_ordinary: bool,
}

/// 1:1 port of Kotlin `FullscreenStack.isFullscreenOnTop`: walks windows front-to-back,
/// looking past always-on-top overlays and owned popups (`is_ordinary == false`), returning
/// `true` if a full-screen window is reached before any ordinary window in front of it.
pub fn is_fullscreen_window_on_top(windows_front_to_back: &[StackedWindowEntry]) -> bool {
    for window in windows_front_to_back {
        if window.is_fullscreen {
            return true;
        }
        if window.is_ordinary {
            return false;
        }
    }
    false
}

/// Collapses runs of Unicode whitespace into single ASCII spaces and trims both ends.
pub fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for part in input.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// Formats the single-line row title in the Quick Paste Panel (`PastePanelContent.kt`).
///
/// Priority:
/// 1. User-edited custom `title` (trimmed & whitespace-collapsed) if non-blank.
/// 2. `localized_type_name` if `is_loading` is `true`.
/// 3. Whitespace-collapsed `preview`, falling back to `localized_type_name` when blank.
pub fn format_paste_panel_row_title(
    title: Option<&str>,
    preview: &str,
    is_loading: bool,
    localized_type_name: &str,
) -> String {
    if let Some(raw_title) = title {
        let collapsed = collapse_whitespace(raw_title);
        if !collapsed.is_empty() {
            return collapsed;
        }
    }
    if is_loading {
        return localized_type_name.to_owned();
    }
    let collapsed = collapse_whitespace(preview);
    if collapsed.is_empty() {
        localized_type_name.to_owned()
    } else {
        collapsed
    }
}

// ---------------------------------------------------------------------------
// Locale-Aware CrossPaste Website URL Builder
// ---------------------------------------------------------------------------

pub const CROSSPASTE_HOME_URL: &str = "https://crosspaste.com";
pub const CROSSPASTE_RELEASES_URL: &str =
    "https://github.com/CrossPaste/crosspaste-desktop/releases";

/// Mirrors Kotlin `CrossPasteWebService.resolveLocalePath`:
/// Simplified Chinese (`zh`) maps to `/`, Japanese (`ja`) to `/ja/`, Spanish (`es`) to `/es/`,
/// and all other locales fall back to `/en/`.
pub fn crosspaste_web_url(locale_code: &str, path: &str) -> String {
    let normalized = locale_code.trim().to_ascii_lowercase();
    let locale_prefix = match normalized.as_str() {
        "zh" => "/",
        "ja" => "/ja/",
        "es" => "/es/",
        _ => "/en/",
    };
    let trimmed_path = path.trim_start_matches('/');
    format!("{CROSSPASTE_HOME_URL}{locale_prefix}{trimmed_path}")
}

pub fn crosspaste_faq_url(locale_code: &str) -> String {
    crosspaste_web_url(locale_code, "FAQ")
}

pub fn crosspaste_download_url(locale_code: &str) -> String {
    crosspaste_web_url(locale_code, "download")
}

pub fn crosspaste_tutorial_url(locale_code: &str) -> String {
    crosspaste_web_url(locale_code, "tutorial/pasteboard")
}

pub fn crosspaste_cloud_subscription_url(locale_code: &str) -> String {
    crosspaste_web_url(locale_code, "cloud")
}

// ---------------------------------------------------------------------------
// Overlay Scrollbar & Animated Segmented Control Geometry
// ---------------------------------------------------------------------------

pub const HORIZONTAL_SCROLLBAR_THICKNESS: f64 = 6.0;
pub const HORIZONTAL_SCROLLBAR_CORNER_RADIUS: f64 = 3.0;
pub const HORIZONTAL_SCROLLBAR_MIN_THUMB_WIDTH: f64 = 16.0;
pub const HORIZONTAL_SCROLLBAR_HIT_AREA_HEIGHT: f64 = 10.0;
pub const HORIZONTAL_SCROLLBAR_BOTTOM_INSET: f64 = 2.0;
pub const HORIZONTAL_SCROLLBAR_HORIZONTAL_INSET: f64 = 4.0;
pub const SCROLLBAR_IDLE_THUMB_ALPHA: f64 = 0.36;
pub const SCROLLBAR_ACTIVE_THUMB_ALPHA: f64 = 0.62;
pub const SCROLLBAR_AUTO_HIDE_DELAY_MS: u64 = 1_000;

pub const VERTICAL_SCROLLBAR_THICKNESS: f64 = 6.0;
pub const VERTICAL_SCROLLBAR_CORNER_RADIUS: f64 = 3.0;
pub const VERTICAL_SCROLLBAR_MIN_THUMB_HEIGHT: f64 = 24.0;
pub const VERTICAL_SCROLLBAR_HIT_AREA_WIDTH: f64 = 12.0;
pub const VERTICAL_SCROLLBAR_TRAILING_INSET: f64 = 3.0;
pub const VERTICAL_SCROLLBAR_DEFAULT_WHEEL_STEP_DIP: f64 = 48.0;
pub const VERTICAL_SCROLLBAR_VIEWPORT_WHEEL_FRACTION: f64 = 0.15;

/// Pure 1D thumb geometry shared by the horizontal card-strip scrollbar and vertical overlay
/// scrollbars across macOS, Windows, and Linux.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarMetrics {
    pub is_scrollable: bool,
    pub max_scroll_offset: f64,
    pub thumb_length: f64,
    pub thumb_offset: f64,
}

/// Computes overlay scrollbar thumb length and offset along a track of `track_length`.
pub fn compute_scrollbar_metrics(
    content_offset: f64,
    viewport_length: f64,
    content_length: f64,
    track_length: f64,
    min_thumb_length: f64,
) -> ScrollbarMetrics {
    let max_offset = (content_length - viewport_length).max(0.0);
    if !max_offset.is_finite()
        || !content_length.is_finite()
        || !viewport_length.is_finite()
        || !track_length.is_finite()
        || max_offset <= 1.0
        || content_length <= 0.0
        || viewport_length <= 0.0
        || track_length <= 0.0
    {
        return ScrollbarMetrics {
            is_scrollable: false,
            max_scroll_offset: if max_offset.is_finite() {
                max_offset
            } else {
                0.0
            },
            thumb_length: 0.0,
            thumb_offset: 0.0,
        };
    }

    let safe_min_thumb = if min_thumb_length.is_finite() {
        min_thumb_length.max(0.0)
    } else {
        0.0
    };
    let proportional = track_length * (viewport_length / content_length);
    let clamped_thumb = proportional.max(safe_min_thumb).min(track_length);
    let safe_offset = if content_offset.is_finite() {
        content_offset
    } else {
        0.0
    };
    let progress = (safe_offset / max_offset).clamp(0.0, 1.0);
    let thumb_offset = (track_length - clamped_thumb) * progress;

    ScrollbarMetrics {
        is_scrollable: true,
        max_scroll_offset: max_offset,
        thumb_length: clamped_thumb,
        thumb_offset,
    }
}

/// Maps a dragged thumb leading position on the track back to a content scroll offset.
pub fn scrollbar_content_offset_for_thumb(
    thumb_offset: f64,
    thumb_length: f64,
    track_length: f64,
    max_scroll_offset: f64,
) -> f64 {
    if !thumb_offset.is_finite()
        || !thumb_length.is_finite()
        || !track_length.is_finite()
        || !max_scroll_offset.is_finite()
    {
        return 0.0;
    }
    let max_thumb_offset = (track_length - thumb_length).max(0.0);
    if max_thumb_offset <= 0.0 || max_scroll_offset <= 0.0 {
        return 0.0;
    }
    let progress = (thumb_offset / max_thumb_offset).clamp(0.0, 1.0);
    progress * max_scroll_offset
}

/// Determines whether an overlay scrollbar thumb should be visible given auto-hide preference and
/// interaction state.
pub const fn scrollbar_should_show_thumb(
    is_scrollable: bool,
    auto_hide: bool,
    is_temporarily_visible: bool,
    is_hovered: bool,
    is_dragging: bool,
) -> bool {
    is_scrollable && (!auto_hide || is_temporarily_visible || is_hovered || is_dragging)
}

/// Computes the per-detent vertical scroll step (`max(48, viewport_height * 0.15)`).
pub fn vertical_scrollbar_wheel_step_dip(viewport_height: f64) -> f64 {
    let clamped = if viewport_height.is_finite() {
        viewport_height.max(0.0)
    } else {
        0.0
    };
    VERTICAL_SCROLLBAR_DEFAULT_WHEEL_STEP_DIP
        .max(clamped * VERTICAL_SCROLLBAR_VIEWPORT_WHEEL_FRACTION)
}

// ---------------------------------------------------------------------------
// Animated Segmented Control & Theme Mode Slider Geometry
// ---------------------------------------------------------------------------

pub const SEGMENTED_CONTROL_TRACK_CORNER_RADIUS: f64 = 12.0;
pub const SEGMENTED_CONTROL_TRACK_PADDING: f64 = 4.0;
pub const SEGMENTED_CONTROL_INDICATOR_CORNER_RADIUS: f64 = 8.0;
pub const SEGMENTED_CONTROL_ITEM_HORIZONTAL_PADDING: f64 = 16.0;
pub const SEGMENTED_CONTROL_ITEM_VERTICAL_PADDING: f64 = 8.0;
pub const SEGMENTED_CONTROL_LABEL_FONT_SIZE: f64 = 12.0;
pub const SEGMENTED_CONTROL_SLIDE_DURATION_MS: u32 = 240;
pub const SEGMENTED_CONTROL_REDUCED_MOTION_DURATION_MS: u32 = 150;
pub const SEGMENTED_CONTROL_HOVER_FILL_OPACITY: f64 = 0.08;

/// Computed position and size of the sliding indicator thumb inside `AnimatedSegmentedControl`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentedIndicatorGeometry {
    pub offset_x: f64,
    pub width: f64,
    pub height: f64,
}

/// Clamps `index` into `[0, count - 1]`, or returns `-1` when `count == 0`.
pub fn clamp_segmented_index(index: i32, count: u32) -> i32 {
    if count == 0 {
        return -1;
    }
    let max_index = (count - 1).min(i32::MAX as u32) as i32;
    index.clamp(0, max_index)
}

/// Computes the horizontal offset and dimensions of the sliding thumb for `selected_index` given
/// the measured widths of all segment items.
pub fn compute_segmented_indicator_geometry(
    item_widths: &[f64],
    selected_index: i32,
    track_height: f64,
) -> Option<SegmentedIndicatorGeometry> {
    if selected_index < 0 {
        return None;
    }
    let idx = selected_index as usize;
    if idx >= item_widths.len() {
        return None;
    }
    let mut offset_x = 0.0;
    for &w in &item_widths[..idx] {
        if w.is_finite() && w > 0.0 {
            offset_x += w;
        }
    }
    let width = if item_widths[idx].is_finite() {
        item_widths[idx].max(0.0)
    } else {
        0.0
    };
    let height = if track_height.is_finite() {
        track_height.max(0.0)
    } else {
        0.0
    };
    Some(SegmentedIndicatorGeometry {
        offset_x,
        width,
        height,
    })
}

pub const THEME_SLIDER_CELL_WIDTH: f64 = 46.0;
pub const THEME_SLIDER_THUMB_HEIGHT: f64 = 28.0;
pub const THEME_SLIDER_TRACK_PADDING: f64 = 2.0;
pub const THEME_SLIDER_TRACK_CORNER_RADIUS: f64 = 16.0;
pub const THEME_SLIDER_THUMB_CORNER_RADIUS: f64 = 14.0;
pub const THEME_SLIDER_MODE_COUNT: i32 = 3;
pub const THEME_SLIDER_TRACK_WIDTH: f64 =
    THEME_SLIDER_CELL_WIDTH * (THEME_SLIDER_MODE_COUNT as f64) + THEME_SLIDER_TRACK_PADDING * 2.0;
pub const THEME_SLIDER_TRACK_HEIGHT: f64 =
    THEME_SLIDER_THUMB_HEIGHT + THEME_SLIDER_TRACK_PADDING * 2.0;
pub const THEME_SLIDER_SLIDE_DURATION_MS: u32 = 220;

/// Maps [`ThemeMode`] to its 3-position slider index (`Light = 0`, `System = 1`, `Dark = 2`).
pub const fn theme_mode_slider_index(mode: ThemeMode) -> i32 {
    match mode {
        ThemeMode::Light => 0,
        ThemeMode::System => 1,
        ThemeMode::Dark => 2,
    }
}

/// Computes the horizontal thumb offset inside the 3-position Appearance theme slider.
pub fn theme_mode_slider_thumb_offset_x(mode: ThemeMode) -> f64 {
    f64::from(theme_mode_slider_index(mode)) * THEME_SLIDER_CELL_WIDTH
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::contrast_ratio;
    use crate::theme::theme_palette;

    #[test]
    fn search_window_metrics_default_min_max_and_nan() {
        let def = compute_search_window_metrics(f64::from(DEFAULT_SEARCH_WINDOW_HEIGHT));
        assert_eq!(def.window_height, 332.0);
        assert_eq!(def.card_size, 252.0);
        assert!((def.card_title_height - 60.0).abs() < 1e-9);
        assert!((def.card_content_height - 192.0).abs() < 1e-9);
        assert!((def.card_title_scale - 1.0).abs() < 1e-9);
        assert!((def.card_title_font_size - 15.0).abs() < 1e-9);
        assert!((def.card_time_font_size - 12.0).abs() < 1e-9);
        assert!((def.card_title_spacing - 2.0).abs() < 1e-9);
        assert_eq!(def.card_title_editor_height, 21.0);

        let min_m = compute_search_window_metrics(100.0);
        assert_eq!(min_m.window_height, 250.0);
        assert_eq!(min_m.card_size, 170.0);
        assert!((min_m.card_title_scale - (170.0 / 252.0)).abs() < 1e-9);
        assert!((min_m.card_title_height + min_m.card_content_height - 170.0).abs() < 1e-9);

        let max_m = compute_search_window_metrics(999.0);
        assert_eq!(max_m.window_height, 420.0);
        assert_eq!(max_m.card_size, 340.0);
        assert!((max_m.card_title_scale - (340.0 / 252.0)).abs() < 1e-9);

        assert_eq!(clamp_search_window_height(f64::NAN), 332.0);
        assert_eq!(clamp_search_window_height(f64::INFINITY), 420.0);
        assert_eq!(clamp_search_window_height(f64::NEG_INFINITY), 250.0);
    }

    #[test]
    fn top_bar_column_widths_match_wide_medium_and_narrow_displays() {
        let wide = search_window_top_bar_column_widths(2560.0);
        assert_eq!(wide.search_width, 800.0);
        assert_eq!(wide.side_width, 880.0);

        let transition = search_window_top_bar_column_widths(1900.0);
        assert_eq!(transition.search_width, 700.0);
        assert_eq!(transition.side_width, 600.0);

        let standard = search_window_top_bar_column_widths(1440.0);
        assert_eq!(standard.search_width, 600.0);
        assert_eq!(standard.side_width, 420.0);

        let narrow = search_window_top_bar_column_widths(1000.0);
        assert_eq!(narrow.search_width, 450.0);
        assert_eq!(narrow.side_width, 275.0);

        let tiny = search_window_top_bar_column_widths(200.0);
        assert_eq!(tiny.search_width, 200.0);
        assert_eq!(tiny.side_width, 0.0);
    }

    #[test]
    fn default_tag_color_cycles_with_euclidean_remainder() {
        assert_eq!(
            default_tag_color_for_next_sort_order(-1),
            DEFAULT_TAG_COLORS[0]
        );
        assert_eq!(
            default_tag_color_for_next_sort_order(0),
            DEFAULT_TAG_COLORS[1]
        );
        assert_eq!(
            default_tag_color_for_next_sort_order(7),
            DEFAULT_TAG_COLORS[0]
        );
        assert_eq!(
            default_tag_color_for_next_sort_order(-9),
            DEFAULT_TAG_COLORS[0]
        );
    }

    #[test]
    fn tag_chip_palette_matches_kotlin_light_and_dark() {
        let light_surface = theme_palette(false).scheme.surface;
        let dark_surface = theme_palette(true).scheme.surface;

        let light_orange = resolve_tag_chip_palette(0xFFFF_9500, false, light_surface);
        assert_eq!(light_orange.accent_argb, 0xFFFF_9500);
        assert_eq!(light_orange.content_argb, 0xFF63_3700);
        assert_eq!((light_orange.container_argb >> 24) & 0xFF, 0xFF);
        assert_eq!((light_orange.selected_container_argb >> 24) & 0xFF, 0xFF);
        assert_eq!((light_orange.rest_border_argb >> 24) & 0xFF, 102);
        assert_eq!((light_orange.close_icon_argb >> 24) & 0xFF, 191);

        let dark_orange = resolve_tag_chip_palette(0xFFFF_9500, true, dark_surface);
        assert_eq!(dark_orange.content_argb, 0xFFFF_BC7D);
        assert_eq!((dark_orange.rest_border_argb >> 24) & 0xFF, 115);

        let yellow_light = resolve_tag_chip_palette(0xFFFF_CC00, false, light_surface);
        assert_eq!(yellow_light.content_argb, 0xFF63_4E00);
        assert!(
            contrast_ratio(
                yellow_light.content_argb,
                yellow_light.selected_container_argb
            ) > 6.5
        );
    }

    #[test]
    fn main_window_clamping_and_reclamping_match_spec() {
        assert_eq!(
            main_window_clamped_logical_size(1080.0),
            LogicalSize {
                width: 600.0,
                height: 700.0
            }
        );
        assert_eq!(
            main_window_clamped_logical_size(700.0),
            LogicalSize {
                width: 600.0,
                height: 668.0
            }
        );
        assert_eq!(
            main_window_clamped_logical_size(210.0),
            LogicalSize {
                width: 600.0,
                height: 200.0
            }
        );
        assert_eq!(
            main_window_clamped_logical_size(150.0),
            LogicalSize {
                width: 600.0,
                height: 700.0
            }
        );

        let usable = LayoutRect::new(0.0, 0.0, 1440.0, 900.0);
        assert_eq!(
            main_window_centered_rect(usable),
            LayoutRect::new(420.0, 100.0, 600.0, 700.0)
        );

        // AppKit Y-up re-clamp preserves top-left corner and clamps inside usable frame.
        let prev = LayoutRect::new(1000.0, 200.0, 600.0, 700.0);
        let short_usable = LayoutRect::new(0.0, 0.0, 1440.0, 600.0);
        let reclamped = main_window_reclamped_rect(prev, short_usable, true);
        assert_eq!(reclamped.width, 600.0);
        assert_eq!(reclamped.height, 568.0);
        assert_eq!(reclamped.x, 840.0);
        assert_eq!(reclamped.y, 32.0);
    }

    #[test]
    fn bubble_position_tail_and_placement_match_both_coordinate_systems() {
        assert_eq!(bubble_position_x(100.0, 1280.0, 480.0, Some(500.0)), 360.0);
        assert_eq!(bubble_position_x(100.0, 1280.0, 480.0, Some(0.0)), 100.0);
        assert_eq!(bubble_position_x(100.0, 1280.0, 480.0, Some(1280.0)), 900.0);
        assert_eq!(bubble_position_x(100.0, 1280.0, 480.0, None), 500.0);
        assert_eq!(bubble_position_x(100.0, 300.0, 480.0, Some(150.0)), 100.0);

        assert!((bubble_tail_center_fraction(0.0, 0.0, 480.0, Some(96.0)) - 0.2).abs() < 1e-9);
        assert!((bubble_tail_center_fraction(0.0, 0.0, 480.0, Some(5.0)) - 0.1).abs() < 1e-9);
        assert!((bubble_tail_center_fraction(0.0, 1440.0, 480.0, Some(1915.0)) - 0.9).abs() < 1e-9);
        assert_eq!(bubble_tail_center_fraction(0.0, 0.0, 480.0, None), 0.5);

        assert_eq!(bubble_tail_clamped_center_x(480.0, 12.0, 24.0, 0.0), 24.0);
        assert_eq!(bubble_tail_clamped_center_x(480.0, 12.0, 24.0, 1.0), 456.0);

        // Y-down (Windows/Linux)
        let search_down = LayoutRect::new(0.0, 748.0, 1920.0, 332.0);
        let placed_down = bubble_placement_y_down(
            search_down,
            BUBBLE_BODY_WIDTH,
            BUBBLE_WINDOW_HEIGHT,
            SEARCH_WINDOW_TOP_BAR_HEIGHT,
            BUBBLE_GAP_ABOVE_CARDS,
            Some(960.0),
            Some(LayoutRect::new(0.0, 0.0, 1920.0, 1080.0)),
        );
        assert_eq!(
            placed_down.rect,
            LayoutRect::new(720.0, 436.0, 480.0, 372.0)
        );
        assert!((placed_down.tail_center_fraction - 0.5).abs() < 1e-9);

        // Y-up (macOS AppKit)
        let search_up = LayoutRect::new(0.0, 0.0, 1920.0, 332.0);
        let placed_up = bubble_placement_y_up(
            search_up,
            Some(960.0),
            Some(LayoutRect::new(0.0, 0.0, 1920.0, 1080.0)),
        );
        assert_eq!(placed_up.rect, LayoutRect::new(720.0, 272.0, 480.0, 372.0));
        assert!((placed_up.tail_center_fraction - 0.5).abs() < 1e-9);
    }

    #[test]
    fn resolve_html_editor_colors_handles_dark_light_midtone_transparent_and_translucent() {
        let light = theme_palette(false);
        let dark = theme_palette(true);

        let dark_bg_in_light = resolve_html_editor_colors(
            Some(0xFF1E_1E1Eu32 as i32),
            light.ui.section_card_background,
            light.scheme.background,
            light.scheme.on_background,
            false,
            false,
            false,
        );
        assert_eq!(dark_bg_in_light.background_argb, 0xFF1E_1E1E);
        assert_eq!(dark_bg_in_light.default_text_argb, light.scheme.background);

        // Mid-tone #A0A0A0: BT.601 sRGB luma is 0.627 >= 0.5 (light background -> readable dark
        // ink on macOS/Windows), while WCAG linearized luminance is 0.352 < 0.5 (Linux path).
        assert!(!is_dark_srgb_luma(0xFFA0_A0A0));
        assert!(is_dark_color(0xFFA0_A0A0));

        let mid_gray_bt601_light = resolve_html_editor_colors(
            Some(0xFFA0_A0A0u32 as i32),
            light.ui.section_card_background,
            light.scheme.background,
            light.scheme.on_background,
            false,
            false,
            false,
        );
        assert_eq!(mid_gray_bt601_light.background_argb, 0xFFA0_A0A0);
        assert_eq!(
            mid_gray_bt601_light.default_text_argb,
            light.scheme.on_background
        );
        assert!(
            contrast_ratio(
                mid_gray_bt601_light.default_text_argb,
                mid_gray_bt601_light.background_argb
            ) > 6.5
        );

        let mid_gray_bt601_dark = resolve_html_editor_colors(
            Some(0xFFA0_A0A0u32 as i32),
            dark.ui.section_card_background,
            dark.scheme.background,
            dark.scheme.on_background,
            true,
            false,
            false,
        );
        assert_eq!(
            mid_gray_bt601_dark.default_text_argb,
            dark.scheme.background
        );

        let mid_gray_wcag_light = resolve_html_editor_colors(
            Some(0xFFA0_A0A0u32 as i32),
            light.scheme.background,
            light.scheme.background,
            light.scheme.on_background,
            false,
            true,
            true,
        );
        assert_eq!(
            mid_gray_wcag_light.default_text_argb,
            light.scheme.background
        );

        let transparent = resolve_html_editor_colors(
            Some(0),
            light.ui.section_card_background,
            light.scheme.background,
            light.scheme.on_background,
            false,
            false,
            false,
        );
        assert_eq!(
            transparent.background_argb,
            light.ui.section_card_background
        );
        assert_eq!(transparent.default_text_argb, light.scheme.on_background);

        let translucent = resolve_html_editor_colors(
            Some(0x8000_0000u32 as i32),
            WHITE_ARGB,
            WHITE_ARGB,
            BLACK_ARGB,
            false,
            true,
            true,
        );
        assert_eq!((translucent.background_argb >> 24) & 0xFF, 0xFF);
        assert_eq!(translucent.background_argb, 0xFF7F_7F7F);
    }

    #[test]
    fn paste_panel_geometry_fullscreen_stack_and_row_title_match_spec() {
        assert_eq!(paste_panel_button_size(PastePanelButtonSize::Normal), 48.0);
        assert_eq!(paste_panel_button_size(PastePanelButtonSize::Small), 36.0);

        let usable = LayoutRect::new(0.0, 0.0, 1920.0, 1040.0);
        let btn = paste_panel_default_button_rect(usable, 48.0, 16.0, true);
        assert_eq!(btn, LayoutRect::new(1856.0, 496.0, 48.0, 48.0));

        // Y-down resize keeps top-left (y stays 496).
        assert_eq!(
            paste_panel_resized_button_rect(btn, 36.0, false),
            LayoutRect::new(1856.0, 496.0, 36.0, 36.0)
        );
        // Y-up resize keeps top-left (max_y stays 544 -> y becomes 508).
        assert_eq!(
            paste_panel_resized_button_rect(btn, 36.0, true),
            LayoutRect::new(1856.0, 508.0, 36.0, 36.0)
        );

        // Panel opens left of right-edge button (Y-down).
        let panel_left = paste_panel_rect_beside(btn, usable, 300.0, 420.0, 16.0, false);
        assert_eq!(panel_left, LayoutRect::new(1540.0, 496.0, 300.0, 420.0));

        // Panel opens right of left-edge button and clamps vertically (Y-down).
        let left_bottom_btn = LayoutRect::new(20.0, 950.0, 48.0, 48.0);
        let panel_right =
            paste_panel_rect_beside(left_bottom_btn, usable, 300.0, 420.0, 16.0, false);
        assert_eq!(panel_right, LayoutRect::new(84.0, 620.0, 300.0, 420.0));

        // Display center hit-test.
        assert!(is_rect_center_on_any_display(
            LayoutRect::new(1900.0, 100.0, 48.0, 48.0),
            &[
                LayoutRect::new(0.0, 0.0, 1920.0, 1080.0),
                LayoutRect::new(1920.0, 0.0, 1920.0, 1080.0),
            ]
        ));
        assert!(!is_rect_center_on_any_display(
            LayoutRect::new(4000.0, 100.0, 48.0, 48.0),
            &[LayoutRect::new(0.0, 0.0, 1920.0, 1080.0)]
        ));

        // Fullscreen stack predicate.
        let overlay = StackedWindowEntry {
            is_fullscreen: false,
            is_ordinary: false,
        };
        let ordinary = StackedWindowEntry {
            is_fullscreen: false,
            is_ordinary: true,
        };
        let fullscreen = StackedWindowEntry {
            is_fullscreen: true,
            is_ordinary: true,
        };
        assert!(is_fullscreen_window_on_top(&[overlay, fullscreen]));
        assert!(!is_fullscreen_window_on_top(&[
            overlay, ordinary, fullscreen
        ]));
        assert!(!is_fullscreen_window_on_top(&[]));

        // Row title formatting & whitespace collapse.
        assert_eq!(
            format_paste_panel_row_title(Some("  My   Note \n"), "body", false, "Text"),
            "My Note"
        );
        assert_eq!(
            format_paste_panel_row_title(None, "  hello\n\t world  ", false, "Text"),
            "hello world"
        );
        assert_eq!(
            format_paste_panel_row_title(None, "partial", true, "Image"),
            "Image"
        );
        assert_eq!(
            format_paste_panel_row_title(None, "   \n\t ", false, "HTML"),
            "HTML"
        );
    }

    #[test]
    fn crosspaste_web_urls_match_locale_routing() {
        assert_eq!(
            crosspaste_tutorial_url("zh"),
            "https://crosspaste.com/tutorial/pasteboard"
        );
        assert_eq!(crosspaste_faq_url("JA"), "https://crosspaste.com/ja/FAQ");
        assert_eq!(
            crosspaste_download_url(" es "),
            "https://crosspaste.com/es/download"
        );
        assert_eq!(crosspaste_web_url("en", ""), "https://crosspaste.com/en/");
        assert_eq!(
            crosspaste_web_url("fr", "/FAQ"),
            "https://crosspaste.com/en/FAQ"
        );
    }

    #[test]
    fn scrollbar_metrics_and_reverse_mapping_match_kotlin_bounds() {
        let non_scroll = compute_scrollbar_metrics(0.0, 400.0, 400.5, 392.0, 16.0);
        assert!(!non_scroll.is_scrollable);
        assert_eq!(non_scroll.thumb_length, 0.0);

        let mid = compute_scrollbar_metrics(200.0, 400.0, 800.0, 392.0, 16.0);
        assert!(mid.is_scrollable);
        assert!((mid.max_scroll_offset - 400.0).abs() < 1e-9);
        assert!((mid.thumb_length - 196.0).abs() < 1e-9);
        assert!((mid.thumb_offset - 98.0).abs() < 1e-9);

        let mapped = scrollbar_content_offset_for_thumb(98.0, 196.0, 392.0, 400.0);
        assert!((mapped - 200.0).abs() < 1e-9);

        let tiny_thumb = compute_scrollbar_metrics(0.0, 100.0, 100_000.0, 300.0, 24.0);
        assert!((tiny_thumb.thumb_length - 24.0).abs() < 1e-9);

        assert!(scrollbar_should_show_thumb(
            true, false, false, false, false
        ));
        assert!(!scrollbar_should_show_thumb(
            true, true, false, false, false
        ));
        assert!(scrollbar_should_show_thumb(true, true, false, true, false));
        assert!(!scrollbar_should_show_thumb(false, false, true, true, true));

        assert!((vertical_scrollbar_wheel_step_dip(200.0) - 48.0).abs() < 1e-9);
        assert!((vertical_scrollbar_wheel_step_dip(600.0) - 90.0).abs() < 1e-9);
    }

    #[test]
    fn segmented_control_and_theme_slider_geometry() {
        assert_eq!(clamp_segmented_index(0, 0), -1);
        assert_eq!(clamp_segmented_index(-5, 3), 0);
        assert_eq!(clamp_segmented_index(9, 3), 2);

        assert_eq!(
            compute_segmented_indicator_geometry(&[40.0, 60.0, 50.0], 1, 28.0),
            Some(SegmentedIndicatorGeometry {
                offset_x: 40.0,
                width: 60.0,
                height: 28.0,
            })
        );
        assert_eq!(
            compute_segmented_indicator_geometry(&[40.0, 60.0], 2, 28.0),
            None
        );

        assert_eq!(theme_mode_slider_index(ThemeMode::Light), 0);
        assert_eq!(theme_mode_slider_index(ThemeMode::System), 1);
        assert_eq!(theme_mode_slider_index(ThemeMode::Dark), 2);
        assert!((theme_mode_slider_thumb_offset_x(ThemeMode::Dark) - 92.0).abs() < 1e-9);
    }

    #[test]
    fn fallback_header_icon_metrics_match_side_card_crop_proportions_across_heights() {
        let default = compute_fallback_header_icon_metrics(60.0);
        let expected_body = (60.0 / 0.76) * (1.0 - 2.0 * FALLBACK_HEADER_ICON_INSET_FRACTION);
        let expected_bleed = (expected_body - 60.0) * 0.5;
        assert_eq!(default.slot_width, 69.0);
        assert_eq!(default.slot_height, 60.0);
        assert!((default.virtual_size - expected_body).abs() < 1e-6);
        assert!((default.leading_inset - (69.0 - (expected_body - expected_bleed))).abs() < 1e-6);
        assert!(default.leading_inset > 4.0);
        assert!(default.corner_radius > expected_bleed * 4.0);
        assert_eq!(default.glyph_size, 32.0);
        assert_eq!(default.border_width, FALLBACK_HEADER_ICON_BORDER_WIDTH);
        assert!(default.glyph_trailing_padding > 0.0);

        let compact_h = compute_search_window_metrics(250.0).card_title_height;
        let compact = compute_fallback_header_icon_metrics(compact_h);
        assert_eq!(compact.slot_width, 47.0);
        assert_eq!(compact.glyph_size, 22.0);
        assert!(compact.leading_inset > 2.5);
        assert!((compact.slot_height - compact_h).abs() < 1e-6);

        let tall_h = compute_search_window_metrics(420.0).card_title_height;
        let tall = compute_fallback_header_icon_metrics(tall_h);
        assert_eq!(tall.slot_width, 94.0);
        assert_eq!(tall.glyph_size, 44.0);
        assert!(tall.leading_inset > 6.0);

        assert_eq!(compute_fallback_header_icon_metrics(f64::NAN), default);
        assert_eq!(compute_fallback_header_icon_metrics(0.0), default);
    }

    #[test]
    fn cloud_subscription_url_follows_locale_prefix() {
        assert_eq!(
            crosspaste_cloud_subscription_url("zh"),
            "https://crosspaste.com/cloud"
        );
        assert_eq!(
            crosspaste_cloud_subscription_url("en"),
            "https://crosspaste.com/en/cloud"
        );
        assert_eq!(
            crosspaste_cloud_subscription_url("ja"),
            "https://crosspaste.com/ja/cloud"
        );
        assert_eq!(
            crosspaste_cloud_subscription_url("es"),
            "https://crosspaste.com/es/cloud"
        );
        assert_eq!(
            crosspaste_cloud_subscription_url("fr"),
            "https://crosspaste.com/en/cloud"
        );
    }
}
