//! Thin Linux shell adapters over `crosspaste_ui_core::card_display` and
//! `crosspaste_ui_core::search_navigation`.

use std::path::Path;

use crosspaste_ui_core::SmartImageContentScale;

pub use crosspaste_ui_core::{
    CARD_DRAG_PREVIEW_OPACITY, CARD_DRAG_PREVIEW_SCALE, TAG_DRAG_LIFT_SCALE,
    TAG_DRAG_LONG_PRESS_TIMEOUT_MS, TagDragReorderState, TagDragSlot, TitleEditDecision,
    compose_file_subtitle, decide_title_edit, format_count_badge,
    format_url_middle_ellipsis_for_width, merge_rich_text_styles, parse_rtf_to_rich_text,
    resolve_file_card_display_info, rich_text_from_styled_segments,
};

/// How an image should be scaled and aligned inside a card content box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageScaleMode {
    /// Fill width, anchored to top-center (used for tall long screenshots).
    FillWidthTop,
    /// Center-crop filling the entire card content area.
    CropCenter,
    /// Aspect-fit centered inside the card content area.
    FitCenter,
}

/// 1:1 port of Kotlin `SmartImageDisplayStrategy.kt`, backed by `crosspaste-ui-core`.
#[derive(Debug, Clone, Copy)]
pub struct SmartImageDisplayStrategy {
    pub long_screenshot_threshold: f32,
    pub long_screenshot_min_height: f32,
    pub aspect_ratio_difference_threshold: f32,
}

impl Default for SmartImageDisplayStrategy {
    fn default() -> Self {
        Self {
            long_screenshot_threshold: 3.0,
            long_screenshot_min_height: 2000.0,
            aspect_ratio_difference_threshold: 0.3,
        }
    }
}

impl SmartImageDisplayStrategy {
    fn as_core(self) -> crosspaste_ui_core::SmartImageDisplayStrategy {
        crosspaste_ui_core::SmartImageDisplayStrategy {
            long_screenshot_threshold: f64::from(self.long_screenshot_threshold),
            long_screenshot_min_height: f64::from(self.long_screenshot_min_height),
            aspect_ratio_difference_threshold: f64::from(self.aspect_ratio_difference_threshold),
        }
    }

    pub fn compute(self, src_w: f32, src_h: f32, dst_w: f32, dst_h: f32) -> ImageScaleMode {
        match self
            .as_core()
            .compute(
                f64::from(src_w),
                f64::from(src_h),
                f64::from(dst_w),
                f64::from(dst_h),
            )
            .content_scale
        {
            SmartImageContentScale::FillWidth => ImageScaleMode::FillWidthTop,
            SmartImageContentScale::Crop => ImageScaleMode::CropCenter,
            SmartImageContentScale::Fit => ImageScaleMode::FitCenter,
        }
    }

    /// Computes bounded target decode dimensions (in pixels) matching `computeRequestSize`.
    pub fn compute_request_size(
        self,
        src_w: f32,
        src_h: f32,
        dst_w: f32,
        dst_h: f32,
    ) -> (u32, u32) {
        self.as_core().compute_bounded_decode_size(
            f64::from(src_w),
            f64::from(src_h),
            f64::from(dst_w),
            f64::from(dst_h),
        )
    }

    /// Computes the `(draw_x, draw_y, draw_w, draw_h)` placement inside `(dst_w, dst_h)`.
    pub fn compute_draw_rect(
        self,
        src_w: f32,
        src_h: f32,
        dst_w: f32,
        dst_h: f32,
    ) -> (f64, f64, f64, f64) {
        let rect = self.as_core().compute_draw_rect(
            f64::from(src_w),
            f64::from(src_h),
            f64::from(dst_w),
            f64::from(dst_h),
        );
        (rect.x, rect.y, rect.width, rect.height)
    }
}

/// Formats byte counts in human-readable units matching Kotlin `FileUtils.formatBytes`.
pub fn format_file_bytes(bytes: u64) -> String {
    crosspaste_ui_core::format_storage_bytes(bytes.min(i64::MAX as u64) as i64)
}

fn path_str_for_extension_check(path: &Path) -> Option<std::borrow::Cow<'_, str>> {
    if let Some(s) = path.to_str() {
        return Some(std::borrow::Cow::Borrowed(s));
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        return Some(std::borrow::Cow::Borrowed(name));
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| std::borrow::Cow::Owned(format!("f.{ext}")))
}

/// Returns `true` for file extensions treated as animated images (GIF / WebP).
pub fn is_animated_image_path(path: &Path) -> bool {
    path_str_for_extension_check(path)
        .is_some_and(|s| crosspaste_ui_core::is_animated_image_path(&s))
}

