//! Pure keyboard navigation and tag-bar drag reorder logic for the Search Window.
//!
//! 1:1 port of Kotlin:
//! - `com.crosspaste.ui.search.side.SearchWindowKeys.kt` (5-zone Tab focus navigation,
//!   preview/bubble phase routing, RTL horizontal mirroring, and IME composition guard)
//! - `com.crosspaste.ui.search.side.SearchTagsView.kt` (`TagDragState` horizontal
//!   center-crossed-center drag reorder with unequal-width origin compensation)

/// Focus zone inside the Search Window (in `Tab` traversal order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchFocusZone {
    SearchInput,
    TypeFilter,
    TagBar,
    Settings,
    PasteList,
}

/// Dispatch phase: `Preview` runs before focused children (capture), `Bubble` runs after.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchKeyPhase {
    Preview,
    Bubble,
}

/// Logical key pressed, decoupled from native toolkit keycodes so unit tests run headless.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchKeyCode {
    Tab,
    Enter,
    Space,
    Left,
    Right,
    Up,
    Down,
    LetterN,
    LetterP,
    Escape,
    Other,
}

/// Keystroke modifiers + logical key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchKeyStroke {
    pub key: SearchKeyCode,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl SearchKeyStroke {
    pub const fn plain(key: SearchKeyCode) -> Self {
        Self {
            key,
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
        }
    }

    pub const fn has_no_modifier(self) -> bool {
        !self.ctrl && !self.shift && !self.alt && !self.meta
    }
}

/// Window state consulted by [`resolve_search_window_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchKeyState {
    pub zone: SearchFocusZone,
    pub is_search_caret_at_end: bool,
    pub is_search_empty: bool,
    pub is_type_menu_open: bool,
    pub is_right_to_left: bool,
    pub is_composing: bool,
}

impl SearchKeyState {
    pub const fn for_zone(zone: SearchFocusZone) -> Self {
        Self {
            zone,
            is_search_caret_at_end: true,
            is_search_empty: true,
            is_type_menu_open: false,
            is_right_to_left: false,
            is_composing: false,
        }
    }
}

/// Resolved Search Window keyboard command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchWindowKeyAction {
    Paste,
    SelectPrev,
    SelectNext,
    OpenTypeMenu,
    HighlightPrevType,
    HighlightNextType,
    ConfirmType,
    HighlightPrevTag,
    HighlightNextTag,
    ActivateTag,
    OpenSettings,
    FocusSearchInput,
    FocusTypeFilter,
    FocusTagBar,
    /// Enter the tag bar from its right end (on the `+` add chip).
    FocusTagBarEnd,
    FocusSettings,
    FocusPasteList,
    /// Swallow the key without taking another action.
    Consume,
}

const TAB_ORDER: [(SearchFocusZone, SearchWindowKeyAction); 5] = [
    (
        SearchFocusZone::SearchInput,
        SearchWindowKeyAction::FocusSearchInput,
    ),
    (
        SearchFocusZone::TypeFilter,
        SearchWindowKeyAction::FocusTypeFilter,
    ),
    (SearchFocusZone::TagBar, SearchWindowKeyAction::FocusTagBar),
    (
        SearchFocusZone::Settings,
        SearchWindowKeyAction::FocusSettings,
    ),
    (
        SearchFocusZone::PasteList,
        SearchWindowKeyAction::FocusPasteList,
    ),
];

/// Resolves every Search Window shortcut, matching Kotlin `resolveSearchWindowKey` plus
/// RTL horizontal mirroring and IME composition guarding.
pub fn resolve_search_window_key(
    phase: SearchKeyPhase,
    state: SearchKeyState,
    stroke: SearchKeyStroke,
) -> Option<SearchWindowKeyAction> {
    if state.is_composing {
        return None;
    }

    match phase {
        SearchKeyPhase::Preview => {
            resolve_tab_key(state.zone, stroke).or_else(|| resolve_preview_key(state, stroke))
        }
        SearchKeyPhase::Bubble => resolve_bubble_key(state, stroke),
    }
}

