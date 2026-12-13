//! GTK-free storage statistics, migration, and import/export transfer store backed by
//! [`LatestValueMailbox`] for coalesced transfer progress updates.
//!
//! Canonical L2 store matching macOS `StorageStore.swift` and Windows `StorageStore.cs`.

use std::sync::Arc;

use crosspaste_ui_core::{
    ImportResult, StorageStatisticsViewModel, TransferProgressListener, UiError,
};

use crate::mailbox::LatestValueMailbox;
use crate::main_window_model::{
    ExportPageState, ImportPageState, StorageStatsRequestToken, StorageStatsRequestTracker,
};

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
}