/// Returns `true` for video file extensions matching Kotlin `isVideoFile` (excluding `.ts`).
pub fn is_video_file_path(path: &Path) -> bool {
    path_str_for_extension_check(path).is_some_and(|s| crosspaste_ui_core::is_video_file_path(&s))
}

/// Returns `true` for previewable raster image extensions (case-insensitive, excluding `.svg`).
pub fn is_previewable_image_path(path: &Path) -> bool {
    path_str_for_extension_check(path)
        .is_some_and(|s| crosspaste_ui_core::is_previewable_image_path(&s))
}

/// Whether clicking Open on an `Image` card should launch the file directly instead of revealing
/// it in the file manager, delegating to the shared `crosspaste_ui_core` rule.
pub fn should_open_image_card_directly(
    path: &Path,
    file_count: u32,
    is_regular_file: bool,
) -> bool {
    path_str_for_extension_check(path).is_some_and(|s| {
        crosspaste_ui_core::should_open_image_card_directly(&s, file_count, is_regular_file)
    })
}

/// Whether clicking Open on a `File` card should launch the file directly (previewable raster
/// image or video only) instead of revealing it in the file manager, preventing arbitrary
/// execution of scripts/binaries/`.desktop`/`.svg` files.
pub fn should_open_file_card_directly(path: &Path, file_count: u32, is_regular_file: bool) -> bool {
    path_str_for_extension_check(path).is_some_and(|s| {
        crosspaste_ui_core::should_open_file_card_directly(&s, file_count, is_regular_file)
    })
}

/// Uppercase display format label for an image path (e.g., `"PNG"`, `"JPEG"`).
pub fn image_format_label(path: &Path) -> Option<String> {
    path.to_str()
        .and_then(crosspaste_ui_core::image_format_label_from_path)
}

/// Computes the scaled logical preview dimensions `(width, height)` for a dragged clipboard card.
/// Returns `None` if either source dimension is non-positive.
pub fn compute_card_drag_preview_size(card_width: i32, card_height: i32) -> Option<(i32, i32)> {
    crosspaste_ui_core::compute_card_drag_preview_size(
        f64::from(card_width),
        f64::from(card_height),
    )
    .map(|size| (size.width, size.height))
}

