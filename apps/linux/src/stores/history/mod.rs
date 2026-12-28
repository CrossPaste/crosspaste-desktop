//! Presentation store for the Linux history window.
//!
//! Owns transient view state (search text, kind/tag filters, monotonic query generation, stable-ID
//! selection, expanded live subscription window, and unified cursor-loaded tail pages beyond
//! `MAX_HISTORY_LIMIT`) while delegating querying and live updates to `crosspaste-ui-core`
//! through [`CoalescedSubscription`].
//!
//! Split into cohesive submodules mirroring macOS (`Stores/History/`) and Windows
//! (`CrossPaste.Core/Stores/History/`):
//! - `mod.rs`: host/subscription traits, store lifecycle, filters, and live snapshot application
//! - `pagination.rs`: `TailPaginationState`, cursor tail fetch execution, and Load more state machine
//! - `selection.rs`: primary/Shift multi-selection, action-target validation, and reconciliation

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, DEFAULT_HISTORY_LIMIT, HistoryCursor, HistoryListener, HistoryQuery, HistorySnapshot,
    MAX_HISTORY_LIMIT, PasteCardViewModel, PasteKind, SubscriptionHandle, SyncProgressListener,
    SyncProgressSnapshot, UiError, resolve_primary_selected_index,
};

use crate::mailbox::{CancelableHandle, CoalescedSubscription, CoalescingListener};
use crate::stores::CancelableSubscription;

pub mod pagination;
mod selection;
#[cfg(test)]
mod tests;

pub use pagination::{LoadMoreAction, TailFetchRequest, TailFetchResult, execute_tail_fetch};

use pagination::TailPaginationState;

/// Abstract subscription handle so [`HistoryStore`] can be unit-tested without a real runtime.
pub trait HistorySubscription: Send + Sync {
    fn set_query(&self, query: HistoryQuery);
    fn cancel(&self);
}

impl CancelableHandle for Box<dyn HistorySubscription> {
    fn cancel_handle(&self) {
        self.as_ref().cancel();
    }
}

impl HistorySubscription for SubscriptionHandle {
    fn set_query(&self, query: HistoryQuery) {
        SubscriptionHandle::set_query(self, query);
    }

    fn cancel(&self) {
        SubscriptionHandle::cancel(self);
    }
}

/// Abstract history host implemented by [`AppHost`].
pub trait HistoryHost: Send + Sync {
    fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<Box<dyn HistorySubscription>, UiError>;

    fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError>;
}

impl HistoryHost for AppHost {
    fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<Box<dyn HistorySubscription>, UiError> {
        AppHost::subscribe_history(self, initial_query, listener)
            .map(|handle| Box::new(handle) as Box<dyn HistorySubscription>)
    }

    fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
        AppHost::query_history_page(self, query)
    }
}

