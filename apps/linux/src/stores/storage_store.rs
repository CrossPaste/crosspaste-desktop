//! GTK-free storage statistics, migration, and import/export transfer store backed by
//! [`LatestValueMailbox`] for coalesced transfer progress updates.
//!
//! Canonical L2 store matching macOS `StorageStore.swift` and Windows `StorageStore.cs`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crosspaste_ui_core::{ExportRequest, NotificationMessageType, PasteKind, format_storage_bytes};

use crate::icons::CrossPasteIcon;
use std::sync::Arc;

use crosspaste_ui_core::{
    ImportResult, StorageStatisticsViewModel, TransferProgressListener, UiError,
};

use crate::mailbox::LatestValueMailbox;

struct MailboxTransferProgressListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<f32>>,
    schedule_wakeup: W,
}

impl<W> TransferProgressListener for MailboxTransferProgressListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_progress(&self, progress: f32) {
        if self.mailbox.push(progress) {
            (self.schedule_wakeup)();
        }
    }
}

/// Snapshot of active transfer UI state returned when draining coalesced transfer progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransferProgressView {
    pub running: bool,
    pub progress: f32,
    pub can_start: bool,
}

/// GTK-free store for storage statistics, cleanup/migration flags, and coalesced import/export
/// transfer state.
pub struct StorageStore {
    storage_stats: Option<StorageStatisticsViewModel>,
    storage_stats_tagged_only: bool,
    storage_stats_tracker: StorageStatsRequestTracker,
    export_state: ExportPageState,
    import_state: ImportPageState,
    is_migrating: bool,
    export_progress_mailbox: Option<Arc<LatestValueMailbox<f32>>>,
    import_progress_mailbox: Option<Arc<LatestValueMailbox<f32>>>,
}

impl Default for StorageStore {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageStore {
    pub fn new() -> Self {
        Self {
            storage_stats: None,
            storage_stats_tagged_only: false,
            storage_stats_tracker: StorageStatsRequestTracker::default(),
            export_state: ExportPageState::default(),
            import_state: ImportPageState::default(),
            is_migrating: false,
            export_progress_mailbox: None,
            import_progress_mailbox: None,
        }
    }

    pub fn storage_stats(&self) -> Option<&StorageStatisticsViewModel> {
        self.storage_stats.as_ref()
    }

    pub fn set_storage_stats(&mut self, stats: Option<StorageStatisticsViewModel>) {
        self.storage_stats = stats;
    }

    pub fn storage_stats_tagged_only(&self) -> bool {
        self.storage_stats_tagged_only
    }

    pub fn set_storage_stats_tagged_only(&mut self, tagged_only: bool) {
        self.storage_stats_tagged_only = tagged_only;
    }

    pub fn stats_tracker(&self) -> &StorageStatsRequestTracker {
        &self.storage_stats_tracker
    }

    pub fn stats_tracker_mut(&mut self) -> &mut StorageStatsRequestTracker {
        &mut self.storage_stats_tracker
    }

    /// Begins a tracked storage statistics load for the current `storage_stats_tagged_only` filter.
    pub fn begin_stats_request(&mut self, is_periodic: bool) -> Option<StorageStatsRequestToken> {
        self.storage_stats_tracker
            .begin_request(self.storage_stats_tagged_only, is_periodic)
    }

    /// Completes a tracked storage statistics load. Returns `true` when `storage_stats` was
    /// updated with fresh non-stale statistics.
    pub fn complete_stats_request(
        &mut self,
        token: StorageStatsRequestToken,
        result: Result<StorageStatisticsViewModel, UiError>,
    ) -> bool {
        let should_apply = self.storage_stats_tracker.complete_request(
            token,
            self.storage_stats_tagged_only,
            result.is_ok(),
        );
        if !should_apply {
            return false;
        }
        if let Ok(stats) = result {
            self.storage_stats = Some(stats);
            true
        } else {
            false
        }
    }

    pub fn export_state(&self) -> &ExportPageState {
        &self.export_state
    }

    pub fn export_state_mut(&mut self) -> &mut ExportPageState {
        &mut self.export_state
    }

    pub fn import_state(&self) -> &ImportPageState {
        &self.import_state
    }

