//! Search window geometry, dynamic card metrics, and tag palette backed by shared
//! `crosspaste_ui_core::layout_metrics` utilities matching Kotlin `DesktopAppSize.kt`.

use crosspaste_ui_core::layout_metrics as core_metrics;
use crosspaste_ui_core::{DEFAULT_SEARCH_WINDOW_HEIGHT, PasteKind};

use crate::color::ArgbColor;

/// Top bar height (`AppUISize.enormous` = 64 dp).
pub const TOP_BAR_HEIGHT: i32 = core_metrics::SEARCH_WINDOW_TOP_BAR_HEIGHT as i32;
/// Unified pill height for tag chips, inline editable tag chips, and the trailing `+` button,
/// matching Kotlin `AppUISize.xxLarge` (`32 dp`), macOS `SearchWindowMetrics.tagChipHeight`, and
/// Windows `SearchWindowMetrics.TagChipHeight`.
pub const TAG_CHIP_HEIGHT: i32 = core_metrics::TAG_CHIP_HEIGHT as i32;
/// Minimum width for the pill-shaped `+` add-tag button (`44 dp`), matching Kotlin `AddTagChip`,
/// macOS `SearchWindowMetrics.tagAddChipMinWidth`, and Windows `SearchWindowMetrics.TagAddChipMinWidth`.
pub const TAG_ADD_CHIP_MIN_WIDTH: i32 = core_metrics::TAG_ADD_CHIP_MIN_WIDTH as i32;
/// Standard outer/inter-card spacing (`AppUISize.medium` = 16 dp).
pub const SEARCH_WINDOW_PADDING: i32 = core_metrics::SEARCH_WINDOW_PADDING as i32;
/// Default square card size at `DEFAULT_SEARCH_WINDOW_HEIGHT` (`332 - 64 - 16 = 252`).
pub const DEFAULT_CARD_SIZE: f32 = core_metrics::SEARCH_WINDOW_DEFAULT_CARD_SIZE as f32;
/// Default card header title font size at `DEFAULT_SEARCH_WINDOW_HEIGHT` (`15 px`).
pub const DEFAULT_CARD_TITLE_FONT_SIZE: f32 =
    core_metrics::SEARCH_WINDOW_DEFAULT_CARD_TITLE_FONT_SIZE as f32;
/// Default card header relative-time font size at `DEFAULT_SEARCH_WINDOW_HEIGHT` (`12 px`).
pub const DEFAULT_CARD_TIME_FONT_SIZE: f32 =
    core_metrics::SEARCH_WINDOW_DEFAULT_CARD_TIME_FONT_SIZE as f32;
/// Default vertical spacing between card title and relative time (`2 px`).
pub const DEFAULT_CARD_TITLE_SPACING: f32 =
    core_metrics::SEARCH_WINDOW_DEFAULT_CARD_TITLE_SPACING as f32;
/// Maximum fraction of `card_size` a top-right source icon may occupy so wide/panoramic icons
/// still leave room for the card title and relative time (matching macOS/Windows `0.45`).
pub const MAX_SIDE_ICON_WIDTH_RATIO: f64 = core_metrics::SEARCH_WINDOW_MAX_SIDE_ICON_WIDTH_RATIO;

/// Default pastel/accent tag colors matching macOS/Windows/Kotlin tag chips.
pub const DEFAULT_TAG_COLORS: [i64; 8] = core_metrics::DEFAULT_TAG_COLORS;

/// Derived square card and search window dimensions in logical pixels (1 dp == 1 GTK logical px).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchWindowMetrics {
    pub window_height: i32,
    pub top_bar_height: i32,
    pub padding: i32,
    pub card_size: i32,
    pub card_title_height: i32,
    pub card_content_height: i32,
}

impl Default for SearchWindowMetrics {
    fn default() -> Self {
        Self::from_height(DEFAULT_SEARCH_WINDOW_HEIGHT)
    }
}

