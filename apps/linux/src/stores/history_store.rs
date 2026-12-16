//! Presentation store for the Linux history window.
//!
//! Owns transient view state (search text, kind filter, monotonic query generation, stable-ID
//! selection, expanded live subscription window, and unified cursor-loaded tail pages beyond
//! `MAX_HISTORY_LIMIT`) while delegating querying and live updates to `crosspaste-ui-core`
//! through [`LatestValueMailbox`].

use std::collections::HashMap;
use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, DEFAULT_HISTORY_LIMIT, HistoryCursor, HistoryListener, HistoryQuery, HistorySnapshot,
    MAX_HISTORY_LIMIT, PasteCardViewModel, PasteKind, SubscriptionHandle, SyncProgressListener,
    SyncProgressSnapshot, UiError, click_select_history_item, dedupe_head_and_tail_indices,
    move_history_selection, reconcile_history_selection, resolve_primary_selected_index,
};

use crate::mailbox::LatestValueMailbox;
use crate::stores::CancelableSubscription;

/// Abstract subscription handle so [`HistoryStore`] can be unit-tested without a real runtime.
pub trait HistorySubscription: Send + Sync {
    fn set_query(&self, query: HistoryQuery);
    fn cancel(&self);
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

struct MailboxSyncProgressListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<SyncProgressSnapshot>>,
    schedule_wakeup: W,
}

impl<W> SyncProgressListener for MailboxSyncProgressListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_snapshot(&self, snapshot: SyncProgressSnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

/// [`HistoryListener`] adapter that pushes snapshots into a [`LatestValueMailbox`] and triggers a
/// single UI wakeup callback whenever the mailbox transitions from idle to scheduled.
pub struct MailboxHistoryListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<HistorySnapshot>>,
    schedule_wakeup: W,
}

impl<W> MailboxHistoryListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    pub fn new(mailbox: Arc<LatestValueMailbox<HistorySnapshot>>, schedule_wakeup: W) -> Self {
        Self {
            mailbox,
            schedule_wakeup,
        }
    }
}

