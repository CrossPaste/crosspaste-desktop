//! Pure picker state, key-to-action mapping, and action reducer
//! (1:1 port of Kotlin `PickModel.kt`).

use std::collections::HashSet;

use crosspaste_cli_protocol::api::CliPasteSummaryDto;

use super::fuzzy::{FuzzyMatch, fuzzy_match};
use crate::commands::SortOrder;
use crate::format::{EDITABLE_PASTE_TYPES, collapse_preview_whitespace};
use crate::terminal::{KeyCode, KeyEvent};

/// Type stages cycled by Ctrl-T + ←/→ (empty slice = all types).
pub const TYPE_CYCLE: &[&[&str]] = &[
    &[],
    &["text"],
    &["link"],
    &["image"],
    &["file"],
    &["html"],
    &["rtf"],
    &["color"],
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickFilters {
    /// Active type filter; empty = all types.
    pub types: Vec<String>,
    pub tag: Option<String>,
    pub sort_newest: bool,
}

impl PickFilters {
    pub fn sort_order(&self) -> SortOrder {
        if self.sort_newest {
            SortOrder::Newest
        } else {
            SortOrder::Oldest
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterBarKind {
    Type,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickAction {
    Insert(String),
    Backspace,
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    PageUp,
    PageDown,
    Home,
    End,
    Accept,
    EditSelected,
    ToggleTypeBar,
    ToggleTagBar,
    ToggleSort,
    TogglePreview,
    ToggleHelp,
    ClearOrCancel,
    Cancel,
}

/// Pure key-to-action mapping. `?` toggles help only when the query is empty; once typing, it
/// inserts a literal `?`.
pub fn to_pick_action(event: KeyEvent, query_empty: bool) -> Option<PickAction> {
    if event.ctrl {
        return match event.key {
            KeyCode::Char(c) => match c.to_ascii_lowercase() {
                'p' => Some(PickAction::MoveUp),
                'n' => Some(PickAction::MoveDown),
                'e' => Some(PickAction::EditSelected),
                't' => Some(PickAction::ToggleTypeBar),
                'g' => Some(PickAction::ToggleTagBar),
                's' => Some(PickAction::ToggleSort),
                'c' => Some(PickAction::Cancel),
                _ => None,
            },
            _ => None,
        };
    }
    if event.alt {
        return None;
    }
    match event.key {
        KeyCode::ArrowUp => Some(PickAction::MoveUp),
        KeyCode::ArrowDown => Some(PickAction::MoveDown),
        KeyCode::ArrowLeft => Some(PickAction::MoveLeft),
        KeyCode::ArrowRight => Some(PickAction::MoveRight),
        KeyCode::PageUp => Some(PickAction::PageUp),
        KeyCode::PageDown => Some(PickAction::PageDown),
        KeyCode::Home => Some(PickAction::Home),
        KeyCode::End => Some(PickAction::End),
        KeyCode::Enter => Some(PickAction::Accept),
        KeyCode::Tab => Some(PickAction::TogglePreview),
        KeyCode::Escape => Some(PickAction::ClearOrCancel),
        KeyCode::Backspace => Some(PickAction::Backspace),
        KeyCode::Char('?') => {
            if query_empty {
                Some(PickAction::ToggleHelp)
            } else {
                Some(PickAction::Insert("?".to_owned()))
            }
        }
        KeyCode::Char(c) if !c.is_control() => Some(PickAction::Insert(c.to_string())),
        KeyCode::Char(_) | KeyCode::Other => None,
    }
}

/// One display row: the paste summary, its collapsed preview text, and its fuzzy match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickRow {
    pub item: CliPasteSummaryDto,
    pub display_text: String,
    pub match_result: FuzzyMatch,
}

/// Side effect the event loop must perform after applying a [`PickAction`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickEffect {
    None,
    Redraw,
    /// Query changed: repaint now, re-query server after search debounce.
    RefetchDebounced,
    /// Filters changed: re-query server immediately.
    RefetchNow,
    Accept(CliPasteSummaryDto),
    Edit(CliPasteSummaryDto),
    Cancel,
}

/// Mutable picker state plus pure action reducer (zero I/O).
#[derive(Debug, Clone)]
pub struct PickState {
    pub query: String,
    pub filters: PickFilters,
    pub tag_names: Vec<String>,
    pub preview_open: bool,
    pub help_open: bool,
    pub filter_bar: Option<FilterBarKind>,
    pub searching: bool,
    pub total: i64,
    pub rows: Vec<PickRow>,
    pub selected: usize,
    window: Vec<CliPasteSummaryDto>,
    search_extra: Vec<CliPasteSummaryDto>,
}

impl PickState {
    pub fn new(query: String, filters: PickFilters, tag_names: Vec<String>) -> Self {
        Self {
            query,
            filters,
            tag_names,
            preview_open: true,
            help_open: false,
            filter_bar: None,
            searching: false,
            total: 0,
            rows: Vec::new(),
            selected: 0,
            window: Vec::new(),
            search_extra: Vec::new(),
        }
    }

    pub fn selected_item(&self) -> Option<&CliPasteSummaryDto> {
        self.rows.get(self.selected).map(|r| &r.item)
    }

    pub fn set_window(&mut self, items: Vec<CliPasteSummaryDto>, total: i64) {
        self.window = items;
        self.total = total;
        self.refilter();
    }

    pub fn set_search_extra(&mut self, items: Vec<CliPasteSummaryDto>) {
        self.search_extra = items;
        self.refilter();
    }

    /// Drops visible rows when filters change so stale items cannot be copied under the new filter.
    pub fn clear_for_refetch(&mut self) {
        self.window.clear();
        self.search_extra.clear();
        self.refilter();
    }

    fn on_query_edited(&mut self) {
        self.search_extra.clear();
        self.refilter();
    }

    pub fn handle(&mut self, action: PickAction, page_size: usize) -> PickEffect {
        match action {
            PickAction::Insert(text) => {
                self.filter_bar = None;
                self.query.push_str(&text);
                self.on_query_edited();
                PickEffect::RefetchDebounced
            }
            PickAction::Backspace => {
                if self.query.is_empty() {
                    PickEffect::None
                } else {
                    self.query = drop_last_codepoint(&self.query);
                    self.on_query_edited();
                    PickEffect::RefetchDebounced
                }
            }
            PickAction::MoveUp => self.move_selection(-1),
            PickAction::MoveDown => self.move_selection(1),
            PickAction::MoveLeft => self.shift_filter_bar(-1),
            PickAction::MoveRight => self.shift_filter_bar(1),
            PickAction::PageUp => self.move_selection(-(page_size.max(1) as isize)),
            PickAction::PageDown => self.move_selection(page_size.max(1) as isize),
            PickAction::Home => self.move_selection_to(0),
            PickAction::End => self.move_selection_to(self.rows.len().saturating_sub(1) as isize),
            PickAction::Accept => {
                if self.filter_bar.is_some() {
                    self.filter_bar = None;
                    PickEffect::Redraw
                } else if let Some(item) = self.selected_item().cloned() {
                    PickEffect::Accept(item)
                } else {
                    PickEffect::None
                }
            }
            PickAction::EditSelected => {
                if let Some(item) = self.selected_item()
                    && EDITABLE_PASTE_TYPES.contains(&item.type_name.as_str())
                {
                    PickEffect::Edit(item.clone())
                } else {
                    PickEffect::None
                }
            }
            PickAction::ToggleTypeBar => self.toggle_filter_bar(FilterBarKind::Type),
            PickAction::ToggleTagBar => self.toggle_filter_bar(FilterBarKind::Tag),
            PickAction::ToggleSort => {
                self.filters.sort_newest = !self.filters.sort_newest;
                PickEffect::RefetchNow
            }
            PickAction::TogglePreview => {
                self.preview_open = !self.preview_open;
                PickEffect::Redraw
            }
            PickAction::ToggleHelp => {
                self.help_open = !self.help_open;
                PickEffect::Redraw
            }
            PickAction::ClearOrCancel => {
                if self.filter_bar.is_some() {
                    self.filter_bar = None;
                    PickEffect::Redraw
                } else if self.help_open {
                    self.help_open = false;
                    PickEffect::Redraw
                } else if !self.query.is_empty() {
                    self.query.clear();
                    self.on_query_edited();
                    PickEffect::RefetchDebounced
                } else {
                    PickEffect::Cancel
                }
            }
            PickAction::Cancel => PickEffect::Cancel,
        }
    }

    fn toggle_filter_bar(&mut self, kind: FilterBarKind) -> PickEffect {
        self.filter_bar = if self.filter_bar == Some(kind) {
            None
        } else {
            Some(kind)
        };
        PickEffect::Redraw
    }

    fn shift_filter_bar(&mut self, delta: isize) -> PickEffect {
        match self.filter_bar {
            None => PickEffect::None,
            Some(FilterBarKind::Type) => {
                self.filters.types = shift_type_stage(&self.filters.types, delta);
                PickEffect::RefetchNow
            }
            Some(FilterBarKind::Tag) => {
                if self.tag_names.is_empty() {
                    PickEffect::None
                } else {
                    self.filters.tag =
                        shift_tag(self.filters.tag.as_deref(), &self.tag_names, delta);
                    PickEffect::RefetchNow
                }
            }
        }
    }

    fn move_selection(&mut self, delta: isize) -> PickEffect {
        self.move_selection_to(self.selected as isize + delta)
    }

    fn move_selection_to(&mut self, index: isize) -> PickEffect {
        let max_idx = self.rows.len().saturating_sub(1) as isize;
        let clamped = index.clamp(0, max_idx) as usize;
        if clamped == self.selected {
            return PickEffect::None;
        }
        self.selected = clamped;
        PickEffect::Redraw
    }

    fn refilter(&mut self) {
        let selected_id = self.rows.get(self.selected).map(|r| r.item.id);
        let server_matched_ids: HashSet<i64> = self.search_extra.iter().map(|i| i.id).collect();

        let mut seen = HashSet::new();
        let mut matched = Vec::new();
        for item in self.window.iter().chain(self.search_extra.iter()) {
            if !seen.insert(item.id) {
                continue;
            }
            let display_text = collapse_preview_whitespace(&item.preview);
            if let Some(m) = fuzzy_match(&self.query, &display_text) {
                matched.push(PickRow {
                    item: item.clone(),
                    display_text,
                    match_result: m,
                });
            } else if server_matched_ids.contains(&item.id) {
                matched.push(PickRow {
                    item: item.clone(),
                    display_text,
                    match_result: FuzzyMatch {
                        score: 0,
                        positions: Vec::new(),
                    },
                });
            }
        }

        if !self.query.trim().is_empty() {
            matched.sort_by_key(|a| std::cmp::Reverse(a.match_result.score));
        }

        self.rows = matched;
        if let Some(id) = selected_id
            && let Some(pos) = self.rows.iter().position(|r| r.item.id == id)
        {
            self.selected = pos;
        } else {
            self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        }
    }
}

pub fn type_stage_index(current: &[String]) -> Option<usize> {
    TYPE_CYCLE.iter().position(|stage| {
        stage.len() == current.len()
            && stage
                .iter()
                .zip(current.iter())
                .all(|(expected, actual)| *expected == actual.as_str())
    })
}

pub fn shift_type_stage(current: &[String], delta: isize) -> Vec<String> {
    let Some(index) = type_stage_index(current) else {
        return Vec::new();
    };
    let len = TYPE_CYCLE.len() as isize;
    let next = (index as isize + delta).rem_euclid(len) as usize;
    TYPE_CYCLE[next].iter().map(|s| (*s).to_owned()).collect()
}

pub fn shift_tag(current: Option<&str>, tag_names: &[String], delta: isize) -> Option<String> {
    let len = (tag_names.len() + 1) as isize;
    let index = match current {
        None => 0isize,
        Some(tag) => tag_names
            .iter()
            .position(|t| t == tag)
            .map(|i| (i + 1) as isize)
            .unwrap_or(0),
    };
    let next = (index + delta).rem_euclid(len) as usize;
    if next == 0 {
        None
    } else {
        tag_names.get(next - 1).cloned()
    }
}

pub fn drop_last_codepoint(text: &str) -> String {
    let mut chars = text.chars();
    let _ = chars.next_back();
    chars.as_str().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i64, preview: &str, type_name: &str) -> CliPasteSummaryDto {
        CliPasteSummaryDto {
            id,
            type_name: type_name.to_owned(),
            source: None,
            size: preview.len() as i64,
            tagged: false,
            create_time: id,
            preview: preview.to_owned(),
            remote: false,
        }
    }

    fn state_with(items: Vec<CliPasteSummaryDto>, tags: Vec<&str>) -> PickState {
        let total = items.len() as i64;
        let mut s = PickState::new(
            String::new(),
            PickFilters {
                types: Vec::new(),
                tag: None,
                sort_newest: true,
            },
            tags.into_iter().map(ToOwned::to_owned).collect(),
        );
        s.set_window(items, total);
        s
    }

    #[test]
    fn typing_filters_rows_and_requests_debounced_refetch() {
        let mut s = state_with(
            vec![
                item(1, "docker compose", "text"),
                item(2, "hello world", "text"),
            ],
            vec![],
        );
        assert_eq!(
            s.handle(PickAction::Insert("dock".into()), 10),
            PickEffect::RefetchDebounced
        );
        assert_eq!(
            s.rows.iter().map(|r| r.item.id).collect::<Vec<_>>(),
            vec![1]
        );
    }

    #[test]
    fn query_ranks_by_score_while_empty_keeps_server_order() {
        let mut s = state_with(
            vec![
                item(1, "a docker at the end docker", "text"),
                item(2, "docker first", "text"),
            ],
            vec![],
        );
        s.handle(PickAction::Insert("docker".into()), 10);
        assert_eq!(
            s.rows.iter().map(|r| r.item.id).collect::<Vec<_>>(),
            vec![2, 1]
        );
        s.handle(PickAction::ClearOrCancel, 10);
        assert_eq!(
            s.rows.iter().map(|r| r.item.id).collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn selection_clamps_and_esc_cascades_filter_help_query_cancel() {
        let mut s = state_with(
            vec![item(1, "one", "text"), item(2, "two", "text")],
            vec!["Work"],
        );
        assert_eq!(s.handle(PickAction::MoveUp, 10), PickEffect::None);
        assert_eq!(s.handle(PickAction::MoveDown, 10), PickEffect::Redraw);
        assert_eq!(s.handle(PickAction::MoveDown, 10), PickEffect::None);
        assert_eq!(s.selected, 1);
        assert_eq!(s.handle(PickAction::Home, 10), PickEffect::Redraw);
        assert_eq!(s.selected, 0);

        s.handle(PickAction::ToggleTagBar, 10);
        assert_eq!(s.handle(PickAction::ClearOrCancel, 10), PickEffect::Redraw);
        assert_eq!(s.filter_bar, None);

        s.handle(PickAction::ToggleHelp, 10);
        assert_eq!(s.handle(PickAction::ClearOrCancel, 10), PickEffect::Redraw);
        assert!(!s.help_open);

        s.handle(PickAction::Insert("o".into()), 10);
        assert_eq!(
            s.handle(PickAction::ClearOrCancel, 10),
            PickEffect::RefetchDebounced
        );
        assert!(s.query.is_empty());
        assert_eq!(s.handle(PickAction::ClearOrCancel, 10), PickEffect::Cancel);
    }

    #[test]
    fn accept_and_edit_gate_on_editable_types() {
        let mut s = state_with(
            vec![item(1, "shot", "image"), item(2, "notes", "text")],
            vec![],
        );
        assert_eq!(s.handle(PickAction::EditSelected, 10), PickEffect::None);
        s.handle(PickAction::MoveDown, 10);
        assert!(matches!(
            s.handle(PickAction::EditSelected, 10),
            PickEffect::Edit(ref it) if it.id == 2
        ));
        assert!(matches!(
            s.handle(PickAction::Accept, 10),
            PickEffect::Accept(ref it) if it.id == 2
        ));
    }

    #[test]
    fn filter_bar_arrows_apply_live_and_enter_closes_without_copying() {
        let mut s = state_with(vec![item(1, "one", "text")], vec!["Work", "Home"]);
        assert_eq!(s.handle(PickAction::MoveRight, 10), PickEffect::None);
        assert_eq!(s.handle(PickAction::ToggleTypeBar, 10), PickEffect::Redraw);
        assert_eq!(s.filter_bar, Some(FilterBarKind::Type));
        assert_eq!(s.handle(PickAction::MoveRight, 10), PickEffect::RefetchNow);
        assert_eq!(s.filters.types, vec!["text"]);
        assert_eq!(s.handle(PickAction::MoveLeft, 10), PickEffect::RefetchNow);
        assert!(s.filters.types.is_empty());

        s.handle(PickAction::ToggleTagBar, 10);
        assert_eq!(s.filter_bar, Some(FilterBarKind::Tag));
        assert_eq!(s.handle(PickAction::MoveRight, 10), PickEffect::RefetchNow);
        assert_eq!(s.filters.tag.as_deref(), Some("Work"));
        assert_eq!(s.handle(PickAction::Accept, 10), PickEffect::Redraw);
        assert_eq!(s.filter_bar, None);

        assert_eq!(s.handle(PickAction::ToggleSort, 10), PickEffect::RefetchNow);
        assert!(!s.filters.sort_newest);
    }

    #[test]
    fn server_results_survive_local_filter_and_drop_on_query_edit() {
        let mut s = state_with(vec![item(1, "some page title", "text")], vec![]);
        s.handle(PickAction::Insert("chrome".into()), 10);
        assert!(s.rows.is_empty());
        s.set_search_extra(vec![item(9, "matched via source", "text")]);
        assert_eq!(
            s.rows.iter().map(|r| r.item.id).collect::<Vec<_>>(),
            vec![9]
        );
        s.set_window(
            vec![
                item(1, "chrome settings", "text"),
                item(2, "unrelated", "text"),
            ],
            2,
        );
        assert_eq!(
            s.rows.iter().map(|r| r.item.id).collect::<Vec<_>>(),
            vec![1, 9]
        );
        s.handle(PickAction::Insert("x".into()), 10);
        assert!(s.rows.is_empty());
    }

    #[test]
    fn tag_and_type_shifts_wrap_and_preserve_selection_by_id() {
        let tags = vec!["Work".to_owned(), "Home".to_owned()];
        assert_eq!(shift_tag(None, &tags, 1).as_deref(), Some("Work"));
        assert_eq!(shift_tag(Some("Work"), &tags, 1).as_deref(), Some("Home"));
        assert_eq!(shift_tag(Some("Home"), &tags, 1), None);
        assert_eq!(shift_tag(None, &tags, -1).as_deref(), Some("Home"));

        assert_eq!(shift_type_stage(&[], 1), vec!["text"]);
        assert_eq!(shift_type_stage(&[], -1), vec!["color"]);
        assert!(shift_type_stage(&["color".into()], 1).is_empty());
        assert!(shift_type_stage(&["text".into(), "link".into()], 1).is_empty());

        assert_eq!(drop_last_codepoint("a🎉"), "a");
        assert_eq!(drop_last_codepoint(""), "");

        let mut s = state_with(
            vec![
                item(3, "three", "text"),
                item(2, "two", "text"),
                item(1, "one", "text"),
            ],
            vec![],
        );
        s.handle(PickAction::MoveDown, 10);
        assert_eq!(s.selected_item().unwrap().id, 2);
        s.set_window(
            vec![
                item(9, "edited", "text"),
                item(3, "three", "text"),
                item(2, "two", "text"),
                item(1, "one", "text"),
            ],
            4,
        );
        assert_eq!(s.selected_item().unwrap().id, 2);
    }

    #[test]
    fn key_mapping_matches_kotlin() {
        assert_eq!(
            to_pick_action(KeyEvent::ctrl('p'), true),
            Some(PickAction::MoveUp)
        );
        assert_eq!(
            to_pick_action(KeyEvent::ctrl('e'), true),
            Some(PickAction::EditSelected)
        );
        assert_eq!(
            to_pick_action(KeyEvent::ctrl('c'), true),
            Some(PickAction::Cancel)
        );
        assert_eq!(
            to_pick_action(KeyEvent::simple(KeyCode::ArrowUp), true),
            Some(PickAction::MoveUp)
        );
        assert_eq!(
            to_pick_action(KeyEvent::simple(KeyCode::Enter), true),
            Some(PickAction::Accept)
        );
        assert_eq!(
            to_pick_action(KeyEvent::simple(KeyCode::Tab), true),
            Some(PickAction::TogglePreview)
        );
        assert_eq!(
            to_pick_action(KeyEvent::simple(KeyCode::Escape), true),
            Some(PickAction::ClearOrCancel)
        );
        assert_eq!(
            to_pick_action(KeyEvent::simple(KeyCode::Char('?')), true),
            Some(PickAction::ToggleHelp)
        );
        assert_eq!(
            to_pick_action(KeyEvent::simple(KeyCode::Char('?')), false),
            Some(PickAction::Insert("?".into()))
        );
        assert_eq!(
            to_pick_action(KeyEvent::simple(KeyCode::Char('剪')), true),
            Some(PickAction::Insert("剪".into()))
        );
        assert_eq!(to_pick_action(KeyEvent::simple(KeyCode::Other), true), None);
        assert_eq!(to_pick_action(KeyEvent::alt('x'), true), None);
    }
}