impl SearchWindowMetrics {
    /// Computes all derived card sizes from `search_window_height` clamped to `250..=420`.
    pub fn from_height(height: u32) -> Self {
        let m = core_metrics::compute_search_window_metrics(f64::from(height));
        let card_size = m.card_size.round() as i32;
        let card_title_height = m.card_title_height.round() as i32;
        let card_content_height = card_size - card_title_height;
        Self {
            window_height: m.window_height.round() as i32,
            top_bar_height: m.top_bar_height.round() as i32,
            padding: m.padding.round() as i32,
            card_size,
            card_title_height,
            card_content_height,
        }
    }

    /// Horizontal stride between consecutive cards (`card_size + padding`).
    pub fn card_stride(&self) -> i32 {
        self.card_size + self.padding
    }

    /// Proportional scale factor for card header typography relative to the default `252 px` card.
    pub fn card_title_scale(&self) -> f32 {
        (self.card_size as f32) / DEFAULT_CARD_SIZE
    }

    /// Card header title font size in logical pixels, scaled proportionally with `card_title_height`.
    pub fn card_title_font_size(&self) -> f32 {
        DEFAULT_CARD_TITLE_FONT_SIZE * self.card_title_scale()
    }

    /// Card header relative-time font size in logical pixels, scaled proportionally with `card_title_height`.
    pub fn card_time_font_size(&self) -> f32 {
        DEFAULT_CARD_TIME_FONT_SIZE * self.card_title_scale()
    }

    /// Vertical spacing between card header title and relative time in logical pixels.
    pub fn card_title_spacing(&self) -> i32 {
        (DEFAULT_CARD_TITLE_SPACING * self.card_title_scale())
            .round()
            .max(1.0) as i32
    }

    /// Minimum height for the inline card-title `GtkEntry` so scaled text never clips.
    pub fn card_title_entry_min_height(&self) -> i32 {
        (self.card_title_font_size() * 1.6).round().max(16.0) as i32
    }

    /// Number of cards visible in a viewport of `viewport_width` logical pixels.
    pub fn visible_card_count(&self, viewport_width: i32) -> usize {
        if viewport_width <= 0 || self.card_stride() <= 0 {
            return 1;
        }
        ((viewport_width + self.padding) / self.card_stride()).max(1) as usize
    }

    /// Computes bottom-docked full-width bounds for a display rectangle `(x, y, width, height)`.
    pub fn bottom_docked_bounds(
        &self,
        display_x: i32,
        display_y: i32,
        display_w: i32,
        display_h: i32,
    ) -> WindowBounds {
        let width = display_w.max(640);
        let height = self.window_height.min(display_h.max(self.window_height));
        let y = display_y + display_h - height;
        WindowBounds {
            x: display_x,
            y,
            width,
            height,
        }
    }
}

/// Logical window frame `(x, y, width, height)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WindowBounds {
    /// Converts logical pixel bounds to X11 device (physical) pixels using `scale_factor`.
    pub fn scaled(self, scale_factor: i32) -> Self {
        let s = scale_factor.max(1);
        Self {
            x: self.x.saturating_mul(s),
            y: self.y.saturating_mul(s),
            width: self.width.saturating_mul(s),
            height: self.height.saturating_mul(s),
        }
    }
}

/// Logical monitor geometry reported by GDK (`gdk::Monitor::geometry()`) paired with its
/// integer scale factor (`gdk::Monitor::scale_factor()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorGeometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale_factor: i32,
}

impl MonitorGeometry {
    /// Default fallback geometry when GDK reports no monitors.
    pub const FALLBACK: Self = Self {
        x: 0,
        y: 0,
        width: 1280,
        height: 1080,
        scale_factor: 1,
    };

    /// Returns this monitor's rectangle `(x, y, width, height)` in device (physical) pixels.
    pub fn device_rect(self) -> (i32, i32, i32, i32) {
        let s = self.scale_factor.max(1);
        (
            self.x.saturating_mul(s),
            self.y.saturating_mul(s),
            self.width.saturating_mul(s),
            self.height.saturating_mul(s),
        )
    }