impl<W> HistoryListener for MailboxHistoryListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_snapshot(&self, snapshot: HistorySnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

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
    /// Additional rows loaded via cursor pagination beyond `MAX_HISTORY_LIMIT`.
    tail_items: Vec<PasteCardViewModel>,
    tail_next_cursor: Option<HistoryCursor>,
    tail_has_more: bool,
    /// Target number of cursor pages beyond `MAX_HISTORY_LIMIT` (incremented immediately when
    /// Load more starts so any live boundary shift rebases the in-flight request cleanly).
    tail_target_pages: usize,
    /// Combined deduplicated view of `head_items` followed by `tail_items`.
    items: Vec<PasteCardViewModel>,
    /// Ordered selection (supports Shift+click multi-selection; first/primary item is anchor).
    selected_ids: Vec<i64>,
    /// Remembers the primary selected item's pre-removal index across deferred tail refreshes
    /// (including catch-up fetches) so deleting a selected card while paged past
    /// `MAX_HISTORY_LIMIT` still selects the adjacent neighbor instead of jumping to index 0.
    pending_reconcile_primary_idx: Option<usize>,
    is_loading: bool,
    is_expanding_window: bool,
    next_tail_request_id: u64,
    /// Single active tail fetch ID shared by Load more and live boundary-shift refreshes.
    active_tail_request_id: Option<u64>,
    /// Live-head boundary cursor used by the currently in-flight tail fetch.
    active_tail_boundary: Option<HistoryCursor>,
    /// True when the active tail fetch was initiated by Load more (shows "Loading…").
    active_tail_is_load_more: bool,
    /// True when the user clicked Load more while a background tail refresh was already in flight,
    /// queuing an increased `tail_target_pages` for the next coalesced fetch.
    pending_load_more_queued: bool,
    /// Coalesces live database invalidations that arrive while a tail fetch is already in flight
    /// so at most one tail worker runs at a time.
    tail_dirty: bool,
    pending_tail_fetch: Option<TailFetchRequest>,
    error_message: Option<String>,
    subscription: Option<Box<dyn HistorySubscription>>,
    mailbox: Option<Arc<LatestValueMailbox<HistorySnapshot>>>,
    sync_progress: HashMap<i64, f32>,
    sync_progress_sub: Option<Box<dyn CancelableSubscription>>,
    sync_progress_mailbox: Option<Arc<LatestValueMailbox<SyncProgressSnapshot>>>,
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
            tail_items: Vec::new(),
            tail_next_cursor: None,
            tail_has_more: false,
            tail_target_pages: 0,
            items: Vec::new(),
            selected_ids: Vec::new(),
            pending_reconcile_primary_idx: None,
            is_loading: false,
            is_expanding_window: false,
            next_tail_request_id: 0,
            active_tail_request_id: None,
            active_tail_boundary: None,
            active_tail_is_load_more: false,
            pending_load_more_queued: false,
            tail_dirty: false,
            pending_tail_fetch: None,
            error_message: None,
            subscription: None,
            mailbox: None,
            sync_progress: HashMap::new(),
            sync_progress_sub: None,
            sync_progress_mailbox: None,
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

    /// Returns `true` when the displayed rows match the active search text and kind filter
    /// (allowing paste even while expanding the bottom of the same list).
    pub fn is_display_current(&self) -> bool {
        self.filter_generation > 0
            && self.last_applied_generation >= self.filter_generation
            && self.pending_search_text == self.search_text
    }

    /// Returns `true` only when the latest requested generation (including any window expansion)
    /// has been applied and no search input edits are pending.
    fn is_window_settled(&self) -> bool {
        self.generation > 0
            && self.last_applied_generation == self.generation
            && self.pending_search_text == self.search_text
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
        if self.tail_target_pages == 0 || self.tail_items.is_empty() {
            self.head_has_more
        } else {
            self.tail_has_more
        }
    }

    pub fn is_loading(&self) -> bool {
        self.is_loading
    }

    /// Returns `true` only for user-initiated pagination (window expansion or Load more),
    /// not for background tail refreshes triggered by live database updates.
    pub fn is_loading_more(&self) -> bool {
        self.is_expanding_window || self.active_tail_is_load_more || self.pending_load_more_queued
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub fn is_attached(&self) -> bool {
        self.subscription.is_some()
    }

    /// Records the immediate text shown in the search input before GTK's `search-changed` debounce
    /// fires. While `pending_search_text != search_text`, paste and Load more are disabled.
    pub fn set_pending_search_text(&mut self, text: String) {
        self.pending_search_text = text;
    }

    /// Takes a pending tail-fetch request scheduled after a live head refresh shifted the
    /// `MAX_HISTORY_LIMIT` boundary while tail pages were loaded or in flight.
    pub fn take_tail_fetch_request(&mut self) -> Option<TailFetchRequest> {
        self.pending_tail_fetch.take()
    }

    /// Attaches a live history subscription backed by a fresh [`LatestValueMailbox`].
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

        let mailbox = LatestValueMailbox::new();
        let listener = Arc::new(MailboxHistoryListener::new(
            mailbox.clone(),
            schedule_wakeup,
        ));
        let query = self.build_query(None, self.window_limit);

        match host.subscribe_history(query, listener) {
            Ok(subscription) => {
                self.mailbox = Some(mailbox);
                self.subscription = Some(subscription);
                Ok(())
            }
            Err(err) => {
                mailbox.close();
                self.is_loading = false;
                self.error_message = Some(err.to_string());
                Err(err)
            }
        }
    }

    /// Cancels the active subscription and closes the mailbox so queued updates are discarded.
    pub fn detach(&mut self) {
        if let Some(mailbox) = self.mailbox.take() {
            mailbox.close();
        }
        if let Some(subscription) = self.subscription.take() {
            subscription.cancel();
        }
        self.is_loading = false;
        self.is_expanding_window = false;
        self.active_tail_request_id = None;
        self.active_tail_boundary = None;
        self.active_tail_is_load_more = false;
        self.pending_load_more_queued = false;
        self.tail_dirty = false;
        self.pending_tail_fetch = None;
        self.pending_reconcile_primary_idx = None;
    }

    /// Cancels the active subscription AND releases all cached history items, pagination buffers,
    /// selection vectors, and sync-progress entries so hidden Search Windows retain near-zero
    /// model memory (matching macOS `HistoryStore.releaseIdleItems` / PR #272 immediate teardown).
    pub fn detach_and_clear(&mut self) {
        self.detach();
        self.head_items = Vec::new();
        self.head_next_cursor = None;
        self.head_has_more = false;
        self.tail_items = Vec::new();
        self.tail_next_cursor = None;
        self.tail_has_more = false;
        self.tail_target_pages = 0;
        self.items = Vec::new();
        self.selected_ids = Vec::new();
        self.window_limit = self.page_size;
        self.error_message = None;
    }

    /// Drains the latest coalesced snapshot from the active mailbox and applies it if fresh.
    ///
    /// Returns `true` if view state changed and the GTK list should re-render.
    pub fn drain_mailbox(&mut self) -> bool {
        let Some(mailbox) = self.mailbox.as_ref() else {
            return false;
        };
        let Some(snapshot) = mailbox.take_latest() else {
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
        self.detach_sync_progress();
        let mailbox = LatestValueMailbox::new();
        let listener: Arc<dyn SyncProgressListener> = Arc::new(MailboxSyncProgressListener {
            mailbox: mailbox.clone(),
            schedule_wakeup,
        });
        let sub = host.subscribe_sync_progress(listener)?;
        self.sync_progress_mailbox = Some(mailbox);
        self.sync_progress_sub = Some(sub);
        Ok(())
    }

    /// Cancels the active sync-progress subscription and closes its mailbox immediately.
    pub fn detach_sync_progress(&mut self) {
        if let Some(mailbox) = self.sync_progress_mailbox.take() {
            mailbox.close();
        }
        if let Some(sub) = self.sync_progress_sub.take() {
            sub.cancel();
        }
    }

    /// Drains the latest coalesced sync-progress snapshot, updating the per-paste progress map.
    /// Returns `true` if a snapshot arrived.
    pub fn drain_sync_progress_mailbox(&mut self) -> bool {
        let Some(snapshot) = self
            .sync_progress_mailbox
            .as_ref()
            .and_then(|m| m.take_latest())
        else {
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

    /// Resets search query text and selection to index 0 when the Search Window opens
    /// (matching Kotlin `SideSearchInputView` + `SidePasteboardContentView`).
    pub fn reset_for_window_open(&mut self) {
        self.pending_search_text.clear();
        if !self.search_text.is_empty() {
            self.search_text.clear();
            self.submit_updated_query();
        }
        self.select_first();
    }

    /// Selects the first card if available.
    pub fn select_first(&mut self) {
        self.selected_ids.clear();
        self.pending_reconcile_primary_idx = None;
        if let Some(first) = self.items.first() {
            self.selected_ids.push(first.id);
        }
    }

    fn reset_pagination_state(&mut self) {
        self.window_limit = self.page_size;
        self.head_next_cursor = None;
        self.head_has_more = false;
        self.tail_items.clear();
        self.tail_next_cursor = None;
        self.tail_has_more = false;
        self.tail_target_pages = 0;
        self.is_expanding_window = false;
        self.active_tail_request_id = None;
        self.active_tail_boundary = None;
        self.active_tail_is_load_more = false;
        self.pending_load_more_queued = false;
        self.tail_dirty = false;
        self.pending_tail_fetch = None;
        self.pending_reconcile_primary_idx = None;
    }

    fn submit_updated_query(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.filter_generation = self.generation;
        self.reset_pagination_state();
        self.error_message = None;
        if let Some(subscription) = self.subscription.as_ref() {
            self.is_loading = true;
            subscription.set_query(self.build_query(None, self.window_limit));
        }
    }

    /// Applies a revisioned live snapshot if it matches the current generation and is not older
    /// than the last applied revision.
    ///
    /// When `tail_target_pages > 0` (either already loaded or an in-flight first Load more),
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
            self.tail_items.clear();
            self.tail_next_cursor = None;
            self.tail_has_more = false;
            self.tail_target_pages = 0;
            self.active_tail_request_id = None;
            self.active_tail_boundary = None;
            self.active_tail_is_load_more = false;
            self.pending_load_more_queued = false;
            self.tail_dirty = false;
            self.pending_tail_fetch = None;
        } else if self.tail_target_pages > 0 {
            if let Some(cursor) = self.head_next_cursor {
                if self.active_tail_request_id.is_some() {
                    // Coalesce invalidations while one tail worker is already in flight so
                    // bursts of live snapshots never spawn redundant concurrent SQLite queries.
                    self.tail_dirty = true;
                } else {
                    let req = self.issue_tail_fetch(cursor, false);
                    self.pending_tail_fetch = Some(req);
                }
            } else {
                // Result set currently fits inside the live head window; clear stale tail rows
                // while retaining `tail_target_pages` so if the same query grows again later,
                // the previously paged depth is rebuilt automatically.
                self.tail_items.clear();
                self.tail_next_cursor = None;
                self.tail_has_more = false;
                self.active_tail_request_id = None;
                self.active_tail_boundary = None;
                self.active_tail_is_load_more = false;
                self.pending_load_more_queued = false;
                self.tail_dirty = false;
                self.pending_tail_fetch = None;
            }
        }

        let prev_primary_idx = if is_new_filter {
            self.pending_reconcile_primary_idx = None;
            None
        } else {
            let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
            resolve_primary_selected_index(&item_ids, &self.selected_ids)
                .map(|idx| idx as usize)
                .or(self.pending_reconcile_primary_idx)
        };
        self.is_loading = false;
        self.is_expanding_window = false;
        self.error_message = None;
        self.rebuild_combined_items();
        if self.active_tail_request_id.is_none() {
            self.pending_reconcile_primary_idx = None;
            self.reconcile_selection(prev_primary_idx);
        } else {
            self.pending_reconcile_primary_idx = prev_primary_idx;
        }
        true
    }

    /// Requests the next page of results.
    ///
    /// - Refuses to fire while any window expansion or tail fetch is already in flight, or before
    ///   the current generation and visible search text are settled.
    /// - While `window_limit < MAX_HISTORY_LIMIT` and a live subscription is active, advances
    ///   `generation` and expands `window_limit` via `set_query`.
    /// - Beyond `MAX_HISTORY_LIMIT`, increments `tail_target_pages` immediately and issues a
    ///   unified [`TailFetchRequest`] from `head_next_cursor` so any concurrent live refresh
    ///   rebases it cleanly without races or dropped pages.
    pub fn request_load_more(&mut self) -> LoadMoreAction {
        if self.is_loading_more() || !self.is_window_settled() {
            return LoadMoreAction::None;
        }
        let Some(cursor) = self.head_next_cursor else {
            return LoadMoreAction::None;
        };
        let has_more = if self.tail_target_pages == 0 || self.tail_items.is_empty() {
            self.head_has_more
        } else {
            self.tail_has_more
        };
        if !has_more {
            return LoadMoreAction::None;
        }

        if let Some(subscription) = self.subscription.as_ref()
            && self.window_limit < MAX_HISTORY_LIMIT
        {
            self.generation = self.generation.saturating_add(1);
            self.window_limit = self
                .window_limit
                .saturating_add(self.page_size)
                .min(MAX_HISTORY_LIMIT);
            self.is_expanding_window = true;
            subscription.set_query(self.build_query(None, self.window_limit));
            return LoadMoreAction::SubscriptionExpanded;
        }

        self.tail_target_pages = self.tail_target_pages.saturating_add(1);
        if self.active_tail_request_id.is_some() {
            // A background tail refresh is already running; increase the target depth and mark
            // it queued so the single worker immediately runs a follow-up fetch upon completion.
            self.tail_dirty = true;
            self.pending_load_more_queued = true;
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
        if generation != self.generation || self.active_tail_request_id != Some(request_id) {
            return false;
        }
        let was_load_more = self.active_tail_is_load_more;
        let queued_load_more = self.pending_load_more_queued;
        let fetched_boundary = self.active_tail_boundary.take();
        let was_dirty = self.tail_dirty;
        self.active_tail_request_id = None;
        self.active_tail_is_load_more = false;
        self.pending_load_more_queued = false;
        self.tail_dirty = false;

        let latest_head_cursor = self.head_next_cursor;
        let boundary_moved = fetched_boundary != latest_head_cursor;

        let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        let prev_primary_idx = resolve_primary_selected_index(&item_ids, &self.selected_ids)
            .map(|idx| idx as usize)
            .or(self.pending_reconcile_primary_idx);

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
                self.tail_items = fetched.items;
                self.tail_next_cursor = fetched.next_cursor;
                self.tail_has_more = fetched.has_more;
                self.rebuild_combined_items();
            }
            Err(err) => {
                if was_load_more && !boundary_moved {
                    self.tail_target_pages = self.tail_target_pages.saturating_sub(1);
                }
                self.error_message = Some(err.to_string());
            }
        }

        if (was_dirty || boundary_moved || queued_load_more)
            && self.tail_target_pages > 0
            && let Some(cursor) = latest_head_cursor.or(self.head_next_cursor)
        {
            // Keep `selected_id` and its pre-removal index intact while a catch-up fetch is
            // pending (so a newly selected row temporarily absent from an older worker head is
            // restored once catch-up lands, and a deleted row falls back to its adjacent neighbor).
            self.pending_reconcile_primary_idx = prev_primary_idx;
            let follow_up = self.issue_tail_fetch(cursor, queued_load_more);
            self.pending_tail_fetch = Some(follow_up);
            return true;
        }

        self.pending_reconcile_primary_idx = None;
        self.reconcile_selection(prev_primary_idx);
        true
    }

    /// Selects a single specific paste by stable ID if present in the current window.
    pub fn select_id(&mut self, paste_id: i64) -> bool {
        if self.items.iter().any(|item| item.id == paste_id)
            && self.selected_ids.as_slice() != [paste_id]
        {
            self.selected_ids.clear();
            self.selected_ids.push(paste_id);
            self.pending_reconcile_primary_idx = None;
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
        if shift_pressed && self.active_tail_request_id.is_some() && !self.selected_ids.is_empty() {
            if let Some(pos) = self.selected_ids.iter().position(|&id| id == paste_id) {
                if self.selected_ids.len() > 1 {
                    self.selected_ids.remove(pos);
                    self.pending_reconcile_primary_idx = None;
                    return true;
                }
                return false;
            }
            self.selected_ids.push(paste_id);
            self.pending_reconcile_primary_idx = None;
            return true;
        }

        let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        let result =
            click_select_history_item(&item_ids, &self.selected_ids, paste_id, shift_pressed);
        if result.changed {
            self.selected_ids = result.selected_ids;
            self.pending_reconcile_primary_idx = None;
            true
        } else {
            false
        }
    }

    /// Moves selection backward (`delta < 0`) or forward (`delta > 0`) within the current list bounds,
    /// stepping from the min/max multi-selected index and collapsing to the newly highlighted card
    /// (matching Kotlin `selectPrev` / `selectNext`).
    pub fn move_selection(&mut self, delta: isize) -> bool {
        self.pending_reconcile_primary_idx = None;
        let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        let clamped_delta =
            i32::try_from(delta).unwrap_or(if delta < 0 { i32::MIN } else { i32::MAX });
        let result = move_history_selection(&item_ids, &self.selected_ids, clamped_delta);
        self.selected_ids = result.selected_ids;
        result.changed
    }

    fn issue_tail_fetch(&mut self, cursor: HistoryCursor, is_load_more: bool) -> TailFetchRequest {
        self.next_tail_request_id = self.next_tail_request_id.saturating_add(1);
        let request_id = self.next_tail_request_id;
        self.active_tail_request_id = Some(request_id);
        self.active_tail_boundary = Some(cursor);
        self.active_tail_is_load_more = is_load_more;
        self.tail_dirty = false;
        TailFetchRequest {
            request_id,
            generation: self.generation,
            base_query: self.build_query(Some(cursor), self.page_size),
            pages: self.tail_target_pages,
        }
    }

    fn build_query(&self, after: Option<HistoryCursor>, limit: u32) -> HistoryQuery {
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

    fn rebuild_combined_items(&mut self) {
        let head_ids: Vec<i64> = self.head_items.iter().map(|item| item.id).collect();
        let tail_ids: Vec<i64> = self.tail_items.iter().map(|item| item.id).collect();
        let indices = dedupe_head_and_tail_indices(&head_ids, &tail_ids);
        let mut combined =
            Vec::with_capacity(indices.head_indices.len() + indices.tail_indices.len());
        for idx in indices.head_indices {
            combined.push(self.head_items[idx as usize].clone());
        }
        for idx in indices.tail_indices {
            combined.push(self.tail_items[idx as usize].clone());
        }
        self.items = combined;
    }

    fn reconcile_selection(&mut self, prev_primary_idx: Option<usize>) {
        let item_ids: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        let prev_idx = prev_primary_idx.and_then(|idx| u32::try_from(idx).ok());
        self.selected_ids =
            reconcile_history_selection(&item_ids, &self.selected_ids, false, prev_idx);
    }
}

impl Drop for HistoryStore {
    fn drop(&mut self) {
        self.detach();
        self.detach_sync_progress();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    fn sample_card(id: i64, preview: &str) -> PasteCardViewModel {
        PasteCardViewModel {
            id,
            created_at_ms: id * 1000,
            kind: PasteKind::Text,
            preview: preview.to_owned(),
            title: None,
            source_app: Some("Terminal".into()),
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
            size_bytes: preview.len() as i64,
            favorite: false,
            is_remote: false,
            is_loading: false,
        }
    }

    struct MockSub {
        queries: Arc<Mutex<Vec<HistoryQuery>>>,
        cancelled: Arc<AtomicBool>,
    }

    impl HistorySubscription for MockSub {
        fn set_query(&self, query: HistoryQuery) {
            self.queries.lock().unwrap().push(query);
        }

        fn cancel(&self) {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }

    struct MockHost {
        queries: Arc<Mutex<Vec<HistoryQuery>>>,
        cancelled: Arc<AtomicBool>,
        listener: Mutex<Option<Arc<dyn HistoryListener>>>,
        rows: Mutex<Vec<PasteCardViewModel>>,
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                queries: Arc::new(Mutex::new(Vec::new())),
                cancelled: Arc::new(AtomicBool::new(false)),
                listener: Mutex::new(None),
                rows: Mutex::new(Vec::new()),
            }
        }

        fn set_rows(&self, rows: Vec<PasteCardViewModel>) {
            *self.rows.lock().unwrap() = rows;
        }

        fn emit(&self, snapshot: HistorySnapshot) {
            if let Some(listener) = self.listener.lock().unwrap().as_ref() {
                listener.on_snapshot(snapshot);
            }
        }

        fn last_query(&self) -> HistoryQuery {
            self.queries.lock().unwrap().last().cloned().unwrap()
        }
    }

    impl HistoryHost for MockHost {
        fn subscribe_history(
            &self,
            initial_query: HistoryQuery,
            listener: Arc<dyn HistoryListener>,
        ) -> Result<Box<dyn HistorySubscription>, UiError> {
            self.queries.lock().unwrap().push(initial_query);
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(MockSub {
                queries: self.queries.clone(),
                cancelled: self.cancelled.clone(),
            }))
        }

        fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
            let rows = self.rows.lock().unwrap();
            let filtered: Vec<PasteCardViewModel> = rows
                .iter()
                .filter(|item| match query.after {
                    Some(cursor) => {
                        item.created_at_ms < cursor.created_at_ms
                            || (item.created_at_ms == cursor.created_at_ms && item.id < cursor.id)
                    }
                    None => true,
                })
                .cloned()
                .collect();
            let limit = query.limit as usize;
            let has_more = filtered.len() > limit;
            let page_items: Vec<PasteCardViewModel> = filtered.into_iter().take(limit).collect();
            let next_cursor = if has_more {
                page_items.last().map(|item| HistoryCursor {
                    created_at_ms: item.created_at_ms,
                    id: item.id,
                })
            } else {
                None
            };
            Ok(HistorySnapshot {
                revision: 1,
                query_generation: query.generation,
                items: page_items,
                next_cursor,
                has_more,
            })
        }
    }

    #[test]
    fn discards_stale_generation_and_preserves_selection_by_stable_id() {
        let host = MockHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let wakeups_cb = wakeups.clone();
        let mut store = HistoryStore::new(50);

        store
            .attach(&host, move || {
                wakeups_cb.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        assert_eq!(store.generation(), 1);

        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![sample_card(10, "first")],
            next_cursor: None,
            has_more: false,
        });
        host.emit(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: vec![sample_card(20, "newest"), sample_card(10, "first")],
            next_cursor: None,
            has_more: false,
        });
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);
        assert!(store.drain_mailbox());
        assert_eq!(store.items().len(), 2);
        assert_eq!(store.selected_id(), Some(20));

        assert!(store.select_id(10));
        host.emit(HistorySnapshot {
            revision: 3,
            query_generation: 1,
            items: vec![
                sample_card(30, "brand new"),
                sample_card(20, "newest"),
                sample_card(10, "first"),
            ],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.selected_id(), Some(10));

        store.set_search_text("hello".into());
        assert_eq!(store.generation(), 2);
        assert!(!store.apply_snapshot(HistorySnapshot {
            revision: 4,
            query_generation: 1,
            items: vec![sample_card(99, "stale")],
            next_cursor: None,
            has_more: false,
        }));
        assert_eq!(store.items().len(), 3);
    }

    #[test]
    fn typing_immediately_blocks_paste_and_load_more_before_debounce_fires() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(2);
        store.attach(&host, || {}).unwrap();

        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![sample_card(4, "four"), sample_card(3, "three")],
            next_cursor: Some(HistoryCursor {
                created_at_ms: 3000,
                id: 3,
            }),
            has_more: true,
        }));
        assert_eq!(store.selected_paste_id_for_action(), Some(4));
        assert!(store.has_more());

        store.set_pending_search_text("rust".into());
        assert!(!store.is_display_current());
        assert_eq!(store.selected_paste_id_for_action(), None);
        assert!(!store.has_more());
        assert_eq!(store.request_load_more(), LoadMoreAction::None);

        store.set_search_text("rust".into());
        assert!(!store.is_display_current());
        assert_eq!(store.selected_paste_id_for_action(), None);

        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 2,
            query_generation: 2,
            items: vec![sample_card(99, "rust item")],
            next_cursor: None,
            has_more: false,
        }));
        assert!(store.is_display_current());
        assert_eq!(store.selected_paste_id_for_action(), Some(99));
    }

    #[test]
    fn tail_fetch_completes_even_if_search_text_is_temporarily_edited_during_debounce() {
        let host = MockHost::new();
        let all_240: Vec<PasteCardViewModel> = (1..=240)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(all_240.clone());

        let mut store = HistoryStore::new(MAX_HISTORY_LIMIT);
        store.attach(&host, || {}).unwrap();

        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: all_240[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 41_000,
                id: 41,
            }),
            has_more: true,
        }));

        let LoadMoreAction::FetchTail(req) = store.request_load_more() else {
            panic!("expected FetchTail");
        };
        assert!(store.is_loading_more());

        store.set_pending_search_text("x".into());
        let fetched = execute_tail_fetch(&host, &req).unwrap();
        assert!(store.apply_tail_fetch(req.request_id, Ok(fetched), req.generation));
        assert!(!store.is_loading_more());
        assert_eq!(store.selected_paste_id_for_action(), None);

        store.set_pending_search_text(String::new());
        assert!(store.is_display_current());
        assert!(!store.is_loading_more());
        assert!(store.items().iter().any(|item| item.id == 40));
    }

    #[test]
    fn window_expansion_stays_pending_until_its_own_generation_snapshot_arrives() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();

        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: (1..=50).rev().map(|id| sample_card(id, "a")).collect(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 1000,
                id: 1,
            }),
            has_more: true,
        }));
        assert_eq!(
            store.request_load_more(),
            LoadMoreAction::SubscriptionExpanded
        );
        assert_eq!(store.generation(), 2);
        assert_eq!(store.window_limit(), 100);

        assert!(
            !store.apply_snapshot(HistorySnapshot {
                revision: 2,
                query_generation: 1,
                items: (1..=50)
                    .rev()
                    .map(|id| sample_card(id, "stale-50"))
                    .collect(),
                next_cursor: Some(HistoryCursor {
                    created_at_ms: 1000,
                    id: 1,
                }),
                has_more: true,
            })
        );
        assert!(store.is_loading_more());
        assert_eq!(store.request_load_more(), LoadMoreAction::None);

        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 3,
            query_generation: 2,
            items: (1..=100).rev().map(|id| sample_card(id, "b")).collect(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 1000,
                id: 1,
            }),
            has_more: true,
        }));
        assert!(!store.is_loading_more());
        assert_eq!(store.items().len(), 100);
    }

    #[test]
    fn rebases_in_flight_first_cursor_request_when_live_boundary_moves() {
        let host = MockHost::new();
        let all_240: Vec<PasteCardViewModel> = (1..=240)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(all_240.clone());

        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();
        // Advance live window to MAX_HISTORY_LIMIT (200) via 3 expansions.
        store.window_limit = MAX_HISTORY_LIMIT;
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: all_240[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 41_000,
                id: 41,
            }),
            has_more: true,
        }));
        assert!(store.select_id(41));

        // First cursor Load more starts from cursor 41.
        let LoadMoreAction::FetchTail(first_req) = store.request_load_more() else {
            panic!("expected FetchTail");
        };
        assert_eq!(first_req.base_query.after.unwrap().id, 41);
        let stale_first_result = execute_tail_fetch(&host, &first_req).unwrap();

        // Before first_req finishes, ID 241 is inserted; live head moves to 241..=42.
        let all_241: Vec<PasteCardViewModel> = (1..=241)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(all_241.clone());
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: all_241[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 42_000,
                id: 42,
            }),
            has_more: true,
        }));

        // While first_req is still in flight, apply_snapshot coalesces the boundary shift
        // instead of spawning a second concurrent worker, and hides ID 41 from paste actions
        // while it is temporarily absent from the rendered list.
        assert!(store.take_tail_fetch_request().is_none());
        assert_eq!(store.selected_id(), Some(41));
        assert_eq!(store.selected_paste_id_for_action(), None);

        // When first_req completes, its coherent (240..=41 + 40..=1) snapshot applies immediately
        // so ID 41 is restored with zero gap and Load more finishes, while ONE coalesced
        // background follow-up catches up with newer item 241.
        assert!(store.apply_tail_fetch(
            first_req.request_id,
            Ok(stale_first_result),
            first_req.generation,
        ));
        assert!(!store.is_loading_more());
        assert_eq!(store.selected_id(), Some(41));
        assert_eq!(store.selected_paste_id_for_action(), Some(41));

        let rebased_req = store
            .take_tail_fetch_request()
            .expect("expected rebased TailFetchRequest after in-flight fetch finished");
        assert_eq!(rebased_req.base_query.after.unwrap().id, 42);

        // Applying rebased_req catches up with ID 241 while keeping ID 41 selected and intact.
        let rebased_result = execute_tail_fetch(&host, &rebased_req).unwrap();
        assert!(store.apply_tail_fetch(
            rebased_req.request_id,
            Ok(rebased_result),
            rebased_req.generation,
        ));
        assert_eq!(store.selected_id(), Some(41));
        assert_eq!(store.selected_paste_id_for_action(), Some(41));
        assert!(store.items().iter().any(|item| item.id == 41));
        assert_eq!(store.items().len(), 241);
    }

    #[test]
    fn load_more_completes_while_sync_continuously_prepends_items() {
        let host = MockHost::new();
        let mut db_rows: Vec<PasteCardViewModel> = (1..=350)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(db_rows.clone());

        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();
        store.window_limit = MAX_HISTORY_LIMIT;

        // Start with 250 of 350 rows visible.
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: db_rows[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: db_rows[199].created_at_ms,
                id: db_rows[199].id,
            }),
            has_more: true,
        }));
        let LoadMoreAction::FetchTail(req1) = store.request_load_more() else {
            panic!("expected first FetchTail");
        };
        let res1 = execute_tail_fetch(&host, &req1).unwrap();
        assert!(store.apply_tail_fetch(req1.request_id, Ok(res1), req1.generation));
        assert_eq!(store.items().len(), 250);

        // Trigger a background refresh, click Load more during it, then prepend a brand-new item
        // before each fetch completes: Load more must finish and show 300 rows instead of staying
        // stuck at 250 on "Loading…".
        db_rows.insert(0, sample_card(351, "item-351"));
        host.set_rows(db_rows.clone());
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: db_rows[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: db_rows[199].created_at_ms,
                id: db_rows[199].id,
            }),
            has_more: true,
        }));
        let bg_req = store
            .take_tail_fetch_request()
            .expect("expected background TailFetchRequest");
        assert_eq!(
            store.request_load_more(),
            LoadMoreAction::QueuedForNextTailFetch
        );
        assert!(store.is_loading_more());

        let bg_res = execute_tail_fetch(&host, &bg_req).unwrap();
        // Prepend another item before bg_req completes.
        db_rows.insert(0, sample_card(352, "item-352"));
        host.set_rows(db_rows.clone());
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 3,
            query_generation: 1,
            items: db_rows[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: db_rows[199].created_at_ms,
                id: db_rows[199].id,
            }),
            has_more: true,
        }));
        assert!(store.apply_tail_fetch(bg_req.request_id, Ok(bg_res), bg_req.generation));

        // Queued Load more (depth 2) runs; prepend yet another item before it finishes.
        let lm_req = store
            .take_tail_fetch_request()
            .expect("expected queued Load more TailFetchRequest");
        assert_eq!(lm_req.pages, 2);
        let lm_res = execute_tail_fetch(&host, &lm_req).unwrap();
        db_rows.insert(0, sample_card(353, "item-353"));
        host.set_rows(db_rows.clone());
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 4,
            query_generation: 1,
            items: db_rows[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: db_rows[199].created_at_ms,
                id: db_rows[199].id,
            }),
            has_more: true,
        }));

        assert!(store.apply_tail_fetch(lm_req.request_id, Ok(lm_res), lm_req.generation));
        // View immediately advances to 300 rows and Load more exits "Loading…".
        assert_eq!(store.items().len(), 300);
        assert!(!store.is_loading_more());
        assert!(store.has_more());
    }

    #[test]
    fn publishes_worker_head_when_returned_cursor_differs_and_preserves_new_selection_through_catchup()
     {
        let host = MockHost::new();
        let all_350: Vec<PasteCardViewModel> = (1..=350)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(all_350.clone());

        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();
        store.window_limit = MAX_HISTORY_LIMIT;

        // Initial 200-row head (350..=151).
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: all_350[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 151_000,
                id: 151,
            }),
            has_more: true,
        }));

        // Case A: delete ID 350 before worker runs, deliver worker result before live snapshot.
        // Displayed head must switch to worker's 349..=150 so ID 150 is not omitted.
        let without_350: Vec<PasteCardViewModel> = (1..=349)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(without_350.clone());
        let LoadMoreAction::FetchTail(req_a) = store.request_load_more() else {
            panic!("expected FetchTail");
        };
        let res_a = execute_tail_fetch(&host, &req_a).unwrap();
        assert!(store.apply_tail_fetch(req_a.request_id, Ok(res_a), req_a.generation));
        assert!(!store.items().iter().any(|item| item.id == 350));
        assert!(store.items().iter().any(|item| item.id == 150));

        // Case B: start Load more on 349..=1, then live snapshot adds ID 351 and user selects 351
        // before the older worker completes. Selection must remain on 351 through catch-up while
        // paste is disabled until 351 is rendered again.
        let LoadMoreAction::FetchTail(req_b) = store.request_load_more() else {
            panic!("expected second FetchTail");
        };
        let older_res = execute_tail_fetch(&host, &req_b).unwrap();

        let mut with_351 = vec![sample_card(351, "item-351")];
        with_351.extend(without_350);
        host.set_rows(with_351.clone());
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: with_351[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: with_351[199].created_at_ms,
                id: with_351[199].id,
            }),
            has_more: true,
        }));
        assert!(store.select_id(351));

        assert!(store.apply_tail_fetch(req_b.request_id, Ok(older_res), req_b.generation));
        assert_eq!(store.selected_id(), Some(351));
        assert_eq!(store.selected_paste_id_for_action(), None);

        let catchup_req = store
            .take_tail_fetch_request()
            .expect("expected catch-up TailFetchRequest");
        let catchup_res = execute_tail_fetch(&host, &catchup_req).unwrap();
        assert!(store.apply_tail_fetch(
            catchup_req.request_id,
            Ok(catchup_res),
            catchup_req.generation,
        ));
        assert_eq!(store.selected_id(), Some(351));
        assert_eq!(store.selected_paste_id_for_action(), Some(351));
    }

    #[test]
    fn coalesces_burst_of_unchanged_head_refreshes_while_tail_fetch_is_in_flight() {
        let host = MockHost::new();
        let all_350: Vec<PasteCardViewModel> = (1..=350)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(all_350.clone());

        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();
        store.window_limit = MAX_HISTORY_LIMIT;

        // 200 live head rows + 50 tail rows = 250 rows.
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: all_350[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 151_000,
                id: 151,
            }),
            has_more: true,
        }));
        let LoadMoreAction::FetchTail(req1) = store.request_load_more() else {
            panic!("expected first FetchTail");
        };
        let res1 = execute_tail_fetch(&host, &req1).unwrap();
        assert!(store.apply_tail_fetch(req1.request_id, Ok(res1), req1.generation));
        assert_eq!(store.items().len(), 250);

        // Click Load more at 250 rows (requesting 300 rows).
        let LoadMoreAction::FetchTail(req2) = store.request_load_more() else {
            panic!("expected second FetchTail");
        };
        let res2 = execute_tail_fetch(&host, &req2).unwrap();

        // Deliver 20 unchanged-head revisions while req2 is in flight: zero extra workers spawned.
        for rev in 2..=21 {
            assert!(store.apply_snapshot(HistorySnapshot {
                revision: rev,
                query_generation: 1,
                items: all_350[..200].to_vec(),
                next_cursor: Some(HistoryCursor {
                    created_at_ms: 151_000,
                    id: 151,
                }),
                has_more: true,
            }));
            assert!(
                store.take_tail_fetch_request().is_none(),
                "must not spawn concurrent tail workers during burst"
            );
        }

        // When req2 completes, the 300 rows apply immediately AND exactly one coalesced follow-up
        // refresh is scheduled to capture any tail-only DB mutations.
        assert!(store.apply_tail_fetch(req2.request_id, Ok(res2), req2.generation));
        assert_eq!(store.items().len(), 300);

        let follow_up = store
            .take_tail_fetch_request()
            .expect("expected single coalesced follow-up refresh");
        assert_eq!(follow_up.pages, 2);
        let follow_up_res = execute_tail_fetch(&host, &follow_up).unwrap();
        assert!(store.apply_tail_fetch(
            follow_up.request_id,
            Ok(follow_up_res),
            follow_up.generation,
        ));
        assert!(store.take_tail_fetch_request().is_none());
        assert!(!store.is_loading_more());
        assert_eq!(store.items().len(), 300);
    }

    #[test]
    fn tail_refresh_blocks_overlapping_load_more_and_removes_deleted_tail_rows() {
        let host = MockHost::new();
        let all_350: Vec<PasteCardViewModel> = (1..=350)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(all_350.clone());

        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();
        store.window_limit = MAX_HISTORY_LIMIT;

        // Live head 350..=151 (200 rows) + first tail page 150..=101 (250 rows total).
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: all_350[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 151_000,
                id: 151,
            }),
            has_more: true,
        }));
        let LoadMoreAction::FetchTail(req1) = store.request_load_more() else {
            panic!("expected FetchTail");
        };
        let res1 = execute_tail_fetch(&host, &req1).unwrap();
        assert!(store.apply_tail_fetch(req1.request_id, Ok(res1), req1.generation));
        assert_eq!(store.items().len(), 250);

        // Live refresh deletes ID 120 and schedules a background tail refresh; clicking Load more
        // during a background refresh stays usable and queues an increased depth onto the single
        // worker instead of returning None or spawning a second concurrent worker.
        let without_120: Vec<PasteCardViewModel> =
            all_350.into_iter().filter(|item| item.id != 120).collect();
        host.set_rows(without_120.clone());
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: without_120[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 151_000,
                id: 151,
            }),
            has_more: true,
        }));
        let refresh_req = store
            .take_tail_fetch_request()
            .expect("expected TailFetchRequest");
        assert!(!store.is_loading_more());
        assert!(store.has_more());

        assert_eq!(
            store.request_load_more(),
            LoadMoreAction::QueuedForNextTailFetch
        );
        assert!(store.is_loading_more());
        assert_eq!(store.request_load_more(), LoadMoreAction::None);

        let refreshed = execute_tail_fetch(&host, &refresh_req).unwrap();
        assert!(store.apply_tail_fetch(
            refresh_req.request_id,
            Ok(refreshed),
            refresh_req.generation,
        ));
        assert!(!store.items().iter().any(|item| item.id == 120));

        // Queued follow-up fetch runs automatically with depth 2 (300 rows total).
        let req2 = store
            .take_tail_fetch_request()
            .expect("expected queued depth-2 TailFetchRequest");
        assert_eq!(req2.pages, 2);
        let res2 = execute_tail_fetch(&host, &req2).unwrap();
        assert!(store.apply_tail_fetch(req2.request_id, Ok(res2), req2.generation));
        assert!(!store.is_loading_more());
        assert_eq!(store.items().len(), 300);
    }

    #[test]
    fn preserves_paged_depth_when_result_set_temporarily_fits_in_live_window() {
        let host = MockHost::new();
        let all_250: Vec<PasteCardViewModel> = (1..=250)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(all_250.clone());

        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();
        store.window_limit = MAX_HISTORY_LIMIT;

        // Load 250 rows (200 head + 1 tail page) and select ID 51.
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: all_250[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 51_000,
                id: 51,
            }),
            has_more: true,
        }));
        let LoadMoreAction::FetchTail(req1) = store.request_load_more() else {
            panic!("expected FetchTail");
        };
        let res1 = execute_tail_fetch(&host, &req1).unwrap();
        assert!(store.apply_tail_fetch(req1.request_id, Ok(res1), req1.generation));
        assert_eq!(store.items().len(), 250);
        assert!(store.select_id(51));

        // Result set temporarily shrinks to 199 rows (still containing ID 51).
        let shrunk_199: Vec<PasteCardViewModel> = (1..=199)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(shrunk_199.clone());
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: shrunk_199,
            next_cursor: None,
            has_more: false,
        }));
        assert_eq!(store.selected_id(), Some(51));
        assert!(!store.has_more());

        // Same query grows again to 300 rows: preserved tail_target_pages = 1 rebuilds page 1
        // so ID 51 stays visible and selected.
        let grown_300: Vec<PasteCardViewModel> = (1..=300)
            .rev()
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect();
        host.set_rows(grown_300.clone());
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 3,
            query_generation: 1,
            items: grown_300[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 101_000,
                id: 101,
            }),
            has_more: true,
        }));
        let rebuild_req = store
            .take_tail_fetch_request()
            .expect("expected automatic tail rebuild for preserved depth");
        assert_eq!(rebuild_req.pages, 1);
        let rebuilt = execute_tail_fetch(&host, &rebuild_req).unwrap();
        assert!(store.apply_tail_fetch(
            rebuild_req.request_id,
            Ok(rebuilt),
            rebuild_req.generation,
        ));
        assert_eq!(store.items().len(), 250);
        assert!(store.items().iter().any(|item| item.id == 51));
        assert_eq!(store.selected_id(), Some(51));
    }

    #[test]
    fn load_more_expands_live_window_and_preserves_pages_and_selection_across_db_updates() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(2);
        store.attach(&host, || {}).unwrap();

        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![sample_card(5, "five"), sample_card(4, "four")],
            next_cursor: Some(HistoryCursor {
                created_at_ms: 4000,
                id: 4,
            }),
            has_more: true,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.window_limit(), 2);

        assert_eq!(
            store.request_load_more(),
            LoadMoreAction::SubscriptionExpanded
        );
        assert_eq!(store.window_limit(), 4);
        assert_eq!(host.last_query().limit, 4);
        let expanded_gen = store.generation();

        host.emit(HistorySnapshot {
            revision: 2,
            query_generation: expanded_gen,
            items: vec![
                sample_card(5, "five"),
                sample_card(4, "four"),
                sample_card(3, "three"),
                sample_card(2, "two"),
            ],
            next_cursor: Some(HistoryCursor {
                created_at_ms: 2000,
                id: 2,
            }),
            has_more: true,
        });
        assert!(store.drain_mailbox());
        assert!(store.select_id(2));

        host.emit(HistorySnapshot {
            revision: 3,
            query_generation: expanded_gen,
            items: vec![
                sample_card(6, "six"),
                sample_card(5, "five"),
                sample_card(4, "four"),
                sample_card(3, "three"),
                sample_card(2, "two"),
            ],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.selected_id(), Some(2));
        assert_eq!(store.items().len(), 5);
    }

    #[test]
    fn detach_cancels_subscription_and_discards_queued_snapshots() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();

        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![sample_card(1, "queued")],
            next_cursor: None,
            has_more: false,
        });

        store.detach();
        assert!(host.cancelled.load(Ordering::SeqCst));
        assert!(!store.drain_mailbox());
        assert!(store.items().is_empty());
    }

    #[test]
    fn shift_click_preserves_ordered_multi_selection_and_keeps_at_least_one() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();

        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![
                sample_card(10, "first"),
                sample_card(20, "second"),
                sample_card(30, "third"),
            ],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.selected_ids(), &[10]);

        // Shift+click appends in click order.
        assert!(store.click_select_id(30, true));
        assert!(store.click_select_id(20, true));
        assert_eq!(store.selected_ids(), &[10, 30, 20]);
        assert_eq!(store.selected_paste_ids_for_action(), vec![10, 30, 20]);

        // Shift+click on already selected removes it while >1 remain.
        assert!(store.click_select_id(30, true));
        assert_eq!(store.selected_ids(), &[10, 20]);

        // Normal click collapses to a single selection.
        assert!(store.click_select_id(20, false));
        assert_eq!(store.selected_ids(), &[20]);

        // Shift+click on the sole selected item keeps it selected.
        assert!(!store.click_select_id(20, true));
        assert_eq!(store.selected_ids(), &[20]);
    }

    #[test]
    fn tag_filter_toggles_and_propagates_to_query() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();
        assert_eq!(host.last_query().tag_id, None);

        store.toggle_tag_filter(42);
        assert_eq!(store.tag_filter(), Some(42));
        assert_eq!(host.last_query().tag_id, Some(42));

        store.toggle_tag_filter(42);
        assert_eq!(store.tag_filter(), None);
        assert_eq!(host.last_query().tag_id, None);
    }

    #[test]
    fn paste_id_at_index_for_action_blocks_stale_results_during_pending_search() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();

        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![sample_card(10, "first"), sample_card(20, "second")],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.paste_id_at_index_for_action(0), Some(10));
        assert_eq!(store.paste_id_for_action(20), Some(20));

        // Typing immediately invalidates action lookups before debounce commits.
        store.set_pending_search_text("nomatch".into());
        assert_eq!(store.paste_id_at_index_for_action(0), None);
        assert_eq!(store.paste_id_for_action(20), None);

        // Committing query keeps actions blocked until matching generation snapshot arrives.
        store.set_search_text("nomatch".into());
        assert_eq!(store.paste_id_at_index_for_action(0), None);
    }

    #[test]
    fn deleting_selected_card_selects_adjacent_neighbor_instead_of_jumping_to_first() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();

        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![
                sample_card(10, "first"),
                sample_card(20, "second"),
                sample_card(30, "third"),
                sample_card(40, "fourth"),
            ],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert!(store.select_id(30));

        // Delete selected middle card (30, index 2) -> next card (40) slides into index 2.
        host.emit(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: vec![
                sample_card(10, "first"),
                sample_card(20, "second"),
                sample_card(40, "fourth"),
            ],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.selected_id(), Some(40));

        // Delete selected trailing card (40, index 2) -> selects new last card (20, index 1).
        host.emit(HistorySnapshot {
            revision: 3,
            query_generation: 1,
            items: vec![sample_card(10, "first"), sample_card(20, "second")],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.selected_id(), Some(20));

        // Changing query resets selection to index 0.
        store.set_search_text("first".into());
        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: store.generation(),
            items: vec![sample_card(10, "first")],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.selected_id(), Some(10));
    }

    #[test]
    fn deleting_selected_card_preserves_adjacent_neighbor_across_deferred_tail_refresh() {
        let host = MockHost::new();
        // 350 descending rows: IDs 350 down to 1 (exceeds MAX_HISTORY_LIMIT = 200).
        let mut rows: Vec<PasteCardViewModel> = (1..=350)
            .rev()
            .map(|id| sample_card(id, &format!("item {id}")))
            .collect();
        host.set_rows(rows.clone());

        let mut store = HistoryStore::new(MAX_HISTORY_LIMIT);
        store.attach(&host, || {}).unwrap();

        let head_snap = host
            .query_history_page(HistoryQuery {
                generation: store.generation(),
                limit: MAX_HISTORY_LIMIT,
                ..Default::default()
            })
            .unwrap();
        host.emit(head_snap);
        assert!(store.drain_mailbox());
        assert_eq!(store.items().len(), MAX_HISTORY_LIMIT as usize);

        // Load one tail page beyond MAX_HISTORY_LIMIT so `tail_target_pages == 1`.
        let req = match store.request_load_more() {
            LoadMoreAction::FetchTail(req) => req,
            other => panic!("expected FetchTail, got {other:?}"),
        };
        let tail_res = execute_tail_fetch(&host, &req);
        assert!(store.apply_tail_fetch(req.request_id, tail_res, req.generation));
        assert_eq!(store.items().len(), 350);

        // Select ID 250 (index 100, inside the live head window) and delete it.
        assert!(store.select_id(250));
        rows.retain(|card| card.id != 250);
        host.set_rows(rows.clone());

        // Head snapshot arrives without ID 250 and triggers a deferred tail refresh.
        let mut updated_head = host
            .query_history_page(HistoryQuery {
                generation: store.generation(),
                limit: MAX_HISTORY_LIMIT,
                ..Default::default()
            })
            .unwrap();
        updated_head.revision = 2;
        host.emit(updated_head);
        assert!(store.drain_mailbox());

        let refresh_req = store
            .take_tail_fetch_request()
            .expect("expected deferred tail refresh after head deletion");
        let refresh_res = execute_tail_fetch(&host, &refresh_req);
        assert!(store.apply_tail_fetch(
            refresh_req.request_id,
            refresh_res,
            refresh_req.generation
        ));

        // After the deferred tail refresh settles, selection must land on adjacent ID 249 (index 100),
        // NOT jump back to index 0 (ID 350).
        assert_eq!(store.selected_id(), Some(249));
        assert_eq!(store.items()[100].id, 249);

        // Now select ID 100 (inside the tail page) and delete it while triggering a catch-up refresh.
        assert!(store.select_id(100));
        let idx_before = store
            .items()
            .iter()
            .position(|c| c.id == 100)
            .expect("ID 100 present in tail");
        rows.retain(|card| card.id != 100);
        host.set_rows(rows.clone());

        let mut head_snap_3 = host
            .query_history_page(HistoryQuery {
                generation: store.generation(),
                limit: MAX_HISTORY_LIMIT,
                ..Default::default()
            })
            .unwrap();
        head_snap_3.revision = 3;
        host.emit(head_snap_3);
        assert!(store.drain_mailbox());

        let tail_req = store
            .take_tail_fetch_request()
            .expect("expected tail refresh after tail deletion");
        // Simulate another live DB invalidation arriving while the tail refresh is in flight
        // so `apply_tail_fetch` must chain a catch-up fetch before reconciling selection.
        let mut head_snap_4 = host
            .query_history_page(HistoryQuery {
                generation: store.generation(),
                limit: MAX_HISTORY_LIMIT,
                ..Default::default()
            })
            .unwrap();
        head_snap_4.revision = 4;
        host.emit(head_snap_4);
        assert!(store.drain_mailbox());

        let first_res = execute_tail_fetch(&host, &tail_req);
        assert!(store.apply_tail_fetch(tail_req.request_id, first_res, tail_req.generation));
        let catchup_req = store
            .take_tail_fetch_request()
            .expect("expected catch-up tail fetch");
        let catchup_res = execute_tail_fetch(&host, &catchup_req);
        assert!(store.apply_tail_fetch(
            catchup_req.request_id,
            catchup_res,
            catchup_req.generation
        ));

        assert_eq!(store.selected_id(), Some(99));
        assert_eq!(store.items()[idx_before].id, 99);
    }

    #[test]
    fn sync_progress_coalesces_and_survives_window_history_detach() {
        use crosspaste_ui_core::PasteSyncProgressItem;

        struct FakeCancelSub(Arc<AtomicBool>);
        impl CancelableSubscription for FakeCancelSub {
            fn cancel(&self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        struct FakeSyncHost {
            listener: Mutex<Option<Arc<dyn SyncProgressListener>>>,
            cancelled: Arc<AtomicBool>,
        }

        impl SyncProgressHost for FakeSyncHost {
            fn subscribe_sync_progress(
                &self,
                listener: Arc<dyn SyncProgressListener>,
            ) -> Result<Box<dyn CancelableSubscription>, UiError> {
                *self.listener.lock().unwrap() = Some(listener);
                Ok(Box::new(FakeCancelSub(self.cancelled.clone())))
            }
        }

        let sync_host = FakeSyncHost {
            listener: Mutex::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = HistoryStore::new(20);
        store
            .attach_sync_progress(&sync_host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        let emit = |revision: u64, items: Vec<PasteSyncProgressItem>| {
            sync_host
                .listener
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .on_snapshot(SyncProgressSnapshot { revision, items });
        };

        emit(
            1,
            vec![PasteSyncProgressItem {
                paste_id: 7,
                progress: 0.25,
            }],
        );
        emit(
            2,
            vec![PasteSyncProgressItem {
                paste_id: 7,
                progress: 0.85,
            }],
        );
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        // Detaching window-scoped history must NOT cancel app-scoped sync_progress.
        store.detach();
        assert!(!sync_host.cancelled.load(Ordering::SeqCst));

        assert!(store.drain_sync_progress_mailbox());
        assert_eq!(store.sync_progress_map().get(&7).copied(), Some(0.85));

        emit(
            3,
            vec![PasteSyncProgressItem {
                paste_id: 7,
                progress: 1.0,
            }],
        );
        store.detach_sync_progress();
        assert!(sync_host.cancelled.load(Ordering::SeqCst));
        assert!(!store.drain_sync_progress_mailbox());
    }

    #[test]
    fn move_selection_steps_from_min_and_max_bounds_of_multi_selection() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(10);
        store.attach(&host, || {}).unwrap();
        let generation = store.generation();
        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: generation,
            items: vec![
                sample_card(10, "a"),
                sample_card(20, "b"),
                sample_card(30, "c"),
                sample_card(40, "d"),
                sample_card(50, "e"),
            ],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());

        // Select index 3 (40) then Shift-select index 1 (20).
        assert!(store.click_select_id(40, false));
        assert!(store.click_select_id(20, true));
        assert_eq!(store.selected_ids(), &[40, 20]);

        // Moving backward steps from min index (1) - 1 = index 0 (10).
        assert!(store.move_selection(-1));
        assert_eq!(store.selected_ids(), &[10]);

        // Re-select [40, 20]; moving forward steps from max index (3) + 1 = index 4 (50).
        assert!(store.click_select_id(40, false));
        assert!(store.click_select_id(20, true));
        assert!(store.move_selection(1));
        assert_eq!(store.selected_ids(), &[50]);
    }

    #[test]
    fn shift_click_during_deferred_tail_refresh_does_not_select_unrelated_first_card() {
        let host = MockHost::new();
        let mut rows: Vec<PasteCardViewModel> = (1..=350)
            .rev()
            .map(|id| sample_card(id, &format!("item {id}")))
            .collect();
        host.set_rows(rows.clone());

        let mut store = HistoryStore::new(MAX_HISTORY_LIMIT);
        store.attach(&host, || {}).unwrap();

        let head_snap = host
            .query_history_page(HistoryQuery {
                generation: store.generation(),
                limit: MAX_HISTORY_LIMIT,
                ..Default::default()
            })
            .unwrap();
        host.emit(head_snap);
        assert!(store.drain_mailbox());

        let req = match store.request_load_more() {
            LoadMoreAction::FetchTail(req) => req,
            other => panic!("expected FetchTail, got {other:?}"),
        };
        let tail_res = execute_tail_fetch(&host, &req);
        assert!(store.apply_tail_fetch(req.request_id, tail_res, req.generation));

        // Select ID 250 and delete it so the head snapshot triggers a deferred tail refresh
        // while keeping ID 250 pending in `selected_ids`.
        assert!(store.select_id(250));
        rows.retain(|card| card.id != 250);
        host.set_rows(rows);

        let mut updated_head = host
            .query_history_page(HistoryQuery {
                generation: store.generation(),
                limit: MAX_HISTORY_LIMIT,
                ..Default::default()
            })
            .unwrap();
        updated_head.revision = 2;
        host.emit(updated_head);
        assert!(store.drain_mailbox());

        let refresh_req = store
            .take_tail_fetch_request()
            .expect("expected deferred tail refresh after head deletion");

        // Between the deletion snapshot and the tail response, Shift-click visible card 200.
        // Must preserve pending ID 250 without falling back to unrelated first card 350.
        assert!(store.click_select_id(200, true));
        assert_eq!(store.selected_ids(), &[250, 200]);
        assert_eq!(store.selected_paste_ids_for_action(), vec![200]);

        // Once the tail refresh settles, deleted ID 250 is pruned and only ID 200 remains.
        let refresh_res = execute_tail_fetch(&host, &refresh_req);
        assert!(store.apply_tail_fetch(
            refresh_req.request_id,
            refresh_res,
            refresh_req.generation
        ));
        assert_eq!(store.selected_ids(), &[200]);
        assert_eq!(store.selected_paste_ids_for_action(), vec![200]);
    }

    #[test]
    fn detach_and_clear_releases_loaded_items_and_pagination_buffers() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();

        let generation = store.generation();
        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: generation,
            items: (1..=60)
                .map(|id| sample_card(id, &format!("item-{id}")))
                .collect(),
            next_cursor: None,
            has_more: true,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.items().len(), 60);

        store.detach_and_clear();
        assert!(!store.is_attached());
        assert!(store.items().is_empty());
        assert!(store.selected_ids().is_empty());
        assert_eq!(store.items.capacity(), 0);
        assert_eq!(store.head_items.capacity(), 0);
        assert_eq!(store.tail_items.capacity(), 0);
        assert!(!store.has_more());
    }
}
