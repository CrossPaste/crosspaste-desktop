//! Pure-logic geometry, undo/redo history, and rich-text styling helpers for the Linux GTK4
//! Bubble Editor (`BubbleWindow.kt`, `PasteTextEditContentView.kt`, `PasteHtmlEditContentView.kt`,
//! `TextEditHistory.kt`).

use crosspaste_ui_core::layout_metrics as core_metrics;
use crosspaste_ui_core::{PasteEditOutcome, PasteEditSession, UiError};

use crate::color::ArgbColor;
use crate::layout_metrics::WindowBounds;

/// Exact window title matching Kotlin `DesktopAppWindowManager.bubbleWindowTitle`.
pub const BUBBLE_WINDOW_TITLE: &str = core_metrics::BUBBLE_WINDOW_TITLE;

/// Bubble body dimensions (`DesktopAppSize.kt`: `480 × 360 dp`).
pub const BUBBLE_BODY_WIDTH: i32 = core_metrics::BUBBLE_BODY_WIDTH as i32;
pub const BUBBLE_BODY_HEIGHT: i32 = core_metrics::BUBBLE_BODY_HEIGHT as i32;

/// Corner radius (`12 dp`) and bottom triangular tail (`24 × 12 dp`).
pub const BUBBLE_CORNER_RADIUS: f64 = core_metrics::BUBBLE_CORNER_RADIUS;
pub const BUBBLE_TAIL_WIDTH: f64 = core_metrics::BUBBLE_TAIL_WIDTH;
pub const BUBBLE_TAIL_HEIGHT: i32 = core_metrics::BUBBLE_TAIL_HEIGHT as i32;

/// Total bubble window height including the bottom tail (`360 + 12 = 372 px`).
pub const BUBBLE_WINDOW_HEIGHT: i32 = core_metrics::BUBBLE_WINDOW_HEIGHT as i32;

/// Gap above the Search Window cards (`4 dp`, matching `BubbleWindow.kt`).
pub const BUBBLE_GAP: i32 = core_metrics::BUBBLE_GAP_ABOVE_CARDS as i32;

/// Half-cycle duration of the attention outline flash (`90 ms`, repeated twice).
pub const ATTENTION_FLASH_MS: u64 = core_metrics::BUBBLE_ATTENTION_FLASH_MS;

/// Rich-text undo snapshot debounce (`300 ms`, matching `PasteHtmlEditContentView.kt`).
pub const HTML_UNDO_DEBOUNCE_MS: u64 = 300;

/// Delay before auto-hiding when the edited card scrolls out of view (`100 ms`).
pub const SCROLL_OUT_HIDE_DELAY_MS: u64 = 100;

/// Maximum undo/redo snapshots retained (`MAX_HISTORY_SIZE = 50`).
pub const MAX_EDIT_HISTORY_SIZE: usize = core_metrics::BUBBLE_MAX_EDIT_HISTORY_SIZE;

/// Computes the bubble window's X coordinate in screen coordinates, matching Kotlin
/// `bubblePositionX(searchX, searchWidth, bubbleWidth, itemCenterX)`.
pub fn bubble_position_x(
    search_x: i32,
    search_width: i32,
    bubble_width: i32,
    item_center_x: Option<i32>,
) -> i32 {
    core_metrics::bubble_position_x(
        f64::from(search_x),
        f64::from(search_width),
        f64::from(bubble_width),
        item_center_x.map(f64::from),
    )
    .round() as i32
}

/// Computes the normalized tail center fraction (`0.1..=0.9`, default `0.5`) so the tail continues
/// pointing at the target card even when the bubble is clamped to a screen edge.
pub fn bubble_tail_center_fraction(
    search_x: i32,
    item_center_x: Option<i32>,
    bubble_x: i32,
    bubble_width: i32,
) -> f64 {
    core_metrics::bubble_tail_center_fraction(
        f64::from(search_x),
        f64::from(bubble_x),
        f64::from(bubble_width),
        item_center_x.map(f64::from),
    )
}