    /// Intersects this monitor's logical bounds with an X11 `_NET_WORKAREA` rectangle (expressed in
    /// device pixels) so bottom-docked windows sit above bottom panels/taskbars when present.
    pub fn intersect_x11_workarea(self, workarea_device: (i32, i32, i32, i32)) -> Self {
        let s = self.scale_factor.max(1);
        let wx = workarea_device.0 / s;
        let wy = workarea_device.1 / s;
        let ww = workarea_device.2 / s;
        let wh = workarea_device.3 / s;
        if ww <= 0 || wh <= 0 {
            return self;
        }
        let left = self.x.max(wx);
        let top = self.y.max(wy);
        let right = self.x.saturating_add(self.width).min(wx.saturating_add(ww));
        let bottom = self
            .y
            .saturating_add(self.height)
            .min(wy.saturating_add(wh));
        let width = right.saturating_sub(left);
        let height = bottom.saturating_sub(top);
        if width <= 0 || height <= 0 {
            return self;
        }
        Self {
            x: left,
            y: top,
            width,
            height,
            scale_factor: s,
        }
    }

    /// Returns whether an X11 pointer `(px, py)` in device pixels lies inside this monitor.
    pub fn contains_device_point(self, px: i32, py: i32) -> bool {
        let (dx, dy, dw, dh) = self.device_rect();
        px >= dx && px < dx.saturating_add(dw) && py >= dy && py < dy.saturating_add(dh)
    }

    /// Computes bottom-docked X11 window bounds in device (physical) pixels, honoring a
    /// realized/minimum logical height `min_logical_height` so GTK minimum size constraints
    /// never push the window past the monitor's bottom edge.
    pub fn bottom_docked_x11_bounds(
        self,
        metrics: SearchWindowMetrics,
        min_logical_height: i32,
    ) -> WindowBounds {
        let logical = metrics.bottom_docked_bounds(self.x, self.y, self.width, self.height);
        let effective_h = logical
            .height
            .max(min_logical_height)
            .min(self.height.max(logical.height));
        let adjusted = WindowBounds {
            x: logical.x,
            y: self.y + self.height - effective_h,
            width: logical.width,
            height: effective_h,
        };
        adjusted.scaled(self.scale_factor)
    }
}

/// Selects the active monitor containing `pointer_device_px` (in X11 device pixels), falling back
/// to the first valid monitor or [`MonitorGeometry::FALLBACK`].
pub fn select_active_monitor(
    monitors: &[MonitorGeometry],
    pointer_device_px: Option<(i32, i32)>,
) -> MonitorGeometry {
    let mut fallback: Option<MonitorGeometry> = None;
    for &mon in monitors {
        if mon.width <= 0 || mon.height <= 0 {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(mon);
        }
        if let Some((px, py)) = pointer_device_px
            && mon.contains_device_point(px, py)
        {
            return mon;
        }
    }
    fallback.unwrap_or(MonitorGeometry::FALLBACK)
}

/// Computes the next default tag color from `max_sort_order`, matching Kotlin
/// `PasteTag.createDefaultPasteTag`, macOS `SearchWindowMetrics.defaultTagColor(forNextSortOrder:)`,
/// and Windows `SearchWindowMetrics.DefaultTagColorForNextSortOrder`.
pub fn default_tag_color_for_next_sort_order(max_sort_order: i64) -> i64 {
    core_metrics::default_tag_color_for_next_sort_order(max_sort_order)
}

/// Visual interaction edge state for a tag chip, matching Kotlin `TagChipEdge` (`EditableTagChip.kt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagChipEdge {
    Rest,
    Hovered,
    Selected,
}

impl TagChipEdge {
    pub const fn border_width(self) -> f64 {
        match self {
            Self::Rest => 1.0,
            Self::Hovered => 1.5,
            Self::Selected => 2.0,
        }
    }

    /// Crescent bottom-lip depth in logical pixels matching Kotlin `EditableTagChip.kt`
    /// (`animatedLip`), macOS `TagChipEdge.lipDepth`, and Windows `TagChipPalette.LipDepth`.
    pub const fn lip_depth(self) -> f64 {
        match self {
            Self::Rest => 0.0,
            Self::Hovered | Self::Selected => 1.0,
        }
    }
}

