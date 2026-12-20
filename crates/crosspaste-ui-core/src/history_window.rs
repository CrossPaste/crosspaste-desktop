//! Shared pure presentation-layer reducer for desktop `HistoryStore` windows.
//!
//! Consolidates the duplicated clipboard-history pagination, keyset ordering, contiguous live
//! snapshot merging, tail-refresh deferral/retry, in-place removal detection, and ordered
//! multi-selection state machine across macOS, Windows, and Linux so every shell stays a thin
//! adapter around one verified source of truth.
//!
//! All APIs operate on lightweight [`HistoryItemKey`] (`(id, created_at_ms)`) pairs and item IDs
//! rather than full [`crate::PasteCardViewModel`] lists so FFI crossings stay small and fast.

use std::collections::HashSet;

use crate::model::{DEFAULT_HISTORY_LIMIT, HistoryCursor};

/// Minimal keyset identity for a history card in `(created_at_ms DESC, id DESC)` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HistoryItemKey {
    pub id: i64,
    pub created_at_ms: i64,
}

/// Deduplicated index subsets for combining a head page and tail pages without cloning items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeduplicatedWindowIndices {
    pub head_indices: Vec<u32>,
    pub tail_indices: Vec<u32>,
}

/// Result of a pure selection transition (click or keyboard move).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySelectionChange {
    pub selected_ids: Vec<i64>,
    pub changed: bool,
    pub should_scroll_into_view: bool,
}

/// Metadata identifying a background tail-refresh job triggered after a live first-page update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTailRefreshSpec {
    pub initial_cursor: HistoryCursor,
    pub target_extra_count: u32,
    pub generation: u64,
    pub revision: u64,
}

/// Lightweight read-only snapshot of [`HistoryWindowReducer`] state synchronized to shell stores
/// after each transition so UI reads stay local with zero FFI overhead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryWindowStateSnapshot {
    pub current_generation: u64,
    pub displayed_generation: u64,
    pub last_applied_revision: u64,
    pub is_snapshot_current: bool,
    pub next_cursor: Option<HistoryCursor>,
    pub has_more: bool,
    pub is_loading_more: bool,
    pub is_refreshing_tail: bool,
    pub is_auto_load_more_paused: bool,
    pub extra_pages_count: u32,
    pub selected_ids: Vec<i64>,
    pub selected_id: Option<i64>,
    pub primary_scroll_target_id: Option<i64>,
}

/// Transition effect returned by [`HistoryWindowReducer::apply_snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySnapshotApplyEffect {
    pub applied: bool,
    pub generation_changed: bool,
    pub cancel_load_more: bool,
    pub cancel_tail_refresh: bool,
    /// Indices into the *previous* item list that remain strictly older than the new first page's
    /// last item (in keyset order, deduplicated against the new first page).
    pub surviving_existing_tail_indices: Vec<u32>,
    /// Present when the shell should launch a background tail refresh from `initial_cursor`.
    pub start_tail_refresh: Option<HistoryTailRefreshSpec>,
    pub is_in_place_removal: bool,
    pub should_scroll_to_top: bool,
    pub should_trigger_load_more: bool,
    pub state: HistoryWindowStateSnapshot,
}

/// Decision returned by [`HistoryWindowReducer::begin_load_more`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryLoadMoreDecision {
    /// Load-more cannot start right now (unsubscribed, stale generation, already loading,
    /// exhausted, or auto-retry paused on a previously failed cursor/tail refresh).
    Noop,
    /// A background tail refresh is currently in flight; load-more has been deferred until it
    /// reconciles `next_cursor` and `has_more`.
    DeferredUntilTailRefresh,
    /// A previous tail refresh failed; retry that tail refresh first before appending further pages.
    RetryTailRefresh { spec: HistoryTailRefreshSpec },
    /// Issue a `query_history_page` call for the given `(generation, revision, cursor)`.
    FetchPage {
        generation: u64,
        revision: u64,
        cursor: HistoryCursor,
    },
}

/// Outcome of [`HistoryWindowReducer::begin_load_more`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryLoadMoreResult {
    pub decision: HistoryLoadMoreDecision,
    pub state: HistoryWindowStateSnapshot,
}

/// Transition effect returned by [`HistoryWindowReducer::apply_next_page`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryNextPageApplyEffect {
    pub applied: bool,
    /// Indices into the incoming `page_items` slice that are new (not already in the window).
    pub appended_page_indices: Vec<u32>,
    pub state: HistoryWindowStateSnapshot,
}

/// Transition effect returned by [`HistoryWindowReducer::apply_tail_refresh_result`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTailRefreshApplyEffect {
    pub applied: bool,
    pub succeeded: bool,
    /// Indices into `collected_items` that are unique relative to `first_page_items`.
    pub deduped_collected_indices: Vec<u32>,
    pub is_in_place_removal: bool,
    pub should_trigger_load_more: bool,
    pub state: HistoryWindowStateSnapshot,
}

/// Outcome of a selection mutation on [`HistoryWindowReducer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySelectionApplyEffect {
    pub changed: bool,
    pub should_scroll_into_view: bool,
    pub state: HistoryWindowStateSnapshot,
}

/// Returns `true` when `lhs` is strictly older than `rhs` in `(created_at_ms DESC, id DESC)`
/// keyset pagination order.
#[must_use]
pub fn is_history_item_strictly_older(lhs: HistoryItemKey, rhs: HistoryItemKey) -> bool {
    (lhs.created_at_ms, lhs.id) < (rhs.created_at_ms, rhs.id)
}

/// Returns `true` when `next_ids` removes at least one item from `previous_ids` without
/// prepending a brand-new item at index 0 (e.g., deleting a clipboard item in place).
#[must_use]
pub fn is_history_in_place_removal(previous_ids: &[i64], next_ids: &[i64]) -> bool {
    if previous_ids.is_empty() || next_ids.is_empty() {
        return false;
    }
    let previous_set: HashSet<i64> = previous_ids.iter().copied().collect();
    let next_set: HashSet<i64> = next_ids.iter().copied().collect();
    if !previous_set.iter().any(|id| !next_set.contains(id)) {
        return false;
    }
    if let Some(&next_first) = next_ids.first()
        && !previous_set.contains(&next_first)
    {
        return false;
    }
    true
}

