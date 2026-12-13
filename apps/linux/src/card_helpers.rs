//! Thin Linux shell adapters over `crosspaste_ui_core::card_display` plus GTK tag drag reorder
//! state (`TagDragReorderState`, slated for Phase 1 / Step 1E `search_navigation.rs`).

use std::path::Path;

use crosspaste_ui_core::SmartImageContentScale;

pub use crosspaste_ui_core::{
    CARD_DRAG_PREVIEW_OPACITY, CARD_DRAG_PREVIEW_SCALE, TitleEditDecision, compose_file_subtitle,
    decide_title_edit, format_count_badge, merge_rich_text_styles, parse_rtf_to_rich_text,
    resolve_file_card_display_info, rich_text_from_styled_segments, url_char_budget,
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

/// Truncates a URL with an ellipsis at `ellipsis_position` (default `0.6`, matching
/// `UrlBottomSolid.kt`) when its character length exceeds `max_chars`.
pub fn middle_ellipsis_url(url: &str, max_chars: usize, ellipsis_position: f32) -> String {
    crosspaste_ui_core::middle_ellipsis_url(url, max_chars, f64::from(ellipsis_position))
}

/// Formats byte counts in human-readable units matching Kotlin `FileUtils.formatBytes`.
pub fn format_file_bytes(bytes: u64) -> String {
    crosspaste_ui_core::format_storage_bytes(bytes.min(i64::MAX as u64) as i64)
}

/// Returns `true` for file extensions treated as animated images (GIF / WebP).
pub fn is_animated_image_path(path: &Path) -> bool {
    path.to_str()
        .is_some_and(crosspaste_ui_core::is_animated_image_path)
}

/// Returns `true` for video file extensions matching Kotlin `isVideoFile` (excluding `.ts`).
pub fn is_video_file_path(path: &Path) -> bool {
    path.to_str()
        .is_some_and(crosspaste_ui_core::is_video_file_path)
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

/// Pure-Rust state machine for horizontal tag drag reordering (`SearchTagsView.kt`).
///
/// Uses the center-crossed-center swap rule so swaps have hysteresis ≈ half a chip width
/// and never oscillate on layout refresh.
#[derive(Debug, Clone)]
pub struct TagDragReorderState {
    display_ids: Vec<i64>,
    dragging_id: Option<i64>,
    drag_offset_x: f64,
}

impl TagDragReorderState {
    pub fn new(initial_ids: Vec<i64>) -> Self {
        Self {
            display_ids: initial_ids,
            dragging_id: None,
            drag_offset_x: 0.0,
        }
    }

    pub fn display_ids(&self) -> &[i64] {
        &self.display_ids
    }

    pub fn dragging_id(&self) -> Option<i64> {
        self.dragging_id
    }

    pub fn drag_offset_x(&self) -> f64 {
        self.drag_offset_x
    }

    pub fn sync_from_source(&mut self, source_ids: Vec<i64>) {
        if self.dragging_id.is_none() {
            self.display_ids = source_ids;
        }
    }

    pub fn start_drag(&mut self, tag_id: i64, initial_drift_x: f64) {
        self.dragging_id = Some(tag_id);
        self.drag_offset_x = initial_drift_x;
    }

    /// Updates drag offset and performs a center-crossed-center swap if needed.
    /// `slots` is a slice of `(tag_id, left_x, width)` in display order.
    /// Returns `true` if `display_ids` order changed.
    pub fn handle_drag_move(&mut self, delta_x: f64, slots: &[(i64, f64, f64)]) -> bool {
        self.drag_offset_x += delta_x;
        let Some(dragging_id) = self.dragging_id else {
            return false;
        };
        let Some(&(_, dragged_left, dragged_w)) =
            slots.iter().find(|(id, _, _)| *id == dragging_id)
        else {
            return false;
        };
        let dragged_center = dragged_left + dragged_w / 2.0 + self.drag_offset_x;

        let target = slots.iter().find(|&&(other_id, other_left, other_w)| {
            if other_id == dragging_id {
                return false;
            }
            let other_center = other_left + other_w / 2.0;
            if other_left > dragged_left {
                dragged_center > other_center
            } else if other_left < dragged_left {
                dragged_center < other_center
            } else {
                false
            }
        });

        let Some(&(target_id, target_left, _)) = target else {
            return false;
        };

        let Some(from) = self.display_ids.iter().position(|&id| id == dragging_id) else {
            return false;
        };
        let Some(to) = self.display_ids.iter().position(|&id| id == target_id) else {
            return false;
        };
        if from == to {
            return false;
        }

        self.drag_offset_x += dragged_left - target_left;
        let moved = self.display_ids.remove(from);
        self.display_ids.insert(to, moved);
        true
    }

    /// Ends the drag and returns the new ID order if it differs from `persisted_ids`.
    pub fn finalize_drag(&mut self, persisted_ids: &[i64]) -> Option<Vec<i64>> {
        self.dragging_id = None;
        self.drag_offset_x = 0.0;
        (self.display_ids != persisted_ids).then(|| self.display_ids.clone())
    }

    pub fn cancel_drag(&mut self, persisted_ids: Vec<i64>) {
        self.display_ids = persisted_ids;
        self.dragging_id = None;
        self.drag_offset_x = 0.0;
    }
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
    fn middle_ellipsis_places_ellipsis_at_60_percent() {
        let url = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/138/files";
        let truncated = middle_ellipsis_url(url, 30, 0.6);
        assert_eq!(truncated.chars().count(), 30);
        assert_eq!(truncated, "https://github.co…ll/138/files");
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
        let slots = [(10, 0.0, 80.0), (20, 88.0, 80.0), (30, 176.0, 80.0)];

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
}
