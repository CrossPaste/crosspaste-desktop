//! Smart image display scaling, alignment, decode sizing, and long-screenshot top-slice math.

use crate::layout_metrics::LogicalSize;

// =============================================================================
// SmartImageDisplayStrategy (1:1 Kotlin `SmartImageDisplayStrategy.kt`)
// =============================================================================

pub const SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_THRESHOLD: f64 = 3.0;
pub const SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_MIN_HEIGHT: f64 = 2000.0;
pub const SMART_IMAGE_DEFAULT_ASPECT_RATIO_DIFF_THRESHOLD: f64 = 0.3;
/// Unified static image card decode dimension cap (`2048 px`) shared across macOS, Windows, and Linux.
pub const SMART_IMAGE_CARD_DECODE_MAX_CAP: u32 = 2048;
pub const SMART_IMAGE_DEFAULT_DECODE_MAX_CAP: u32 = SMART_IMAGE_CARD_DECODE_MAX_CAP;
/// Minimum target edge (`64 px`) used when clamping long-screenshot top-slice targets.
pub const SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX: u32 = 64;

/// Scaling rule chosen by [`SmartImageDisplayStrategy::compute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartImageContentScale {
    /// Fill container width, anchored at top-center (tall long screenshots).
    FillWidth,
    /// Center-crop filling the entire container when aspect ratios are similar.
    Crop,
    /// Aspect-fit centered inside the container when aspect ratios diverge.
    Fit,
}

/// Alignment rule chosen by [`SmartImageDisplayStrategy::compute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartImageAlignment {
    TopCenter,
    Center,
}

/// Combined scaling and alignment decision returned by [`SmartImageDisplayStrategy::compute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmartImageDisplayResult {
    pub content_scale: SmartImageContentScale,
    pub alignment: SmartImageAlignment,
}

/// Draw rectangle `(x, y, width, height)` inside a destination box (top-left origin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmartImageDrawRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Scale + top-band crop plan for tall [`SmartImageContentScale::FillWidth`] long screenshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LongScreenshotTopSlicePlan {
    pub scaled_width: u32,
    pub scaled_height: u32,
    pub needs_scaling: bool,
    pub bounds_x: u32,
    pub bounds_y: u32,
    pub slice_width: u32,
    pub slice_height: u32,
}

/// Exact 1:1 port of Kotlin `SmartImageDisplayStrategy.kt`:
/// 1. Long screenshots (`height / width > 3.0` and `height > 2000`): `FillWidth + TopCenter`.
/// 2. Similar aspect ratios (`|scaleX - scaleY| / max(scaleX, scaleY) < 0.3`): `Crop + Center`.
/// 3. Disparate aspect ratios (`>= 0.3`): `Fit + Center`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmartImageDisplayStrategy {
    pub long_screenshot_threshold: f64,
    pub long_screenshot_min_height: f64,
    pub aspect_ratio_difference_threshold: f64,
}

impl Default for SmartImageDisplayStrategy {
    fn default() -> Self {
        Self {
            long_screenshot_threshold: SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_THRESHOLD,
            long_screenshot_min_height: SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_MIN_HEIGHT,
            aspect_ratio_difference_threshold: SMART_IMAGE_DEFAULT_ASPECT_RATIO_DIFF_THRESHOLD,
        }
    }
}

impl SmartImageDisplayStrategy {
    /// Returns `true` when source dimensions qualify as a long vertical screenshot.
    pub fn is_long_screenshot(self, src_width: f64, src_height: f64) -> bool {
        src_width.is_finite()
            && src_height.is_finite()
            && src_width > 0.0
            && src_height > 0.0
            && (src_height / src_width) > self.long_screenshot_threshold
            && src_height > self.long_screenshot_min_height
    }