/// Computes the exact pixel center X of the bubble tail inside `[0, width]`, clamped so the tail
/// never overlaps the bottom rounded corners (`BubbleShape.createOutline`).
pub fn bubble_tail_clamped_center_x(
    width: f64,
    corner_radius: f64,
    tail_width: f64,
    tail_center_fraction: f64,
) -> f64 {
    core_metrics::bubble_tail_clamped_center_x(
        width,
        corner_radius,
        tail_width,
        tail_center_fraction,
    )
}

/// Computes the bubble window bounds above `search_bounds` and the corresponding tail fraction,
/// matching Kotlin `BubbleWindow.computeBubblePosition`.
///
/// When `usable_top` is provided, the bubble's top edge is clamped so it never rises off-screen
/// on short displays.
pub fn bubble_window_bounds(
    search_bounds: WindowBounds,
    top_bar_height: i32,
    item_center_x: Option<i32>,
    usable_top: Option<i32>,
) -> (WindowBounds, f64) {
    let placed = core_metrics::bubble_placement_y_down(
        core_metrics::LayoutRect::new(
            f64::from(search_bounds.x),
            f64::from(search_bounds.y),
            f64::from(search_bounds.width),
            f64::from(search_bounds.height),
        ),
        f64::from(BUBBLE_BODY_WIDTH),
        f64::from(BUBBLE_WINDOW_HEIGHT),
        f64::from(top_bar_height),
        f64::from(BUBBLE_GAP),
        item_center_x.map(f64::from),
        None,
    );
    let raw_y = placed.rect.y.round() as i32;
    let y = match usable_top {
        Some(min_y) => raw_y.max(min_y),
        None => raw_y,
    };
    (
        WindowBounds {
            x: placed.rect.x.round() as i32,
            y,
            width: BUBBLE_BODY_WIDTH,
            height: BUBBLE_WINDOW_HEIGHT,
        },
        placed.tail_center_fraction,
    )
}

/// Layer-shell vertical anchor and margins for the Bubble Editor on Wayland (`exclusive_zone = 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubbleLayerPlacement {
    /// Anchored to `Edge::Bottom | Edge::Left`, tracking the bottom-docked Search Window (both
    /// shift upward together above any bottom panel/status bar).
    BottomLeft {
        left_margin: i32,
        bottom_margin: i32,
    },
    /// Anchored to `Edge::Top | Edge::Left` when the bubble would rise above the top of the
    /// compositor's usable area (accounting for bottom/top exclusive zones), pinning it flush
    /// with the usable top edge so top text and controls are never clipped.
    TopLeft { left_margin: i32, top_margin: i32 },
}

/// Computes the Wayland layer-shell anchor and margins for the Bubble Editor against the
/// compositor's non-exclusive `usable_height` (output height minus top/bottom exclusive panels).
pub fn bubble_layer_placement(
    search_bounds: WindowBounds,
    top_bar_height: i32,
    item_center_x: Option<i32>,
    usable_height: i32,
) -> BubbleLayerPlacement {
    let x = bubble_position_x(
        search_bounds.x,
        search_bounds.width,
        BUBBLE_BODY_WIDTH,
        item_center_x,
    );
    let left_margin = (x - search_bounds.x).max(0);
    let desired_bottom_margin = (search_bounds.height - top_bar_height + BUBBLE_GAP).max(0);
    if desired_bottom_margin + BUBBLE_WINDOW_HEIGHT <= usable_height {
        BubbleLayerPlacement::BottomLeft {
            left_margin,
            bottom_margin: desired_bottom_margin,
        }
    } else {
        BubbleLayerPlacement::TopLeft {
            left_margin,
            top_margin: 0,
        }
    }
}

/// Resolves the effective HTML editor canvas background and readable default text color,
/// matching Kotlin `PasteHtmlEditContentView.kt`.
pub fn resolve_html_editor_colors(
    html_bg_argb: Option<i32>,
    scheme_bg: ArgbColor,
    scheme_on_bg: ArgbColor,
    is_theme_dark: bool,
) -> (ArgbColor, ArgbColor) {
    let resolved = core_metrics::resolve_html_editor_colors(
        html_bg_argb,
        scheme_bg.to_u32(),
        scheme_bg.to_u32(),
        scheme_on_bg.to_u32(),
        is_theme_dark,
        true,
        true,
    );
    (
        ArgbColor::from_u32(resolved.background_argb),
        ArgbColor::from_u32(resolved.default_text_argb),
    )
}

