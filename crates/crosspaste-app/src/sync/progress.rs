//! Live per-paste file/image sync transfer progress tracker, ported from Kotlin
//! `PasteSyncProcessManager` / `DefaultPasteSyncProcessManager`.
//!
//! Tracks active chunked or multi-file transfers keyed by local `paste_id` and publishes
//! ordered, coalescible snapshots over a `tokio::sync::watch` channel for native UI layers.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

/// Active transfer progress entry for a single clipboard item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PasteSyncProgressEntry {
    pub paste_id: i64,
    /// Progress fraction in `0.0..=1.0`.
    pub progress: f32,
}

struct TaskTracker {
    token: u64,
    completed: Vec<bool>,
    completed_count: usize,
}

impl TaskTracker {
    fn new(token: u64, total_steps: usize) -> Self {
        Self {
            token,
            completed: vec![false; total_steps],
            completed_count: 0,
        }
    }

    fn mark_step(&mut self, index: usize) -> bool {
        let Some(slot) = self.completed.get_mut(index) else {
            return false;
        };
        if *slot {
            return false;
        }
        *slot = true;
        self.completed_count += 1;
        true
    }

    fn progress_counts(&self) -> (usize, usize) {
        (self.completed_count, self.completed.len())
    }
}

/// Shared registry of active file/image transfer progress keyed by `paste_id`.
///
/// Mirrors Kotlin `DefaultPasteSyncProcessManager` while additionally supporting multiple
/// concurrent transfers for the same `paste_id` (e.g. parallel `Sync to` uploads to multiple
/// connected peers):
/// - Each transfer registers a bounded step count (`chunk_count` or file count) and receives an
///   RAII [`ProgressGuard`] identified by a unique monotonic token.
/// - Completing a step updates that transfer's fraction deduplicated by step index (so retried
///   chunks never over-count), and the published per-`paste_id` progress aggregates across all
///   currently active transfers for that item.
/// - Calling [`ProgressGuard::clear`] or dropping the guard removes only that transfer's token,
///   preserving any other still-active transfer for the same `paste_id`.
pub struct PasteSyncProgressManager {
    tasks: Mutex<BTreeMap<i64, Vec<TaskTracker>>>,
    next_token: AtomicU64,
    tx: watch::Sender<Arc<Vec<PasteSyncProgressEntry>>>,
}

impl Default for PasteSyncProgressManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PasteSyncProgressManager {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(Arc::new(Vec::new()));
        Self {
            tasks: Mutex::new(BTreeMap::new()),
            next_token: AtomicU64::new(1),
            tx,
        }
    }

    /// Starts tracking a transfer for `paste_id` consisting of `total_steps` discrete steps
    /// (typically chunk count or whole-file count). Returns an RAII guard that automatically
    /// clears only this transfer's entry on completion, failure, or cancellation.
    pub fn start(self: &Arc<Self>, paste_id: i64, total_steps: usize) -> ProgressGuard {
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks
            .entry(paste_id)
            .or_default()
            .push(TaskTracker::new(token, total_steps));
        self.publish_locked(&tasks);
        ProgressGuard {
            manager: Arc::clone(self),
            paste_id,
            token,
            cleared: AtomicBool::new(false),
        }
    }

    /// Returns the current ordered list of active transfer progress entries.
    pub fn snapshot(&self) -> Arc<Vec<PasteSyncProgressEntry>> {
        self.tx.borrow().clone()
    }

    /// Subscribes to coalesced progress snapshot updates.
    pub fn subscribe(&self) -> watch::Receiver<Arc<Vec<PasteSyncProgressEntry>>> {
        self.tx.subscribe()
    }

    /// Removes all tracked progress entries (used on service shutdown).
    pub fn clear(&self) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if tasks.is_empty() {
            return;
        }
        tasks.clear();
        self.publish_locked(&tasks);
    }

    fn mark_step(&self, paste_id: i64, token: u64, index: usize) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(trackers) = tasks.get_mut(&paste_id) else {
            return;
        };
        let Some(tracker) = trackers.iter_mut().find(|t| t.token == token) else {
            return;
        };
        if tracker.mark_step(index) {
            self.publish_locked(&tasks);
        }
    }

    fn finish(&self, paste_id: i64, token: u64) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(trackers) = tasks.get_mut(&paste_id) else {
            return;
        };
        let before = trackers.len();
        trackers.retain(|t| t.token != token);
        if trackers.len() == before {
            return;
        }
        if trackers.is_empty() {
            tasks.remove(&paste_id);
        }
        self.publish_locked(&tasks);
    }

    fn publish_locked(&self, tasks: &BTreeMap<i64, Vec<TaskTracker>>) {
        let entries: Vec<PasteSyncProgressEntry> = tasks
            .iter()
            .filter_map(|(&paste_id, trackers)| {
                if trackers.is_empty() {
                    return None;
                }
                let (completed, total) =
                    trackers.iter().fold((0usize, 0usize), |(c, n), tracker| {
                        let (tc, tn) = tracker.progress_counts();
                        (c.saturating_add(tc), n.saturating_add(tn))
                    });
                let progress = if total == 0 {
                    0.0
                } else {
                    (completed as f32 / total as f32).clamp(0.0, 1.0)
                };
                Some(PasteSyncProgressEntry { paste_id, progress })
            })
            .collect();
        let _ = self.tx.send_replace(Arc::new(entries));
    }
}