/// Returns indices into `existing_items` whose keyset position is strictly older than
/// `head_items.last()` and whose ID is unique relative to `head_items` and earlier kept entries.
///
/// Keeps loaded extra pages contiguous with a refreshed first page without gaps or duplicates.
#[must_use]
pub fn filter_contiguous_tail_indices(
    head_items: &[HistoryItemKey],
    existing_items: &[HistoryItemKey],
) -> Vec<u32> {
    let Some(&boundary) = head_items.last() else {
        return Vec::new();
    };
    let mut seen: HashSet<i64> = head_items.iter().map(|item| item.id).collect();
    let mut indices = Vec::new();
    for (idx, candidate) in existing_items.iter().enumerate() {
        if is_history_item_strictly_older(*candidate, boundary)
            && seen.insert(candidate.id)
            && let Ok(index) = u32::try_from(idx)
        {
            indices.push(index);
        }
    }
    indices
}

/// Returns indices into `tail_ids` whose IDs do not appear in `head_ids` or earlier in `tail_ids`.
#[must_use]
pub fn dedupe_tail_indices(head_ids: &[i64], tail_ids: &[i64]) -> Vec<u32> {
    let mut seen: HashSet<i64> = HashSet::with_capacity(head_ids.len() + tail_ids.len());
    seen.extend(head_ids.iter().copied());
    let mut indices = Vec::with_capacity(tail_ids.len());
    for (idx, &id) in tail_ids.iter().enumerate() {
        if seen.insert(id)
            && let Ok(index) = u32::try_from(idx)
        {
            indices.push(index);
        }
    }
    indices
}

/// Returns deduplicated index subsets for combining `head_ids` followed by `tail_ids`.
#[must_use]
pub fn dedupe_head_and_tail_indices(
    head_ids: &[i64],
    tail_ids: &[i64],
) -> DeduplicatedWindowIndices {
    let mut seen: HashSet<i64> = HashSet::with_capacity(head_ids.len() + tail_ids.len());
    let mut head_indices = Vec::with_capacity(head_ids.len());
    for (idx, &id) in head_ids.iter().enumerate() {
        if seen.insert(id)
            && let Ok(index) = u32::try_from(idx)
        {
            head_indices.push(index);
        }
    }
    let mut tail_indices = Vec::with_capacity(tail_ids.len());
    for (idx, &id) in tail_ids.iter().enumerate() {
        if seen.insert(id)
            && let Ok(index) = u32::try_from(idx)
        {
            tail_indices.push(index);
        }
    }
    DeduplicatedWindowIndices {
        head_indices,
        tail_indices,
    }
}

/// Deduplicates `ids` while preserving their original order.
#[must_use]
fn dedupe_ids_preserve_order(ids: &[i64]) -> Vec<i64> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

/// Returns the valid selected IDs in click order, falling back to `[item_ids[0]]` when
/// `item_ids` is non-empty and none of `current_selected_ids` remain visible.
#[must_use]
pub fn effective_selected_history_ids(item_ids: &[i64], current_selected_ids: &[i64]) -> Vec<i64> {
    if item_ids.is_empty() {
        return Vec::new();
    }
    let valid: HashSet<i64> = item_ids.iter().copied().collect();
    let mut seen = HashSet::with_capacity(current_selected_ids.len());
    let mut resolved = Vec::with_capacity(current_selected_ids.len());
    for &id in current_selected_ids {
        if valid.contains(&id) && seen.insert(id) {
            resolved.push(id);
        }
    }
    if resolved.is_empty() {
        resolved.push(item_ids[0]);
    }
    resolved
}

/// Resolves the zero-based index of the primary (first) selected paste ID inside `item_ids`.
#[must_use]
pub fn resolve_primary_selected_index(item_ids: &[i64], selected_ids: &[i64]) -> Option<u32> {
    let primary = *selected_ids.first()?;
    let idx = item_ids.iter().position(|&id| id == primary)?;
    u32::try_from(idx).ok()
}

/// Pure click-selection reducer matching Kotlin `PasteSelectionViewModel.clickSelectedIndex`:
/// - Without Shift: collapses selection to `[clicked_id]` and requests scroll-into-view.
/// - With Shift: toggles `clicked_id` in ordered multi-selection, keeping at least one card
///   selected and only scrolling into view when adding a card.
#[must_use]
pub fn click_select_history_item(
    item_ids: &[i64],
    current_selected_ids: &[i64],
    clicked_id: i64,
    is_shift_pressed: bool,
) -> HistorySelectionChange {
    if !item_ids.contains(&clicked_id) {
        return HistorySelectionChange {
            selected_ids: dedupe_ids_preserve_order(current_selected_ids),
            changed: false,
            should_scroll_into_view: false,
        };
    }

    if !is_shift_pressed {
        let next = vec![clicked_id];
        let changed = current_selected_ids != next.as_slice();
        return HistorySelectionChange {
            selected_ids: next,
            changed,
            should_scroll_into_view: true,
        };
    }

    let mut effective = effective_selected_history_ids(item_ids, current_selected_ids);
    if let Some(pos) = effective.iter().position(|&id| id == clicked_id) {
        if effective.len() > 1 {
            effective.remove(pos);
            let changed = current_selected_ids != effective.as_slice();
            HistorySelectionChange {
                selected_ids: effective,
                changed,
                should_scroll_into_view: false,
            }
        } else {
            let changed = current_selected_ids != effective.as_slice();
            HistorySelectionChange {
                selected_ids: effective,
                changed,
                should_scroll_into_view: false,
            }
        }
    } else {
        effective.push(clicked_id);
        HistorySelectionChange {
            selected_ids: effective,
            changed: true,
            should_scroll_into_view: true,
        }
    }
}

