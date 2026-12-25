//! Selection state, Shift+click multi-selection, keyboard stepping, and settled action-target
//! validation for [`HistoryStore`].

use crosspaste_ui_core::{
    PasteCardViewModel, click_select_history_item, move_history_selection,
    reconcile_history_selection,
};

use super::HistoryStore;

impl HistoryStore {
    /// Primary (first) selected paste ID.
    pub fn selected_id(&self) -> Option<i64> {
        self.selected_ids.first().copied()
    }

    /// All selected paste IDs in click order (for Shift+click multi-selection).
    pub fn selected_ids(&self) -> &[i64] {
        &self.selected_ids
    }

    pub fn is_selected(&self, paste_id: i64) -> bool {
        self.selected_ids.contains(&paste_id)
    }

    /// Returns the selected paste ID only when the displayed rows match the visible search text
    /// and active query AND the selected row is currently present in `items`, preventing
    /// accidental paste of stale rows or rows temporarily omitted during a boundary rebase.
    pub fn selected_paste_id_for_action(&self) -> Option<i64> {
        self.selected_paste_ids_for_action().into_iter().next()
    }

    /// Returns all currently valid selected paste IDs in ordered multi-selection order.
    pub fn selected_paste_ids_for_action(&self) -> Vec<i64> {
        if !self.is_display_current() {
            return Vec::new();
        }
        self.selected_ids
            .iter()
            .copied()
            .filter(|id| self.items.iter().any(|item| item.id == *id))
            .collect()
    }

    /// Returns the paste ID at `index` (e.g. for `Ctrl+1..9`) only when the displayed rows match
    /// the current search text and filters, preventing stale results from being copied during
    /// debounce or an in-flight query.
    pub fn paste_id_at_index_for_action(&self, index: usize) -> Option<i64> {
        if !self.is_display_current() {
            return None;
        }
        self.items.get(index).map(|item| item.id)
    }

    /// Validates an explicit `paste_id` against the settled visible result set before copying.
    pub fn paste_id_for_action(&self, paste_id: i64) -> Option<i64> {
        if !self.is_display_current() {
            return None;
        }
        self.items
            .iter()
            .any(|item| item.id == paste_id)
            .then_some(paste_id)
    }

    pub fn selected_item(&self) -> Option<&PasteCardViewModel> {
        let selected_id = self.selected_id()?;
        self.items.iter().find(|item| item.id == selected_id)
    }

    /// Selects the first card if available.
    pub fn select_first(&mut self) {
        self.selected_ids.clear();
        self.tail.pending_reconcile_primary_idx = None;
        if let Some(first) = self.items.first() {
            self.selected_ids.push(first.id);
        }
    }

    /// Selects a single specific paste by stable ID if present in the current window.
    pub fn select_id(&mut self, paste_id: i64) -> bool {
        if self.items.iter().any(|item| item.id == paste_id)
            && self.selected_ids.as_slice() != [paste_id]
        {
            self.selected_ids.clear();
            self.selected_ids.push(paste_id);
            self.tail.pending_reconcile_primary_idx = None;
            true
        } else {
            false
        }
    }

    /// Handles card press with optional Shift modifier for ordered multi-selection,
    /// keeping at least one card selected (matching Kotlin `PasteSelectionViewModel.clickSelectedIndex`).
    pub fn click_select_id(&mut self, paste_id: i64, shift_pressed: bool) -> bool {
        if !self.items.iter().any(|item| item.id == paste_id) {
            return false;
        }
        // While a background tail refresh is pending, `selected_ids` intentionally retains
        // not-yet-reconciled IDs (which may be absent from the temporary head window). Preserve
        // those pending IDs instead of falling back to `items[0]` so Shift-clicking a visible card
        // never selects or pastes an unrelated first card; `apply_tail_fetch` will reconcile once
        // the refresh completes.
        if shift_pressed && self.tail.is_in_flight() && !self.selected_ids.is_empty() {
            if let Some(pos) = self.selected_ids.iter().position(|&id| id == paste_id) {
                if self.selected_ids.len() > 1 {
                    self.selected_ids.remove(pos);
                    self.tail.pending_reconcile_primary_idx = None;
                    return true;
                }
                return false;
            }
            self.selected_ids.push(paste_id);
            self.tail.pending_reconcile_primary_idx = None;
            return true;
        }

        let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        let result =
            click_select_history_item(&item_ids, &self.selected_ids, paste_id, shift_pressed);
        if result.changed {
            self.selected_ids = result.selected_ids;
            self.tail.pending_reconcile_primary_idx = None;
            true
        } else {
            false
        }
    }

    /// Moves selection backward (`delta < 0`) or forward (`delta > 0`) within the current list bounds,
    /// stepping from the min/max multi-selected index and collapsing to the newly highlighted card
    /// (matching Kotlin `selectPrev` / `selectNext`).
    pub fn move_selection(&mut self, delta: isize) -> bool {
        self.tail.pending_reconcile_primary_idx = None;
        let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        let clamped_delta =
            i32::try_from(delta).unwrap_or(if delta < 0 { i32::MIN } else { i32::MAX });
        let result = move_history_selection(&item_ids, &self.selected_ids, clamped_delta);
        self.selected_ids = result.selected_ids;
        result.changed
    }

    pub(super) fn reconcile_selection(&mut self, prev_primary_idx: Option<usize>) {
        let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        let prev_idx = prev_primary_idx.and_then(|idx| u32::try_from(idx).ok());
        self.selected_ids =
            reconcile_history_selection(&item_ids, &self.selected_ids, false, prev_idx);
    }
}