/// RAII handle for a single in-flight transfer tracked in [`PasteSyncProgressManager`].
pub struct ProgressGuard {
    manager: Arc<PasteSyncProgressManager>,
    paste_id: i64,
    token: u64,
    cleared: AtomicBool,
}

impl ProgressGuard {
    /// Marks step `index` as completed (idempotent for duplicate/retried step indices).
    pub fn mark_step(&self, index: usize) {
        if self.cleared.load(Ordering::Relaxed) {
            return;
        }
        self.manager.mark_step(self.paste_id, self.token, index);
    }

    /// Removes this transfer's progress entry immediately (idempotent).
    pub fn clear(&self) {
        if !self.cleared.swap(true, Ordering::SeqCst) {
            self.manager.finish(self.paste_id, self.token);
        }
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_deduplicated_steps_and_clears_on_drop() {
        let manager = Arc::new(PasteSyncProgressManager::new());
        assert!(manager.snapshot().is_empty());

        let guard = manager.start(42, 4);
        assert_eq!(
            manager.snapshot().as_slice(),
            &[PasteSyncProgressEntry {
                paste_id: 42,
                progress: 0.0,
            }]
        );

        guard.mark_step(0);
        // Duplicate step index and out-of-range index must not over-count.
        guard.mark_step(0);
        guard.mark_step(99);
        assert_eq!(
            manager.snapshot().as_slice(),
            &[PasteSyncProgressEntry {
                paste_id: 42,
                progress: 0.25,
            }]
        );

        guard.mark_step(2);
        guard.mark_step(1);
        guard.mark_step(3);
        assert_eq!(
            manager.snapshot().as_slice(),
            &[PasteSyncProgressEntry {
                paste_id: 42,
                progress: 1.0,
            }]
        );

        drop(guard);
        assert!(manager.snapshot().is_empty());
    }

    #[test]
    fn concurrent_transfers_for_same_paste_stay_isolated_until_all_finish() {
        let manager = Arc::new(PasteSyncProgressManager::new());
        let first = manager.start(7, 4);
        first.mark_step(0);
        first.mark_step(1);
        assert_eq!(manager.snapshot().len(), 1);
        assert!((manager.snapshot()[0].progress - 0.5).abs() < f32::EPSILON);

        // Start a second parallel transfer for the same paste_id (e.g., Sync to a second device).
        let second = manager.start(7, 2);
        assert_eq!(manager.snapshot().len(), 1);
        // Combined steps: (2 + 0) / (4 + 2) = 1/3.
        assert!((manager.snapshot()[0].progress - (2.0 / 6.0)).abs() < 1e-6);

        // Second transfer finishes first and drops; first transfer must remain active at 2/4.
        second.mark_step(0);
        second.mark_step(1);
        drop(second);
        assert_eq!(manager.snapshot().len(), 1);
        assert_eq!(manager.snapshot()[0].paste_id, 7);
        assert!((manager.snapshot()[0].progress - 0.5).abs() < f32::EPSILON);

        // First transfer continues reporting progress and clears only when it completes.
        first.mark_step(2);
        assert!((manager.snapshot()[0].progress - 0.75).abs() < f32::EPSILON);
        first.clear();
        // Idempotent second clear is a no-op.
        first.clear();
        assert!(manager.snapshot().is_empty());
    }
}
