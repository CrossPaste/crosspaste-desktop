//! Live observable per-paste file/image sync progress stream for native UI shells.
//!
//! Wraps [`crosspaste_app::sync::progress::PasteSyncProgressManager`] using latest-value `watch`
//! state-convergence semantics (matching Kotlin `DefaultPasteSyncProcessManager`'s
//! `MutableStateFlow`):
//! - Delivers the current snapshot immediately on subscribe and bypasses the ~33 ms throttle
//!   whenever the latest observed snapshot changes the active `paste_id` set or reaches `1.0`.
//! - Coalesces rapid mid-transfer chunk progress ticks (~33 ms) so high-throughput transfers never
//!   flood the FFI bridge or UI main actor while always converging on the latest state.
//! - Cooperative cancellation on both per-handle `cancel()` / `Drop` and `AppHost::shutdown()`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crosspaste_app::sync::cloud::{
    CloudTransferDirection, CloudTransferStateSnapshot, CloudTransferStateTracker,
};
use crosspaste_app::sync::progress::{PasteSyncProgressEntry, PasteSyncProgressManager};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// Minimum interval between steady mid-transfer progress ticks (~30 fps).
const PROGRESS_COALESCE_INTERVAL: Duration = Duration::from_millis(33);

/// Active file/image transfer progress item for a single clipboard card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PasteSyncProgressItem {
    pub paste_id: i64,
    /// Clamped transfer fraction in `0.0..=1.0`.
    pub progress: f32,
}

impl From<PasteSyncProgressEntry> for PasteSyncProgressItem {
    fn from(entry: PasteSyncProgressEntry) -> Self {
        let progress = if entry.progress.is_finite() {
            entry.progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            paste_id: entry.paste_id,
            progress,
        }
    }
}

/// Revisioned snapshot of all currently active file/image sync transfers.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncProgressSnapshot {
    pub revision: u64,
    pub items: Vec<PasteSyncProgressItem>,
}

/// Callback receiving coalesced [`SyncProgressSnapshot`] updates.
pub trait SyncProgressListener: Send + Sync + 'static {
    fn on_snapshot(&self, snapshot: SyncProgressSnapshot);
}

/// Active sync-progress subscription. Dropping or calling [`Self::cancel`] stops delivery.
pub struct SyncProgressSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
    host_cancel_rx: watch::Receiver<bool>,
}

impl SyncProgressSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send_replace(true);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst) || *self.host_cancel_rx.borrow()
    }
}

impl Drop for SyncProgressSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Presentation-layer facade over [`PasteSyncProgressManager`] and optional
/// [`CloudTransferStateTracker`] download progress.
pub struct SyncProgressService {
    manager: Arc<PasteSyncProgressManager>,
    cloud_transfer_state: Option<Arc<CloudTransferStateTracker>>,
    runtime: Handle,
    host_cancel_tx: watch::Sender<bool>,
    throttle: Duration,
}

impl SyncProgressService {
    pub fn new(manager: Arc<PasteSyncProgressManager>, runtime: Handle) -> Self {
        let (host_cancel_tx, _) = watch::channel(false);
        Self {
            manager,
            cloud_transfer_state: None,
            runtime,
            host_cancel_tx,
            throttle: PROGRESS_COALESCE_INTERVAL,
        }
    }

    /// Attaches [`CloudTransferStateTracker`] so active cloud blob downloads (both `LOADING`
    /// files and on-demand original images) merge seamlessly into [`SyncProgressSnapshot`].
    pub fn with_cloud_transfer_state(
        mut self,
        cloud_transfer_state: Arc<CloudTransferStateTracker>,
    ) -> Self {
        self.cloud_transfer_state = Some(cloud_transfer_state);
        self
    }

    #[cfg(test)]
    fn with_throttle(mut self, throttle: Duration) -> Self {
        self.throttle = throttle;
        self
    }