/// 1:1 port of Kotlin `TagChipPalette` / `rememberTagChipPalette` (`EditableTagChip.kt`),
/// matching macOS `SearchWindowMetrics.swift` and Windows `SearchWindowMetrics.cs`.
///
/// Tag chip fills are flattened onto the opaque app surface rather than left translucent so they
/// remain crisp, legible pastel pills on every desktop surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagChipPalette {
    pub accent: ArgbColor,
    pub content: ArgbColor,
    pub container: ArgbColor,
    pub selected_container: ArgbColor,
    pub rest_border: ArgbColor,
    pub close_icon: ArgbColor,
}

impl TagChipPalette {
    pub fn resolve(tag_color: i64, is_dark: bool, surface_argb: u32) -> Self {
        let p = core_metrics::resolve_tag_chip_palette(tag_color, is_dark, surface_argb);
        Self {
            accent: ArgbColor::from_u32(p.accent_argb),
            content: ArgbColor::from_u32(p.content_argb),
            container: ArgbColor::from_u32(p.container_argb),
            selected_container: ArgbColor::from_u32(p.selected_container_argb),
            rest_border: ArgbColor::from_u32(p.rest_border_argb),
            close_icon: ArgbColor::from_u32(p.close_icon_argb),
        }
    }

    pub const fn border_color(self, edge: TagChipEdge) -> ArgbColor {
        match edge {
            TagChipEdge::Rest => self.rest_border,
            TagChipEdge::Hovered | TagChipEdge::Selected => self.accent,
        }
    }
}

/// Returns the Fluent i18n key for a [`PasteKind`] (used in type filter menu and card default title).
pub const fn paste_kind_i18n_key(kind: Option<PasteKind>) -> &'static str {
    core_metrics::paste_kind_i18n_key(kind)
}

/// Canonical order of type filter choices matching Kotlin `PasteSelectionViewModel.pasteTypeChoices`.
pub const TYPE_FILTER_CHOICES: [Option<PasteKind>; 8] = core_metrics::TYPE_FILTER_CHOICES;

#[cfg(test)]
mod tests {
    use crosspaste_ui_core::{MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT};

    use super::*;

    #[test]
    fn default_metrics_match_kotlin_252_square_card() {
        let m = SearchWindowMetrics::default();
        assert_eq!(m.window_height, 332);
        assert_eq!(m.top_bar_height, 64);
        assert_eq!(m.padding, 16);
        assert_eq!(m.card_size, 252);
        assert_eq!(m.card_title_height, 60);
        assert_eq!(m.card_content_height, 192);
    }

    #[test]
    fn clamps_height_to_250_420_range() {
        let min_m = SearchWindowMetrics::from_height(100);
        assert_eq!(min_m.window_height, 250);
        assert_eq!(min_m.card_size, 170);
        assert_eq!(min_m.card_title_height + min_m.card_content_height, 170);

        let max_m = SearchWindowMetrics::from_height(999);
        assert_eq!(max_m.window_height, 420);
        assert_eq!(max_m.card_size, 340);
        assert_eq!(max_m.card_title_height + max_m.card_content_height, 340);
    }

    #[test]
    fn card_title_typography_scales_proportionally_with_search_height() {
        let def = SearchWindowMetrics::default();
        assert!((def.card_title_font_size() - 15.0).abs() < 1e-4);
        assert!((def.card_time_font_size() - 12.0).abs() < 1e-4);
        assert_eq!(def.card_title_spacing(), 2);
        assert_eq!(def.card_title_entry_min_height(), 24);

        let min_m = SearchWindowMetrics::from_height(MIN_SEARCH_WINDOW_HEIGHT);
        let min_scale = 170.0_f32 / 252.0_f32;
        assert!((min_m.card_title_font_size() - 15.0 * min_scale).abs() < 1e-4);
        assert!((min_m.card_time_font_size() - 12.0 * min_scale).abs() < 1e-4);
        assert_eq!(min_m.card_title_spacing(), 1);
        assert_eq!(min_m.card_title_entry_min_height(), 16);

        let max_m = SearchWindowMetrics::from_height(MAX_SEARCH_WINDOW_HEIGHT);
        let max_scale = 340.0_f32 / 252.0_f32;
        assert!((max_m.card_title_font_size() - 15.0 * max_scale).abs() < 1e-4);
        assert!((max_m.card_time_font_size() - 12.0 * max_scale).abs() < 1e-4);
        assert_eq!(max_m.card_title_spacing(), 3);
        assert_eq!(max_m.card_title_entry_min_height(), 32);
    }

