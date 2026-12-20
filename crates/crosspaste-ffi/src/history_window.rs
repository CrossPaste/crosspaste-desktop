use std::sync::{Arc, Mutex};

use crate::history::HistoryCursor;

use crosspaste_ui_core as ui;

// ---------------------------------------------------------------------------
// History Window Pagination, Snapshot Merge & Selection Reducer (Phase 4)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct HistoryItemKey {
    pub id: i64,
    pub created_at_ms: i64,
}

impl From<HistoryItemKey> for ui::HistoryItemKey {
    fn from(value: HistoryItemKey) -> Self {
        Self {
            id: value.id,
            created_at_ms: value.created_at_ms,
        }
    }
}

impl From<ui::HistoryItemKey> for HistoryItemKey {
    fn from(value: ui::HistoryItemKey) -> Self {
        Self {
            id: value.id,
            created_at_ms: value.created_at_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySelectionChange {
    pub selected_ids: Vec<i64>,
    pub changed: bool,
    pub should_scroll_into_view: bool,
}

impl From<ui::HistorySelectionChange> for HistorySelectionChange {
    fn from(value: ui::HistorySelectionChange) -> Self {
        Self {
            selected_ids: value.selected_ids,
            changed: value.changed,
            should_scroll_into_view: value.should_scroll_into_view,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryTailRefreshSpec {
    pub initial_cursor: HistoryCursor,
    pub target_extra_count: u32,
    pub generation: u64,
    pub revision: u64,
}

impl From<HistoryTailRefreshSpec> for ui::HistoryTailRefreshSpec {
    fn from(value: HistoryTailRefreshSpec) -> Self {
        Self {
            initial_cursor: value.initial_cursor.into(),
            target_extra_count: value.target_extra_count,
            generation: value.generation,
            revision: value.revision,
        }
    }
}

impl From<ui::HistoryTailRefreshSpec> for HistoryTailRefreshSpec {
    fn from(value: ui::HistoryTailRefreshSpec) -> Self {
        Self {
            initial_cursor: value.initial_cursor.into(),
            target_extra_count: value.target_extra_count,
            generation: value.generation,
            revision: value.revision,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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

impl From<ui::HistoryWindowStateSnapshot> for HistoryWindowStateSnapshot {
    fn from(value: ui::HistoryWindowStateSnapshot) -> Self {
        Self {
            current_generation: value.current_generation,
            displayed_generation: value.displayed_generation,
            last_applied_revision: value.last_applied_revision,
            is_snapshot_current: value.is_snapshot_current,
            next_cursor: value.next_cursor.map(Into::into),
            has_more: value.has_more,
            is_loading_more: value.is_loading_more,
            is_refreshing_tail: value.is_refreshing_tail,
            is_auto_load_more_paused: value.is_auto_load_more_paused,
            extra_pages_count: value.extra_pages_count,
            selected_ids: value.selected_ids,
            selected_id: value.selected_id,
            primary_scroll_target_id: value.primary_scroll_target_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySnapshotApplyEffect {
    pub applied: bool,
    pub generation_changed: bool,
    pub cancel_load_more: bool,
    pub cancel_tail_refresh: bool,
    pub surviving_existing_tail_indices: Vec<u32>,
    pub start_tail_refresh: Option<HistoryTailRefreshSpec>,
    pub is_in_place_removal: bool,
    pub should_scroll_to_top: bool,
    pub should_trigger_load_more: bool,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistorySnapshotApplyEffect> for HistorySnapshotApplyEffect {
    fn from(value: ui::HistorySnapshotApplyEffect) -> Self {
        Self {
            applied: value.applied,
            generation_changed: value.generation_changed,
            cancel_load_more: value.cancel_load_more,
            cancel_tail_refresh: value.cancel_tail_refresh,
            surviving_existing_tail_indices: value.surviving_existing_tail_indices,
            start_tail_refresh: value.start_tail_refresh.map(Into::into),
            is_in_place_removal: value.is_in_place_removal,
            should_scroll_to_top: value.should_scroll_to_top,
            should_trigger_load_more: value.should_trigger_load_more,
            state: value.state.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum HistoryLoadMoreDecision {
    Noop,
    DeferredUntilTailRefresh,
    RetryTailRefresh {
        spec: HistoryTailRefreshSpec,
    },
    FetchPage {
        generation: u64,
        revision: u64,
        cursor: HistoryCursor,
    },
}

impl From<ui::HistoryLoadMoreDecision> for HistoryLoadMoreDecision {
    fn from(value: ui::HistoryLoadMoreDecision) -> Self {
        match value {
            ui::HistoryLoadMoreDecision::Noop => Self::Noop,
            ui::HistoryLoadMoreDecision::DeferredUntilTailRefresh => Self::DeferredUntilTailRefresh,
            ui::HistoryLoadMoreDecision::RetryTailRefresh { spec } => {
                Self::RetryTailRefresh { spec: spec.into() }
            }
            ui::HistoryLoadMoreDecision::FetchPage {
                generation,
                revision,
                cursor,
            } => Self::FetchPage {
                generation,
                revision,
                cursor: cursor.into(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryLoadMoreResult {
    pub decision: HistoryLoadMoreDecision,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistoryLoadMoreResult> for HistoryLoadMoreResult {
    fn from(value: ui::HistoryLoadMoreResult) -> Self {
        Self {
            decision: value.decision.into(),
            state: value.state.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryNextPageApplyEffect {
    pub applied: bool,
    pub appended_page_indices: Vec<u32>,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistoryNextPageApplyEffect> for HistoryNextPageApplyEffect {
    fn from(value: ui::HistoryNextPageApplyEffect) -> Self {
        Self {
            applied: value.applied,
            appended_page_indices: value.appended_page_indices,
            state: value.state.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryTailRefreshApplyEffect {
    pub applied: bool,
    pub succeeded: bool,
    pub deduped_collected_indices: Vec<u32>,
    pub is_in_place_removal: bool,
    pub should_trigger_load_more: bool,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistoryTailRefreshApplyEffect> for HistoryTailRefreshApplyEffect {
    fn from(value: ui::HistoryTailRefreshApplyEffect) -> Self {
        Self {
            applied: value.applied,
            succeeded: value.succeeded,
            deduped_collected_indices: value.deduped_collected_indices,
            is_in_place_removal: value.is_in_place_removal,
            should_trigger_load_more: value.should_trigger_load_more,
            state: value.state.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySelectionApplyEffect {
    pub changed: bool,
    pub should_scroll_into_view: bool,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistorySelectionApplyEffect> for HistorySelectionApplyEffect {
    fn from(value: ui::HistorySelectionApplyEffect) -> Self {
        Self {
            changed: value.changed,
            should_scroll_into_view: value.should_scroll_into_view,
            state: value.state.into(),
        }
    }
}

#[derive(uniffi::Object)]
pub struct HistoryWindowReducer {
    inner: Mutex<ui::HistoryWindowReducer>,
}

#[uniffi::export]
impl HistoryWindowReducer {
    #[uniffi::constructor]
    pub fn new(page_size: u32) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ui::HistoryWindowReducer::new(page_size)),
        })
    }

    pub fn page_size(&self) -> u32 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
    }

    pub fn state(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state()
            .into()
    }

    pub fn begin_subscription(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_subscription()
            .into()
    }

    pub fn deactivate(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .deactivate()
            .into()
    }

    pub fn begin_new_query(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_new_query()
            .into()
    }

    pub fn clear_failed_load_more_cursor(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_failed_load_more_cursor()
            .into()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_snapshot(
        &self,
        query_generation: u64,
        revision: u64,
        head_items: Vec<HistoryItemKey>,
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
        has_host: bool,
        reset_selection_on_generation_change: bool,
    ) -> HistorySnapshotApplyEffect {
        let core_keys: Vec<ui::HistoryItemKey> = head_items.into_iter().map(Into::into).collect();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_snapshot(
                query_generation,
                revision,
                &core_keys,
                next_cursor.map(Into::into),
                has_more,
                has_host,
                reset_selection_on_generation_change,
            )
            .into()
    }

    pub fn begin_load_more(
        &self,
        is_subscribed: bool,
        allow_retry_failed_cursor: bool,
    ) -> HistoryLoadMoreResult {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_load_more(is_subscribed, allow_retry_failed_cursor)
            .into()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_next_page(
        &self,
        page_generation: u64,
        expected_generation: u64,
        expected_revision: Option<u64>,
        expected_cursor: Option<HistoryCursor>,
        page_items: Vec<HistoryItemKey>,
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
    ) -> HistoryNextPageApplyEffect {
        let core_keys: Vec<ui::HistoryItemKey> = page_items.into_iter().map(Into::into).collect();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_next_page(
                page_generation,
                expected_generation,
                expected_revision,
                expected_cursor.map(Into::into),
                &core_keys,
                next_cursor.map(Into::into),
                has_more,
            )
            .into()
    }

    pub fn apply_load_more_error(
        &self,
        expected_generation: u64,
        expected_revision: Option<u64>,
        failed_cursor: Option<HistoryCursor>,
    ) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_load_more_error(
                expected_generation,
                expected_revision,
                failed_cursor.map(Into::into),
            )
            .into()
    }

    pub fn apply_tail_refresh_result(
        &self,
        request: HistoryTailRefreshSpec,
        succeeded: bool,
        first_page_items: Vec<HistoryItemKey>,
        collected_items: Vec<HistoryItemKey>,
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
    ) -> HistoryTailRefreshApplyEffect {
        let core_first: Vec<ui::HistoryItemKey> =
            first_page_items.into_iter().map(Into::into).collect();
        let core_collected: Vec<ui::HistoryItemKey> =
            collected_items.into_iter().map(Into::into).collect();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_tail_refresh_result(
                request.into(),
                succeeded,
                &core_first,
                &core_collected,
                next_cursor.map(Into::into),
                has_more,
            )
            .into()
    }

    pub fn set_selected_ids(&self, ids: Vec<i64>) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_selected_ids(&ids)
            .into()
    }

    pub fn select_by_id(&self, paste_id: Option<i64>) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .select_by_id(paste_id)
            .into()
    }

    pub fn reset_selection_to_first(&self) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_selection_to_first()
            .into()
    }

    pub fn click_select(
        &self,
        paste_id: i64,
        is_shift_pressed: bool,
    ) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .click_select(paste_id, is_shift_pressed)
            .into()
    }

    pub fn move_selection(&self, delta: i32) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .move_selection(delta)
            .into()
    }
}

#[uniffi::export]
pub fn is_history_item_strictly_older(lhs: HistoryItemKey, rhs: HistoryItemKey) -> bool {
    ui::is_history_item_strictly_older(lhs.into(), rhs.into())
}

#[uniffi::export]
pub fn is_history_in_place_removal(previous_ids: Vec<i64>, next_ids: Vec<i64>) -> bool {
    ui::is_history_in_place_removal(&previous_ids, &next_ids)
}

#[uniffi::export]
pub fn filter_contiguous_tail_indices(
    head_items: Vec<HistoryItemKey>,
    existing_items: Vec<HistoryItemKey>,
) -> Vec<u32> {
    let core_head: Vec<ui::HistoryItemKey> = head_items.into_iter().map(Into::into).collect();
    let core_existing: Vec<ui::HistoryItemKey> =
        existing_items.into_iter().map(Into::into).collect();
    ui::filter_contiguous_tail_indices(&core_head, &core_existing)
}

#[uniffi::export]
pub fn dedupe_tail_indices(head_ids: Vec<i64>, tail_ids: Vec<i64>) -> Vec<u32> {
    ui::dedupe_tail_indices(&head_ids, &tail_ids)
}

#[uniffi::export]
pub fn effective_selected_history_ids(
    item_ids: Vec<i64>,
    current_selected_ids: Vec<i64>,
) -> Vec<i64> {
    ui::effective_selected_history_ids(&item_ids, &current_selected_ids)
}

#[uniffi::export]
pub fn click_select_history_item(
    item_ids: Vec<i64>,
    current_selected_ids: Vec<i64>,
    clicked_id: i64,
    is_shift_pressed: bool,
) -> HistorySelectionChange {
    ui::click_select_history_item(
        &item_ids,
        &current_selected_ids,
        clicked_id,
        is_shift_pressed,
    )
    .into()
}

#[uniffi::export]
pub fn move_history_selection(
    item_ids: Vec<i64>,
    current_selected_ids: Vec<i64>,
    delta: i32,
) -> HistorySelectionChange {
    ui::move_history_selection(&item_ids, &current_selected_ids, delta).into()
}

#[uniffi::export]
pub fn reconcile_history_selection(
    item_ids: Vec<i64>,
    current_selected_ids: Vec<i64>,
    reset_to_first: bool,
    previous_primary_index: Option<u32>,
) -> Vec<i64> {
    ui::reconcile_history_selection(
        &item_ids,
        &current_selected_ids,
        reset_to_first,
        previous_primary_index,
    )
}

// MARK: - Horizontal Virtualized Card Strip Geometry

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiVirtualStripMetrics {
    pub item_count: u32,
    pub card_size: f64,
    pub spacing: f64,
    pub leading_padding: f64,
    pub trailing_padding: f64,
    pub extra_trailing_width: f64,
    pub is_rtl: bool,
}

impl From<UiVirtualStripMetrics> for ui::VirtualStripMetrics {
    fn from(value: UiVirtualStripMetrics) -> Self {
        Self {
            item_count: value.item_count,
            card_size: value.card_size,
            spacing: value.spacing,
            leading_padding: value.leading_padding,
            trailing_padding: value.trailing_padding,
            extra_trailing_width: value.extra_trailing_width,
            is_rtl: value.is_rtl,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiVirtualStripWindow {
    pub visible_start: u32,
    pub visible_end: u32,
    pub mounted_start: u32,
    pub mounted_end: u32,
    pub content_width: f64,
    pub leading_spacer_width: f64,
    pub trailing_spacer_width: f64,
}

impl From<ui::VirtualStripWindow> for UiVirtualStripWindow {
    fn from(value: ui::VirtualStripWindow) -> Self {
        Self {
            visible_start: value.visible_start,
            visible_end: value.visible_end,
            mounted_start: value.mounted_start,
            mounted_end: value.mounted_end,
            content_width: value.content_width,
            leading_spacer_width: value.leading_spacer_width,
            trailing_spacer_width: value.trailing_spacer_width,
        }
    }
}

#[uniffi::export]
pub fn virtual_strip_default_overscan_cards() -> u32 {
    ui::VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS
}

#[uniffi::export]
pub fn virtual_strip_unmeasured_fallback_cards() -> u32 {
    ui::VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS
}

#[uniffi::export]
pub fn compute_virtual_strip_content_width(metrics: UiVirtualStripMetrics) -> f64 {
    ui::compute_virtual_strip_content_width(metrics.into())
}

#[uniffi::export]
pub fn compute_virtual_strip_window(
    metrics: UiVirtualStripMetrics,
    scroll_offset_x: f64,
    viewport_width: f64,
    overscan_cards: u32,
    use_unmeasured_fallback: bool,
) -> UiVirtualStripWindow {
    ui::compute_virtual_strip_window(
        metrics.into(),
        scroll_offset_x,
        viewport_width,
        overscan_cards,
        use_unmeasured_fallback,
    )
    .into()
}

#[uniffi::export]
pub fn compute_virtual_card_origin_x(
    metrics: UiVirtualStripMetrics,
    index: u32,
    viewport_width: f64,
) -> f64 {
    ui::compute_virtual_card_origin_x(metrics.into(), index, viewport_width)
}

#[uniffi::export]
pub fn should_trigger_virtual_pagination(
    scroll_offset_x: f64,
    viewport_width: f64,
    content_width: f64,
    has_more: bool,
    is_rtl: bool,
) -> bool {
    ui::should_trigger_virtual_pagination(
        scroll_offset_x,
        viewport_width,
        content_width,
        has_more,
        is_rtl,
    )
}
