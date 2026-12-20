use crosspaste_ui_core as ui;

// MARK: - Search Navigation & Tag Drag Reorder

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum UiSearchFocusZone {
    SearchInput,
    TypeFilter,
    TagBar,
    Settings,
    PasteList,
}

impl From<UiSearchFocusZone> for ui::SearchFocusZone {
    fn from(zone: UiSearchFocusZone) -> Self {
        match zone {
            UiSearchFocusZone::SearchInput => Self::SearchInput,
            UiSearchFocusZone::TypeFilter => Self::TypeFilter,
            UiSearchFocusZone::TagBar => Self::TagBar,
            UiSearchFocusZone::Settings => Self::Settings,
            UiSearchFocusZone::PasteList => Self::PasteList,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum UiSearchKeyPhase {
    Preview,
    Bubble,
}

impl From<UiSearchKeyPhase> for ui::SearchKeyPhase {
    fn from(phase: UiSearchKeyPhase) -> Self {
        match phase {
            UiSearchKeyPhase::Preview => Self::Preview,
            UiSearchKeyPhase::Bubble => Self::Bubble,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum UiSearchKeyCode {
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

impl From<UiSearchKeyCode> for ui::SearchKeyCode {
    fn from(key: UiSearchKeyCode) -> Self {
        match key {
            UiSearchKeyCode::Tab => Self::Tab,
            UiSearchKeyCode::Enter => Self::Enter,
            UiSearchKeyCode::Space => Self::Space,
            UiSearchKeyCode::Left => Self::Left,
            UiSearchKeyCode::Right => Self::Right,
            UiSearchKeyCode::Up => Self::Up,
            UiSearchKeyCode::Down => Self::Down,
            UiSearchKeyCode::LetterN => Self::LetterN,
            UiSearchKeyCode::LetterP => Self::LetterP,
            UiSearchKeyCode::Escape => Self::Escape,
            UiSearchKeyCode::Other => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiSearchKeyStroke {
    pub key: UiSearchKeyCode,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl From<UiSearchKeyStroke> for ui::SearchKeyStroke {
    fn from(stroke: UiSearchKeyStroke) -> Self {
        Self {
            key: stroke.key.into(),
            ctrl: stroke.ctrl,
            shift: stroke.shift,
            alt: stroke.alt,
            meta: stroke.meta,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiSearchKeyState {
    pub zone: UiSearchFocusZone,
    pub is_search_caret_at_end: bool,
    pub is_search_empty: bool,
    pub is_type_menu_open: bool,
    pub is_right_to_left: bool,
    pub is_composing: bool,
}

impl From<UiSearchKeyState> for ui::SearchKeyState {
    fn from(state: UiSearchKeyState) -> Self {
        Self {
            zone: state.zone.into(),
            is_search_caret_at_end: state.is_search_caret_at_end,
            is_search_empty: state.is_search_empty,
            is_type_menu_open: state.is_type_menu_open,
            is_right_to_left: state.is_right_to_left,
            is_composing: state.is_composing,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum UiSearchWindowKeyAction {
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
    FocusTagBarEnd,
    FocusSettings,
    FocusPasteList,
    Consume,
}

impl From<ui::SearchWindowKeyAction> for UiSearchWindowKeyAction {
    fn from(action: ui::SearchWindowKeyAction) -> Self {
        match action {
            ui::SearchWindowKeyAction::Paste => Self::Paste,
            ui::SearchWindowKeyAction::SelectPrev => Self::SelectPrev,
            ui::SearchWindowKeyAction::SelectNext => Self::SelectNext,
            ui::SearchWindowKeyAction::OpenTypeMenu => Self::OpenTypeMenu,
            ui::SearchWindowKeyAction::HighlightPrevType => Self::HighlightPrevType,
            ui::SearchWindowKeyAction::HighlightNextType => Self::HighlightNextType,
            ui::SearchWindowKeyAction::ConfirmType => Self::ConfirmType,
            ui::SearchWindowKeyAction::HighlightPrevTag => Self::HighlightPrevTag,
            ui::SearchWindowKeyAction::HighlightNextTag => Self::HighlightNextTag,
            ui::SearchWindowKeyAction::ActivateTag => Self::ActivateTag,
            ui::SearchWindowKeyAction::OpenSettings => Self::OpenSettings,
            ui::SearchWindowKeyAction::FocusSearchInput => Self::FocusSearchInput,
            ui::SearchWindowKeyAction::FocusTypeFilter => Self::FocusTypeFilter,
            ui::SearchWindowKeyAction::FocusTagBar => Self::FocusTagBar,
            ui::SearchWindowKeyAction::FocusTagBarEnd => Self::FocusTagBarEnd,
            ui::SearchWindowKeyAction::FocusSettings => Self::FocusSettings,
            ui::SearchWindowKeyAction::FocusPasteList => Self::FocusPasteList,
            ui::SearchWindowKeyAction::Consume => Self::Consume,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiTagDragSlot {
    pub tag_id: i64,
    pub min_x: f64,
    pub width: f64,
}

impl From<UiTagDragSlot> for ui::TagDragSlot {
    fn from(slot: UiTagDragSlot) -> Self {
        Self {
            tag_id: slot.tag_id,
            min_x: slot.min_x,
            width: slot.width,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiTagDragMoveStep {
    pub swapped: bool,
    pub from_index: i32,
    pub to_index: i32,
    pub next_offset_x: f64,
}

impl From<ui::TagDragMoveStep> for UiTagDragMoveStep {
    fn from(step: ui::TagDragMoveStep) -> Self {
        Self {
            swapped: step.swapped,
            from_index: step.from_index,
            to_index: step.to_index,
            next_offset_x: step.next_offset_x,
        }
    }
}

#[uniffi::export]
pub fn resolve_search_window_key(
    phase: UiSearchKeyPhase,
    state: UiSearchKeyState,
    stroke: UiSearchKeyStroke,
) -> Option<UiSearchWindowKeyAction> {
    ui::resolve_search_window_key(phase.into(), state.into(), stroke.into()).map(Into::into)
}

#[uniffi::export]
pub fn compute_tag_drag_move(
    display_ids: Vec<i64>,
    dragging_tag_id: i64,
    current_offset_x: f64,
    delta_x: f64,
    slots: Vec<UiTagDragSlot>,
) -> UiTagDragMoveStep {
    let core_slots: Vec<ui::TagDragSlot> = slots.into_iter().map(Into::into).collect();
    ui::compute_tag_drag_move(
        &display_ids,
        dragging_tag_id,
        current_offset_x,
        delta_x,
        &core_slots,
    )
    .into()
}