    /// Returns the current ordered list of active sync transfer progress items.
    pub fn current_snapshot(&self) -> SyncProgressSnapshot {
        let cloud = self
            .cloud_transfer_state
            .as_ref()
            .map(|tracker| tracker.snapshot());
        SyncProgressSnapshot {
            revision: 1,
            items: merge_entries(&self.manager.snapshot(), cloud.as_ref()),
        }
    }

    /// Subscribes `listener` to immediate + coalesced live transfer progress updates.
    pub fn subscribe(
        &self,
        listener: Arc<dyn SyncProgressListener>,
    ) -> SyncProgressSubscriptionHandle {
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return SyncProgressSubscriptionHandle {
                cancelled,
                cancel_tx: None,
                host_cancel_rx,
            };
        }

        let manager = self.manager.clone();
        let cloud_tracker = self.cloud_transfer_state.clone();
        let throttle = self.throttle;
        let cancelled_for_task = cancelled.clone();
        let host_cancel_rx_for_handle = host_cancel_rx.clone();

        self.runtime.spawn(async move {
            // Subscribe before reading the initial snapshot so a transfer starting concurrently
            // with subscription setup is never missed.
            let mut change_rx = manager.subscribe();
            let mut cloud_rx = cloud_tracker.as_ref().map(|t| t.subscribe_state());
            let initial = {
                let lan = change_rx.borrow_and_update().clone();
                let cloud = cloud_rx.as_mut().map(|rx| rx.borrow_and_update().clone());
                merge_entries(&lan, cloud.as_ref())
            };

            if cancelled_for_task.load(Ordering::SeqCst) || *host_cancel_rx.borrow() {
                return;
            }

            let mut revision = 1u64;
            let mut last_delivered = initial.clone();
            let mut last_emit = tokio::time::Instant::now();
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_for_task,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| {
                    l.on_snapshot(SyncProgressSnapshot {
                        revision,
                        items: initial,
                    });
                },
            )
            .await
            {
                return;
            }

            let mut flush_deadline: Option<tokio::time::Instant> = None;
            loop {
                let next_candidate = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => {
                        break;
                    }
                    _ = wait_cancelled(&mut host_cancel_rx) => {
                        cancelled_for_task.store(true, Ordering::SeqCst);
                        break;
                    }
                    changed = change_rx.changed() => {
                        if changed.is_err()
                            || cancelled_for_task.load(Ordering::SeqCst)
                            || *host_cancel_rx.borrow()
                        {
                            break;
                        }
                        let lan = change_rx.borrow_and_update().clone();
                        let cloud = cloud_rx.as_ref().map(|rx| rx.borrow().clone());
                        Some((merge_entries(&lan, cloud.as_ref()), false))
                    }
                    cloud_changed = async {
                        match cloud_rx.as_mut() {
                            Some(rx) => rx.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if cloud_changed.is_err() {
                            cloud_rx = None;
                            continue;
                        }
                        if cancelled_for_task.load(Ordering::SeqCst) || *host_cancel_rx.borrow() {
                            break;
                        }
                        let lan = change_rx.borrow().clone();
                        let cloud = cloud_rx.as_mut().map(|rx| rx.borrow_and_update().clone());
                        Some((merge_entries(&lan, cloud.as_ref()), false))
                    }
                    _ = async {
                        if let Some(deadline) = flush_deadline {
                            tokio::time::sleep_until(deadline).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        flush_deadline = None;
                        if cancelled_for_task.load(Ordering::SeqCst) || *host_cancel_rx.borrow() {
                            break;
                        }
                        let lan = change_rx.borrow().clone();
                        let cloud = cloud_rx.as_ref().map(|rx| rx.borrow().clone());
                        Some((merge_entries(&lan, cloud.as_ref()), true))
                    }
                };

                let Some((next, force_flush)) = next_candidate else {
                    continue;
                };
                if next == last_delivered {
                    flush_deadline = None;
                    continue;
                }
                let now = tokio::time::Instant::now();
                if force_flush
                    || should_emit_immediately(&last_delivered, &next, last_emit, now, throttle)
                {
                    flush_deadline = None;
                    revision = revision.wrapping_add(1);
                    last_delivered = next.clone();
                    last_emit = now;
                    if !dispatch_listener_blocking(
                        &listener,
                        &cancelled_for_task,
                        &mut cancel_rx,
                        &mut host_cancel_rx,
                        move |l| {
                            l.on_snapshot(SyncProgressSnapshot {
                                revision,
                                items: next,
                            });
                        },
                    )
                    .await
                    {
                        break;
                    }
                } else if flush_deadline.is_none() {
                    flush_deadline = Some(last_emit + throttle);
                }
            }
        });

        SyncProgressSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
            host_cancel_rx: host_cancel_rx_for_handle,
        }
    }

    /// Cancels all active subscriptions spawned by this service (called from `AppHost::shutdown`).
    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
    }
}

fn merge_entries(
    lan_entries: &[PasteSyncProgressEntry],
    cloud_state: Option<&CloudTransferStateSnapshot>,
) -> Vec<PasteSyncProgressItem> {
    let mut by_paste_id: BTreeMap<i64, f32> = BTreeMap::new();
    for entry in lan_entries {
        let item = PasteSyncProgressItem::from(*entry);
        by_paste_id.insert(item.paste_id, item.progress);
    }
    if let Some(cloud) = cloud_state {
        for transfer in cloud.active_transfers.values() {
            if transfer.direction != CloudTransferDirection::Download {
                continue;
            }
            let Some(paste_id) = transfer.local_paste_id else {
                continue;
            };
            let fraction = transfer.fraction();
            by_paste_id
                .entry(paste_id)
                .and_modify(|existing| {
                    if fraction > *existing {
                        *existing = fraction;
                    }
                })
                .or_insert(fraction);
        }
    }
    by_paste_id
        .into_iter()
        .map(|(paste_id, progress)| PasteSyncProgressItem { paste_id, progress })
        .collect()
}