/// Pure keyboard-navigation selection reducer matching Kotlin `selectPrev` / `selectNext`:
/// - When moving backward (`delta < 0`), steps from `min_selected_index + delta` clamped to `0`.
/// - When moving forward (`delta > 0`), steps from `max_selected_index + delta` clamped to `len - 1`.
/// - Collapses any multi-selection to the newly focused card.
#[must_use]
pub fn move_history_selection(
    item_ids: &[i64],
    current_selected_ids: &[i64],
    delta: i32,
) -> HistorySelectionChange {
    if item_ids.is_empty() {
        return HistorySelectionChange {
            selected_ids: Vec::new(),
            changed: !current_selected_ids.is_empty(),
            should_scroll_into_view: false,
        };
    }

    let effective = effective_selected_history_ids(item_ids, current_selected_ids);
    let mut min_idx: Option<usize> = None;
    let mut max_idx: Option<usize> = None;
    let mut first_idx: Option<usize> = None;
    for id in effective {
        if let Some(idx) = item_ids.iter().position(|&candidate| candidate == id) {
            if first_idx.is_none() {
                first_idx = Some(idx);
            }
            min_idx = Some(min_idx.map_or(idx, |m| m.min(idx)));
            max_idx = Some(max_idx.map_or(idx, |m| m.max(idx)));
        }
    }

    let last_valid = item_ids.len() - 1;
    let target_idx = if delta < 0 {
        let base = min_idx.unwrap_or(0);
        base.saturating_sub(delta.unsigned_abs() as usize)
    } else if delta > 0 {
        let base = max_idx.unwrap_or(0);
        base.saturating_add(delta as usize).min(last_valid)
    } else {
        first_idx.unwrap_or(0)
    };

    let target_id = item_ids[target_idx];
    let next = vec![target_id];
    let changed = current_selected_ids != next.as_slice();
    HistorySelectionChange {
        selected_ids: next,
        changed,
        should_scroll_into_view: true,
    }
}

/// Reconciles selection after a snapshot, page append, or tail refresh updates `item_ids`:
/// - Empty list clears selection.
/// - `reset_to_first` selects `[item_ids[0]]`.
/// - Otherwise preserves any still-visible selected IDs in click order; if all previously selected
///   items disappeared, falls back to `previous_primary_index` clamped into bounds (or index 0).
#[must_use]
pub fn reconcile_history_selection(
    item_ids: &[i64],
    current_selected_ids: &[i64],
    reset_to_first: bool,
    previous_primary_index: Option<u32>,
) -> Vec<i64> {
    if item_ids.is_empty() {
        return Vec::new();
    }
    if reset_to_first {
        return vec![item_ids[0]];
    }
    let valid: HashSet<i64> = item_ids.iter().copied().collect();
    let mut seen = HashSet::with_capacity(current_selected_ids.len());
    let mut preserved = Vec::with_capacity(current_selected_ids.len());
    for &id in current_selected_ids {
        if valid.contains(&id) && seen.insert(id) {
            preserved.push(id);
        }
    }
    if !preserved.is_empty() {
        return preserved;
    }
    let fallback_idx = previous_primary_index
        .map(|idx| (idx as usize).min(item_ids.len() - 1))
        .unwrap_or(0);
    vec![item_ids[fallback_idx]]
}

/// Stateful pagination, live-snapshot merge, tail-refresh, and selection reducer shared by
/// desktop `HistoryStore` implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryWindowReducer {
    page_size: u32,
    current_generation: u64,
    displayed_generation: u64,
    last_applied_revision: u64,
    item_keys: Vec<HistoryItemKey>,
    extra_pages_count: usize,
    next_cursor: Option<HistoryCursor>,
    failed_load_more_cursor: Option<HistoryCursor>,
    has_more: bool,
    is_loading_more: bool,
    is_refreshing_tail: bool,
    pending_load_more: bool,
    tail_refresh_retry: Option<HistoryTailRefreshSpec>,
    selected_ids: Vec<i64>,
    last_interacted_id: Option<i64>,
}

impl Default for HistoryWindowReducer {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_LIMIT)
    }
}

impl HistoryWindowReducer {
    #[must_use]
    pub fn new(page_size: u32) -> Self {
        let normalized = if page_size == 0 {
            DEFAULT_HISTORY_LIMIT
        } else {
            page_size
        };
        Self {
            page_size: normalized,
            current_generation: 0,
            displayed_generation: 0,
            last_applied_revision: 0,
            item_keys: Vec::new(),
            extra_pages_count: 0,
            next_cursor: None,
            failed_load_more_cursor: None,
            has_more: false,
            is_loading_more: false,
            is_refreshing_tail: false,
            pending_load_more: false,
            tail_refresh_retry: None,
            selected_ids: Vec::new(),
            last_interacted_id: None,
        }
    }

    #[must_use]
    pub fn page_size(&self) -> u32 {
        self.page_size
    }

    #[must_use]
    pub fn is_snapshot_current(&self) -> bool {
        self.current_generation > 0 && self.displayed_generation == self.current_generation
    }

    #[must_use]
    pub fn is_auto_load_more_paused(&self) -> bool {
        self.tail_refresh_retry.is_some()
            || (self.failed_load_more_cursor.is_some()
                && self.failed_load_more_cursor == self.next_cursor)
    }

    #[must_use]
    pub fn state(&self) -> HistoryWindowStateSnapshot {
        let is_snapshot_current = self.is_snapshot_current();
        let primary_scroll_target_id = if !is_snapshot_current || self.item_keys.is_empty() {
            None
        } else if let Some(last) = self.last_interacted_id
            && self.item_keys.iter().any(|k| k.id == last)
        {
            Some(last)
        } else {
            self.selected_ids
                .first()
                .copied()
                .or_else(|| self.item_keys.first().map(|k| k.id))
        };

        HistoryWindowStateSnapshot {
            current_generation: self.current_generation,
            displayed_generation: self.displayed_generation,
            last_applied_revision: self.last_applied_revision,
            is_snapshot_current,
            next_cursor: self.next_cursor,
            has_more: self.has_more,
            is_loading_more: self.is_loading_more,
            is_refreshing_tail: self.is_refreshing_tail,
            is_auto_load_more_paused: self.is_auto_load_more_paused(),
            extra_pages_count: u32::try_from(self.extra_pages_count).unwrap_or(u32::MAX),
            selected_ids: self.selected_ids.clone(),
            selected_id: self.selected_ids.first().copied(),
            primary_scroll_target_id,
        }
    }

    /// Starts a new live subscription cycle, resetting transient pagination state and advancing
    /// `current_generation` while keeping previously rendered items until the first snapshot lands.
    pub fn begin_subscription(&mut self) -> HistoryWindowStateSnapshot {
        self.extra_pages_count = 0;
        self.next_cursor = None;
        self.failed_load_more_cursor = None;
        self.is_loading_more = false;
        self.is_refreshing_tail = false;
        self.pending_load_more = false;
        self.tail_refresh_retry = None;
        self.current_generation = self.current_generation.wrapping_add(1);
        self.last_applied_revision = 0;
        self.state()
    }

