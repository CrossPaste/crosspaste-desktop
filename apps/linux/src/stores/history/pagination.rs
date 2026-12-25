//! Cursor-based tail pagination and Load more state machine for [`HistoryStore`].

use crosspaste_ui_core::{
    HistoryCursor, HistoryQuery, MAX_HISTORY_LIMIT, PasteCardViewModel, UiError,
    dedupe_head_and_tail_indices, resolve_primary_selected_index,
};

use super::{HistoryHost, HistoryStore};

/// Unified request to fetch `pages` sequential cursor pages starting from the current live-head
/// boundary (`base_query.after`). Used for both Load more beyond `MAX_HISTORY_LIMIT` and live
/// boundary-shift rebasing so only the latest `request_id` can ever apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailFetchRequest {
    pub request_id: u64,
    pub generation: u64,
    pub base_query: HistoryQuery,
    pub pages: usize,
}

/// Result of a completed [`TailFetchRequest`].
///
/// Includes the coherent live-head page (`head_items`, `head_next_cursor`, `head_has_more`)
/// alongside the `pages` cursor tail pages fetched from that same head boundary, so Load more can
/// complete cleanly without boundary gaps even while sync continuously prepends newer rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailFetchResult {
    pub head_items: Vec<PasteCardViewModel>,
    pub head_next_cursor: Option<HistoryCursor>,
    pub head_has_more: bool,
    pub items: Vec<PasteCardViewModel>,
    pub next_cursor: Option<HistoryCursor>,
    pub has_more: bool,
}

/// Executes a [`TailFetchRequest`] sequentially against `host`: first reads a fresh
/// `MAX_HISTORY_LIMIT` head page, then loads `req.pages` cursor pages starting from that head's
/// `next_cursor`, producing a gap-free combined window.
pub fn execute_tail_fetch(
    host: &dyn HistoryHost,
    req: &TailFetchRequest,
) -> Result<TailFetchResult, UiError> {
    let mut head_query = req.base_query.clone();
    head_query.after = None;
    head_query.limit = MAX_HISTORY_LIMIT;
    let head = host.query_history_page(head_query)?;

    let mut items = Vec::new();
    let mut next_cursor = head.next_cursor;
    let mut has_more = head.has_more;

    for _ in 0..req.pages {
        let Some(cursor) = next_cursor else {
            break;
        };
        let mut query = req.base_query.clone();
        query.after = Some(cursor);
        let page = host.query_history_page(query)?;
        items.extend(page.items);
        next_cursor = page.next_cursor;
        has_more = page.has_more;
        if !has_more {
            break;
        }
    }

    Ok(TailFetchResult {
        head_items: head.items,
        head_next_cursor: head.next_cursor,
        head_has_more: head.has_more,
        items,
        next_cursor,
        has_more,
    })
}

/// Action returned by [`HistoryStore::request_load_more`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadMoreAction {
    /// Load more is currently unavailable (no more items, already loading, or query not yet settled).
    None,
    /// The live subscription's window limit was expanded via `set_query` with a fresh generation;
    /// await the snapshot matching that new generation.
    SubscriptionExpanded,
    /// A background tail refresh is already in flight; the requested page depth was incremented
    /// and queued onto the next coalesced tail fetch so only one worker runs at a time.
    QueuedForNextTailFetch,
    /// The live window is already at [`MAX_HISTORY_LIMIT`]; run this unified tail fetch on a
    /// background thread.
    FetchTail(TailFetchRequest),
}

pub(super) struct CompletedTailFetch {
    pub(super) was_load_more: bool,
    pub(super) queued_load_more: bool,
    pub(super) fetched_boundary: Option<HistoryCursor>,
    pub(super) was_dirty: bool,
}

/// Encapsulates cursor-paginated tail rows beyond `MAX_HISTORY_LIMIT` together with single-worker
/// in-flight request coordination and deferred selection reconciliation state.
#[derive(Default)]
pub(super) struct TailPaginationState {
    /// Additional rows loaded via cursor pagination beyond `MAX_HISTORY_LIMIT`.
    pub(super) items: Vec<PasteCardViewModel>,
    pub(super) next_cursor: Option<HistoryCursor>,
    pub(super) has_more: bool,
    /// Target number of cursor pages beyond `MAX_HISTORY_LIMIT` (incremented immediately when
    /// Load more starts so any live boundary shift rebases the in-flight request cleanly).
    pub(super) target_pages: usize,
    next_request_id: u64,
    /// Single active tail fetch ID shared by Load more and live boundary-shift refreshes.
    active_request_id: Option<u64>,
    /// Live-head boundary cursor used by the currently in-flight tail fetch.
    active_boundary: Option<HistoryCursor>,
    /// True when the active tail fetch was initiated by Load more (shows "Loading…").
    active_is_load_more: bool,
    /// True when the user clicked Load more while a background tail refresh was already in flight,
    /// queuing an increased `target_pages` for the next coalesced fetch.
    pub(super) pending_load_more_queued: bool,
    /// Coalesces live database invalidations that arrive while a tail fetch is already in flight
    /// so at most one tail worker runs at a time.
    pub(super) dirty: bool,
    pub(super) pending_fetch: Option<TailFetchRequest>,
    /// Remembers the primary selected item's pre-removal index across deferred tail refreshes
    /// (including catch-up fetches) so deleting a selected card while paged past
    /// `MAX_HISTORY_LIMIT` still selects the adjacent neighbor instead of jumping to index 0.
    pub(super) pending_reconcile_primary_idx: Option<usize>,
}