/// Bounded undo/redo history stack (`MAX_EDIT_HISTORY_SIZE = 50`), matching Kotlin
/// `TextEditHistory.kt` and `PasteHtmlEditContentView.kt`.
#[derive(Debug, Clone)]
pub struct EditHistory<T> {
    entries: Vec<T>,
    index: usize,
    max_size: usize,
}

impl<T: Clone + PartialEq> EditHistory<T> {
    pub fn new(initial: T) -> Self {
        Self::with_capacity(initial, MAX_EDIT_HISTORY_SIZE)
    }

    pub fn with_capacity(initial: T, max_size: usize) -> Self {
        Self {
            entries: vec![initial],
            index: 0,
            max_size: max_size.max(1),
        }
    }

    pub fn current(&self) -> &T {
        &self.entries[self.index]
    }

    pub fn can_undo(&self) -> bool {
        self.index > 0
    }

    pub fn can_redo(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    /// Pushes a new snapshot if it differs from the current entry, discarding any redo tail and
    /// enforcing the bounded capacity. Returns `true` when recorded.
    pub fn push(&mut self, next: T) -> bool {
        if self.entries[self.index] == next {
            return false;
        }
        self.entries.truncate(self.index + 1);
        self.entries.push(next);
        if self.entries.len() > self.max_size {
            let overflow = self.entries.len() - self.max_size;
            self.entries.drain(0..overflow);
        }
        self.index = self.entries.len() - 1;
        true
    }

    /// Steps backward one entry, returning the restored snapshot if undo was possible.
    pub fn undo(&mut self) -> Option<&T> {
        if !self.can_undo() {
            return None;
        }
        self.index -= 1;
        Some(&self.entries[self.index])
    }

    /// Steps forward one entry, returning the restored snapshot if redo was possible.
    pub fn redo(&mut self) -> Option<&T> {
        if !self.can_redo() {
            return None;
        }
        self.index += 1;
        Some(&self.entries[self.index])
    }

    /// Resets the history to a single clean baseline entry (e.g. after a successful save).
    pub fn reset(&mut self, baseline: T) {
        self.entries.clear();
        self.entries.push(baseline);
        self.index = 0;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Evaluates whether a plain-text edit has saveable changes, matching Kotlin
/// `PasteTextEditContentView.kt`: `history.text != originalText && history.text.isNotEmpty()`.
pub fn text_edit_has_changes(original: &str, current: &str) -> bool {
    current != original && !current.is_empty()
}

/// Which inline formatting flag a rich-text toolbar button toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RichTextFormatToggle {
    Bold,
    Italic,
    Underline,
    Strikethrough,
}

/// Classification of a completed Bubble Editor save attempt after stale-dialog filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BubbleSaveCompletion {
    /// Result belonged to a previously closed or superseded editor session and was ignored.
    Stale,
    /// Save persisted cleanly; caller may close the editor and show success feedback.
    Updated,
    /// Optimistic-concurrency conflict (`PasteEditOutcome::Conflict`).
    Conflict,
    /// Item is no longer editable (`PasteEditOutcome::NotEditable`).
    NotEditable,
    /// Content failed validation (`PasteEditOutcome::InvalidContent`).
    InvalidContent(String),
    /// Host or transport error.
    Error(String),
}

/// GTK-free presentation store coordinating the Bubble Editor (`CrossPaste Editor`) edit session
/// lifecycle, monotonic dialog IDs, in-flight save locking, and stale-completion rejection.
///
/// Canonical L2 store matching macOS `BubbleEditorStore.swift` and Windows `BubbleEditorStore.cs`.
#[derive(Debug, Default)]
pub struct BubbleEditorStore {
    next_dialog_id: u64,
    active_dialog_id: Option<u64>,
    active_paste_id: Option<i64>,
    session: Option<PasteEditSession>,
    is_saving: bool,
}

impl BubbleEditorStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates a new monotonic dialog/session ID (shared with detail dialogs that reuse the
    /// same edit-save callback pipeline).
    pub fn allocate_dialog_id(&mut self) -> u64 {
        self.next_dialog_id = self.next_dialog_id.wrapping_add(1);
        self.next_dialog_id
    }

    /// Starts a new active Bubble Editor session for `session`, returning its assigned `dialog_id`.
    pub fn open_session(&mut self, session: PasteEditSession) -> u64 {
        let dialog_id = self.allocate_dialog_id();
        self.active_dialog_id = Some(dialog_id);
        self.active_paste_id = Some(session.paste_id);
        self.session = Some(session);
        self.is_saving = false;
        dialog_id
    }

    pub fn is_open(&self) -> bool {
        self.active_dialog_id.is_some()
    }

    pub fn active_dialog_id(&self) -> Option<u64> {
        self.active_dialog_id
    }

    pub fn active_paste_id(&self) -> Option<i64> {
        self.active_paste_id
    }

    pub fn session(&self) -> Option<&PasteEditSession> {
        self.session.as_ref()
    }

    pub fn is_saving(&self) -> bool {
        self.is_saving
    }

    /// Marks a save in flight if `dialog_id` matches the active session and no save is running.
    /// Returns `true` if the save is permitted to proceed.
    pub fn begin_save(&mut self, dialog_id: u64) -> bool {
        if self.active_dialog_id != Some(dialog_id) || self.is_saving {
            return false;
        }
        self.is_saving = true;
        true
    }

    /// Completes a save attempt for `dialog_id`.
    ///
    /// If `dialog_id` matches the active Bubble Editor session, resets `is_saving` and returns
    /// the classified [`BubbleSaveCompletion`]. For non-bubble dialogs (e.g. detail dialog saves
    /// using an allocated `dialog_id`), `classify_edit_outcome` can be used directly or this
    /// method returns `Stale` when a different bubble session is active.
    pub fn complete_save(
        &mut self,
        dialog_id: u64,
        result: Result<PasteEditOutcome, UiError>,
    ) -> BubbleSaveCompletion {
        if self.active_dialog_id != Some(dialog_id) {
            return BubbleSaveCompletion::Stale;
        }
        self.is_saving = false;
        let completion = Self::classify_outcome(result);
        if completion == BubbleSaveCompletion::Updated {
            self.close();
        }
        completion
    }

    /// Classifies an edit persistence result independent of active Bubble Editor session ownership.
    pub fn classify_outcome(result: Result<PasteEditOutcome, UiError>) -> BubbleSaveCompletion {
        match result {
            Ok(PasteEditOutcome::Updated) => BubbleSaveCompletion::Updated,
            Ok(PasteEditOutcome::Conflict) => BubbleSaveCompletion::Conflict,
            Ok(PasteEditOutcome::NotEditable) => BubbleSaveCompletion::NotEditable,
            Ok(PasteEditOutcome::InvalidContent { reason }) => {
                BubbleSaveCompletion::InvalidContent(reason)
            }
            Err(err) => BubbleSaveCompletion::Error(err.to_string()),
        }
    }

    /// Closes the active session only if `dialog_id` matches.
    pub fn close_if_matches(&mut self, dialog_id: u64) -> bool {
        if self.active_dialog_id == Some(dialog_id) {
            self.close();
            true
        } else {
            false
        }
    }

    /// Ends the active Bubble Editor session and clears transient edit state.
    pub fn close(&mut self) {
        self.active_dialog_id = None;
        self.active_paste_id = None;
        self.session = None;
        self.is_saving = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubble_position_centers_above_card_and_clamps_to_search_edges() {
        // Centered card on 1920px wide search window
        assert_eq!(bubble_position_x(0, 1920, 480, Some(960)), 720);
        // Far-left card clamps to search_x
        assert_eq!(bubble_position_x(100, 1920, 480, Some(60)), 100);
        // Far-right card clamps to search_x + search_width - bubble_width
        assert_eq!(bubble_position_x(0, 1920, 480, Some(1850)), 1440);
        // Oversized bubble left-aligns without panicking
        assert_eq!(bubble_position_x(50, 300, 480, Some(150)), 50);
        // Missing card centers horizontally
        assert_eq!(bubble_position_x(0, 1000, 480, None), 260);
    }

    #[test]
    fn bubble_tail_tracks_clamped_card_and_stays_inside_rounded_corners() {
        // Left-clamped bubble with card near left edge
        let frac = bubble_tail_center_fraction(0, Some(96), 0, 480);
        assert!((frac - 0.2).abs() < 1e-6);
        // Extreme left edge clamps to 0.1
        assert!((bubble_tail_center_fraction(0, Some(5), 0, 480) - 0.1).abs() < 1e-6);
        // Extreme right edge clamps to 0.9
        assert!((bubble_tail_center_fraction(0, Some(1915), 1440, 480) - 0.9).abs() < 1e-6);
        // Clamped pixel center respects corner_radius + tail_width / 2
        let min_cx = bubble_tail_clamped_center_x(480.0, 12.0, 24.0, 0.0);
        assert!((min_cx - 24.0).abs() < 1e-6);
        let max_cx = bubble_tail_clamped_center_x(480.0, 12.0, 24.0, 1.0);
        assert!((max_cx - 456.0).abs() < 1e-6);
    }

    #[test]
    fn bubble_bounds_place_bubble_above_search_cards() {
        let search = WindowBounds {
            x: 0,
            y: 748,
            width: 1920,
            height: 332,
        };
        let (bounds, frac) = bubble_window_bounds(search, 64, Some(960), Some(0));
        assert_eq!(bounds.x, 720);
        // 748 - 372 - 4 + 64 = 436
        assert_eq!(bounds.y, 436);
        assert_eq!(bounds.width, 480);
        assert_eq!(bounds.height, 372);
        assert!((frac - 0.5).abs() < 1e-6);
        // Unclamped tall screen: bottom margin equals search_height - top_bar + gap = 332 - 64 + 4 = 272
        assert_eq!(
            bubble_layer_placement(search, 64, Some(960), 1080),
            BubbleLayerPlacement::BottomLeft {
                left_margin: 720,
                bottom_margin: 272,
            }
        );
        // Same tall screen with a 44 px bottom panel (usable height = 1036) still fits cleanly
        assert_eq!(
            bubble_layer_placement(search, 64, Some(960), 1036),
            BubbleLayerPlacement::BottomLeft {
                left_margin: 720,
                bottom_margin: 272,
            }
        );
    }

    #[test]
    fn bubble_layer_placement_clamps_to_top_on_short_displays_with_and_without_status_bar() {
        // 800x600 display with a 420 px tall Search Window:
        // desired_bottom_margin = 420 - 64 + 4 = 360; 360 + 372 = 732 > 600 and > 560.
        let search = WindowBounds {
            x: 0,
            y: 180,
            width: 800,
            height: 420,
        };
        // Without bottom status bar (usable_height = 600): pins flush to usable top (y = 0).
        assert_eq!(
            bubble_layer_placement(search, 64, Some(400), 600),
            BubbleLayerPlacement::TopLeft {
                left_margin: 160,
                top_margin: 0,
            }
        );
        // With 40 px bottom status bar (usable_height = 560): still pins flush to usable top (y = 0, never -40).
        assert_eq!(
            bubble_layer_placement(search, 64, Some(400), 560),
            BubbleLayerPlacement::TopLeft {
                left_margin: 160,
                top_margin: 0,
            }
        );

        // Boundary case: 800x600 display with 260 px Search Window (desired_bottom = 200,
        // 200 + 372 = 572 <= 600 fits without a bar, but > 560 with a 40 px bottom bar).
        let short_search = WindowBounds {
            x: 0,
            y: 340,
            width: 800,
            height: 260,
        };
        assert_eq!(
            bubble_layer_placement(short_search, 64, Some(400), 600),
            BubbleLayerPlacement::BottomLeft {
                left_margin: 160,
                bottom_margin: 200,
            }
        );
        assert_eq!(
            bubble_layer_placement(short_search, 64, Some(400), 560),
            BubbleLayerPlacement::TopLeft {
                left_margin: 160,
                top_margin: 0,
            }
        );

        // Secondary display offset vertically at (1920, 200) with 48 px panel on 1280x720 (usable = 672):
        let offset_search = WindowBounds {
            x: 1920,
            y: 520,
            width: 1280,
            height: 400,
        };
        assert_eq!(
            bubble_layer_placement(offset_search, 64, Some(640), 672),
            BubbleLayerPlacement::TopLeft {
                left_margin: 400,
                top_margin: 0,
            }
        );
    }

    #[test]
    fn edit_history_supports_undo_redo_and_bounds_to_50_entries() {
        let mut h = EditHistory::new("a".to_owned());
        assert!(!h.can_undo());
        assert!(!h.can_redo());
        assert!(!h.push("a".to_owned()));
        assert!(h.push("ab".to_owned()));
        assert!(h.push("abc".to_owned()));
        assert!(h.can_undo());
        assert_eq!(h.undo().map(String::as_str), Some("ab"));
        assert!(h.can_redo());
        // Branching drops redo tail
        assert!(h.push("ax".to_owned()));
        assert!(!h.can_redo());
        assert_eq!(h.current(), "ax");

        for i in 0..80 {
            h.push(format!("v{i}"));
        }
        assert_eq!(h.len(), MAX_EDIT_HISTORY_SIZE);
        assert_eq!(h.current(), "v79");
    }

    #[test]
    fn text_edit_has_changes_rejects_unchanged_and_empty() {
        assert!(!text_edit_has_changes("hello", "hello"));
        assert!(!text_edit_has_changes("hello", ""));
        assert!(text_edit_has_changes("hello", "hello!"));
    }

    #[test]
    fn html_editor_colors_invert_when_html_background_contrasts_theme() {
        let light_bg = ArgbColor::WHITE;
        let light_fg = ArgbColor::BLACK;
        // Dark HTML background inside light theme -> uses light text (scheme_bg)
        let (eff_bg, text) =
            resolve_html_editor_colors(Some(0xFF1E_1E1Eu32 as i32), light_bg, light_fg, false);
        assert_eq!(eff_bg, ArgbColor::from_u32(0xFF1E_1E1E));
        assert_eq!(text, light_bg);
        // Transparent HTML background -> falls back to theme background & on_background
        let (eff_bg2, text2) = resolve_html_editor_colors(Some(0), light_bg, light_fg, false);
        assert_eq!(eff_bg2, light_bg);
        assert_eq!(text2, light_fg);
    }

    #[test]
    fn bubble_editor_store_guards_sessions_saves_and_stale_completions() {
        use crosspaste_ui_core::PasteKind;

        let make_session = |paste_id: i64| PasteEditSession {
            paste_id,
            kind: PasteKind::Text,
            original_content_hash: format!("hash-{paste_id}"),
            text: Some("hello".into()),
            rich_document: None,
            html_background_argb: None,
        };

        let mut store = BubbleEditorStore::new();
        assert!(!store.is_open());

        let d1 = store.open_session(make_session(10));
        assert!(store.is_open());
        assert_eq!(store.active_dialog_id(), Some(d1));
        assert_eq!(store.active_paste_id(), Some(10));

        // Only one save at a time per active session.
        assert!(store.begin_save(d1));
        assert!(!store.begin_save(d1));
        assert!(!store.begin_save(d1 + 99));

        // Opening a new session supersedes the old one; stale completion from d1 is rejected.
        let d2 = store.open_session(make_session(20));
        assert_ne!(d1, d2);
        assert_eq!(
            store.complete_save(d1, Ok(PasteEditOutcome::Updated)),
            BubbleSaveCompletion::Stale
        );
        assert!(store.is_open());
        assert_eq!(store.active_dialog_id(), Some(d2));

        // Conflict keeps session open but clears is_saving.
        assert!(store.begin_save(d2));
        assert_eq!(
            store.complete_save(d2, Ok(PasteEditOutcome::Conflict)),
            BubbleSaveCompletion::Conflict
        );
        assert!(store.is_open());
        assert!(!store.is_saving());

        // Successful save closes the active session.
        assert!(store.begin_save(d2));
        assert_eq!(
            store.complete_save(d2, Ok(PasteEditOutcome::Updated)),
            BubbleSaveCompletion::Updated
        );
        assert!(!store.is_open());
    }
}