    /// Clears transient in-flight pagination flags when the subscription detaches.
    pub fn deactivate(&mut self) -> HistoryWindowStateSnapshot {
        self.extra_pages_count = 0;
        self.failed_load_more_cursor = None;
        self.is_loading_more = false;
        self.is_refreshing_tail = false;
        self.pending_load_more = false;
        self.tail_refresh_retry = None;
        self.state()
    }

    /// Advances `current_generation` for a new search/filter query, clearing pagination, retry
    /// state, and selection so stale results cannot be pasted or paginated.
    pub fn begin_new_query(&mut self) -> HistoryWindowStateSnapshot {
        self.current_generation = self.current_generation.wrapping_add(1);
        self.last_applied_revision = 0;
        self.extra_pages_count = 0;
        self.next_cursor = None;
        self.failed_load_more_cursor = None;
        self.has_more = false;
        self.is_loading_more = false;
        self.is_refreshing_tail = false;
        self.pending_load_more = false;
        self.tail_refresh_retry = None;
        self.selected_ids.clear();
        self.last_interacted_id = None;
        self.state()
    }

    /// Clears the failed-cursor auto-retry pause (e.g., on window open reset).
    pub fn clear_failed_load_more_cursor(&mut self) -> HistoryWindowStateSnapshot {
        self.failed_load_more_cursor = None;
        self.state()
    }