impl TailPaginationState {
    pub(super) fn is_in_flight(&self) -> bool {
        self.active_request_id.is_some()
    }

    pub(super) fn is_loading_more(&self) -> bool {
        self.active_is_load_more || self.pending_load_more_queued
    }

    pub(super) fn has_more(&self, head_has_more: bool) -> bool {
        if self.target_pages == 0 || self.items.is_empty() {
            head_has_more
        } else {
            self.has_more
        }
    }

    pub(super) fn clear_in_flight_flags(&mut self) {
        self.active_request_id = None;
        self.active_boundary = None;
        self.active_is_load_more = false;
        self.pending_load_more_queued = false;
        self.dirty = false;
        self.pending_fetch = None;
    }

    pub(super) fn clear_pages_preserving_target(&mut self) {
        self.items.clear();
        self.next_cursor = None;
        self.has_more = false;
        self.clear_in_flight_flags();
    }

    pub(super) fn reset(&mut self) {
        self.target_pages = 0;
        self.clear_pages_preserving_target();
        self.pending_reconcile_primary_idx = None;
    }

    pub(super) fn clear_and_free(&mut self) {
        self.reset();
        self.items = Vec::new();
    }

    pub(super) fn issue_fetch(
        &mut self,
        generation: u64,
        base_query: HistoryQuery,
        cursor: HistoryCursor,
        is_load_more: bool,
    ) -> TailFetchRequest {
        self.next_request_id = self.next_request_id.saturating_add(1);
        let request_id = self.next_request_id;
        self.active_request_id = Some(request_id);
        self.active_boundary = Some(cursor);
        self.active_is_load_more = is_load_more;
        self.dirty = false;
        TailFetchRequest {
            request_id,
            generation,
            base_query,
            pages: self.target_pages,
        }
    }

    pub(super) fn complete_active_fetch(&mut self, request_id: u64) -> Option<CompletedTailFetch> {
        if self.active_request_id != Some(request_id) {
            return None;
        }
        let completed = CompletedTailFetch {
            was_load_more: self.active_is_load_more,
            queued_load_more: self.pending_load_more_queued,
            fetched_boundary: self.active_boundary.take(),
            was_dirty: self.dirty,
        };
        self.active_request_id = None;
        self.active_is_load_more = false;
        self.pending_load_more_queued = false;
        self.dirty = false;
        Some(completed)
    }
}

impl HistoryStore {
    /// Returns `true` when more pages exist and the current search/filter is settled (keeps the
    /// button visible in a disabled "Loading…" state while a user-initiated expansion or Load more
    /// is active, while staying enabled during background tail refreshes).
    pub fn has_more(&self) -> bool {
        if !self.is_display_current() {
            return false;
        }
        if self.is_loading_more() {
            return true;
        }
        if !self.is_window_settled() {
            return false;
        }
        if self.head_next_cursor.is_none() {
            return false;
        }
        self.tail.has_more(self.head_has_more)
    }

    /// Returns `true` only for user-initiated pagination (window expansion or Load more),
    /// not for background tail refreshes triggered by live database updates.
    pub fn is_loading_more(&self) -> bool {
        self.is_expanding_window || self.tail.is_loading_more()
    }

    /// Takes a pending tail-fetch request scheduled after a live head refresh shifted the
    /// `MAX_HISTORY_LIMIT` boundary while tail pages were loaded or in flight.
    pub fn take_tail_fetch_request(&mut self) -> Option<TailFetchRequest> {
        self.tail.pending_fetch.take()
    }

    pub(super) fn reset_pagination_state(&mut self) {
        self.window_limit = self.page_size;
        self.head_next_cursor = None;
        self.head_has_more = false;
        self.is_expanding_window = false;
        self.tail.reset();
    }

