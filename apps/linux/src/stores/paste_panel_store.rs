//! Pure-logic geometry, fullscreen stack predicate, menu layout, row formatting, repeat-press
//! guard, and state store for the Linux Floating Paste Panel & Edge Button.
//!
//! 1:1 port of Kotlin `DesktopAppSize.kt`, `PastePanelButtonWindow.kt`, `PastePanelWindow.kt`,
//! `PastePanelMenuWindow.kt`, `PastePanelContent.kt`, and `FullscreenStack.kt`.

use std::time::{Duration, Instant};

use crosspaste_ui_core::layout_metrics as core_metrics;
use crosspaste_ui_core::{PasteCardViewModel, PastePanelButtonSize, UiError};

use crate::layout_metrics::WindowBounds;
use crate::stores::history::{
    HistoryHost, HistoryStore, LoadMoreAction, TailFetchRequest, TailFetchResult,
};

/// Exact window titles matching Kotlin `DesktopAppWindowManager.kt`.
pub const BUTTON_WINDOW_TITLE: &str = core_metrics::PASTE_PANEL_BUTTON_WINDOW_TITLE;
pub const PANEL_WINDOW_TITLE: &str = core_metrics::PASTE_PANEL_WINDOW_TITLE;
pub const MENU_WINDOW_TITLE: &str = "CrossPaste Paste Panel Menu";

/// Quick Paste Panel geometry (`DesktopAppSize.kt`).
pub const PANEL_WIDTH: i32 = core_metrics::PASTE_PANEL_WIDTH as i32;
pub const PANEL_HEIGHT: i32 = core_metrics::PASTE_PANEL_HEIGHT as i32;
pub const PANEL_ROW_HEIGHT: i32 = core_metrics::PASTE_PANEL_ROW_HEIGHT as i32;
pub const PANEL_GAP: i32 = core_metrics::PASTE_PANEL_GAP as i32;
pub const EDGE_INSET: i32 = core_metrics::PASTE_PANEL_EDGE_INSET as i32;

/// Floating edge button dimensions and visuals (`PastePanelButtonContent.kt`).
pub const BUTTON_SIZE_NORMAL: i32 = core_metrics::PASTE_PANEL_NORMAL_BUTTON_SIZE as i32;
pub const BUTTON_SIZE_SMALL: i32 = core_metrics::PASTE_PANEL_SMALL_BUTTON_SIZE as i32;
pub const BUTTON_IDLE_ALPHA: f64 = core_metrics::PASTE_PANEL_BUTTON_IDLE_ALPHA;
pub const BUTTON_GLYPH_FRACTION: f64 = core_metrics::PASTE_PANEL_BUTTON_GLYPH_FRACTION;
pub const BUTTON_DRAG_SLOP_PX: f64 = core_metrics::PASTE_PANEL_BUTTON_DRAG_THRESHOLD;
pub const LINUX_HOVER_HOLD_MS: u64 = 800;

/// Context menu window gap (`PastePanelMenuWindow.kt`).
pub const MENU_GAP: i32 = 4;

/// CrossPaste brand vertical gradient stops (`CrossPasteBrand.kt`).
pub const BRAND_GRADIENT_TOP_RGB: (f64, f64, f64) = (
    0x35 as f64 / 255.0,
    0x88 as f64 / 255.0,
    0xFC as f64 / 255.0,
);
pub const BRAND_GRADIENT_MID_RGB: (f64, f64, f64) = (
    0x17 as f64 / 255.0,
    0x58 as f64 / 255.0,
    0xFE as f64 / 255.0,
);
pub const BRAND_GRADIENT_BOTTOM_RGB: (f64, f64, f64) = (
    0x08 as f64 / 255.0,
    0x42 as f64 / 255.0,
    0xFC as f64 / 255.0,
);

/// Pagination and timing constants (`PastePanelViewModel.kt`, `PastePanelContent.kt`).
pub const PASTE_PANEL_PAGE_SIZE: u32 = core_metrics::PASTE_PANEL_PAGE_SIZE;
pub const PASTE_PANEL_LOAD_MORE_THRESHOLD: usize =
    core_metrics::PASTE_PANEL_LOAD_MORE_THRESHOLD as usize;