const fn logical_key(key: SearchKeyCode, is_right_to_left: bool) -> SearchKeyCode {
    if !is_right_to_left {
        return key;
    }
    match key {
        SearchKeyCode::Left => SearchKeyCode::Right,
        SearchKeyCode::Right => SearchKeyCode::Left,
        other => other,
    }
}

fn resolve_tab_key(
    zone: SearchFocusZone,
    stroke: SearchKeyStroke,
) -> Option<SearchWindowKeyAction> {
    if stroke.key != SearchKeyCode::Tab || stroke.ctrl || stroke.alt || stroke.meta {
        return None;
    }
    let idx = TAB_ORDER.iter().position(|(z, _)| *z == zone)?;
    let step = if stroke.shift { TAB_ORDER.len() - 1 } else { 1 };
    let target = TAB_ORDER[(idx + step) % TAB_ORDER.len()].1;
    if stroke.shift && target == SearchWindowKeyAction::FocusTagBar {
        Some(SearchWindowKeyAction::FocusTagBarEnd)
    } else {
        Some(target)
    }
}

fn resolve_preview_key(
    state: SearchKeyState,
    stroke: SearchKeyStroke,
) -> Option<SearchWindowKeyAction> {
    let key = logical_key(stroke.key, state.is_right_to_left);
    match state.zone {
        SearchFocusZone::SearchInput => {
            if key == SearchKeyCode::Down {
                return Some(SearchWindowKeyAction::FocusPasteList);
            }
            // In RTL layouts, logical string end is not guaranteed to be the visual left edge
            // for LTR/bidirectional queries (e.g. "file.pdf"), so only transfer focus on physical
            // left arrow when the search field is empty; otherwise let the text field move the caret.
            let can_leave_search_input = if state.is_right_to_left {
                state.is_search_empty
            } else {
                state.is_search_caret_at_end
            };
            if key == SearchKeyCode::Right && stroke.has_no_modifier() && can_leave_search_input {
                Some(SearchWindowKeyAction::FocusTypeFilter)
            } else {
                None
            }
        }
        SearchFocusZone::TypeFilter => {
            if state.is_type_menu_open {
                Some(resolve_type_menu_key(stroke.key))
            } else {
                Some(resolve_type_filter_key(key))
            }
        }
        SearchFocusZone::TagBar => match key {
            SearchKeyCode::Left => Some(SearchWindowKeyAction::HighlightPrevTag),
            SearchKeyCode::Right => Some(SearchWindowKeyAction::HighlightNextTag),
            SearchKeyCode::Enter | SearchKeyCode::Space => Some(SearchWindowKeyAction::ActivateTag),
            SearchKeyCode::Down => Some(SearchWindowKeyAction::FocusPasteList),
            _ => None,
        },
        SearchFocusZone::Settings => match key {
            SearchKeyCode::Left => Some(SearchWindowKeyAction::FocusTagBarEnd),
            SearchKeyCode::Enter | SearchKeyCode::Space => {
                Some(SearchWindowKeyAction::OpenSettings)
            }
            SearchKeyCode::Down => Some(SearchWindowKeyAction::FocusPasteList),
            _ => None,
        },
        SearchFocusZone::PasteList => None,
    }
}

const fn resolve_type_filter_key(key: SearchKeyCode) -> SearchWindowKeyAction {
    match key {
        SearchKeyCode::Enter | SearchKeyCode::Space => SearchWindowKeyAction::OpenTypeMenu,
        SearchKeyCode::Left | SearchKeyCode::Up => SearchWindowKeyAction::FocusSearchInput,
        SearchKeyCode::Right => SearchWindowKeyAction::FocusTagBar,
        SearchKeyCode::Down => SearchWindowKeyAction::FocusPasteList,
        _ => SearchWindowKeyAction::Consume,
    }
}