    /// Requests the next page of results.
    ///
    /// - Refuses to fire while any window expansion or tail fetch is already in flight, or before
    ///   the current generation and visible search text are settled.
    /// - While `window_limit < MAX_HISTORY_LIMIT` and a live subscription is active, advances
    ///   `generation` and expands `window_limit` via `set_query`.
    /// - Beyond `MAX_HISTORY_LIMIT`, increments `tail.target_pages` immediately and issues a
    ///   unified [`TailFetchRequest`] from `head_next_cursor` so any concurrent live refresh
    ///   rebases it cleanly without races or dropped pages.
    pub fn request_load_more(&mut self) -> LoadMoreAction {
        if self.is_loading_more() || !self.is_window_settled() {
            return LoadMoreAction::None;
        }
        let Some(cursor) = self.head_next_cursor else {
            return LoadMoreAction::None;
        };
        if !self.tail.has_more(self.head_has_more) {
            return LoadMoreAction::None;
        }

        if self.subscription.is_attached() && self.window_limit < MAX_HISTORY_LIMIT {
            self.generation = self.generation.saturating_add(1);
            self.window_limit = self
                .window_limit
                .saturating_add(self.page_size)
                .min(MAX_HISTORY_LIMIT);
            self.is_expanding_window = true;
            let query = self.build_query(None, self.window_limit);
            if let Some(subscription) = self.subscription.handle() {
                subscription.set_query(query);
            }
            return LoadMoreAction::SubscriptionExpanded;
        }

        self.tail.target_pages = self.tail.target_pages.saturating_add(1);
        if self.tail.is_in_flight() {
            // A background tail refresh is already running; increase the target depth and mark
            // it queued so the single worker immediately runs a follow-up fetch upon completion.
            self.tail.dirty = true;
            self.tail.pending_load_more_queued = true;
            return LoadMoreAction::QueuedForNextTailFetch;
        }

        let req = self.issue_tail_fetch(cursor, true);
        LoadMoreAction::FetchTail(req)
    }

    /// Applies the completed unified [`TailFetchRequest`] if its `request_id` and `generation`
    /// match the latest active tail request.
    ///
    /// Retires the request even while search text is being edited during debounce so Load more
    /// never gets stuck on "Loading…".
    pub fn apply_tail_fetch(
        &mut self,
        request_id: u64,
        result: Result<TailFetchResult, UiError>,
        generation: u64,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let Some(completed) = self.tail.complete_active_fetch(request_id) else {
            return false;
        };

        let latest_head_cursor = self.head_next_cursor;
        let boundary_moved = completed.fetched_boundary != latest_head_cursor;

        let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        let prev_primary_idx = resolve_primary_selected_index(&item_ids, &self.selected_ids)
            .map(|idx| idx as usize)
            .or(self.tail.pending_reconcile_primary_idx);

        match result {
            Ok(fetched) => {
                // Always publish the fetched head and tail together whenever either the boundary
                // shifted or the worker's own head cursor differs from the currently displayed
                // head, so the displayed head and tail are always mutually consistent.
                if boundary_moved || fetched.head_next_cursor != self.head_next_cursor {
                    self.head_items = fetched.head_items;
                    self.head_next_cursor = fetched.head_next_cursor;
                    self.head_has_more = fetched.head_has_more;
                }
                self.tail.items = fetched.items;
                self.tail.next_cursor = fetched.next_cursor;
                self.tail.has_more = fetched.has_more;
                self.rebuild_combined_items();
            }
            Err(err) => {
                if completed.was_load_more && !boundary_moved {
                    self.tail.target_pages = self.tail.target_pages.saturating_sub(1);
                }
                self.error_message = Some(err.to_string());
            }
        }

        if (completed.was_dirty || boundary_moved || completed.queued_load_more)
            && self.tail.target_pages > 0
            && let Some(cursor) = latest_head_cursor.or(self.head_next_cursor)
        {
            // Keep `selected_id` and its pre-removal index intact while a catch-up fetch is
            // pending (so a newly selected row temporarily absent from an older worker head is
            // restored once catch-up lands, and a deleted row falls back to its adjacent neighbor).
            self.tail.pending_reconcile_primary_idx = prev_primary_idx;
            let follow_up = self.issue_tail_fetch(cursor, completed.queued_load_more);
            self.tail.pending_fetch = Some(follow_up);
            return true;
        }

        self.tail.pending_reconcile_primary_idx = None;
        self.reconcile_selection(prev_primary_idx);
        true
    }

    pub(super) fn issue_tail_fetch(
        &mut self,
        cursor: HistoryCursor,
        is_load_more: bool,
    ) -> TailFetchRequest {
        let base_query = self.build_query(Some(cursor), self.page_size);
        self.tail
            .issue_fetch(self.generation, base_query, cursor, is_load_more)
    }

    pub(super) fn rebuild_combined_items(&mut self) {
        let head_ids: Vec<i64> = self.head_items.iter().map(|item| item.id).collect();
        let tail_ids: Vec<i64> = self.tail.items.iter().map(|item| item.id).collect();
        let indices = dedupe_head_and_tail_indices(&head_ids, &tail_ids);
        let mut combined =
            Vec::with_capacity(indices.head_indices.len() + indices.tail_indices.len());
        for idx in indices.head_indices {
            combined.push(self.head_items[idx as usize].clone());
        }
        for idx in indices.tail_indices {
            combined.push(self.tail.items[idx as usize].clone());
        }
        self.items = combined;
    }
}