/// Abstract sync-progress host implemented by [`AppHost`].
pub trait SyncProgressHost: Send + Sync {
    fn subscribe_sync_progress(
        &self,
        listener: Arc<dyn SyncProgressListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl SyncProgressHost for AppHost {
    fn subscribe_sync_progress(
        &self,
        listener: Arc<dyn SyncProgressListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_sync_progress(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

/// [`HistoryListener`] adapter forwarding snapshots into a
/// [`LatestValueMailbox`](crate::mailbox::LatestValueMailbox) with single-wakeup coalescing.
pub type MailboxHistoryListener<W> = CoalescingListener<HistorySnapshot, W>;

/// Presentation-layer state for the history list view.
pub struct HistoryStore {
    search_text: String,
    /// Immediate visible text in the search entry (updated before GTK's `search-changed` debounce
    /// fires) so paste and Load more are blocked as soon as the user types.
    pending_search_text: String,
    kind_filter: Option<PasteKind>,
    tag_filter: Option<i64>,
    page_size: u32,
    window_limit: u32,
    /// Strictly monotonic generation incremented on attach, search/filter changes, AND live window
    /// expansion so queued snapshots from a smaller window cannot clear `is_expanding_window`.
    generation: u64,
    /// Generation of the most recent attach / search / filter change (excluding window expansion),
    /// used to keep already-visible rows actionable while expanding the bottom of the list.
    filter_generation: u64,
    last_applied_generation: u64,
    last_applied_revision: u64,
    /// Rows from the live subscription head window (up to `MAX_HISTORY_LIMIT`).
    head_items: Vec<PasteCardViewModel>,
    head_next_cursor: Option<HistoryCursor>,
    head_has_more: bool,
    /// Cursor-paginated tail state beyond `MAX_HISTORY_LIMIT`.
    tail: TailPaginationState,
    /// Combined deduplicated view of `head_items` followed by `tail.items`.
    items: Vec<PasteCardViewModel>,
    /// Ordered selection (supports Shift+click multi-selection; first/primary item is anchor).
    selected_ids: Vec<i64>,
    is_loading: bool,
    is_expanding_window: bool,
    error_message: Option<String>,
    subscription: CoalescedSubscription<HistorySnapshot, Box<dyn HistorySubscription>>,
    sync_progress: HashMap<i64, f32>,
    sync_progress_sub: CoalescedSubscription<SyncProgressSnapshot>,
    downloading_original_paste_ids: HashSet<i64>,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_LIMIT)
    }
}

impl HistoryStore {
    pub fn new(page_size: u32) -> Self {
        let page_size = if page_size == 0 {
            DEFAULT_HISTORY_LIMIT
        } else {
            page_size.min(MAX_HISTORY_LIMIT)
        };
        Self {
            search_text: String::new(),
            pending_search_text: String::new(),
            kind_filter: None,
            tag_filter: None,
            page_size,
            window_limit: page_size,
            generation: 0,
            filter_generation: 0,
            last_applied_generation: 0,
            last_applied_revision: 0,
            head_items: Vec::new(),
            head_next_cursor: None,
            head_has_more: false,
            tail: TailPaginationState::default(),
            items: Vec::new(),
            selected_ids: Vec::new(),
            is_loading: false,
            is_expanding_window: false,
            error_message: None,
            subscription: CoalescedSubscription::new(),
            sync_progress: HashMap::new(),
            sync_progress_sub: CoalescedSubscription::new(),
            downloading_original_paste_ids: HashSet::new(),
        }
    }

    pub fn search_text(&self) -> &str {
        &self.search_text
    }

    pub fn pending_search_text(&self) -> &str {
        &self.pending_search_text
    }

    pub fn kind_filter(&self) -> Option<PasteKind> {
        self.kind_filter
    }

    pub fn tag_filter(&self) -> Option<i64> {
        self.tag_filter
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn window_limit(&self) -> u32 {
        self.window_limit
    }

    pub fn items(&self) -> &[PasteCardViewModel] {
        &self.items
    }

    /// Returns `true` when the displayed rows match the active search text and kind filter
    /// (allowing paste even while expanding the bottom of the same list).
    pub fn is_display_current(&self) -> bool {
        self.filter_generation > 0
            && self.last_applied_generation >= self.filter_generation
            && self.pending_search_text == self.search_text
    }

    /// Returns `true` only when the latest requested generation (including any window expansion)
    /// has been applied and no search input edits are pending.
    pub(super) fn is_window_settled(&self) -> bool {
        self.generation > 0
            && self.last_applied_generation == self.generation
            && self.pending_search_text == self.search_text
    }

    pub fn is_loading(&self) -> bool {
        self.is_loading
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub fn is_attached(&self) -> bool {
        self.subscription.is_attached()
    }

    /// Records the immediate text shown in the search input before GTK's `search-changed` debounce
    /// fires. While `pending_search_text != search_text`, paste and Load more are disabled.
    pub fn set_pending_search_text(&mut self, text: String) {
        self.pending_search_text = text;
    }

    /// Attaches a live history subscription backed by a fresh coalesced mailbox.
    pub fn attach<W>(&mut self, host: &dyn HistoryHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach();
        self.generation = self.generation.saturating_add(1);
        self.filter_generation = self.generation;
        self.reset_pagination_state();
        self.is_loading = true;
        self.error_message = None;

        let query = self.build_query(None, self.window_limit);
        if let Err(err) = self.subscription.attach(schedule_wakeup, |listener| {
            host.subscribe_history(query, listener)
        }) {
            self.is_loading = false;
            self.error_message = Some(err.to_string());
            return Err(err);
        }
        Ok(())
    }

    /// Cancels the active subscription and closes the mailbox so queued updates are discarded.
    pub fn detach(&mut self) {
        self.subscription.detach();
        self.is_loading = false;
        self.is_expanding_window = false;
        self.tail.clear_in_flight_flags();
        self.tail.pending_reconcile_primary_idx = None;
    }

    /// Cancels the active subscription AND releases all cached history items, pagination buffers,
    /// selection vectors, and sync-progress entries so hidden Search Windows retain near-zero
    /// model memory (matching macOS `HistoryStore.releaseIdleItems` / PR #272 immediate teardown).
    pub fn detach_and_clear(&mut self) {
        self.detach();
        self.head_items = Vec::new();
        self.head_next_cursor = None;
        self.head_has_more = false;
        self.tail.clear_and_free();
        self.items = Vec::new();
        self.selected_ids = Vec::new();
        self.window_limit = self.page_size;
        self.error_message = None;
        self.downloading_original_paste_ids.clear();
    }

    /// Drains the latest coalesced snapshot from the active mailbox and applies it if fresh.
    ///
    /// Returns `true` if view state changed and the GTK list should re-render.
    pub fn drain_mailbox(&mut self) -> bool {
        let Some(snapshot) = self.subscription.take_latest() else {
            return false;
        };
        self.apply_snapshot(snapshot)
    }

    /// Attaches an app-scoped coalesced sync-progress subscription for card progress overlays.
    pub fn attach_sync_progress<W>(
        &mut self,
        host: &dyn SyncProgressHost,
        schedule_wakeup: W,
    ) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.sync_progress_sub.attach(schedule_wakeup, |listener| {
            host.subscribe_sync_progress(listener)
        })
    }

    /// Cancels the active sync-progress subscription and closes its mailbox immediately.
    pub fn detach_sync_progress(&mut self) {
        self.sync_progress_sub.detach();
    }

    /// Drains the latest coalesced sync-progress snapshot, updating the per-paste progress map.
    /// Returns `true` if a snapshot arrived.
    pub fn drain_sync_progress_mailbox(&mut self) -> bool {
        let Some(snapshot) = self.sync_progress_sub.take_latest() else {
            return false;
        };
        self.sync_progress.clear();
        for item in snapshot.items {
            self.sync_progress.insert(item.paste_id, item.progress);
        }
        true
    }

    pub fn sync_progress_map(&self) -> &HashMap<i64, f32> {
        &self.sync_progress
    }

    pub fn begin_download_original(&mut self, paste_id: i64) -> bool {
        self.downloading_original_paste_ids.insert(paste_id)
    }

    pub fn finish_download_original(&mut self, paste_id: i64) -> bool {
        self.downloading_original_paste_ids.remove(&paste_id)
    }

    pub fn is_downloading_original(&self, paste_id: i64) -> bool {
        self.downloading_original_paste_ids.contains(&paste_id)
    }

    pub fn downloading_original_paste_ids(&self) -> &HashSet<i64> {
        &self.downloading_original_paste_ids
    }

    /// Updates the committed search text (from `search-changed`) and submits a new
    /// generation-tagged query if attached.
    pub fn set_search_text(&mut self, text: String) {
        self.pending_search_text = text.clone();
        if self.search_text == text {
            return;
        }
        self.search_text = text;
        self.submit_updated_query();
    }

    /// Updates the optional kind filter and submits a new generation-tagged query if attached.
    pub fn set_kind_filter(&mut self, kind: Option<PasteKind>) {
        if self.kind_filter == kind {
            return;
        }
        self.kind_filter = kind;
        self.submit_updated_query();
    }

    /// Updates the optional tag filter and submits a new generation-tagged query if attached.
    pub fn set_tag_filter(&mut self, tag_id: Option<i64>) {
        if self.tag_filter == tag_id {
            return;
        }
        self.tag_filter = tag_id;
        self.submit_updated_query();
    }

    /// Toggles `tag_id` as the active tag filter (clicking the active tag clears the filter).
    pub fn toggle_tag_filter(&mut self, tag_id: i64) {
        let next = if self.tag_filter == Some(tag_id) {
            None
        } else {
            Some(tag_id)
        };
        self.set_tag_filter(next);
    }

    /// Resets search query text, kind/tag filters, and selection to index 0 when the Search
    /// Window opens (matching Kotlin `SideSearchInputView` + `SidePasteboardContentView`, macOS,
    /// and Windows).
    pub fn reset_for_window_open(&mut self) {
        self.pending_search_text.clear();
        let mut changed = false;
        if !self.search_text.is_empty() {
            self.search_text.clear();
            changed = true;
        }
        if self.kind_filter.take().is_some() {
            changed = true;
        }
        if self.tag_filter.take().is_some() {
            changed = true;
        }
        if changed {
            self.submit_updated_query();
        }
        self.select_first();
    }

    fn submit_updated_query(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.filter_generation = self.generation;
        self.reset_pagination_state();
        self.error_message = None;
        if self.subscription.is_attached() {
            self.is_loading = true;
            let query = self.build_query(None, self.window_limit);
            if let Some(subscription) = self.subscription.handle() {
                subscription.set_query(query);
            }
        }
    }

    /// Applies a revisioned live snapshot if it matches the current generation and is not older
    /// than the last applied revision.
    ///
    /// When `tail.target_pages > 0` (either already loaded or an in-flight first Load more),
    /// schedules a rebased [`TailFetchRequest`] from the updated `head_next_cursor` that
    /// supersedes any older in-flight tail fetch, preserving `selected_id` until it completes.
    pub fn apply_snapshot(&mut self, snapshot: HistorySnapshot) -> bool {
        if snapshot.query_generation != self.generation {
            return false;
        }
        if snapshot.query_generation == self.last_applied_generation
            && snapshot.revision <= self.last_applied_revision
        {
            return false;
        }

        let is_new_filter = self.last_applied_generation < self.filter_generation;
        self.last_applied_generation = snapshot.query_generation;
        self.last_applied_revision = snapshot.revision;
        self.head_items = snapshot.items;
        self.head_next_cursor = snapshot.next_cursor;
        self.head_has_more = snapshot.has_more;

        if is_new_filter {
            self.tail.reset();
        } else if self.tail.target_pages > 0 {
            if let Some(cursor) = self.head_next_cursor {
                if self.tail.is_in_flight() {
                    // Coalesce invalidations while one tail worker is already in flight so
                    // bursts of live snapshots never spawn redundant concurrent SQLite queries.
                    self.tail.dirty = true;
                } else {
                    let req = self.issue_tail_fetch(cursor, false);
                    self.tail.pending_fetch = Some(req);
                }
            } else {
                // Result set currently fits inside the live head window; clear stale tail rows
                // while retaining `target_pages` so if the same query grows again later,
                // the previously paged depth is rebuilt automatically.
                self.tail.clear_pages_preserving_target();
            }
        }

        let prev_primary_idx = if is_new_filter {
            self.tail.pending_reconcile_primary_idx = None;
            None
        } else {
            let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
            resolve_primary_selected_index(&item_ids, &self.selected_ids)
                .map(|idx| idx as usize)
                .or(self.tail.pending_reconcile_primary_idx)
        };
        self.is_loading = false;
        self.is_expanding_window = false;
        self.error_message = None;
        self.rebuild_combined_items();
        if !self.tail.is_in_flight() {
            self.tail.pending_reconcile_primary_idx = None;
            self.reconcile_selection(prev_primary_idx);
        } else {
            self.tail.pending_reconcile_primary_idx = prev_primary_idx;
        }
        true
    }

    pub(super) fn build_query(&self, after: Option<HistoryCursor>, limit: u32) -> HistoryQuery {
        HistoryQuery {
            generation: self.generation,
            search_text: self.search_text.clone(),
            kind_filter: self.kind_filter.into_iter().collect(),
            local_only: None,
            tag_id: self.tag_filter,
            limit,
            after,
        }
    }
}

impl Drop for HistoryStore {
    fn drop(&mut self) {
        self.detach();
        self.detach_sync_progress();
    }
}