fn should_emit_immediately(
    previous: &[PasteSyncProgressItem],
    next: &[PasteSyncProgressItem],
    last_emit: tokio::time::Instant,
    now: tokio::time::Instant,
    throttle: Duration,
) -> bool {
    if throttle.is_zero() || now.saturating_duration_since(last_emit) >= throttle {
        return true;
    }
    if previous.is_empty() || next.is_empty() || previous.len() != next.len() {
        return true;
    }
    for (prev_item, next_item) in previous.iter().zip(next.iter()) {
        if prev_item.paste_id != next_item.paste_id {
            return true;
        }
        if prev_item.progress < 1.0 && next_item.progress >= 1.0 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::{Condvar, Mutex};

    use super::*;

    struct CollectingListener {
        snapshots: Mutex<Vec<SyncProgressSnapshot>>,
        notify: Condvar,
    }

    impl CollectingListener {
        fn new() -> Self {
            Self {
                snapshots: Mutex::new(Vec::new()),
                notify: Condvar::new(),
            }
        }

        fn wait_until<F>(&self, timeout: Duration, predicate: F) -> Vec<SyncProgressSnapshot>
        where
            F: Fn(&[SyncProgressSnapshot]) -> bool,
        {
            let deadline = std::time::Instant::now() + timeout;
            let mut guard = self.snapshots.lock().unwrap();
            while !predicate(&guard) {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!remaining.is_zero(), "timed out waiting; saw {:?}", *guard);
                guard = self.notify.wait_timeout(guard, remaining).unwrap().0;
            }
            guard.clone()
        }
    }

    impl SyncProgressListener for CollectingListener {
        fn on_snapshot(&self, snapshot: SyncProgressSnapshot) {
            let mut guard = self.snapshots.lock().unwrap();
            guard.push(snapshot);
            self.notify.notify_all();
        }
    }

    #[test]
    fn delivers_initial_start_coalesced_updates_completion_and_clear() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let manager = Arc::new(PasteSyncProgressManager::new());
        let service = SyncProgressService::new(manager.clone(), rt.handle().clone())
            .with_throttle(Duration::from_millis(25));

        let listener = Arc::new(CollectingListener::new());
        let handle = service.subscribe(listener.clone());

        // Initial empty snapshot.
        let snaps = listener.wait_until(Duration::from_secs(2), |s| !s.is_empty());
        assert_eq!(snaps[0].revision, 1);
        assert!(snaps[0].items.is_empty());

        // Start a 4-step transfer -> immediate 0.0 update.
        let guard = manager.start(101, 4);
        let snaps = listener.wait_until(Duration::from_secs(2), |s| {
            s.last()
                .is_some_and(|snap| snap.items.len() == 1 && snap.items[0].paste_id == 101)
        });
        assert_eq!(snaps.last().unwrap().items[0].progress, 0.0);

        // Rapid mid-transfer updates coalesce and still converge on latest fraction (0.75).
        guard.mark_step(0);
        guard.mark_step(1);
        guard.mark_step(2);
        let snaps = listener.wait_until(Duration::from_secs(2), |s| {
            s.last()
                .and_then(|snap| snap.items.first())
                .is_some_and(|item| (item.progress - 0.75).abs() < f32::EPSILON)
        });
        assert_eq!(snaps.last().unwrap().items[0].paste_id, 101);

        // Reaching 1.0 delivers promptly, and drop clears to empty promptly.
        guard.mark_step(3);
        listener.wait_until(Duration::from_secs(2), |s| {
            s.last()
                .and_then(|snap| snap.items.first())
                .is_some_and(|item| (item.progress - 1.0).abs() < f32::EPSILON)
        });

        drop(guard);
        let snaps = listener.wait_until(Duration::from_secs(2), |s| {
            s.len() >= 4 && s.last().is_some_and(|snap| snap.items.is_empty())
        });
        assert!(snaps.last().unwrap().items.is_empty());

        handle.cancel();
        assert!(handle.is_cancelled());
    }

    #[test]
    fn shutdown_cancels_active_subscriptions_and_releases_listener() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let manager = Arc::new(PasteSyncProgressManager::new());
        let service = SyncProgressService::new(manager, rt.handle().clone());

        let listener = Arc::new(CollectingListener::new());
        let weak = Arc::downgrade(&listener);
        let handle = service.subscribe(listener.clone());
        listener.wait_until(Duration::from_secs(2), |s| !s.is_empty());
        drop(listener);

        service.shutdown();
        assert!(handle.is_cancelled());

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while weak.upgrade().is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "listener Arc was not released after shutdown"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn merges_cloud_download_progress_and_ignores_uploads() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let manager = Arc::new(PasteSyncProgressManager::new());
        let cloud_tracker = Arc::new(CloudTransferStateTracker::new());
        let service = SyncProgressService::new(manager, rt.handle().clone())
            .with_cloud_transfer_state(cloud_tracker.clone())
            .with_throttle(Duration::from_millis(10));

        let listener = Arc::new(CollectingListener::new());
        let handle = service.subscribe(listener.clone());
        listener.wait_until(Duration::from_secs(2), |s| !s.is_empty());

        // Uploads must not appear as card download progress.
        cloud_tracker.report_progress(
            "upload-1",
            Some(201),
            CloudTransferDirection::Upload,
            50,
            100,
        );
        assert!(service.current_snapshot().items.is_empty());

        // Downloads with a local_paste_id appear immediately and update through completion.
        cloud_tracker.report_progress(
            "download-1",
            Some(202),
            CloudTransferDirection::Download,
            25,
            100,
        );
        let snaps = listener.wait_until(Duration::from_secs(2), |s| {
            s.last()
                .and_then(|snap| snap.items.first())
                .is_some_and(|item| item.paste_id == 202 && (item.progress - 0.25).abs() < 1e-6)
        });
        assert_eq!(snaps.last().unwrap().items.len(), 1);

        cloud_tracker.finish_transfer("download-1");
        let snaps = listener.wait_until(Duration::from_secs(2), |s| {
            s.len() >= 3 && s.last().is_some_and(|snap| snap.items.is_empty())
        });
        assert!(snaps.last().unwrap().items.is_empty());

        handle.cancel();
    }
}
