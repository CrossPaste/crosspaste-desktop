//! Thin Linux adapter over `crosspaste_ui_core::search_navigation` for 5-zone Tab focus
//! navigation and preview/bubble phase keyboard routing in the Search Window.

pub use crosspaste_ui_core::{
    SearchFocusZone as FocusZone, SearchKeyPhase as KeyPhase, SearchWindowKeyAction,
};

use crosspaste_ui_core::{
    SearchKeyCode as CoreKeyCode, SearchKeyState as CoreKeyState, SearchKeyStroke as CoreKeyStroke,
    resolve_search_window_key as core_resolve_search_window_key,
};

/// Logical key pressed, decoupled from GDK so unit tests run without a display server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalKey {
    Tab,
    Up,
    Down,
    Left,
    Right,
    Enter,
    Space,
    Escape,
    Char(char),
    Digit(u8), // 1..=9
    Other,
}

impl LogicalKey {
    const fn to_core(self) -> CoreKeyCode {
        match self {
            Self::Tab => CoreKeyCode::Tab,
            Self::Up => CoreKeyCode::Up,
            Self::Down => CoreKeyCode::Down,
            Self::Left => CoreKeyCode::Left,
            Self::Right => CoreKeyCode::Right,
            Self::Enter => CoreKeyCode::Enter,
            Self::Space => CoreKeyCode::Space,
            Self::Escape => CoreKeyCode::Escape,
            Self::Char('n' | 'N') => CoreKeyCode::LetterN,
            Self::Char('p' | 'P') => CoreKeyCode::LetterP,
            Self::Char(_) | Self::Digit(_) | Self::Other => CoreKeyCode::Other,
        }
    }
}

/// Keystroke modifiers + logical key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchKeyStroke {
    pub key: LogicalKey,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl SearchKeyStroke {
    pub const fn plain(key: LogicalKey) -> Self {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchKeyState {
    pub zone: FocusZone,
    pub is_search_caret_at_end: bool,
    pub is_search_empty: bool,
    pub is_type_menu_open: bool,
    pub is_right_to_left: bool,
}

/// Resolves every search window shortcut via `crosspaste_ui_core::resolve_search_window_key`.
pub fn resolve_search_window_key(
    phase: KeyPhase,
    state: SearchKeyState,
    stroke: SearchKeyStroke,
) -> Option<SearchWindowKeyAction> {
    core_resolve_search_window_key(
        phase,
        CoreKeyState {
            zone: state.zone,
            is_search_caret_at_end: state.is_search_caret_at_end,
            is_search_empty: state.is_search_empty,
            is_type_menu_open: state.is_type_menu_open,
            is_right_to_left: state.is_right_to_left,
            is_composing: false,
        },
        CoreKeyStroke {
            key: stroke.key.to_core(),
            ctrl: stroke.ctrl,
            shift: stroke.shift,
            alt: stroke.alt,
            meta: stroke.meta,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_for(zone: FocusZone) -> SearchKeyState {
        SearchKeyState {
            zone,
            is_search_caret_at_end: true,
            is_search_empty: true,
            is_type_menu_open: false,
            is_right_to_left: false,
        }
    }

    #[test]
    fn tab_cycles_all_five_zones_forward_and_backward() {
        let zones = [
            (
                FocusZone::SearchInput,
                SearchWindowKeyAction::FocusTypeFilter,
            ),
            (FocusZone::TypeFilter, SearchWindowKeyAction::FocusTagBar),
            (FocusZone::TagBar, SearchWindowKeyAction::FocusSettings),
            (FocusZone::Settings, SearchWindowKeyAction::FocusPasteList),
            (
                FocusZone::PasteList,
                SearchWindowKeyAction::FocusSearchInput,
            ),
        ];
        for (zone, expected) in zones {
            let act = resolve_search_window_key(
                KeyPhase::Preview,
                state_for(zone),
                SearchKeyStroke::plain(LogicalKey::Tab),
            );
            assert_eq!(act, Some(expected));
        }

        let back_from_settings = resolve_search_window_key(
            KeyPhase::Preview,
            state_for(FocusZone::Settings),
            SearchKeyStroke {
                key: LogicalKey::Tab,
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
    }

    #[test]
    fn right_arrow_leaves_search_input_only_at_caret_end() {
        let at_end = resolve_search_window_key(
            KeyPhase::Preview,
            state_for(FocusZone::SearchInput),
            SearchKeyStroke::plain(LogicalKey::Right),
        );
        assert_eq!(at_end, Some(SearchWindowKeyAction::FocusTypeFilter));

        let mid_text = resolve_search_window_key(
            KeyPhase::Preview,
            SearchKeyState {
                is_search_caret_at_end: false,
                ..state_for(FocusZone::SearchInput)
            },
            SearchKeyStroke::plain(LogicalKey::Right),
        );
        assert_eq!(mid_text, None);
    }

    #[test]
    fn type_menu_open_captures_arrows_and_enter() {
        let state = SearchKeyState {
            is_type_menu_open: true,
            ..state_for(FocusZone::TypeFilter)
        };
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Preview,
                state,
                SearchKeyStroke::plain(LogicalKey::Down)
            ),
            Some(SearchWindowKeyAction::HighlightNextType)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Preview,
                state,
                SearchKeyStroke::plain(LogicalKey::Up)
            ),
            Some(SearchWindowKeyAction::HighlightPrevType)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Preview,
                state,
                SearchKeyStroke::plain(LogicalKey::Enter)
            ),
            Some(SearchWindowKeyAction::ConfirmType)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Preview,
                state,
                SearchKeyStroke::plain(LogicalKey::Char('a'))
            ),
            Some(SearchWindowKeyAction::Consume)
        );
    }

    #[test]
    fn bubble_phase_handles_list_navigation_and_ctrl_n_p() {
        let state = state_for(FocusZone::PasteList);
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke::plain(LogicalKey::Left)
            ),
            Some(SearchWindowKeyAction::SelectPrev)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke::plain(LogicalKey::Right)
            ),
            Some(SearchWindowKeyAction::SelectNext)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke {
                    key: LogicalKey::Char('n'),
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                }
            ),
            Some(SearchWindowKeyAction::SelectNext)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke {
                    key: LogicalKey::Char('p'),
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                }
            ),
            Some(SearchWindowKeyAction::SelectPrev)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke::plain(LogicalKey::Enter)
            ),
            Some(SearchWindowKeyAction::Paste)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state_for(FocusZone::TagBar),
                SearchKeyStroke::plain(LogicalKey::Enter)
            ),
            None
        );
    }
}