    pub fn import_state_mut(&mut self) -> &mut ImportPageState {
        &mut self.import_state
    }

    pub fn is_migrating(&self) -> bool {
        self.is_migrating
    }

    pub fn set_migrating(&mut self, migrating: bool) {
        self.is_migrating = migrating;
    }

    /// Creates a fresh coalescing [`TransferProgressListener`] for an export job, closing any
    /// previous export mailbox first.
    pub fn begin_export_progress_listener<W>(
        &mut self,
        schedule_wakeup: W,
    ) -> Arc<dyn TransferProgressListener>
    where
        W: Fn() + Send + Sync + 'static,
    {
        if let Some(prev) = self.export_progress_mailbox.take() {
            prev.close();
        }
        let mailbox = LatestValueMailbox::new();
        self.export_progress_mailbox = Some(mailbox.clone());
        Arc::new(MailboxTransferProgressListener {
            mailbox,
            schedule_wakeup,
        })
    }

    /// Creates a fresh coalescing [`TransferProgressListener`] for an import job, closing any
    /// previous import mailbox first.
    pub fn begin_import_progress_listener<W>(
        &mut self,
        schedule_wakeup: W,
    ) -> Arc<dyn TransferProgressListener>
    where
        W: Fn() + Send + Sync + 'static,
    {
        if let Some(prev) = self.import_progress_mailbox.take() {
            prev.close();
        }
        let mailbox = LatestValueMailbox::new();
        self.import_progress_mailbox = Some(mailbox.clone());
        Arc::new(MailboxTransferProgressListener {
            mailbox,
            schedule_wakeup,
        })
    }

    /// Drains the latest coalesced export progress update into `export_state`.
    pub fn drain_export_progress(&mut self) -> Option<TransferProgressView> {
        let p = self.export_progress_mailbox.as_ref()?.take_latest()?;
        self.export_state.set_progress(p);
        Some(TransferProgressView {
            running: self.export_state.is_exporting,
            progress: self.export_state.progress,
            can_start: self.export_state.can_export(),
        })
    }

    /// Drains the latest coalesced import progress update into `import_state`.
    pub fn drain_import_progress(&mut self) -> Option<TransferProgressView> {
        let p = self.import_progress_mailbox.as_ref()?.take_latest()?;
        self.import_state.set_progress(p);
        Some(TransferProgressView {
            running: self.import_state.is_importing,
            progress: self.import_state.progress,
            can_start: self.import_state.can_import(),
        })
    }

    pub fn finish_export(&mut self) {
        if let Some(mailbox) = self.export_progress_mailbox.take() {
            mailbox.close();
        }
        self.export_state.finish_export();
    }

    pub fn finish_import(&mut self, file_name: String, outcome: ImportResult) {
        if let Some(mailbox) = self.import_progress_mailbox.take() {
            mailbox.close();
        }
        self.import_state.finish_import(file_name, outcome);
    }

    pub fn detach(&mut self) {
        if let Some(mailbox) = self.export_progress_mailbox.take() {
            mailbox.close();
        }
        if let Some(mailbox) = self.import_progress_mailbox.take() {
            mailbox.close();
        }
    }
}

impl Drop for StorageStore {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Token identifying one asynchronous storage-statistics query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageStatsRequestToken {
    pub filter_generation: u64,
    pub request_id: u64,
    pub tagged_only: bool,
}

/// Tracks in-flight storage-statistics requests across `All` / `Tagged` filter switches and
/// periodic 5-second refreshes:
/// - Rejects stale responses from an earlier filter generation or mismatched filter.
/// - Prevents out-of-order responses within the same generation from overwriting newer results.
/// - Skips overlapping periodic refreshes while a query for the active filter is still running
///   so queries taking longer than 5 seconds still complete and update the UI.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StorageStatsRequestTracker {
    filter_generation: u64,
    next_request_id: u64,
    last_applied_request_id: u64,
    in_flight_for_current_filter: usize,
}

impl StorageStatsRequestTracker {
    /// Advances the filter generation so any in-flight responses from prior filters or earlier
    /// page visits are discarded on arrival.
    pub fn reset_generation(&mut self) {
        self.filter_generation = self.filter_generation.wrapping_add(1);
        self.last_applied_request_id = 0;
        self.in_flight_for_current_filter = 0;
    }