const fn resolve_type_menu_key(key: SearchKeyCode) -> SearchWindowKeyAction {
    match key {
        SearchKeyCode::Up => SearchWindowKeyAction::HighlightPrevType,
        SearchKeyCode::Down => SearchWindowKeyAction::HighlightNextType,
        SearchKeyCode::Enter | SearchKeyCode::Space => SearchWindowKeyAction::ConfirmType,
        _ => SearchWindowKeyAction::Consume,
    }
}

const fn is_self_contained_zone(zone: SearchFocusZone) -> bool {
    matches!(
        zone,
        SearchFocusZone::TypeFilter | SearchFocusZone::TagBar | SearchFocusZone::Settings
    )
}

fn resolve_bubble_key(
    state: SearchKeyState,
    stroke: SearchKeyStroke,
) -> Option<SearchWindowKeyAction> {
    if is_self_contained_zone(state.zone) {
        return None;
    }
    let key = logical_key(stroke.key, state.is_right_to_left);
    // Scope text-editing modifier guards (selection / word-navigation protection) strictly to
    // SearchInput so PasteList preserves Kotlin / macOS / Linux behavior when no text field owns
    // focus.
    if state.zone == SearchFocusZone::SearchInput {
        return match key {
            SearchKeyCode::Enter => (!stroke.ctrl && !stroke.alt && !stroke.meta)
                .then_some(SearchWindowKeyAction::Paste),
            SearchKeyCode::Up => stroke
                .has_no_modifier()
                .then_some(SearchWindowKeyAction::FocusSearchInput),
            SearchKeyCode::Left => stroke
                .has_no_modifier()
                .then_some(SearchWindowKeyAction::SelectPrev),
            SearchKeyCode::Right => stroke
                .has_no_modifier()
                .then_some(SearchWindowKeyAction::SelectNext),
            SearchKeyCode::LetterN => (stroke.ctrl && !stroke.shift && !stroke.alt && !stroke.meta)
                .then_some(SearchWindowKeyAction::SelectNext),
            SearchKeyCode::LetterP => (stroke.ctrl && !stroke.shift && !stroke.alt && !stroke.meta)
                .then_some(SearchWindowKeyAction::SelectPrev),
            _ => None,
        };
    }

    match key {
        SearchKeyCode::Enter => Some(SearchWindowKeyAction::Paste),
        SearchKeyCode::Up => Some(SearchWindowKeyAction::FocusSearchInput),
        SearchKeyCode::Left => Some(SearchWindowKeyAction::SelectPrev),
        SearchKeyCode::Right => Some(SearchWindowKeyAction::SelectNext),
        SearchKeyCode::LetterN => stroke.ctrl.then_some(SearchWindowKeyAction::SelectNext),
        SearchKeyCode::LetterP => stroke.ctrl.then_some(SearchWindowKeyAction::SelectPrev),
        _ => None,
    }
}

// MARK: - Tag Drag Reorder (1:1 port of Kotlin SearchTagsView.kt TagDragState)

/// Long-press threshold in milliseconds before a tag chip drag activates.
pub const TAG_DRAG_LONG_PRESS_TIMEOUT_MS: u32 = 200;

/// Visual lift scale applied to the actively dragged tag chip.
pub const TAG_DRAG_LIFT_SCALE: f64 = 1.05;

/// Horizontal layout frame of a single tag chip in the tag bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TagDragSlot {
    pub tag_id: i64,
    pub min_x: f64,
    pub width: f64,
}

impl TagDragSlot {
    pub const fn new(tag_id: i64, min_x: f64, width: f64) -> Self {
        Self {
            tag_id,
            min_x,
            width,
        }
    }

    pub fn mid_x(self) -> f64 {
        self.min_x + self.width / 2.0
    }

    pub fn max_x(self) -> f64 {
        self.min_x + self.width
    }
}