pub const REPEAT_PRESS_GUARD_MS: u64 = core_metrics::PASTE_PANEL_REPEAT_PRESS_GUARD_MS;
pub const FULLSCREEN_POLL_INTERVAL_MS: u64 = core_metrics::PASTE_PANEL_FULLSCREEN_POLL_INTERVAL_MS;
pub const SCROLLBAR_LINGER_MS: u64 = core_metrics::PASTE_PANEL_SCROLLBAR_LINGER_MS;

fn to_layout_rect(bounds: WindowBounds) -> core_metrics::LayoutRect {
    core_metrics::LayoutRect::new(
        f64::from(bounds.x),
        f64::from(bounds.y),
        f64::from(bounds.width),
        f64::from(bounds.height),
    )
}

fn from_layout_rect(rect: core_metrics::LayoutRect) -> WindowBounds {
    WindowBounds {
        x: rect.x.round() as i32,
        y: rect.y.round() as i32,
        width: rect.width.round() as i32,
        height: rect.height.round() as i32,
    }
}

/// Maps [`PastePanelButtonSize`] to logical pixels (`48` or `36`).
pub const fn button_size_px(size: PastePanelButtonSize) -> i32 {
    core_metrics::paste_panel_button_size(size) as i32
}

/// Computes the initial button bounds docked to the right edge of `usable`, vertically centered
/// (`DesktopAppSize.getPastePanelButtonWindowState`).
pub fn default_button_bounds(usable: WindowBounds, size: i32) -> WindowBounds {
    from_layout_rect(core_metrics::paste_panel_default_button_rect(
        to_layout_rect(usable),
        f64::from(size),
        f64::from(EDGE_INSET),
        true,
    ))
}

/// Resizes the floating button while keeping its top-left corner anchored
/// (`DesktopAppWindowManager.resizePastePanelButton`).
pub fn resized_button_bounds(current: WindowBounds, new_size: i32) -> WindowBounds {
    from_layout_rect(core_metrics::paste_panel_resized_button_rect(
        to_layout_rect(current),
        f64::from(new_size),
        false,
    ))
}

/// Computes the Quick Paste Panel bounds beside `button`, placing it to the left when it fits
/// inside `usable`, otherwise to the right; top-aligned with `button` and clamped to `usable`.
///
/// 1:1 port of Kotlin `pastePanelPositionBeside`.
pub fn panel_bounds_beside(button: WindowBounds, usable: WindowBounds) -> WindowBounds {
    from_layout_rect(core_metrics::paste_panel_rect_beside(
        to_layout_rect(button),
        to_layout_rect(usable),
        f64::from(PANEL_WIDTH),
        f64::from(PANEL_HEIGHT),
        f64::from(PANEL_GAP),
        false,
    ))
}

/// Computes the Linux context menu window position beside `anchor`, placing it to the right
/// when it fits inside `usable`, otherwise to the left; top-aligned and clamped vertically.
///
/// 1:1 port of Kotlin `pastePanelMenuPositionBeside`.
pub fn menu_position_beside(
    anchor: WindowBounds,
    menu_width: i32,
    menu_height: i32,
    usable: WindowBounds,
    gap: i32,
) -> (i32, i32) {
    let right_of_button = anchor.x + anchor.width + gap;
    let left_of_button = anchor.x - gap - menu_width;
    let screen_right = usable.x + usable.width;
    let screen_bottom = usable.y + usable.height;

    let x = if right_of_button + menu_width <= screen_right {
        right_of_button
    } else if left_of_button >= usable.x {
        left_of_button
    } else {
        let max_x = usable.x.max(screen_right - menu_width);
        right_of_button.clamp(usable.x, max_x)
    };

    let max_y = usable.y.max(screen_bottom - menu_height);
    let y = anchor.y.clamp(usable.y, max_y);

    (x, y)
}

/// Returns `true` when the center of `bounds` falls inside any monitor in `displays`,
/// matching Kotlin `DesktopAppSize.isOnAnyDisplay`.
pub fn is_bounds_on_any_display(bounds: WindowBounds, displays: &[WindowBounds]) -> bool {
    let rects: Vec<core_metrics::LayoutRect> =
        displays.iter().copied().map(to_layout_rect).collect();
    core_metrics::is_rect_center_on_any_display(to_layout_rect(bounds), &rects)
}