    /// Starts a new request if allowed. Periodic refreshes return `None` when a query for the
    /// current filter generation is already in flight.
    pub fn begin_request(
        &mut self,
        tagged_only: bool,
        is_periodic: bool,
    ) -> Option<StorageStatsRequestToken> {
        if is_periodic && self.in_flight_for_current_filter > 0 {
            return None;
        }
        self.next_request_id = self.next_request_id.wrapping_add(1);
        if self.next_request_id == 0 {
            self.next_request_id = 1;
        }
        self.in_flight_for_current_filter = self.in_flight_for_current_filter.saturating_add(1);
        Some(StorageStatsRequestToken {
            filter_generation: self.filter_generation,
            request_id: self.next_request_id,
            tagged_only,
        })
    }

    /// Records completion of a request and returns `true` only when its result should be applied.
    pub fn complete_request(
        &mut self,
        token: StorageStatsRequestToken,
        current_tagged_only: bool,
        succeeded: bool,
    ) -> bool {
        if token.filter_generation == self.filter_generation {
            self.in_flight_for_current_filter = self.in_flight_for_current_filter.saturating_sub(1);
        }
        if !succeeded
            || token.filter_generation != self.filter_generation
            || token.tagged_only != current_tagged_only
            || token.request_id <= self.last_applied_request_id
        {
            return false;
        }
        self.last_applied_request_id = token.request_id;
        true
    }

    pub const fn in_flight_count(&self) -> usize {
        self.in_flight_for_current_filter
    }
}

// ============================================================================
// Import / Export State Models & Wrap-Flow Layout Math
// (1:1 Kotlin `PasteExportContentView.kt`, `PasteImportContentView.kt`,
// `PasteImportSelection.kt`, macOS `StorageStore.swift`, Windows `StorageStore.cs`)
// ============================================================================

/// Ordered exportable paste types matching Kotlin `PasteType.TYPES`, macOS
/// `StorageStore.exportableKinds`, and Windows `StorageStore.ExportableKinds`.
pub const EXPORTABLE_PASTE_KINDS: [PasteKind; 7] = [
    PasteKind::Text,
    PasteKind::Url,
    PasteKind::Html,
    PasteKind::Rtf,
    PasteKind::Image,
    PasteKind::File,
    PasteKind::Color,
];

/// Fluent localization key for an exportable `PasteKind` chip label.
pub const fn export_kind_label_key(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text | PasteKind::Unknown => "text",
        PasteKind::Url => "link",
        PasteKind::Html => "html",
        PasteKind::Rtf => "rtf",
        PasteKind::Image => "image",
        PasteKind::File => "file",
        PasteKind::Color => "color",
    }
}

/// Shared icon for a `PasteKind` matching Kotlin `PasteTypeExt.kt` and Windows `IconForKind`.
pub const fn export_kind_icon(kind: PasteKind) -> CrossPasteIcon {
    match kind {
        PasteKind::Text | PasteKind::Unknown => CrossPasteIcon::Title,
        PasteKind::Url => CrossPasteIcon::Link,
        PasteKind::Html => CrossPasteIcon::Code,
        PasteKind::Rtf => CrossPasteIcon::Article,
        PasteKind::Image => CrossPasteIcon::Image,
        PasteKind::File => CrossPasteIcon::Docs,
        PasteKind::Color => CrossPasteIcon::Palette,
    }
}

/// CSS modifier class naming the per-`PasteKind` palette for `ExportTypeChip` selected styling.
pub const fn export_kind_css_class(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text | PasteKind::Unknown => "cp-export-kind-text",
        PasteKind::Url => "cp-export-kind-url",
        PasteKind::Html => "cp-export-kind-html",
        PasteKind::Rtf => "cp-export-kind-rtf",
        PasteKind::Image => "cp-export-kind-image",
        PasteKind::File => "cp-export-kind-file",
        PasteKind::Color => "cp-export-kind-color",
    }
}

/// Clamps raw transfer progress values into `0.0..=1.0`, mapping NaN/negative to `0.0`.
#[inline]
pub fn clamp_transfer_progress(raw: f32) -> f32 {
    if raw.is_nan() || raw.is_infinite() {
        return 0.0;
    }
    raw.clamp(0.0, 1.0)
}

