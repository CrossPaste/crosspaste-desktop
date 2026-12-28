//! Shared unbounded queue for local auto-sync and remote relay jobs consumed by
//! `PasteSyncService::run_sync_jobs`.
//!
//! Separating the lightweight sender handle from `PasteSyncService` lets `PasteReleaseService`,
//! `PastePullService`, and `PushSessionManager` enqueue sync/relay jobs via constructor injection
//! without cyclic references or runtime `OnceLock<Weak>` late bindings.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crosspaste_core::paste::{PasteData, PasteItem};
use tokio::sync::mpsc;

use crate::ports::LocalPasteSyncSink;
use crate::sync::{RemoteOrigin, TargetSelection};

pub enum SyncJob {
    Relay(Relay),
    Local(LocalSync),
}

/// Content/identity guard captured when a relay job is authorized and enqueued.
///
/// Verified after loading `local_paste_id` in `PasteSyncService::relay` so a queued relay job
/// cannot forward newer content written in place (for example by a non-relayable Cloud history
/// pull or a receiver-side local edit) under an earlier job's route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayPasteGuard {
    pub paste_uuid: Option<String>,
    pub paste_type: i32,
    pub hash: String,
    pub content_revision: u64,
    pub html_background_color: Option<i32>,
}

impl RelayPasteGuard {
    pub fn from_paste(paste: &PasteData, check_exact_uuid: bool) -> Self {
        let paste_uuid = check_exact_uuid
            .then(|| paste.paste_uuid.trim())
            .filter(|uuid| !uuid.is_empty())
            .map(str::to_owned);
        let html_background_color = match paste.paste_appear_item.as_ref() {
            Some(PasteItem::Html(html)) => Some(html.background_color()),
            _ => None,
        };
        Self {
            paste_uuid,
            paste_type: paste.paste_type,
            hash: paste.hash.clone(),
            content_revision: paste.content_revision(),
            html_background_color,
        }
    }

    pub fn matches(&self, current: &PasteData) -> bool {
        if let Some(expected_uuid) = self.paste_uuid.as_deref()
            && current.paste_uuid != expected_uuid
        {
            return false;
        }
        if current.paste_type != self.paste_type
            || current.hash != self.hash
            || current.content_revision() != self.content_revision
        {
            return false;
        }
        if let Some(expected_bg) = self.html_background_color {
            let actual_bg = match current.paste_appear_item.as_ref() {
                Some(PasteItem::Html(html)) => Some(html.background_color()),
                _ => None,
            };
            if actual_bg != Some(expected_bg) {
                return false;
            }
        }
        true
    }
}

pub struct Relay {
    pub(super) local_paste_id: i64,
    pub(super) origin: RemoteOrigin,
    pub(super) seen: BTreeSet<String>,
    pub(super) expected: Option<RelayPasteGuard>,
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
        self.enqueue_relay_origin_guarded(local_paste_id, origin, seen, None);
    }

    /// Like [`Self::enqueue_relay_origin`], attaching an optional [`RelayPasteGuard`] verified
    /// when the relay worker loads `local_paste_id`.
    pub fn enqueue_relay_origin_guarded(
        &self,
        local_paste_id: i64,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
        expected: Option<RelayPasteGuard>,
    ) {
        if !self.live_enable_relay() {
            return;
        }
        self.send_relay_origin_guarded_unchecked(local_paste_id, origin, seen, expected);
    }

    pub(super) fn send_relay_origin_unchecked(
        &self,
        local_paste_id: i64,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
    ) {
        self.send_relay_origin_guarded_unchecked(local_paste_id, origin, seen, None);
    }

    pub(super) fn send_relay_origin_guarded_unchecked(
        &self,
        local_paste_id: i64,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
        expected: Option<RelayPasteGuard>,
    ) {
        if self
            .tx
            .send(SyncJob::Relay(Relay {
                local_paste_id,
                origin,
                seen,
                expected,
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