/// A window overlapping the floating button's display, walked from front to back
/// (`FullscreenStack.kt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackedWindow {
    pub fullscreen: bool,
    pub ordinary: bool,
}

/// Returns `true` when a fullscreen window is on top on the button's display, looking past
/// always-on-top overlays and transient popups while stopping at any ordinary window in front
/// (`FullscreenStack.kt:isFullscreenOnTop`).
pub fn is_fullscreen_on_top(windows: &[StackedWindow]) -> bool {
    let entries: Vec<core_metrics::StackedWindowEntry> = windows
        .iter()
        .map(|w| core_metrics::StackedWindowEntry {
            is_fullscreen: w.fullscreen,
            is_ordinary: w.ordinary,
        })
        .collect();
    core_metrics::is_fullscreen_window_on_top(&entries)
}

/// Formats the single-line row title in the Quick Paste Panel (`PastePanelContent.kt`).
pub fn format_paste_panel_row_title(
    card: &PasteCardViewModel,
    localized_type_name: &str,
) -> String {
    core_metrics::format_paste_panel_row_title(
        card.title.as_deref(),
        &card.preview,
        card.is_loading,
        localized_type_name,
    )
}

/// Collapses runs of ASCII/Unicode whitespace into single spaces and trims both ends.
pub fn collapse_whitespace(input: &str) -> String {
    core_metrics::collapse_whitespace(input)
}

/// Ordered items in the floating button's right-click context menu (`PastePanelButtonWindow.kt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PastePanelButtonMenuEntry {
    ShowMain,
    Settings,
    ShortcutKeys,
    Separator,
    HidePastePanelButton,
    Quit,
}

impl PastePanelButtonMenuEntry {
    pub const ORDERED: &'static [Self] = &[
        Self::ShowMain,
        Self::Settings,
        Self::ShortcutKeys,
        Self::Separator,
        Self::HidePastePanelButton,
        Self::Separator,
        Self::Quit,
    ];

    pub const fn localization_key(self) -> Option<&'static str> {
        match self {
            Self::ShowMain => Some("show_main"),
            Self::Settings => Some("settings"),
            Self::ShortcutKeys => Some("shortcut_keys"),
            Self::Separator => None,
            Self::HidePastePanelButton => Some("hide_paste_panel_button"),
            Self::Quit => Some("quit"),
        }
    }
}

/// Guards against accidental duplicate pastes when the user clicks the same item rapidly
/// (`PastePanelViewModel.kt`, 500 ms window).
#[derive(Debug, Default)]
pub struct RepeatPressGuard {
    last: Option<(i64, Instant)>,
}

impl RepeatPressGuard {
    pub fn new() -> Self {
        Self { last: None }
    }