/// Converts normalized progress (`0.0..=1.0`) to truncated integer percentage (`0..=100`),
/// matching Kotlin `(progress * 100).toInt()`, macOS `Int(progress * 100)`, and Windows.
#[inline]
pub fn transfer_progress_percent(progress: f32) -> u8 {
    (clamp_transfer_progress(progress) * 100.0) as u8
}

/// Persistent Export page state owned by `MainWindowController` so filter selections and
/// in-flight export progress survive route navigation.
#[derive(Debug, Clone)]
pub struct ExportPageState {
    pub selected_kinds: HashSet<PasteKind>,
    pub tagged_only: bool,
    pub size_filter_enabled: bool,
    pub max_file_size_mib: i64,
    pub has_synced_default_limit: bool,
    pub is_exporting: bool,
    pub progress: f32,
}

impl Default for ExportPageState {
    fn default() -> Self {
        Self {
            selected_kinds: EXPORTABLE_PASTE_KINDS.into_iter().collect(),
            tagged_only: false,
            size_filter_enabled: false,
            max_file_size_mib: 512,
            has_synced_default_limit: false,
            is_exporting: false,
            progress: 0.0,
        }
    }
}

impl ExportPageState {
    /// Seeds `max_file_size_mib` once from `settings.max_sync_file_size_mib` before the user
    /// edits it manually (matching macOS `syncDefaultExportLimitIfUnset` and Windows).
    pub fn sync_default_limit_if_unset(&mut self, limit_mib: i64) -> bool {
        if self.has_synced_default_limit {
            return false;
        }
        let next = limit_mib.max(0);
        let changed = self.max_file_size_mib != next;
        self.max_file_size_mib = next;
        self.has_synced_default_limit = true;
        changed
    }

    pub fn toggle_kind(&mut self, kind: PasteKind) -> bool {
        if self.is_exporting {
            return false;
        }
        if !self.selected_kinds.remove(&kind) {
            self.selected_kinds.insert(kind);
        }
        true
    }

    pub fn set_tagged_only(&mut self, value: bool) -> bool {
        if self.is_exporting || self.tagged_only == value {
            return false;
        }
        self.tagged_only = value;
        true
    }

    pub fn set_size_filter_enabled(&mut self, value: bool) -> bool {
        if self.is_exporting || self.size_filter_enabled == value {
            return false;
        }
        self.size_filter_enabled = value;
        true
    }

    pub fn set_max_file_size_mib(&mut self, value: i64) -> bool {
        if self.is_exporting {
            return false;
        }
        let next = value.max(0);
        self.has_synced_default_limit = true;
        if self.max_file_size_mib == next {
            return false;
        }
        self.max_file_size_mib = next;
        true
    }

    pub fn can_export(&self) -> bool {
        !self.is_exporting && !self.selected_kinds.is_empty()
    }

    pub fn ordered_selected_kinds(&self) -> Vec<PasteKind> {
        EXPORTABLE_PASTE_KINDS
            .into_iter()
            .filter(|k| self.selected_kinds.contains(k))
            .collect()
    }

    pub fn build_request(&self, export_dir: String) -> Option<ExportRequest> {
        if !self.can_export() || export_dir.trim().is_empty() {
            return None;
        }
        Some(ExportRequest {
            kinds: self.ordered_selected_kinds(),
            only_tagged: self.tagged_only,
            max_file_size_mib: self
                .size_filter_enabled
                .then_some(self.max_file_size_mib.max(0)),
            export_dir,
        })
    }

    pub fn begin_export(&mut self) {
        self.is_exporting = true;
        self.progress = 0.0;
    }

    pub fn set_progress(&mut self, raw: f32) {
        if self.is_exporting {
            self.progress = clamp_transfer_progress(raw);
        }
    }

    pub fn finish_export(&mut self) {
        self.is_exporting = false;
        self.progress = 0.0;
    }
}

/// Persisted import outcome card payload surviving route switches (Kotlin `ImportOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOutcomeModel {
    pub file_name: String,
    pub result: ImportResult,
}