    /// Applies a live first-page snapshot from `crosspaste-ui-core`, discarding stale generations
    /// and older revisions, keeping loaded extra pages contiguous in `(created_at_ms, id)` order,
    /// scheduling a background tail refresh when needed, and reconciling selection.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_snapshot(
        &mut self,
        query_generation: u64,
        revision: u64,
        head_items: &[HistoryItemKey],
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
        has_host: bool,
        reset_selection_on_generation_change: bool,
    ) -> HistorySnapshotApplyEffect {
        if query_generation != self.current_generation || revision < self.last_applied_revision {
            return HistorySnapshotApplyEffect {
                applied: false,
                generation_changed: false,
                cancel_load_more: false,
                cancel_tail_refresh: false,
                surviving_existing_tail_indices: Vec::new(),
                start_tail_refresh: None,
                is_in_place_removal: false,
                should_scroll_to_top: false,
                should_trigger_load_more: false,
                state: self.state(),
            };
        }

        let generation_changed = query_generation != self.displayed_generation;
        let previous_ids: Vec<i64> = self.item_keys.iter().map(|k| k.id).collect();
        let previous_primary_index = if generation_changed {
            None
        } else {
            resolve_primary_selected_index(&previous_ids, &self.selected_ids)
        };

        self.displayed_generation = query_generation;
        self.last_applied_revision = revision;
        self.failed_load_more_cursor = None;
        self.tail_refresh_retry = None;

        let mut cancel_load_more = false;
        if self.is_loading_more {
            if !generation_changed {
                self.pending_load_more = true;
            }
            self.is_loading_more = false;
            cancel_load_more = true;
        }

        let should_replace_only =
            generation_changed || self.extra_pages_count == 0 || !has_more || head_items.is_empty();

        if should_replace_only {
            self.is_refreshing_tail = false;
            self.extra_pages_count = 0;
            self.item_keys = head_items.to_vec();
            self.next_cursor = next_cursor;
            self.has_more = has_more;

            let next_ids: Vec<i64> = self.item_keys.iter().map(|k| k.id).collect();
            let is_in_place_removal =
                !generation_changed && is_history_in_place_removal(&previous_ids, &next_ids);
            self.reconcile_selection_internal(
                generation_changed && reset_selection_on_generation_change,
                previous_primary_index,
            );
            let should_trigger_load_more = if self.pending_load_more {
                self.pending_load_more = false;
                self.has_more
            } else {
                false
            };

            return HistorySnapshotApplyEffect {
                applied: true,
                generation_changed,
                cancel_load_more,
                cancel_tail_refresh: true,
                surviving_existing_tail_indices: Vec::new(),
                start_tail_refresh: None,
                is_in_place_removal,
                should_scroll_to_top: generation_changed && !self.item_keys.is_empty(),
                should_trigger_load_more,
                state: self.state(),
            };
        }

        // Preserve previously loaded rows strictly older than the refreshed first page's tail.
        let surviving_indices = filter_contiguous_tail_indices(head_items, &self.item_keys);
        let mut next_keys = Vec::with_capacity(head_items.len() + surviving_indices.len());
        next_keys.extend_from_slice(head_items);
        for &idx in &surviving_indices {
            next_keys.push(self.item_keys[idx as usize]);
        }
        let next_ids: Vec<i64> = next_keys.iter().map(|k| k.id).collect();
        let is_in_place_removal =
            !generation_changed && is_history_in_place_removal(&previous_ids, &next_ids);

        self.extra_pages_count = surviving_indices.len();
        self.item_keys = next_keys;

        if surviving_indices.is_empty() {
            self.is_refreshing_tail = false;
            self.next_cursor = next_cursor;
            self.has_more = has_more;
            self.reconcile_selection_internal(
                generation_changed && reset_selection_on_generation_change,
                previous_primary_index,
            );
            let should_trigger_load_more = if self.pending_load_more {
                self.pending_load_more = false;
                self.has_more
            } else {
                false
            };
            return HistorySnapshotApplyEffect {
                applied: true,
                generation_changed,
                cancel_load_more,
                cancel_tail_refresh: true,
                surviving_existing_tail_indices: Vec::new(),
                start_tail_refresh: None,
                is_in_place_removal,
                should_scroll_to_top: generation_changed && !self.item_keys.is_empty(),
                should_trigger_load_more,
                state: self.state(),
            };
        }

        self.reconcile_selection_internal(
            generation_changed && reset_selection_on_generation_change,
            previous_primary_index,
        );

        let (start_tail_refresh, cancel_tail_refresh) = match (next_cursor, has_host) {
            (Some(first_page_cursor), true) => {
                self.is_refreshing_tail = true;
                (
                    Some(HistoryTailRefreshSpec {
                        initial_cursor: first_page_cursor,
                        target_extra_count: u32::try_from(surviving_indices.len())
                            .unwrap_or(u32::MAX),
                        generation: self.current_generation,
                        revision,
                    }),
                    false,
                )
            }
            _ => {
                self.is_refreshing_tail = false;
                (None, true)
            }
        };

        HistorySnapshotApplyEffect {
            applied: true,
            generation_changed,
            cancel_load_more,
            cancel_tail_refresh,
            surviving_existing_tail_indices: surviving_indices,
            start_tail_refresh,
            is_in_place_removal,
            should_scroll_to_top: generation_changed && !self.item_keys.is_empty(),
            should_trigger_load_more: false,
            state: self.state(),
        }
    }

    /// Evaluates whether a load-more request should proceed, defer behind an in-flight tail
    /// refresh, retry a previously failed tail refresh, or fetch the next cursor page.
    pub fn begin_load_more(
        &mut self,
        is_subscribed: bool,
        allow_retry_failed_cursor: bool,
    ) -> HistoryLoadMoreResult {
        if !is_subscribed || !self.is_snapshot_current() || self.is_loading_more {
            return HistoryLoadMoreResult {
                decision: HistoryLoadMoreDecision::Noop,
                state: self.state(),
            };
        }

        if self.is_refreshing_tail {
            self.pending_load_more = true;
            return HistoryLoadMoreResult {
                decision: HistoryLoadMoreDecision::DeferredUntilTailRefresh,
                state: self.state(),
            };
        }

        if let Some(retry_spec) = self.tail_refresh_retry.take() {
            if !allow_retry_failed_cursor {
                self.tail_refresh_retry = Some(retry_spec);
                return HistoryLoadMoreResult {
                    decision: HistoryLoadMoreDecision::Noop,
                    state: self.state(),
                };
            }
            self.pending_load_more = self.has_more && self.next_cursor.is_some();
            self.is_refreshing_tail = true;
            return HistoryLoadMoreResult {
                decision: HistoryLoadMoreDecision::RetryTailRefresh { spec: retry_spec },
                state: self.state(),
            };
        }

        if !self.has_more {
            return HistoryLoadMoreResult {
                decision: HistoryLoadMoreDecision::Noop,
                state: self.state(),
            };
        }
        let Some(cursor) = self.next_cursor else {
            return HistoryLoadMoreResult {
                decision: HistoryLoadMoreDecision::Noop,
                state: self.state(),
            };
        };

        if !allow_retry_failed_cursor && self.is_auto_load_more_paused() {
            return HistoryLoadMoreResult {
                decision: HistoryLoadMoreDecision::Noop,
                state: self.state(),
            };
        }

        self.failed_load_more_cursor = None;
        self.is_loading_more = true;
        HistoryLoadMoreResult {
            decision: HistoryLoadMoreDecision::FetchPage {
                generation: self.current_generation,
                revision: self.last_applied_revision,
                cursor,
            },
            state: self.state(),
        }
    }

    /// Applies a cursor-paginated page response if its generation, revision, cursor, and tail
    /// state still match the active window.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_next_page(
        &mut self,
        page_generation: u64,
        expected_generation: u64,
        expected_revision: Option<u64>,
        expected_cursor: Option<HistoryCursor>,
        page_items: &[HistoryItemKey],
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
    ) -> HistoryNextPageApplyEffect {
        let revision_matches =
            expected_revision.is_none_or(|rev| rev == self.last_applied_revision);
        let cursor_matches = expected_cursor.is_none_or(|cur| self.next_cursor == Some(cur));

        if expected_generation != self.current_generation
            || page_generation != self.current_generation
            || !revision_matches
            || !cursor_matches
            || self.is_refreshing_tail
            || self.tail_refresh_retry.is_some()
        {
            if expected_generation == self.current_generation && self.is_refreshing_tail {
                self.pending_load_more = true;
            }
            return HistoryNextPageApplyEffect {
                applied: false,
                appended_page_indices: Vec::new(),
                state: self.state(),
            };
        }

        self.is_loading_more = false;
        self.failed_load_more_cursor = None;

        let existing_ids: Vec<i64> = self.item_keys.iter().map(|k| k.id).collect();
        let incoming_ids: Vec<i64> = page_items.iter().map(|k| k.id).collect();
        let appended_indices = dedupe_tail_indices(&existing_ids, &incoming_ids);
        for &idx in &appended_indices {
            self.item_keys.push(page_items[idx as usize]);
        }
        self.extra_pages_count += appended_indices.len();
        self.next_cursor = next_cursor;
        self.has_more = has_more && next_cursor.is_some();
        self.reconcile_selection_internal(false, None);

        HistoryNextPageApplyEffect {
            applied: true,
            appended_page_indices: appended_indices,
            state: self.state(),
        }
    }

    /// Records a failed load-more page read when its generation (and optional revision) still match.
    pub fn apply_load_more_error(
        &mut self,
        expected_generation: u64,
        expected_revision: Option<u64>,
        failed_cursor: Option<HistoryCursor>,
    ) -> HistoryWindowStateSnapshot {
        let revision_matches =
            expected_revision.is_none_or(|rev| rev == self.last_applied_revision);
        if expected_generation == self.current_generation && revision_matches {
            self.is_loading_more = false;
            if failed_cursor.is_some() {
                self.failed_load_more_cursor = failed_cursor;
            }
        }
        self.state()
    }

    /// Applies the completion of a background tail refresh if its `(generation, revision)` still
    /// match the active snapshot.
    pub fn apply_tail_refresh_result(
        &mut self,
        request: HistoryTailRefreshSpec,
        succeeded: bool,
        first_page_items: &[HistoryItemKey],
        collected_items: &[HistoryItemKey],
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
    ) -> HistoryTailRefreshApplyEffect {
        if request.generation != self.current_generation
            || request.revision != self.last_applied_revision
        {
            return HistoryTailRefreshApplyEffect {
                applied: false,
                succeeded: false,
                deduped_collected_indices: Vec::new(),
                is_in_place_removal: false,
                should_trigger_load_more: false,
                state: self.state(),
            };
        }

        self.is_refreshing_tail = false;

        if !succeeded {
            self.tail_refresh_retry = Some(request);
            self.pending_load_more = false;
            return HistoryTailRefreshApplyEffect {
                applied: true,
                succeeded: false,
                deduped_collected_indices: Vec::new(),
                is_in_place_removal: false,
                should_trigger_load_more: false,
                state: self.state(),
            };
        }

        self.tail_refresh_retry = None;
        let previous_ids: Vec<i64> = self.item_keys.iter().map(|k| k.id).collect();
        let previous_primary_index =
            resolve_primary_selected_index(&previous_ids, &self.selected_ids);

        let first_ids: Vec<i64> = first_page_items.iter().map(|k| k.id).collect();
        let collected_ids: Vec<i64> = collected_items.iter().map(|k| k.id).collect();
        let deduped_indices = dedupe_tail_indices(&first_ids, &collected_ids);

        let mut next_keys = Vec::with_capacity(first_page_items.len() + deduped_indices.len());
        next_keys.extend_from_slice(first_page_items);
        for &idx in &deduped_indices {
            next_keys.push(collected_items[idx as usize]);
        }
        let next_ids: Vec<i64> = next_keys.iter().map(|k| k.id).collect();
        let is_in_place_removal = is_history_in_place_removal(&previous_ids, &next_ids);

        self.extra_pages_count = deduped_indices.len();
        self.item_keys = next_keys;
        self.next_cursor = next_cursor;
        self.has_more = has_more;
        self.reconcile_selection_internal(false, previous_primary_index);

        let should_trigger_load_more = if self.pending_load_more {
            self.pending_load_more = false;
            self.has_more
        } else {
            false
        };

        HistoryTailRefreshApplyEffect {
            applied: true,
            succeeded: true,
            deduped_collected_indices: deduped_indices,
            is_in_place_removal,
            should_trigger_load_more,
            state: self.state(),
        }
    }

    /// Replaces the selected IDs directly (deduplicated, preserving order).
    pub fn set_selected_ids(&mut self, ids: &[i64]) -> HistorySelectionApplyEffect {
        let deduped = dedupe_ids_preserve_order(ids);
        let changed = self.selected_ids != deduped;
        self.selected_ids = deduped;
        self.last_interacted_id = self.selected_ids.first().copied();
        HistorySelectionApplyEffect {
            changed,
            should_scroll_into_view: false,
            state: self.state(),
        }
    }

    /// Explicitly selects a single ID (or clears selection when `None`), matching Windows
    /// `HistoryStore.SelectById`.
    pub fn select_by_id(&mut self, paste_id: Option<i64>) -> HistorySelectionApplyEffect {
        match paste_id {
            Some(id) => {
                if self.selected_ids.as_slice() == [id] && self.last_interacted_id == Some(id) {
                    return HistorySelectionApplyEffect {
                        changed: false,
                        should_scroll_into_view: false,
                        state: self.state(),
                    };
                }
                self.selected_ids = vec![id];
                self.last_interacted_id = Some(id);
                HistorySelectionApplyEffect {
                    changed: true,
                    should_scroll_into_view: true,
                    state: self.state(),
                }
            }
            None => {
                if self.selected_ids.is_empty() && self.last_interacted_id.is_none() {
                    return HistorySelectionApplyEffect {
                        changed: false,
                        should_scroll_into_view: false,
                        state: self.state(),
                    };
                }
                self.selected_ids.clear();
                self.last_interacted_id = None;
                HistorySelectionApplyEffect {
                    changed: true,
                    should_scroll_into_view: false,
                    state: self.state(),
                }
            }
        }
    }

    /// Resets selection to the first item in the current list (or empty when no items are loaded).
    pub fn reset_selection_to_first(&mut self) -> HistorySelectionApplyEffect {
        let next = self
            .item_keys
            .first()
            .map(|k| vec![k.id])
            .unwrap_or_default();
        let next_last = next.first().copied();
        let changed = self.selected_ids != next || self.last_interacted_id != next_last;
        self.selected_ids = next;
        self.last_interacted_id = next_last;
        HistorySelectionApplyEffect {
            changed,
            should_scroll_into_view: false,
            state: self.state(),
        }
    }

    /// Applies a card click (with optional Shift modifier for ordered multi-selection).
    pub fn click_select(
        &mut self,
        paste_id: i64,
        is_shift_pressed: bool,
    ) -> HistorySelectionApplyEffect {
        let item_ids: Vec<i64> = self.item_keys.iter().map(|k| k.id).collect();
        if !item_ids.contains(&paste_id) {
            return HistorySelectionApplyEffect {
                changed: false,
                should_scroll_into_view: false,
                state: self.state(),
            };
        }
        let result =
            click_select_history_item(&item_ids, &self.selected_ids, paste_id, is_shift_pressed);
        self.selected_ids = result.selected_ids;
        self.last_interacted_id = Some(paste_id);
        HistorySelectionApplyEffect {
            changed: result.changed,
            should_scroll_into_view: result.should_scroll_into_view,
            state: self.state(),
        }
    }

    /// Moves keyboard selection backward (`delta < 0`) or forward (`delta > 0`), collapsing any
    /// multi-selection to the newly highlighted card.
    pub fn move_selection(&mut self, delta: i32) -> HistorySelectionApplyEffect {
        let item_ids: Vec<i64> = self.item_keys.iter().map(|k| k.id).collect();
        let result = move_history_selection(&item_ids, &self.selected_ids, delta);
        self.selected_ids = result.selected_ids;
        self.last_interacted_id = self.selected_ids.first().copied();
        HistorySelectionApplyEffect {
            changed: result.changed,
            should_scroll_into_view: result.should_scroll_into_view,
            state: self.state(),
        }
    }

    fn reconcile_selection_internal(
        &mut self,
        reset_to_first: bool,
        previous_primary_index: Option<u32>,
    ) {
        let item_ids: Vec<i64> = self.item_keys.iter().map(|k| k.id).collect();
        self.selected_ids = reconcile_history_selection(
            &item_ids,
            &self.selected_ids,
            reset_to_first,
            previous_primary_index,
        );
        if self.selected_ids.is_empty() {
            self.last_interacted_id = None;
        } else if let Some(last) = self.last_interacted_id
            && !self.selected_ids.contains(&last)
        {
            self.last_interacted_id = self.selected_ids.first().copied();
        } else if self.last_interacted_id.is_none() {
            self.last_interacted_id = self.selected_ids.first().copied();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: i64) -> HistoryItemKey {
        HistoryItemKey {
            id,
            created_at_ms: 1_700_000_000_000 + id,
        }
    }

    fn cursor(id: i64) -> HistoryCursor {
        HistoryCursor {
            created_at_ms: 1_700_000_000_000 + id,
            id,
        }
    }

    #[test]
    fn keyset_ordering_compares_timestamp_then_id() {
        assert!(is_history_item_strictly_older(
            HistoryItemKey {
                id: 100,
                created_at_ms: 10,
            },
            HistoryItemKey {
                id: 1,
                created_at_ms: 20,
            },
        ));
        assert!(is_history_item_strictly_older(
            HistoryItemKey {
                id: 5,
                created_at_ms: 20,
            },
            HistoryItemKey {
                id: 6,
                created_at_ms: 20,
            },
        ));
        assert!(!is_history_item_strictly_older(
            HistoryItemKey {
                id: 6,
                created_at_ms: 20,
            },
            HistoryItemKey {
                id: 6,
                created_at_ms: 20,
            },
        ));
    }

    #[test]
    fn in_place_removal_distinguishes_delete_from_prepend() {
        assert!(is_history_in_place_removal(&[30, 20, 10], &[30, 10]));
        assert!(is_history_in_place_removal(&[30, 20, 10], &[20, 10]));
        // New item prepended at index 0 is NOT an in-place removal even if tail shifted off.
        assert!(!is_history_in_place_removal(&[30, 20, 10], &[40, 30, 20]));
        assert!(!is_history_in_place_removal(&[30, 20], &[30, 20]));
        assert!(!is_history_in_place_removal(&[], &[30]));
        assert!(!is_history_in_place_removal(&[30], &[]));
    }

    #[test]
    fn contiguous_tail_filter_preserves_older_items_without_duplicates() {
        let head = [key(40), key(30)];
        let existing = [key(30), key(20), key(10), key(10)];
        let indices = filter_contiguous_tail_indices(&head, &existing);
        assert_eq!(indices, vec![1, 2]);
    }

    #[test]
    fn dedupe_head_and_tail_removes_overlaps_and_internal_duplicates() {
        let result = dedupe_head_and_tail_indices(&[30, 20, 20], &[20, 10, 10, 5]);
        assert_eq!(result.head_indices, vec![0, 1]);
        assert_eq!(result.tail_indices, vec![1, 3]);
    }

    #[test]
    fn click_select_handles_shift_toggle_and_keeps_at_least_one() {
        let items = [10, 20, 30];
        let c1 = click_select_history_item(&items, &[10], 30, true);
        assert_eq!(c1.selected_ids, vec![10, 30]);
        assert!(c1.changed);
        assert!(c1.should_scroll_into_view);

        // Shift-clicking an already-selected item removes it without scrolling.
        let c2 = click_select_history_item(&items, &[10, 30], 10, true);
        assert_eq!(c2.selected_ids, vec![30]);
        assert!(c2.changed);
        assert!(!c2.should_scroll_into_view);

        // Shift-clicking the last remaining selected item keeps it selected.
        let c3 = click_select_history_item(&items, &[30], 30, true);
        assert_eq!(c3.selected_ids, vec![30]);
        assert!(!c3.changed);
        assert!(!c3.should_scroll_into_view);

        // Plain click collapses multi-selection.
        let c4 = click_select_history_item(&items, &[10, 30], 20, false);
        assert_eq!(c4.selected_ids, vec![20]);
        assert!(c4.changed);
        assert!(c4.should_scroll_into_view);
    }

    #[test]
    fn move_selection_uses_min_and_max_bounds_for_multi_select() {
        let items = [10, 20, 30, 40, 50];
        // Selected indices: 1 (id 20) and 3 (id 40).
        let prev = move_history_selection(&items, &[40, 20], -1);
        assert_eq!(prev.selected_ids, vec![10]);
        assert!(prev.changed);
        assert!(prev.should_scroll_into_view);

        let next = move_history_selection(&items, &[40, 20], 1);
        assert_eq!(next.selected_ids, vec![50]);
        assert!(next.changed);
        assert!(next.should_scroll_into_view);

        // Clamped at edges.
        let clamp_start = move_history_selection(&items, &[10], -3);
        assert_eq!(clamp_start.selected_ids, vec![10]);
        assert!(!clamp_start.changed);
    }

    #[test]
    fn reconcile_selection_falls_back_to_adjacent_neighbor_on_deletion() {
        // Primary item 20 at index 1 deleted -> falls back to index 1 (id 10).
        assert_eq!(
            reconcile_history_selection(&[30, 10], &[20], false, Some(1)),
            vec![10]
        );
        // Last item deleted -> clamps to last remaining index.
        assert_eq!(
            reconcile_history_selection(&[30, 20], &[10], false, Some(2)),
            vec![20]
        );
        // Generation reset always picks index 0 even if old ID still exists.
        assert_eq!(
            reconcile_history_selection(&[30, 20], &[20], true, Some(1)),
            vec![30]
        );
    }

    #[test]
    fn reducer_drops_stale_generations_and_preserves_selection() {
        let mut r = HistoryWindowReducer::new(20);
        let s0 = r.begin_new_query();
        assert_eq!(s0.current_generation, 1);
        assert!(!s0.is_snapshot_current);

        let e1 = r.apply_snapshot(
            1,
            1,
            &[key(10), key(20)],
            Some(cursor(20)),
            true,
            true,
            true,
        );
        assert!(e1.applied);
        assert!(e1.generation_changed);
        assert!(e1.should_scroll_to_top);
        assert!(e1.state.is_snapshot_current);
        assert_eq!(e1.state.selected_id, Some(10));

        r.click_select(20, false);
        assert_eq!(r.state().selected_id, Some(20));

        // Older generation ignored.
        let stale = r.apply_snapshot(0, 99, &[key(999)], None, false, true, true);
        assert!(!stale.applied);
        assert_eq!(r.state().selected_id, Some(20));

        // Older revision ignored.
        let old_rev = r.apply_snapshot(1, 0, &[key(999)], None, false, true, true);
        assert!(!old_rev.applied);

        // Live prepend keeps selection on 20.
        let e2 = r.apply_snapshot(
            1,
            2,
            &[key(30), key(10), key(20)],
            Some(cursor(20)),
            true,
            true,
            true,
        );
        assert!(e2.applied);
        assert!(!e2.generation_changed);
        assert!(!e2.is_in_place_removal);
        assert_eq!(e2.state.selected_id, Some(20));
    }

    #[test]
    fn reducer_pagination_contiguous_tail_refresh_and_deferred_load_more() {
        let mut r = HistoryWindowReducer::new(2);
        r.begin_subscription();

        // Page 1: [50, 40]
        r.apply_snapshot(
            1,
            1,
            &[key(50), key(40)],
            Some(cursor(40)),
            true,
            true,
            false,
        );
        let lm = r.begin_load_more(true, true);
        assert_eq!(
            lm.decision,
            HistoryLoadMoreDecision::FetchPage {
                generation: 1,
                revision: 1,
                cursor: cursor(40),
            }
        );

        // Page 2: [40 (dup), 30, 20] -> appends [30, 20]
        let p2 = r.apply_next_page(
            1,
            1,
            Some(1),
            Some(cursor(40)),
            &[key(40), key(30), key(20)],
            Some(cursor(20)),
            true,
        );
        assert!(p2.applied);
        assert_eq!(p2.appended_page_indices, vec![1, 2]);
        assert_eq!(p2.state.extra_pages_count, 2);

        // Live refresh rev 2 prepends 60 -> head is [60, 50], surviving tail is [40, 30, 20]
        let live = r.apply_snapshot(
            1,
            2,
            &[key(60), key(50)],
            Some(cursor(50)),
            true,
            true,
            false,
        );
        assert!(live.applied);
        assert_eq!(live.surviving_existing_tail_indices, vec![1, 2, 3]);
        let spec = live
            .start_tail_refresh
            .expect("should schedule tail refresh");
        assert_eq!(spec.initial_cursor, cursor(50));
        assert_eq!(spec.target_extra_count, 3);
        assert!(live.state.is_refreshing_tail);

        // Load more while tail refresh is in flight defers instead of firing stale cursor.
        let deferred = r.begin_load_more(true, true);
        assert_eq!(
            deferred.decision,
            HistoryLoadMoreDecision::DeferredUntilTailRefresh
        );

        // Tail refresh finishes with [40, 30, 20] -> chains deferred load_more.
        let refreshed = r.apply_tail_refresh_result(
            spec,
            true,
            &[key(60), key(50)],
            &[key(40), key(30), key(20)],
            Some(cursor(20)),
            true,
        );
        assert!(refreshed.applied);
        assert!(refreshed.succeeded);
        assert!(refreshed.should_trigger_load_more);
        assert!(!refreshed.state.is_refreshing_tail);
        assert_eq!(refreshed.state.extra_pages_count, 3);
    }

    #[test]
    fn reducer_tail_refresh_failure_pauses_auto_retry_and_recovers_on_manual_retry() {
        let mut r = HistoryWindowReducer::new(3);
        r.begin_subscription();

        // Load page 1 [6, 5, 4] and last page [3, 2, 1] (has_more = false).
        r.apply_snapshot(
            1,
            1,
            &[key(6), key(5), key(4)],
            Some(cursor(4)),
            true,
            true,
            true,
        );
        let _ = r.begin_load_more(true, true);
        r.apply_next_page(
            1,
            1,
            Some(1),
            Some(cursor(4)),
            &[key(3), key(2), key(1)],
            None,
            false,
        );
        assert!(!r.state().has_more);

        // Select id 2 (index 4).
        r.click_select(2, false);

        // Live refresh triggers tail refresh after deleting 2; simulate failure.
        let live = r.apply_snapshot(
            1,
            2,
            &[key(6), key(5), key(4)],
            Some(cursor(4)),
            true,
            true,
            true,
        );
        let spec = live.start_tail_refresh.expect("tail refresh spec");
        let failed = r.apply_tail_refresh_result(
            spec.clone(),
            false,
            &[key(6), key(5), key(4)],
            &[],
            None,
            false,
        );
        assert!(failed.applied);
        assert!(!failed.succeeded);
        assert!(failed.state.is_auto_load_more_paused);

        // Passive auto load-more must not tight-loop retry.
        assert_eq!(
            r.begin_load_more(true, false).decision,
            HistoryLoadMoreDecision::Noop
        );

        // Explicit manual retry recovers even with has_more == false.
        let retry = r.begin_load_more(true, true);
        assert_eq!(
            retry.decision,
            HistoryLoadMoreDecision::RetryTailRefresh { spec: spec.clone() }
        );
        let recovered = r.apply_tail_refresh_result(
            spec,
            true,
            &[key(6), key(5), key(4)],
            &[key(3), key(1)],
            None,
            false,
        );
        assert!(recovered.applied);
        assert!(recovered.succeeded);
        assert!(recovered.is_in_place_removal);
        assert!(!recovered.should_trigger_load_more);
        assert!(!recovered.state.is_auto_load_more_paused);
        // Neighbor fallback: index 4 -> clamped to index 4 (id 1).
        assert_eq!(recovered.state.selected_id, Some(1));
    }

    #[test]
    fn reducer_load_more_error_pauses_auto_retry_until_manual_retry() {
        let mut r = HistoryWindowReducer::new(2);
        r.begin_subscription();
        r.apply_snapshot(1, 1, &[key(3), key(2)], Some(cursor(2)), true, true, true);

        let first = r.begin_load_more(true, false);
        assert!(matches!(
            first.decision,
            HistoryLoadMoreDecision::FetchPage { .. }
        ));

        let err_state = r.apply_load_more_error(1, None, Some(cursor(2)));
        assert!(!err_state.is_loading_more);
        assert!(err_state.is_auto_load_more_paused);

        // Auto load-more stays paused on same cursor.
        assert_eq!(
            r.begin_load_more(true, false).decision,
            HistoryLoadMoreDecision::Noop
        );

        // Explicit retry clears pause and re-issues FetchPage.
        let retry = r.begin_load_more(true, true);
        assert_eq!(
            retry.decision,
            HistoryLoadMoreDecision::FetchPage {
                generation: 1,
                revision: 1,
                cursor: cursor(2),
            }
        );
        assert!(!retry.state.is_auto_load_more_paused);
    }
}