    #[test]
    fn computes_bottom_docked_full_width_bounds() {
        let m = SearchWindowMetrics::default();
        let bounds = m.bottom_docked_bounds(1920, 0, 2560, 1440);
        assert_eq!(
            bounds,
            WindowBounds {
                x: 1920,
                y: 1108,
                width: 2560,
                height: 332,
            }
        );
    }

    #[test]
    fn type_filter_order_matches_kotlin_spec() {
        assert_eq!(TYPE_FILTER_CHOICES.len(), 8);
        assert_eq!(TYPE_FILTER_CHOICES[0], None);
        assert_eq!(TYPE_FILTER_CHOICES[1], Some(PasteKind::Text));
        assert_eq!(TYPE_FILTER_CHOICES[2], Some(PasteKind::Html));
        assert_eq!(TYPE_FILTER_CHOICES[3], Some(PasteKind::Rtf));
        assert_eq!(TYPE_FILTER_CHOICES[4], Some(PasteKind::Url));
        assert_eq!(TYPE_FILTER_CHOICES[5], Some(PasteKind::Image));
        assert_eq!(TYPE_FILTER_CHOICES[6], Some(PasteKind::File));
        assert_eq!(TYPE_FILTER_CHOICES[7], Some(PasteKind::Color));
    }

    #[test]
    fn x11_hidpi_monitor_selection_and_bottom_dock_use_device_pixels() {
        let left = MonitorGeometry {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
            scale_factor: 2,
        };
        let right = MonitorGeometry {
            x: 1280,
            y: 0,
            width: 1280,
            height: 800,
            scale_factor: 2,
        };

        // Pointer at X11 device pixel (2000, 1200) is inside the 2560x1600 left monitor,
        // NOT the right monitor (which starts at logical 1280 == device 2560).
        let picked_left = select_active_monitor(&[left, right], Some((2000, 1200)));
        assert_eq!(picked_left, left);

        // Pointer at X11 device pixel (3000, 500) selects the right monitor.
        let picked_right = select_active_monitor(&[left, right], Some((3000, 500)));
        assert_eq!(picked_right, right);

        // Default 332 logical height on 2560x1600 @ 2x docks flush to device y=1600.
        let m = SearchWindowMetrics::default();
        let exact = left.bottom_docked_x11_bounds(m, 0);
        assert_eq!(
            exact,
            WindowBounds {
                x: 0,
                y: 936,
                width: 2560,
                height: 664,
            }
        );
        assert_eq!(exact.y + exact.height, 1600);

        // When GTK minimum logical height is 340 (680 device px), bottom still stays flush at 1600.
        let min_clamped = left.bottom_docked_x11_bounds(m, 340);
        assert_eq!(
            min_clamped,
            WindowBounds {
                x: 0,
                y: 920,
                width: 2560,
                height: 680,
            }
        );
        assert_eq!(min_clamped.y + min_clamped.height, 1600);
    }

    #[test]
    fn intersect_x11_workarea_respects_bottom_taskbar_and_ignores_disjoint() {
        let mon = MonitorGeometry {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1,
        };
        // 44px bottom panel: workarea is (0, 0, 1920, 1036).
        let clamped = mon.intersect_x11_workarea((0, 0, 1920, 1036));
        assert_eq!(clamped.height, 1036);
        let bounds = clamped.bottom_docked_x11_bounds(SearchWindowMetrics::default(), 0);
        assert_eq!(bounds.y + bounds.height, 1036);

        // Disjoint workarea (e.g. another monitor) keeps original monitor unchanged.
        let disjoint = mon.intersect_x11_workarea((1920, 0, 1920, 1080));
        assert_eq!(disjoint, mon);
    }