/// Localization + semantic classification for `ImportOutcomeCard` (1:1 Kotlin/macOS/Windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportOutcomePresentation {
    Failed,
    Empty,
    Partial { imported: u64, total: u64 },
    All { count: u64 },
}

impl ImportOutcomePresentation {
    pub fn classify(result: &ImportResult) -> Self {
        match result {
            ImportResult::Failed { .. } => Self::Failed,
            ImportResult::Completed {
                success_count,
                total_count,
            } => {
                if *total_count == 0 {
                    Self::Empty
                } else if *success_count == 0 {
                    Self::Failed
                } else if success_count < total_count {
                    Self::Partial {
                        imported: *success_count,
                        total: *total_count,
                    }
                } else {
                    Self::All {
                        count: *success_count,
                    }
                }
            }
        }
    }

    pub const fn message_type(&self) -> NotificationMessageType {
        match self {
            Self::Failed => NotificationMessageType::Error,
            Self::Empty | Self::Partial { .. } => NotificationMessageType::Warning,
            Self::All { .. } => NotificationMessageType::Success,
        }
    }
}

/// Persistent Import page state matching Kotlin `PasteImportSelection.kt`, macOS `StorageStore`,
/// and Windows `StorageStore`.
#[derive(Debug, Default, Clone)]
pub struct ImportPageState {
    pub selected_path: Option<PathBuf>,
    pub is_importing: bool,
    pub progress: f32,
    pub outcome: Option<ImportOutcomeModel>,
}

impl ImportPageState {
    pub fn select_file(&mut self, path: PathBuf) -> bool {
        if self.is_importing {
            return false;
        }
        self.selected_path = Some(path);
        self.outcome = None;
        true
    }

    pub fn clear_selected_file(&mut self) -> bool {
        if self.is_importing || self.selected_path.is_none() {
            return false;
        }
        self.selected_path = None;
        true
    }

    pub fn dismiss_outcome(&mut self) -> bool {
        if self.outcome.is_none() {
            return false;
        }
        self.outcome = None;
        true
    }

    pub fn can_import(&self) -> bool {
        self.selected_path.is_some() && !self.is_importing
    }

    /// Transitions into the importing state and returns `(archive_path, file_name)`.
    pub fn begin_import(&mut self) -> Option<(String, String)> {
        if self.is_importing {
            return None;
        }
        let path = self.selected_path.clone()?;
        let file_name = import_file_display_name(&path);
        let archive_path = path.to_string_lossy().into_owned();
        self.is_importing = true;
        self.progress = 0.0;
        self.outcome = None;
        Some((archive_path, file_name))
    }

    pub fn set_progress(&mut self, raw: f32) {
        if self.is_importing {
            self.progress = clamp_transfer_progress(raw);
        }
    }

    pub fn finish_import(&mut self, file_name: String, result: ImportResult) {
        self.is_importing = false;
        self.progress = 0.0;
        self.selected_path = None;
        self.outcome = Some(ImportOutcomeModel { file_name, result });
    }
}