    /// Computes scaling mode and alignment for `(src_width, src_height)` inside `(dst_width, dst_height)`.
    pub fn compute(
        self,
        src_width: f64,
        src_height: f64,
        dst_width: f64,
        dst_height: f64,
    ) -> SmartImageDisplayResult {
        if !src_width.is_finite()
            || !src_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || src_width <= 0.0
            || src_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return SmartImageDisplayResult {
                content_scale: SmartImageContentScale::Fit,
                alignment: SmartImageAlignment::Center,
            };
        }

        if self.is_long_screenshot(src_width, src_height) {
            return SmartImageDisplayResult {
                content_scale: SmartImageContentScale::FillWidth,
                alignment: SmartImageAlignment::TopCenter,
            };
        }

        let scale_x = dst_width / src_width;
        let scale_y = dst_height / src_height;
        let max_scale = scale_x.max(scale_y);
        if max_scale <= 0.0 {
            return SmartImageDisplayResult {
                content_scale: SmartImageContentScale::Fit,
                alignment: SmartImageAlignment::Center,
            };
        }

        let ratio_diff = (scale_x - scale_y).abs() / max_scale;
        if ratio_diff < self.aspect_ratio_difference_threshold {
            SmartImageDisplayResult {
                content_scale: SmartImageContentScale::Crop,
                alignment: SmartImageAlignment::Center,
            }
        } else {
            SmartImageDisplayResult {
                content_scale: SmartImageContentScale::Fit,
                alignment: SmartImageAlignment::Center,
            }
        }
    }

    /// Computes target request dimensions under [`Self::compute`] (`FillWidth`, `Crop`, or `Fit`),
    /// clamped to at least `1.0` per axis.
    pub fn compute_request_size(
        self,
        src_width: f64,
        src_height: f64,
        dst_width: f64,
        dst_height: f64,
    ) -> LogicalSize {
        if !src_width.is_finite()
            || !src_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || src_width <= 0.0
            || src_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return LogicalSize {
                width: if dst_width.is_finite() {
                    dst_width.max(1.0)
                } else {
                    1.0
                },
                height: if dst_height.is_finite() {
                    dst_height.max(1.0)
                } else {
                    1.0
                },
            };
        }

        let scale = match self
            .compute(src_width, src_height, dst_width, dst_height)
            .content_scale
        {
            SmartImageContentScale::FillWidth => dst_width / src_width,
            SmartImageContentScale::Crop => (dst_width / src_width).max(dst_height / src_height),
            SmartImageContentScale::Fit => (dst_width / src_width).min(dst_height / src_height),
        };

        LogicalSize {
            width: (src_width * scale).max(1.0),
            height: (src_height * scale).max(1.0),
        }
    }

    /// Computes the maximum pixel edge for thumbnail decoding under `self`, including long
    /// screenshots (`FillWidth`), without upscaling past native pixels or exceeding `max_cap`.
    ///
    /// When source dimensions are unknown, falls back to
    /// `ceil(max(max(target_width_px, target_height_px) * unknown_source_scale, unknown_source_min_px))`
    /// clamped to `[1, max_cap]`.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_decode_max_pixel_size(
        self,
        src_width: Option<f64>,
        src_height: Option<f64>,
        target_width_px: f64,
        target_height_px: f64,
        max_cap: u32,
        unknown_source_scale: f64,
        unknown_source_min_px: f64,
    ) -> u32 {
        let safe_cap = max_cap.max(1);
        let safe_target_w = if target_width_px.is_finite() {
            target_width_px.max(0.0)
        } else {
            0.0
        };
        let safe_target_h = if target_height_px.is_finite() {
            target_height_px.max(0.0)
        } else {
            0.0
        };

        let (Some(sw), Some(sh)) = (src_width, src_height) else {
            let target_max = safe_target_w.max(safe_target_h);
            let scale = if unknown_source_scale.is_finite() && unknown_source_scale > 0.0 {
                unknown_source_scale
            } else {
                1.0
            };
            let floor = if unknown_source_min_px.is_finite() && unknown_source_min_px > 0.0 {
                unknown_source_min_px
            } else {
                1.0
            };
            let desired = (target_max * scale).max(floor).ceil();
            return (desired.min(f64::from(safe_cap)) as u32).max(1);
        };

        if !sw.is_finite() || !sh.is_finite() || sw <= 0.0 || sh <= 0.0 {
            let target_max = safe_target_w.max(safe_target_h);
            let scale = if unknown_source_scale.is_finite() && unknown_source_scale > 0.0 {
                unknown_source_scale
            } else {
                1.0
            };
            let floor = if unknown_source_min_px.is_finite() && unknown_source_min_px > 0.0 {
                unknown_source_min_px
            } else {
                1.0
            };
            let desired = (target_max * scale).max(floor).ceil();
            return (desired.min(f64::from(safe_cap)) as u32).max(1);
        }

        let req = self.compute_request_size(sw, sh, safe_target_w, safe_target_h);
        let desired_edge = req.width.max(req.height);
        let native_max = sw.max(sh);
        let bounded = desired_edge.min(native_max).min(f64::from(safe_cap));
        (bounded.ceil() as u32).max(1)
    }

    /// Computes a scale + top-slice crop plan for tall [`SmartImageContentScale::FillWidth`] long
    /// screenshots so card previews decode only the visible top band at crisp display width
    /// instead of allocating a multi-megapixel full-height texture or blurring down to a narrow
    /// width under a max-edge cap.
    ///
    /// Returns `None` for non-long-screenshots, uncropped/detail requests (`target_width_px == 0`
    /// or `target_height_px == 0`), EXIF-rotated raw inputs where pre-rotation bounds do not align
    /// with oriented top coordinates, or images whose scaled height already fits within the slice.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_long_screenshot_top_slice_plan(
        self,
        raw_width: u32,
        raw_height: u32,
        oriented_width: u32,
        oriented_height: u32,
        is_normal_exif_orientation: bool,
        target_width_px: u32,
        target_height_px: u32,
        max_dim_cap_px: u32,
        max_scaled_height: u32,
    ) -> Option<LongScreenshotTopSlicePlan> {
        if !is_normal_exif_orientation
            || raw_width == 0
            || raw_height == 0
            || raw_width != oriented_width
            || raw_height != oriented_height
            || target_width_px == 0
            || target_height_px == 0
            || max_dim_cap_px == 0
            || max_scaled_height == 0
        {
            return None;
        }

        if !self.is_long_screenshot(f64::from(oriented_width), f64::from(oriented_height)) {
            return None;
        }

        let min_target_px = SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX.min(max_dim_cap_px);
        let clamped_target_w = target_width_px.clamp(min_target_px, max_dim_cap_px);
        let clamped_target_h = target_height_px.clamp(min_target_px, max_dim_cap_px);

        let mut scaled_w = oriented_width
            .min(clamped_target_w)
            .clamp(1, max_dim_cap_px);
        let max_scaled_h_u64 = u64::from(max_scaled_height);
        let compute_scaled_h = |w: u32| -> u64 {
            let raw =
                (f64::from(oriented_height) * f64::from(w) / f64::from(oriented_width)).round();
            if !raw.is_finite() || raw <= 1.0 {
                1
            } else {
                (raw as u64).max(1)
            }
        };

        let mut scaled_h = compute_scaled_h(scaled_w);
        if scaled_h > max_scaled_h_u64 {
            let floored_w = (f64::from(max_scaled_height) * f64::from(oriented_width)
                / f64::from(oriented_height))
            .floor();
            scaled_w = if floored_w.is_finite() && floored_w >= 1.0 {
                (floored_w as u32).clamp(1, max_dim_cap_px)
            } else {
                1
            };
            scaled_h = compute_scaled_h(scaled_w).min(max_scaled_h_u64);
        }

        let max_slice_h = clamped_target_h.max(clamped_target_w);
        if scaled_h <= u64::from(max_slice_h) {
            return None;
        }

        let scaled_h_u32 = scaled_h as u32;
        let slice_height = scaled_h_u32.min(max_slice_h);
        let needs_scaling = scaled_w != raw_width || scaled_h_u32 != raw_height;
        Some(LongScreenshotTopSlicePlan {
            scaled_width: scaled_w,
            scaled_height: scaled_h_u32,
            needs_scaling,
            bounds_x: 0,
            bounds_y: 0,
            slice_width: scaled_w,
            slice_height,
        })
    }

    /// Computes bounded integer decode dimensions `(width, height)` that never upscale beyond
    /// source dimensions (used by Linux raster decode cache).
    pub fn compute_bounded_decode_size(
        self,
        src_width: f64,
        src_height: f64,
        dst_width: f64,
        dst_height: f64,
    ) -> (u32, u32) {
        if !src_width.is_finite()
            || !src_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || src_width <= 0.0
            || src_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return (
                dst_width.max(1.0).round() as u32,
                dst_height.max(1.0).round() as u32,
            );
        }
        let scale = match self
            .compute(src_width, src_height, dst_width, dst_height)
            .content_scale
        {
            SmartImageContentScale::FillWidth => dst_width / src_width,
            SmartImageContentScale::Crop => (dst_width / src_width).max(dst_height / src_height),
            SmartImageContentScale::Fit => (dst_width / src_width).min(dst_height / src_height),
        };
        let clamped_scale = scale.min(1.0);
        let out_w = (src_width * clamped_scale).round().max(1.0) as u32;
        let out_h = (src_height * clamped_scale).round().max(1.0) as u32;
        (out_w, out_h)
    }

    /// Computes the rendered frame size for `bitmap` inside `dst` under `scale_mode`.
    pub fn compute_rendered_size(
        bitmap_width: f64,
        bitmap_height: f64,
        dst_width: f64,
        dst_height: f64,
        scale_mode: SmartImageContentScale,
    ) -> LogicalSize {
        if !bitmap_width.is_finite()
            || !bitmap_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || bitmap_width <= 0.0
            || bitmap_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return LogicalSize {
                width: 0.0,
                height: 0.0,
            };
        }
        let scale = match scale_mode {
            SmartImageContentScale::FillWidth => dst_width / bitmap_width,
            SmartImageContentScale::Crop => {
                (dst_width / bitmap_width).max(dst_height / bitmap_height)
            }
            SmartImageContentScale::Fit => {
                (dst_width / bitmap_width).min(dst_height / bitmap_height)
            }
        };
        LogicalSize {
            width: bitmap_width * scale,
            height: bitmap_height * scale,
        }
    }

    /// Computes the `(x, y, width, height)` placement inside `(dst_width, dst_height)` (top-left origin).
    pub fn compute_draw_rect(
        self,
        src_width: f64,
        src_height: f64,
        dst_width: f64,
        dst_height: f64,
    ) -> SmartImageDrawRect {
        if !src_width.is_finite()
            || !src_height.is_finite()
            || !dst_width.is_finite()
            || !dst_height.is_finite()
            || src_width <= 0.0
            || src_height <= 0.0
            || dst_width <= 0.0
            || dst_height <= 0.0
        {
            return SmartImageDrawRect {
                x: 0.0,
                y: 0.0,
                width: dst_width,
                height: dst_height,
            };
        }
        let result = self.compute(src_width, src_height, dst_width, dst_height);
        let size = Self::compute_rendered_size(
            src_width,
            src_height,
            dst_width,
            dst_height,
            result.content_scale,
        );
        match result.alignment {
            SmartImageAlignment::TopCenter => SmartImageDrawRect {
                x: 0.0,
                y: 0.0,
                width: dst_width,
                height: size.height,
            },
            SmartImageAlignment::Center => SmartImageDrawRect {
                x: (dst_width - size.width) / 2.0,
                y: (dst_height - size.height) / 2.0,
                width: size.width,
                height: size.height,
            },
        }
    }
}