/// Computes the drag icon hotspot `(hot_x, hot_y)` inside the scaled preview.
pub fn compute_card_drag_hotspot(
    grab_x: Option<f64>,
    grab_y: Option<f64>,
    card_width: i32,
    card_height: i32,
    preview_width: i32,
    preview_height: i32,
) -> (i32, i32) {
    let hotspot = crosspaste_ui_core::compute_card_drag_hotspot(
        grab_x,
        grab_y,
        card_width,
        card_height,
        preview_width,
        preview_height,
    );
    (hotspot.x, hotspot.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_ui_core::RichTextStyle;

    #[test]
    fn smart_image_strategy_classifies_long_crop_and_fit() {
        let s = SmartImageDisplayStrategy::default();
        assert_eq!(
            s.compute(800.0, 3200.0, 252.0, 192.0),
            ImageScaleMode::FillWidthTop
        );
        assert_eq!(
            s.compute(1200.0, 900.0, 252.0, 192.0),
            ImageScaleMode::CropCenter
        );
        assert_eq!(
            s.compute(1600.0, 400.0, 252.0, 192.0),
            ImageScaleMode::FitCenter
        );
    }

    #[test]
    fn width_aware_url_middle_ellipsis_strips_scheme_and_preserves_ends() {
        let url = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/138/files";
        let truncated = format_url_middle_ellipsis_for_width(url, 260, 1, 0.6);
        assert!(!truncated.starts_with("https://"));
        assert!(truncated.starts_with("github.com/"));
        assert!(truncated.contains('…'));
        assert!(truncated.ends_with("/files"));
    }

    #[test]
    fn title_edit_decision_handles_blank_unchanged_and_commit() {
        assert_eq!(decide_title_edit("Text", "   "), TitleEditDecision::Revert);
        assert_eq!(
            decide_title_edit("Notes", "  Notes "),
            TitleEditDecision::Unchanged {
                title: "Notes".into()
            }
        );
        assert_eq!(
            decide_title_edit("Text", "  Snippet  "),
            TitleEditDecision::Commit {
                title: "Snippet".into()
            }
        );
        assert_eq!(
            decide_title_edit("  Legacy  ", "  Legacy  "),
            TitleEditDecision::Unchanged {
                title: "  Legacy  ".into()
            }
        );
        assert_eq!(
            decide_title_edit("  Legacy  ", "Legacy"),
            TitleEditDecision::Commit {
                title: "Legacy".into()
            }
        );
    }

    #[test]
    fn tag_drag_reorder_swaps_when_center_crosses_neighbor_center() {
        let mut state = TagDragReorderState::new(vec![10, 20, 30]);
        state.start_drag(10, 0.0);
        let slots = [
            TagDragSlot::new(10, 0.0, 80.0),
            TagDragSlot::new(20, 88.0, 80.0),
            TagDragSlot::new(30, 176.0, 80.0),
        ];

        assert!(!state.handle_drag_move(50.0, &slots));
        assert_eq!(state.display_ids(), &[10, 20, 30]);

        assert!(state.handle_drag_move(45.0, &slots));
        assert_eq!(state.display_ids(), &[20, 10, 30]);

        let changed = state.finalize_drag(&[10, 20, 30]);
        assert_eq!(changed, Some(vec![20, 10, 30]));
    }

    #[test]
    fn file_helpers_format_bytes_and_badges() {
        assert_eq!(format_file_bytes(512), "512 B");
        assert_eq!(format_file_bytes(2048), "2 KB");
        assert_eq!(format_file_bytes(1_572_864), "1.5 MB");
        assert_eq!(format_count_badge(1), None);
        assert_eq!(format_count_badge(5), Some("5".into()));
        assert_eq!(format_count_badge(120), Some("99+".into()));
        assert_eq!(
            compose_file_subtitle(Some("In Downloads"), "1.5 MB"),
            "In Downloads · 1.5 MB"
        );
    }

    #[test]
    fn rtf_and_styled_segment_reexports_work() {
        let rtf =
            r#"{\rtf1\ansi{\colortbl;\red255\green0\blue0;}{\b Hello }{\i\cf1 World}\par Next}"#;
        let doc = parse_rtf_to_rich_text(rtf).expect("valid RTF document");
        assert_eq!(doc.paragraphs.len(), 2);
        assert_eq!(doc.plain_text(), "Hello World\nNext");

        let bold = RichTextStyle {
            bold: true,
            ..Default::default()
        };
        let red_italic = RichTextStyle {
            italic: true,
            foreground_argb: Some(0xFFFF_0000u32 as i32),
            ..Default::default()
        };
        let merged = merge_rich_text_styles(&[bold, red_italic]);
        assert!(merged.bold && merged.italic);
        let doc2 =
            rich_text_from_styled_segments([("bold", bold), ("\n", RichTextStyle::default())]);
        assert_eq!(doc2.paragraphs.len(), 2);
    }

    #[test]
    fn card_drag_geometry_delegates_to_ui_core() {
        assert_eq!(compute_card_drag_preview_size(258, 258), Some((219, 219)));
        assert_eq!(compute_card_drag_preview_size(0, 258), None);
        assert_eq!(
            compute_card_drag_hotspot(None, None, 258, 258, 219, 219),
            (110, 110)
        );
        assert_eq!(
            compute_card_drag_hotspot(Some(5.0), Some(5.0), 258, 258, 219, 219),
            (0, 0)
        );
    }

    #[test]
    fn file_and_image_direct_open_only_allows_single_previewable_media() {
        assert!(should_open_file_card_directly(
            Path::new("/tmp/photo.PNG"),
            1,
            true
        ));
        assert!(should_open_file_card_directly(
            Path::new("/tmp/clip.mp4"),
            1,
            true
        ));
        assert!(!should_open_file_card_directly(
            Path::new("/tmp/evil.sh"),
            1,
            true
        ));
        assert!(!should_open_file_card_directly(
            Path::new("/tmp/app.desktop"),
            1,
            true
        ));
        assert!(!should_open_file_card_directly(
            Path::new("/tmp/index.ts"),
            1,
            true
        ));
        assert!(!should_open_file_card_directly(
            Path::new("/tmp/photo.png"),
            2,
            true
        ));
        assert!(!should_open_file_card_directly(
            Path::new("/tmp/dir.png"),
            1,
            false
        ));

        assert!(should_open_image_card_directly(
            Path::new("/tmp/photo.webp"),
            1,
            true
        ));
        assert!(!should_open_image_card_directly(
            Path::new("/tmp/run.sh"),
            1,
            true
        ));
        assert!(!should_open_image_card_directly(
            Path::new("/tmp/photo.png"),
            3,
            true
        ));
        assert!(!should_open_image_card_directly(
            Path::new("/tmp/icon.svg"),
            1,
            true
        ));
        assert!(!should_open_file_card_directly(
            Path::new("/tmp/icon.svg"),
            1,
            true
        ));
    }
}