    #[test]
    fn tag_chip_palette_matches_kotlin_editable_tag_chip_light_and_dark() {
        let light_surface = crosspaste_ui_core::theme_palette(false).scheme.surface;
        let dark_surface = crosspaste_ui_core::theme_palette(true).scheme.surface;

        let orange: i64 = 0xFFFF_9500;
        let light_orange = TagChipPalette::resolve(orange, false, light_surface);
        // Opaque fills flattened over light surface.
        assert_eq!(light_orange.container.a, 0xFF);
        assert_eq!(light_orange.selected_container.a, 0xFF);
        assert_eq!(light_orange.accent.to_u32(), 0xFFFF_9500);
        // Compose Desktop Oklab lerp(#FF9500, Black, 0.5) -> #633700.
        assert_eq!(light_orange.content.to_u32(), 0xFF63_3700);
        // Selected container is visibly stronger than resting container.
        assert!(light_orange.selected_container.b < light_orange.container.b);
        assert_eq!(light_orange.rest_border.a, (0.40f64 * 255.0).round() as u8);
        assert_eq!(light_orange.close_icon.a, (0.75f64 * 255.0).round() as u8);

        let dark_orange = TagChipPalette::resolve(orange, true, dark_surface);
        assert_eq!(dark_orange.container.a, 0xFF);
        assert_eq!(dark_orange.selected_container.a, 0xFF);
        // Compose Desktop Oklab lerp(#FF9500, White, 0.35) -> #FFBC7D.
        assert_eq!(dark_orange.content.to_u32(), 0xFFFF_BC7D);
        assert_eq!(dark_orange.rest_border.a, (0.45f64 * 255.0).round() as u8);

        // Additional Compose Desktop 1.12.2 / macOS / Windows Oklab lerp outputs + WCAG contrast.
        let yellow_light = TagChipPalette::resolve(0xFFFF_CC00, false, light_surface);
        assert_eq!(yellow_light.content.to_u32(), 0xFF63_4E00);
        assert!(
            yellow_light
                .content
                .contrast_ratio(yellow_light.selected_container)
                > 6.5
        );
        assert_eq!(
            TagChipPalette::resolve(0xFFFF_CC00, true, dark_surface)
                .content
                .to_u32(),
            0xFFFF_DF86
        );
        assert_eq!(
            TagChipPalette::resolve(0xFF00_7AFF, false, light_surface)
                .content
                .to_u32(),
            0xFF00_2B63
        );
        assert_eq!(
            TagChipPalette::resolve(0xFF00_7AFF, true, dark_surface)
                .content
                .to_u32(),
            0xFF70_ACFF
        );
        assert_eq!(
            TagChipPalette::resolve(0xFFFF_3B30, false, light_surface)
                .content
                .to_u32(),
            0xFF63_110C
        );
        assert_eq!(
            TagChipPalette::resolve(0xFFFF_3B30, true, dark_surface)
                .content
                .to_u32(),
            0xFFFF_8D7D
        );

        assert_eq!(TagChipEdge::Rest.border_width(), 1.0);
        assert_eq!(TagChipEdge::Hovered.border_width(), 1.5);
        assert_eq!(TagChipEdge::Selected.border_width(), 2.0);
        assert_eq!(TagChipEdge::Rest.lip_depth(), 0.0);
        assert_eq!(TagChipEdge::Hovered.lip_depth(), 1.0);
        assert_eq!(TagChipEdge::Selected.lip_depth(), 1.0);
        assert_eq!(
            light_orange.border_color(TagChipEdge::Rest),
            light_orange.rest_border
        );
        assert_eq!(
            light_orange.border_color(TagChipEdge::Hovered),
            light_orange.accent
        );
        assert_eq!(
            light_orange.border_color(TagChipEdge::Selected),
            light_orange.accent
        );
    }

    #[test]
    fn default_tag_color_for_next_sort_order_matches_kotlin_and_macos() {
        assert_eq!(
            default_tag_color_for_next_sort_order(0),
            DEFAULT_TAG_COLORS[1]
        );
        assert_eq!(
            default_tag_color_for_next_sort_order(7),
            DEFAULT_TAG_COLORS[0]
        );
        assert_eq!(
            default_tag_color_for_next_sort_order(-1),
            DEFAULT_TAG_COLORS[0]
        );
        assert_eq!(TAG_CHIP_HEIGHT, 32);
        assert_eq!(TAG_ADD_CHIP_MIN_WIDTH, 44);
    }
}