/// Returns the display file name for a selected import archive path.
pub fn import_file_display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Formats `(file_name, "{size} · {parent_dir}")` for `SelectedFileRow`
/// (matching Kotlin `SelectedFileRow`, macOS `selectedFileRow`, and Windows `BuildSelectedFileRow`).
pub fn format_selected_import_file_details(path: &Path) -> (String, String) {
    let file_name = import_file_display_name(path);
    let size_bytes = std::fs::metadata(path)
        .map(|m| m.len().min(i64::MAX as u64) as i64)
        .unwrap_or(0);
    let size_text = format_storage_bytes(size_bytes);
    let parent_dir = path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let details = if parent_dir.is_empty() {
        size_text
    } else {
        format!("{size_text} · {parent_dir}")
    };
    (file_name, details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn coalesces_transfer_progress_and_closes_mailbox_on_finish() {
        let mut store = StorageStore::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        store.export_state_mut().begin_export();
        let listener = store.begin_export_progress_listener(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });

        listener.on_progress(0.1);
        listener.on_progress(0.45);
        listener.on_progress(0.75);
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        let view = store.drain_export_progress().expect("progress expected");
        assert!(view.running);
        assert!((view.progress - 0.75).abs() < 1e-6);

        // Finishing export closes the mailbox so late progress callbacks are ignored.
        store.finish_export();
        listener.on_progress(0.95);
        assert!(store.drain_export_progress().is_none());
        assert!(!store.export_state().is_exporting);
    }

    #[test]
    fn rejects_stale_storage_stats_after_filter_toggle() {
        let mut store = StorageStore::new();
        let token_untagged = store.begin_stats_request(false).expect("first token");

        // User toggles tagged_only before the first response arrives.
        store.set_storage_stats_tagged_only(true);
        store.stats_tracker_mut().reset_generation();
        let token_tagged = store.begin_stats_request(false).expect("second token");

        let dummy_stats = StorageStatisticsViewModel {
            paste_count: 5,
            paste_size_bytes: 1024,
            ..Default::default()
        };

        assert!(!store.complete_stats_request(token_untagged, Ok(dummy_stats.clone())));
        assert!(store.storage_stats().is_none());

        assert!(store.complete_stats_request(token_tagged, Ok(dummy_stats)));
        assert_eq!(store.storage_stats().unwrap().paste_count, 5);
    }

    #[test]
    fn storage_stats_request_tracker_handles_slow_queries_and_filter_switches() {
        let mut tracker = StorageStatsRequestTracker::default();

        // 1. Slow query (>5s): periodic poll skips overlapping launch and slow response still applies.
        let slow = tracker
            .begin_request(false, false)
            .expect("initial load starts");
        assert_eq!(tracker.in_flight_count(), 1);
        assert_eq!(
            tracker.begin_request(false, true),
            None,
            "periodic poll must not overlap an in-flight query for the active filter"
        );
        assert!(
            tracker.complete_request(slow, false, true),
            "slow query must still apply after skipped periodic tick"
        );
        assert_eq!(tracker.in_flight_count(), 0);

        // Next periodic tick now proceeds once the slow query finished.
        let next_poll = tracker
            .begin_request(false, true)
            .expect("periodic poll resumes after completion");
        assert!(tracker.complete_request(next_poll, false, true));

        // 2. Rapid All -> Tagged -> All switch discards earlier generations even for same filter.
        let old_all = tracker.begin_request(false, false).unwrap();
        tracker.reset_generation();
        let tagged = tracker.begin_request(true, false).unwrap();
        tracker.reset_generation();
        let new_all = tracker.begin_request(false, false).unwrap();

        assert!(!tracker.complete_request(old_all, false, true));
        assert!(!tracker.complete_request(tagged, false, true));
        assert_eq!(
            tracker.in_flight_count(),
            1,
            "stale completions must not decrement current generation in-flight count"
        );
        assert!(tracker.complete_request(new_all, false, true));
        assert_eq!(tracker.in_flight_count(), 0);

        // 3. Out-of-order responses within same generation never overwrite newer applied data,
        // and errors still release the in-flight slot so future periodic polls can run.
        let req_a = tracker.begin_request(false, false).unwrap();
        let req_b = tracker.begin_request(false, false).unwrap();
        assert!(tracker.complete_request(req_b, false, true));
        assert!(!tracker.complete_request(req_a, false, true));
        assert_eq!(tracker.in_flight_count(), 0);

        let failed = tracker.begin_request(false, true).unwrap();
        assert!(!tracker.complete_request(failed, false, false));
        assert_eq!(tracker.in_flight_count(), 0);
        assert!(tracker.begin_request(false, true).is_some());
    }

    #[test]
    fn export_page_state_tracks_kinds_filters_progress_and_requests() {
        let mut st = ExportPageState::default();
        assert_eq!(st.selected_kinds.len(), EXPORTABLE_PASTE_KINDS.len());
        assert!(st.can_export());
        assert_eq!(st.ordered_selected_kinds(), EXPORTABLE_PASTE_KINDS.to_vec());

        // Sync default limit once; subsequent snapshots do not overwrite manual edits.
        assert!(st.sync_default_limit_if_unset(256));
        assert_eq!(st.max_file_size_mib, 256);
        assert!(!st.sync_default_limit_if_unset(1024));
        assert_eq!(st.max_file_size_mib, 256);

        assert!(st.set_tagged_only(true));
        assert!(st.set_size_filter_enabled(true));
        assert!(st.set_max_file_size_mib(128));
        assert!(st.toggle_kind(PasteKind::Color));

        let req = st
            .build_request("/tmp/out".into())
            .expect("valid export request");
        assert_eq!(req.kinds.len(), 6);
        assert!(!req.kinds.contains(&PasteKind::Color));
        assert!(req.only_tagged);
        assert_eq!(req.max_file_size_mib, Some(128));
        assert_eq!(req.export_dir, "/tmp/out");

        // Exporting locks mutations and clamps progress safely.
        st.begin_export();
        assert!(!st.can_export());
        assert!(!st.toggle_kind(PasteKind::Text));
        assert!(!st.set_tagged_only(false));
        assert!(!st.set_size_filter_enabled(false));
        assert!(!st.set_max_file_size_mib(64));

        st.set_progress(f32::NAN);
        assert_eq!(st.progress, 0.0);
        st.set_progress(0.759);
        assert_eq!(transfer_progress_percent(st.progress), 75);
        st.set_progress(1.5);
        assert_eq!(st.progress, 1.0);
        assert_eq!(transfer_progress_percent(st.progress), 100);

        st.finish_export();
        assert!(!st.is_exporting);
        assert_eq!(st.progress, 0.0);
        assert!(st.can_export());

        // Deselecting all kinds disables export.
        for kind in EXPORTABLE_PASTE_KINDS {
            st.selected_kinds.remove(&kind);
        }
        assert!(!st.can_export());
        assert!(st.build_request("/tmp/out".into()).is_none());
    }

    #[test]
    fn import_page_state_and_outcome_classification_match_kotlin_parity() {
        let mut st = ImportPageState::default();
        assert!(!st.can_import());

        assert!(st.select_file(PathBuf::from("/tmp/backup.data")));
        assert!(st.can_import());

        let (archive_path, file_name) = st.begin_import().expect("begin import");
        assert_eq!(archive_path, "/tmp/backup.data");
        assert_eq!(file_name, "backup.data");
        assert!(!st.can_import());
        // Selection cannot be mutated while importing.
        assert!(!st.select_file(PathBuf::from("/tmp/other.data")));
        assert!(!st.clear_selected_file());

        st.set_progress(0.428);
        assert_eq!(transfer_progress_percent(st.progress), 42);

        st.finish_import(
            file_name,
            ImportResult::Completed {
                success_count: 3,
                total_count: 5,
            },
        );
        assert!(!st.is_importing);
        assert!(st.selected_path.is_none());
        assert_eq!(
            st.outcome,
            Some(ImportOutcomeModel {
                file_name: "backup.data".into(),
                result: ImportResult::Completed {
                    success_count: 3,
                    total_count: 5,
                },
            })
        );

        // Selecting a new file clears previous outcome card.
        assert!(st.select_file(PathBuf::from("/tmp/next.data")));
        assert!(st.outcome.is_none());
        assert!(st.clear_selected_file());
        assert!(st.selected_path.is_none());

        // Classification table matches Kotlin `ImportOutcomeCard`.
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Failed {
                message: "bad zip".into()
            }),
            ImportOutcomePresentation::Failed
        );
        assert_eq!(
            ImportOutcomePresentation::Failed.message_type(),
            NotificationMessageType::Error
        );
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Completed {
                success_count: 0,
                total_count: 0,
            }),
            ImportOutcomePresentation::Empty
        );
        assert_eq!(
            ImportOutcomePresentation::Empty.message_type(),
            NotificationMessageType::Warning
        );
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Completed {
                success_count: 0,
                total_count: 4,
            }),
            ImportOutcomePresentation::Failed
        );
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Completed {
                success_count: 2,
                total_count: 5,
            }),
            ImportOutcomePresentation::Partial {
                imported: 2,
                total: 5
            }
        );
        assert_eq!(
            ImportOutcomePresentation::Partial {
                imported: 2,
                total: 5
            }
            .message_type(),
            NotificationMessageType::Warning
        );
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Completed {
                success_count: 5,
                total_count: 5,
            }),
            ImportOutcomePresentation::All { count: 5 }
        );
        assert_eq!(
            ImportOutcomePresentation::All { count: 5 }.message_type(),
            NotificationMessageType::Success
        );
    }
}