/// Output of one horizontal tag drag move step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TagDragMoveStep {
    pub swapped: bool,
    pub from_index: i32,
    pub to_index: i32,
    pub next_offset_x: f64,
}

/// Evaluates one horizontal drag move step using the center-crossed-center rule and
/// unequal-width post-swap layout origin compensation.
///
/// When `swapped` is `true`, callers move the element at `from_index` to `to_index`
/// and store `next_offset_x` as the updated drag translation offset.
pub fn compute_tag_drag_move(
    display_ids: &[i64],
    dragging_tag_id: i64,
    current_offset_x: f64,
    delta_x: f64,
    slots: &[TagDragSlot],
) -> TagDragMoveStep {
    let next_offset_x = if current_offset_x.is_finite() && delta_x.is_finite() {
        current_offset_x + delta_x
    } else if current_offset_x.is_finite() {
        current_offset_x
    } else {
        0.0
    };

    let no_swap = TagDragMoveStep {
        swapped: false,
        from_index: -1,
        to_index: -1,
        next_offset_x,
    };

    let Some(dragged_slot) = slots.iter().copied().find(|slot| {
        slot.tag_id == dragging_tag_id && slot.min_x.is_finite() && slot.width.is_finite()
    }) else {
        return no_swap;
    };

    let dragged_center = dragged_slot.mid_x() + next_offset_x;

    let Some(target) = slots.iter().copied().find(|other| {
        if other.tag_id == dragging_tag_id || !other.min_x.is_finite() || !other.width.is_finite() {
            return false;
        }
        let other_center = other.mid_x();
        if other.min_x > dragged_slot.min_x {
            dragged_center > other_center
        } else if other.min_x < dragged_slot.min_x {
            dragged_center < other_center
        } else {
            false
        }
    }) else {
        return no_swap;
    };

    let Some(from) = display_ids.iter().position(|&id| id == dragging_tag_id) else {
        return no_swap;
    };
    let Some(to) = display_ids.iter().position(|&id| id == target.tag_id) else {
        return no_swap;
    };
    if from == to {
        return no_swap;
    }

    let (Ok(from_index), Ok(to_index)) = (i32::try_from(from), i32::try_from(to)) else {
        return no_swap;
    };

    // Compensate using the dragged chip's post-swap layout origin (accounting for unequal widths):
    // - Moving right: dragged chip lands at `target.max_x() - dragged_slot.width`.
    // - Moving left: dragged chip lands at `target.min_x`.
    let new_dragged_min_x = if target.min_x > dragged_slot.min_x {
        target.max_x() - dragged_slot.width
    } else {
        target.min_x
    };
    let compensated_offset_x = next_offset_x + (dragged_slot.min_x - new_dragged_min_x);

    TagDragMoveStep {
        swapped: true,
        from_index,
        to_index,
        next_offset_x: compensated_offset_x,
    }
}

