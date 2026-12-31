//! Shared unbounded queue for local auto-sync and remote relay jobs consumed by
//! `PasteSyncService::run_sync_jobs`.
//!
//! Separating the lightweight sender handle from `PasteSyncService` lets `PasteReleaseService`,
//! `PastePullService`, and `PushSessionManager` enqueue sync/relay jobs via constructor injection
//! without cyclic references or runtime `OnceLock<Weak>` late bindings.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;

use crate::ports::LocalPasteSyncSink;
use crate::sync::{RemoteOrigin, TargetSelection};

pub enum SyncJob {
    Relay(Relay),
    Local(LocalSync),
}

pub struct Relay {
    pub(super) local_paste_id: i64,
    pub(super) origin: RemoteOrigin,
    pub(super) seen: BTreeSet<String>,
}

pub struct LocalSync {
    pub(super) paste_id: i64,
    pub(super) target_selection: TargetSelection,
}

/// Thread-safe handle for enqueueing local auto-sync and remote relay jobs.
pub struct PasteSyncQueue {
    tx: mpsc::UnboundedSender<SyncJob>,
    auto_sync_enabled: AtomicBool,
    enable_relay: bool,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
}

impl PasteSyncQueue {
    pub fn new(
        enable_relay: bool,
        config_manager: Option<Arc<crate::config::ConfigManager>>,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<SyncJob>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                tx,
                auto_sync_enabled: AtomicBool::new(true),
                enable_relay,
                config_manager,
            }),
            rx,
        )
    }

    pub fn live_enable_relay(&self) -> bool {
        self.config_manager.as_ref().map_or(self.enable_relay, |m| {
            m.current().sync.enable_clipboard_relay
        })
    }

    /// Disables local auto-sync enqueueing (used when sync degrades to unavailable in GUI mode).
    pub fn disable_auto_sync(&self) {
        self.auto_sync_enabled.store(false, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn is_auto_sync_enabled(&self) -> bool {
        self.auto_sync_enabled.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    /// Queues a newly released local paste for automatic delivery to eligible connected peers.
    pub fn enqueue_local_sync(&self, paste_id: i64, target_selection: TargetSelection) {
        if !self.auto_sync_enabled.load(Ordering::Relaxed) || !target_selection.can_dispatch() {
            return;
        }
        if self
            .tx
            .send(SyncJob::Local(LocalSync {
                paste_id,
                target_selection,
            }))
            .is_err()
        {
            tracing::warn!(
                paste_id,
                "Local paste released without auto-sync because the worker has stopped"
            );
        }
    }

    /// Queues a landed remote paste (including file/image pastes after chunk receive or pull
    /// completes) for relay to eligible downstream peers when `enable_clipboard_relay` is enabled.
    pub fn enqueue_relay(&self, local_paste_id: i64, source: String, seen: BTreeSet<String>) {
        self.enqueue_relay_origin(local_paste_id, RemoteOrigin::lan(source, None), seen);
    }

    /// Queues a landed remote paste with its authenticated [`RemoteOrigin`] for relay to eligible
    /// downstream peers when `enable_clipboard_relay` is enabled.
    pub fn enqueue_relay_origin(
        &self,
        local_paste_id: i64,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
    ) {
        if !self.live_enable_relay() {
            return;
        }
        self.send_relay_origin_unchecked(local_paste_id, origin, seen);
    }

    pub(super) fn send_relay_origin_unchecked(
        &self,
        local_paste_id: i64,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
    ) {
        if self
            .tx
            .send(SyncJob::Relay(Relay {
                local_paste_id,
                origin,
                seen,
            }))
            .is_err()
        {
            tracing::warn!(
                local_paste_id,
                "Landed remote paste was not relayed because the worker has stopped"
            );
        }
    }
}

impl LocalPasteSyncSink for PasteSyncQueue {
    fn enqueue_local_sync(&self, paste_id: i64, target_selection: TargetSelection) {
        self.enqueue_local_sync(paste_id, target_selection);
    }
}