    /// Returns `true` if `paste_id` should be dispatched now, or `false` if suppressed as a
    /// duplicate press within [`REPEAT_PRESS_GUARD_MS`].
    pub fn allow(&mut self, paste_id: i64, now: Instant) -> bool {
        let guard_window = Duration::from_millis(REPEAT_PRESS_GUARD_MS);
        if let Some((prev_id, prev_time)) = self.last
            && prev_id == paste_id
            && now.saturating_duration_since(prev_time) < guard_window
        {
            return false;
        }
        self.last = Some((paste_id, now));
        true
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// GTK-free presentation store for the Floating Edge Button and Quick Paste Panel.
///
/// Canonical L2 store matching macOS `PastePanelStore.swift` and Windows `PastePanelStore.cs`.
/// Owns live history pagination (via [`HistoryStore`]), the 500 ms [`RepeatPressGuard`],
/// settings-driven visibility/size state, and fullscreen suppression flags without depending on
/// GTK4 widgets.
pub struct PastePanelStore {
    history: HistoryStore,
    tail_session_epoch: u64,
    repeat_guard: RepeatPressGuard,
    button_enabled: bool,
    button_size: PastePanelButtonSize,
    fullscreen_suppressed: bool,
    fullscreen_override_revealed: bool,
    panel_open: bool,
}

impl Default for PastePanelStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PastePanelStore {
    pub fn new() -> Self {
        Self {
            history: HistoryStore::new(PASTE_PANEL_PAGE_SIZE),
            tail_session_epoch: 0,
            repeat_guard: RepeatPressGuard::new(),
            button_enabled: false,
            button_size: PastePanelButtonSize::Normal,
            fullscreen_suppressed: false,
            fullscreen_override_revealed: false,
            panel_open: false,
        }
    }

    pub fn attach<W>(&mut self, host: &dyn HistoryHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.history.attach(host, schedule_wakeup)
    }

    pub fn reset_for_window_open(&mut self) {
        self.history.reset_for_window_open();
    }

    pub fn detach(&mut self) {
        self.history.detach();
    }

    /// Cancels the live history subscription and releases all cached paste-panel history items
    /// and pagination buffers when the Quick Paste Panel hides, while advancing the monotonic
    /// panel session epoch so in-flight tail fetches from a prior session can never collide with
    /// requests issued after reopening the panel.
    pub fn detach_and_clear(&mut self) {
        self.history.detach();
        self.tail_session_epoch = self.tail_session_epoch.wrapping_add(1) & 0xFFFF_FFFF;
        self.history = HistoryStore::new(PASTE_PANEL_PAGE_SIZE);
    }

    fn tag_tail_request(&self, mut req: TailFetchRequest) -> TailFetchRequest {
        req.request_id = (self.tail_session_epoch << 32) | (req.request_id & 0xFFFF_FFFF);
        req
    }

    pub fn drain_mailbox(&mut self) -> bool {
        self.history.drain_mailbox()
    }

    pub fn take_tail_fetch_request(&mut self) -> Option<TailFetchRequest> {
        self.history
            .take_tail_fetch_request()
            .map(|req| self.tag_tail_request(req))
    }

    pub fn request_load_more(&mut self) -> LoadMoreAction {
        match self.history.request_load_more() {
            LoadMoreAction::FetchTail(req) => LoadMoreAction::FetchTail(self.tag_tail_request(req)),
            other => other,
        }
    }

    pub fn apply_tail_fetch(
        &mut self,
        request_id: u64,
        result: Result<TailFetchResult, UiError>,
        generation: u64,
    ) -> bool {
        if (request_id >> 32) != self.tail_session_epoch {
            return false;
        }
        let inner_request_id = request_id & 0xFFFF_FFFF;
        self.history
            .apply_tail_fetch(inner_request_id, result, generation)
    }

    pub fn items(&self) -> &[PasteCardViewModel] {
        self.history.items()
    }

    pub fn has_more(&self) -> bool {
        self.history.has_more()
    }

    pub fn is_loading(&self) -> bool {
        self.history.is_loading()
    }

    pub fn allow_paste(&mut self, paste_id: i64, now: Instant) -> bool {
        self.repeat_guard.allow(paste_id, now)
    }

    pub fn reset_repeat_guard(&mut self) {
        self.repeat_guard.reset();
    }

    pub fn button_enabled(&self) -> bool {
        self.button_enabled
    }

    pub fn set_button_enabled(&mut self, enabled: bool) {
        self.button_enabled = enabled;
    }

    pub fn button_size(&self) -> PastePanelButtonSize {
        self.button_size
    }

    pub fn set_button_size(&mut self, size: PastePanelButtonSize) {
        self.button_size = size;
    }

    pub fn fullscreen_suppressed(&self) -> bool {
        self.fullscreen_suppressed
    }

    pub fn set_fullscreen_suppressed(&mut self, suppressed: bool) {
        self.fullscreen_suppressed = suppressed;
    }

    pub fn fullscreen_override_revealed(&self) -> bool {
        self.fullscreen_override_revealed
    }

    pub fn set_fullscreen_override_revealed(&mut self, revealed: bool) {
        self.fullscreen_override_revealed = revealed;
    }

    pub fn panel_open(&self) -> bool {
        self.panel_open
    }

    pub fn set_panel_open(&mut self, open: bool) {
        self.panel_open = open;
    }

    /// Returns whether the floating edge button should currently be visible on screen.
    pub fn should_show_button(&self) -> bool {
        self.button_enabled && (!self.fullscreen_suppressed || self.fullscreen_override_revealed)
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_ui_core::PasteKind;

    use super::*;

    fn sample_card(title: Option<&str>, preview: &str, is_loading: bool) -> PasteCardViewModel {
        PasteCardViewModel {
            id: 1,
            created_at_ms: 0,
            kind: PasteKind::Text,
            preview: preview.to_owned(),
            title: title.map(str::to_owned),
            source_app: None,
            source_icon_path: None,
            thumbnail_path: None,
            color_argb: None,
            file_count: None,
            char_count: Some(preview.chars().count() as u32),
            url_title: None,
            url_raw: None,
            primary_file_name: None,
            primary_file_path: None,
            external_folder_name: None,
            is_ref_files: false,
            image_width: None,
            image_height: None,
            rich_background_argb: None,
            rich_preview_html: None,
            rich_preview_rtf: None,
            size_bytes: 0,
            favorite: false,
            is_remote: false,
            is_loading,
            cloud_original_pending: false,
        }
    }

    #[test]
    fn default_button_docks_right_centered_and_resize_anchors_top_left() {
        let usable = WindowBounds {
            x: 0,
            y: 32,
            width: 1920,
            height: 1048,
        };
        let b = default_button_bounds(usable, BUTTON_SIZE_NORMAL);
        assert_eq!(b.x, 1920 - 48 - 16);
        assert_eq!(b.y, 32 + (1048 - 48) / 2);
        assert_eq!(b.width, 48);
        assert_eq!(b.height, 48);

        let small = resized_button_bounds(b, BUTTON_SIZE_SMALL);
        assert_eq!(small.x, b.x);
        assert_eq!(small.y, b.y);
        assert_eq!(small.width, 36);
        assert_eq!(small.height, 36);
    }

    #[test]
    fn panel_opens_left_by_default_and_flips_right_near_left_edge() {
        let usable = WindowBounds {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let right_btn = WindowBounds {
            x: 1856,
            y: 516,
            width: 48,
            height: 48,
        };
        let p_left = panel_bounds_beside(right_btn, usable);
        assert_eq!(p_left.x, 1856 - 16 - 300);
        assert_eq!(p_left.y, 516);
        assert_eq!(p_left.width, 300);
        assert_eq!(p_left.height, 420);

        let left_btn = WindowBounds {
            x: 16,
            y: 900,
            width: 48,
            height: 48,
        };
        let p_right = panel_bounds_beside(left_btn, usable);
        assert_eq!(p_right.x, 16 + 48 + 16);
        // Bottom clamped: 1080 - 420 = 660
        assert_eq!(p_right.y, 660);
    }

    #[test]
    fn menu_prefers_right_and_flips_left_near_right_edge() {
        let usable = WindowBounds {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let left_btn = WindowBounds {
            x: 20,
            y: 100,
            width: 48,
            height: 48,
        };
        assert_eq!(
            menu_position_beside(left_btn, 180, 200, usable, MENU_GAP),
            (72, 100)
        );

        let right_btn = WindowBounds {
            x: 1856,
            y: 950,
            width: 48,
            height: 48,
        };
        assert_eq!(
            menu_position_beside(right_btn, 180, 200, usable, MENU_GAP),
            (1856 - 4 - 180, 880)
        );
    }

    #[test]
    fn fullscreen_stack_looks_past_overlays_and_stops_at_ordinary_windows() {
        let overlay = StackedWindow {
            fullscreen: false,
            ordinary: false,
        };
        let ordinary = StackedWindow {
            fullscreen: false,
            ordinary: true,
        };
        let fullscreen = StackedWindow {
            fullscreen: true,
            ordinary: true,
        };
        assert!(is_fullscreen_on_top(&[overlay, overlay, fullscreen]));
        assert!(!is_fullscreen_on_top(&[overlay, ordinary, fullscreen]));
        assert!(!is_fullscreen_on_top(&[overlay]));
        assert!(!is_fullscreen_on_top(&[]));
    }

    #[test]
    fn row_title_prefers_custom_title_then_collapsed_preview_then_type_name() {
        let c1 = sample_card(Some("  My   Note \n"), "body", false);
        assert_eq!(format_paste_panel_row_title(&c1, "Text"), "My Note");

        let c2 = sample_card(None, "line 1\n\tline   2", false);
        assert_eq!(format_paste_panel_row_title(&c2, "Text"), "line 1 line 2");

        let c3 = sample_card(None, "   ", false);
        assert_eq!(format_paste_panel_row_title(&c3, "Text"), "Text");

        let c4 = sample_card(None, "partial", true);
        assert_eq!(format_paste_panel_row_title(&c4, "Image"), "Image");
    }

    #[test]
    fn repeat_press_guard_suppresses_same_id_within_500ms() {
        let mut guard = RepeatPressGuard::new();
        let t0 = Instant::now();
        assert!(guard.allow(10, t0));
        assert!(!guard.allow(10, t0 + Duration::from_millis(200)));
        assert!(guard.allow(11, t0 + Duration::from_millis(250)));
        assert!(guard.allow(10, t0 + Duration::from_millis(600)));
    }

    #[test]
    fn bounds_on_any_display_checks_center_point() {
        let displays = [
            WindowBounds {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            WindowBounds {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];
        assert!(is_bounds_on_any_display(
            WindowBounds {
                x: 1900,
                y: 100,
                width: 48,
                height: 48
            },
            &displays
        ));
        assert!(!is_bounds_on_any_display(
            WindowBounds {
                x: 4000,
                y: 100,
                width: 48,
                height: 48
            },
            &displays
        ));
    }

    #[test]
    fn paste_panel_store_tracks_button_visibility_and_repeat_guard() {
        let mut store = PastePanelStore::new();
        assert!(!store.should_show_button());

        store.set_button_enabled(true);
        assert!(store.should_show_button());

        store.set_fullscreen_suppressed(true);
        assert!(!store.should_show_button());

        store.set_fullscreen_override_revealed(true);
        assert!(store.should_show_button());

        let t0 = Instant::now();
        assert!(store.allow_paste(42, t0));
        assert!(!store.allow_paste(42, t0 + Duration::from_millis(100)));
        assert!(store.allow_paste(42, t0 + Duration::from_millis(REPEAT_PRESS_GUARD_MS)));
    }

    #[test]
    fn paste_panel_store_detach_and_clear_releases_loaded_history() {
        use crate::stores::history::HistorySubscription;
        use crosspaste_ui_core::{HistoryCursor, HistoryListener, HistoryQuery, HistorySnapshot};
        use std::sync::Arc;

        struct DummySub;
        impl HistorySubscription for DummySub {
            fn set_query(&self, _query: HistoryQuery) {}
            fn cancel(&self) {}
        }

        struct SingleBatchHost {
            items: Vec<PasteCardViewModel>,
        }
        impl HistoryHost for SingleBatchHost {
            fn subscribe_history(
                &self,
                query: HistoryQuery,
                listener: Arc<dyn HistoryListener>,
            ) -> Result<Box<dyn HistorySubscription>, UiError> {
                listener.on_snapshot(HistorySnapshot {
                    revision: 1,
                    query_generation: query.generation,
                    items: self.items.clone(),
                    next_cursor: Some(HistoryCursor {
                        created_at_ms: 0,
                        id: 1,
                    }),
                    has_more: true,
                });
                Ok(Box::new(DummySub))
            }

            fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
                Ok(HistorySnapshot {
                    revision: 1,
                    query_generation: query.generation,
                    items: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                })
            }
        }

        let mut second = sample_card(Some("Two"), "world", false);
        second.id = 2;
        let host = SingleBatchHost {
            items: vec![sample_card(Some("One"), "hello", false), second],
        };
        let mut store = PastePanelStore::new();
        store.attach(&host, || {}).expect("attach");
        assert!(store.drain_mailbox());
        assert_eq!(store.items().len(), 2);
        assert!(store.has_more());

        store.detach_and_clear();
        assert!(store.items().is_empty());
        assert!(!store.has_more());
        assert!(!store.is_loading());
    }

    #[test]
    fn paste_panel_store_rejects_stale_tail_fetch_across_detach_and_reopen() {
        use crate::stores::history::HistorySubscription;
        use crosspaste_ui_core::{HistoryCursor, HistoryListener, HistoryQuery, HistorySnapshot};
        use std::sync::{Arc, Mutex};

        struct ExpansionHost {
            listener: Mutex<Option<Arc<dyn HistoryListener>>>,
        }
        impl ExpansionHost {
            fn new() -> Self {
                Self {
                    listener: Mutex::new(None),
                }
            }
            fn emit_snapshot(&self, generation: u64, count: usize) {
                let items: Vec<PasteCardViewModel> = (1..=count as i64)
                    .map(|id| {
                        let mut c = sample_card(None, &format!("item-{id}"), false);
                        c.id = id;
                        c
                    })
                    .collect();
                let listener = self.listener.lock().unwrap().clone().expect("listener");
                listener.on_snapshot(HistorySnapshot {
                    revision: generation,
                    query_generation: generation,
                    items,
                    next_cursor: Some(HistoryCursor {
                        created_at_ms: 0,
                        id: count as i64,
                    }),
                    has_more: true,
                });
            }
        }
        struct ExpandingSub {
            host: Arc<ExpansionHost>,
        }
        impl HistorySubscription for ExpandingSub {
            fn set_query(&self, query: HistoryQuery) {
                self.host
                    .emit_snapshot(query.generation, query.limit as usize);
            }
            fn cancel(&self) {}
        }
        impl HistoryHost for Arc<ExpansionHost> {
            fn subscribe_history(
                &self,
                query: HistoryQuery,
                listener: Arc<dyn HistoryListener>,
            ) -> Result<Box<dyn HistorySubscription>, UiError> {
                *self.listener.lock().unwrap() = Some(listener);
                self.emit_snapshot(query.generation, query.limit as usize);
                Ok(Box::new(ExpandingSub {
                    host: Arc::clone(self),
                }))
            }
            fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
                Ok(HistorySnapshot {
                    revision: query.generation,
                    query_generation: query.generation,
                    items: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                })
            }
        }

        let host = Arc::new(ExpansionHost::new());
        let mut store = PastePanelStore::new();

        // Session 1: expand to MAX_HISTORY_LIMIT (200) and issue first tail fetch.
        store.attach(&host, || {}).expect("attach session 1");
        assert!(store.drain_mailbox());
        let mut req_s1 = None;
        for _ in 0..8 {
            match store.request_load_more() {
                LoadMoreAction::SubscriptionExpanded => {
                    assert!(store.drain_mailbox());
                }
                LoadMoreAction::FetchTail(req) => {
                    req_s1 = Some(req);
                    break;
                }
                other => panic!("unexpected load_more action in session 1: {other:?}"),
            }
        }
        let req_s1 = req_s1.expect("session 1 tail fetch request");

        // Hide & reopen panel before session 1's tail fetch finishes.
        store.detach_and_clear();
        store.attach(&host, || {}).expect("attach session 2");
        assert!(store.drain_mailbox());
        let mut req_s2 = None;
        for _ in 0..8 {
            match store.request_load_more() {
                LoadMoreAction::SubscriptionExpanded => {
                    assert!(store.drain_mailbox());
                }
                LoadMoreAction::FetchTail(req) => {
                    req_s2 = Some(req);
                    break;
                }
                other => panic!("unexpected load_more action in session 2: {other:?}"),
            }
        }
        let req_s2 = req_s2.expect("session 2 tail fetch request");
        assert_ne!(req_s1.request_id, req_s2.request_id);

        let head_items = store.items().to_vec();
        let make_tail_result = |tail_id: i64| {
            let mut tail_card = sample_card(None, &format!("tail-{tail_id}"), false);
            tail_card.id = tail_id;
            TailFetchResult {
                head_items: head_items.clone(),
                head_next_cursor: Some(HistoryCursor {
                    created_at_ms: 0,
                    id: 200,
                }),
                head_has_more: true,
                items: vec![tail_card],
                next_cursor: None,
                has_more: false,
            }
        };

        // Session 1's stale response arrives first: must be ignored without consuming session 2's active request.
        assert!(!store.apply_tail_fetch(
            req_s1.request_id,
            Ok(make_tail_result(9001)),
            req_s1.generation,
        ));
        assert!(!store.items().iter().any(|c| c.id == 9001));

        // Session 2's real response arrives next: must be accepted cleanly.
        assert!(store.apply_tail_fetch(
            req_s2.request_id,
            Ok(make_tail_result(9002)),
            req_s2.generation,
        ));
        assert!(store.items().iter().any(|c| c.id == 9002));
    }
}