/// Pure-Rust state machine for horizontal tag drag reordering (`SearchTagsView.kt`).
///
/// Uses the center-crossed-center swap rule so swaps have hysteresis ≈ half a chip width
/// and never oscillate on layout refresh.
#[derive(Debug, Clone, PartialEq)]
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
    /// Returns `true` if `display_ids` order changed.
    pub fn handle_drag_move(&mut self, delta_x: f64, slots: &[TagDragSlot]) -> bool {
        let Some(dragging_id) = self.dragging_id else {
            self.drag_offset_x += delta_x;
            return false;
        };
        let step = compute_tag_drag_move(
            &self.display_ids,
            dragging_id,
            self.drag_offset_x,
            delta_x,
            slots,
        );
        self.drag_offset_x = step.next_offset_x;
        if !step.swapped {
            return false;
        }
        let moved = self.display_ids.remove(step.from_index as usize);
        self.display_ids.insert(step.to_index as usize, moved);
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

    #[test]
    fn tab_cycles_all_five_zones_forward_and_backward() {
        let zones = [
            (
                SearchFocusZone::SearchInput,
                SearchWindowKeyAction::FocusTypeFilter,
            ),
            (
                SearchFocusZone::TypeFilter,
                SearchWindowKeyAction::FocusTagBar,
            ),
            (
                SearchFocusZone::TagBar,
                SearchWindowKeyAction::FocusSettings,
            ),
            (
                SearchFocusZone::Settings,
                SearchWindowKeyAction::FocusPasteList,
            ),
            (
                SearchFocusZone::PasteList,
                SearchWindowKeyAction::FocusSearchInput,
            ),
        ];
        for (zone, expected) in zones {
            let act = resolve_search_window_key(
                SearchKeyPhase::Preview,
                SearchKeyState::for_zone(zone),
                SearchKeyStroke::plain(SearchKeyCode::Tab),
            );
            assert_eq!(act, Some(expected));
        }

        // Shift+Tab from Settings lands on TagBarEnd (`+` add chip).
        let back_from_settings = resolve_search_window_key(
            SearchKeyPhase::Preview,
            SearchKeyState::for_zone(SearchFocusZone::Settings),
            SearchKeyStroke {
                key: SearchKeyCode::Tab,
                ctrl: false,
                shift: true,
                alt: false,
                meta: false,
            },
        );
        assert_eq!(
            back_from_settings,
            Some(SearchWindowKeyAction::FocusTagBarEnd)
        );

        // Ctrl+Tab is ignored.
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                SearchKeyState::for_zone(SearchFocusZone::SearchInput),
                SearchKeyStroke {
                    key: SearchKeyCode::Tab,
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                },
            ),
            None
        );
    }

    #[test]
    fn right_arrow_leaves_search_input_only_at_caret_end() {
        let at_end = resolve_search_window_key(
            SearchKeyPhase::Preview,
            SearchKeyState {
                is_search_caret_at_end: true,
                ..SearchKeyState::for_zone(SearchFocusZone::SearchInput)
            },
            SearchKeyStroke::plain(SearchKeyCode::Right),
        );
        assert_eq!(at_end, Some(SearchWindowKeyAction::FocusTypeFilter));

        let mid_text = resolve_search_window_key(
            SearchKeyPhase::Preview,
            SearchKeyState {
                is_search_caret_at_end: false,
                ..SearchKeyState::for_zone(SearchFocusZone::SearchInput)
            },
            SearchKeyStroke::plain(SearchKeyCode::Right),
        );
        assert_eq!(mid_text, None);
    }

    #[test]
    fn rtl_flips_horizontal_arrows_and_guards_non_empty_search() {
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                SearchKeyState {
                    is_right_to_left: true,
                    ..SearchKeyState::for_zone(SearchFocusZone::PasteList)
                },
                SearchKeyStroke::plain(SearchKeyCode::Left),
            ),
            Some(SearchWindowKeyAction::SelectNext)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                SearchKeyState {
                    is_right_to_left: true,
                    ..SearchKeyState::for_zone(SearchFocusZone::PasteList)
                },
                SearchKeyStroke::plain(SearchKeyCode::Right),
            ),
            Some(SearchWindowKeyAction::SelectPrev)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                SearchKeyState {
                    is_right_to_left: true,
                    ..SearchKeyState::for_zone(SearchFocusZone::TagBar)
                },
                SearchKeyStroke::plain(SearchKeyCode::Left),
            ),
            Some(SearchWindowKeyAction::HighlightNextTag)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                SearchKeyState {
                    is_search_empty: true,
                    is_right_to_left: true,
                    ..SearchKeyState::for_zone(SearchFocusZone::SearchInput)
                },
                SearchKeyStroke::plain(SearchKeyCode::Left),
            ),
            Some(SearchWindowKeyAction::FocusTypeFilter)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                SearchKeyState {
                    is_search_empty: false,
                    is_right_to_left: true,
                    ..SearchKeyState::for_zone(SearchFocusZone::SearchInput)
                },
                SearchKeyStroke::plain(SearchKeyCode::Left),
            ),
            None
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                SearchKeyState {
                    is_right_to_left: true,
                    ..SearchKeyState::for_zone(SearchFocusZone::TypeFilter)
                },
                SearchKeyStroke::plain(SearchKeyCode::Right),
            ),
            Some(SearchWindowKeyAction::FocusSearchInput)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                SearchKeyState {
                    is_right_to_left: true,
                    ..SearchKeyState::for_zone(SearchFocusZone::Settings)
                },
                SearchKeyStroke::plain(SearchKeyCode::Right),
            ),
            Some(SearchWindowKeyAction::FocusTagBarEnd)
        );
    }

    #[test]
    fn ime_composing_suppresses_all_search_navigation_keys() {
        let composing = SearchKeyState {
            is_composing: true,
            ..SearchKeyState::for_zone(SearchFocusZone::SearchInput)
        };
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                composing,
                SearchKeyStroke::plain(SearchKeyCode::Tab),
            ),
            None
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                composing,
                SearchKeyStroke::plain(SearchKeyCode::Down),
            ),
            None
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                composing,
                SearchKeyStroke::plain(SearchKeyCode::Enter),
            ),
            None
        );
    }

    #[test]
    fn type_menu_open_captures_arrows_and_enter() {
        let state = SearchKeyState {
            is_type_menu_open: true,
            ..SearchKeyState::for_zone(SearchFocusZone::TypeFilter)
        };
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                state,
                SearchKeyStroke::plain(SearchKeyCode::Down),
            ),
            Some(SearchWindowKeyAction::HighlightNextType)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                state,
                SearchKeyStroke::plain(SearchKeyCode::Up),
            ),
            Some(SearchWindowKeyAction::HighlightPrevType)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                state,
                SearchKeyStroke::plain(SearchKeyCode::Enter),
            ),
            Some(SearchWindowKeyAction::ConfirmType)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Preview,
                state,
                SearchKeyStroke::plain(SearchKeyCode::Other),
            ),
            Some(SearchWindowKeyAction::Consume)
        );
    }

    #[test]
    fn bubble_phase_handles_list_navigation_ctrl_n_p_and_modifier_guards() {
        let list_state = SearchKeyState::for_zone(SearchFocusZone::PasteList);
        let search_state = SearchKeyState::for_zone(SearchFocusZone::SearchInput);

        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                list_state,
                SearchKeyStroke::plain(SearchKeyCode::Left),
            ),
            Some(SearchWindowKeyAction::SelectPrev)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                list_state,
                SearchKeyStroke::plain(SearchKeyCode::Right),
            ),
            Some(SearchWindowKeyAction::SelectNext)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                list_state,
                SearchKeyStroke {
                    key: SearchKeyCode::LetterN,
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                },
            ),
            Some(SearchWindowKeyAction::SelectNext)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                list_state,
                SearchKeyStroke {
                    key: SearchKeyCode::LetterP,
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                },
            ),
            Some(SearchWindowKeyAction::SelectPrev)
        );
        // Shift+Enter triggers Paste (primary-only paste on shells).
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                search_state,
                SearchKeyStroke {
                    key: SearchKeyCode::Enter,
                    ctrl: false,
                    shift: true,
                    alt: false,
                    meta: false,
                },
            ),
            Some(SearchWindowKeyAction::Paste)
        );
        // Modified arrows / Ctrl+Enter in SearchInput must not hijack text selection or word
        // navigation.
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                search_state,
                SearchKeyStroke {
                    key: SearchKeyCode::Left,
                    ctrl: false,
                    shift: true,
                    alt: false,
                    meta: false,
                },
            ),
            None
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                search_state,
                SearchKeyStroke {
                    key: SearchKeyCode::Right,
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                },
            ),
            None
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                search_state,
                SearchKeyStroke {
                    key: SearchKeyCode::Enter,
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                },
            ),
            None
        );
        // PasteList has no text editor to protect: modified arrows and Ctrl+Enter keep prior
        // Kotlin / macOS / Linux behavior.
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                list_state,
                SearchKeyStroke {
                    key: SearchKeyCode::Right,
                    ctrl: false,
                    shift: true,
                    alt: false,
                    meta: false,
                },
            ),
            Some(SearchWindowKeyAction::SelectNext)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                list_state,
                SearchKeyStroke {
                    key: SearchKeyCode::Left,
                    ctrl: false,
                    shift: true,
                    alt: false,
                    meta: false,
                },
            ),
            Some(SearchWindowKeyAction::SelectPrev)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                list_state,
                SearchKeyStroke {
                    key: SearchKeyCode::Enter,
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                },
            ),
            Some(SearchWindowKeyAction::Paste)
        );
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                list_state,
                SearchKeyStroke {
                    key: SearchKeyCode::Enter,
                    ctrl: false,
                    shift: true,
                    alt: false,
                    meta: false,
                },
            ),
            Some(SearchWindowKeyAction::Paste)
        );
        // Self-contained zones never bubble Enter to Paste.
        assert_eq!(
            resolve_search_window_key(
                SearchKeyPhase::Bubble,
                SearchKeyState::for_zone(SearchFocusZone::TagBar),
                SearchKeyStroke::plain(SearchKeyCode::Enter),
            ),
            None
        );
    }

    #[test]
    fn tag_drag_reorder_swaps_with_unequal_width_compensation() {
        // Layout frames: A=[0..40] (mid 20), B=[48..148] (mid 98), C=[156..196] (mid 176)
        let slots = [
            TagDragSlot::new(1, 0.0, 40.0),
            TagDragSlot::new(2, 48.0, 100.0),
            TagDragSlot::new(3, 156.0, 40.0),
        ];

        let mut state = TagDragReorderState::new(vec![1, 2, 3]);
        state.start_drag(1, 0.0);

        // Moving 70px puts A center at 90 <= B center 98 -> no swap yet (hysteresis).
        assert!(!state.handle_drag_move(70.0, &slots));
        assert_eq!(state.display_ids(), &[1, 2, 3]);

        // Moving +10px puts A center at 100 > B center 98 -> swaps to [2, 1, 3].
        assert!(state.handle_drag_move(10.0, &slots));
        assert_eq!(state.display_ids(), &[2, 1, 3]);

        // Unequal-width compensation: A lands at B.max_x - A.width = 148 - 40 = 108,
        // so drag_offset_x = 80 + (0 - 108) = -28.0.
        assert!((state.drag_offset_x() - (-28.0)).abs() < 1e-6);

        // Post-swap frames: B=[0..100] (mid 50), A=[108..148] (mid 128), C=[156..196] (mid 176).
        // Moving +1px puts A center at 128 + (-27) = 101 << 176 -> must not skip to C.
        let post_slots = [
            TagDragSlot::new(2, 0.0, 100.0),
            TagDragSlot::new(1, 108.0, 40.0),
            TagDragSlot::new(3, 156.0, 40.0),
        ];
        assert!(!state.handle_drag_move(1.0, &post_slots));
        assert_eq!(state.display_ids(), &[2, 1, 3]);

        // sync_from_source must not clobber active drag order.
        state.sync_from_source(vec![1, 2, 3]);
        assert_eq!(state.display_ids(), &[2, 1, 3]);

        // Finalize returns changed order.
        assert_eq!(state.finalize_drag(&[1, 2, 3]), Some(vec![2, 1, 3]));
        assert_eq!(state.dragging_id(), None);
        assert_eq!(state.drag_offset_x(), 0.0);

        // Cancel reverts to persisted order.
        state.start_drag(2, 0.0);
        state.cancel_drag(vec![1, 2, 3]);
        assert_eq!(state.dragging_id(), None);
        assert_eq!(state.display_ids(), &[1, 2, 3]);
    }
}
