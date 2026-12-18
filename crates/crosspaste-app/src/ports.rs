//! Narrow domain ports (dependency-inversion traits) decoupling `paste`, `sync`, and `rendering`
//! so subsystems communicate through stable interfaces instead of cyclic concrete service imports.

use std::collections::HashSet;

use crosspaste_core::paste::PasteData;

/// Receives remote pastes that should be written to the local OS clipboard.
pub trait RemotePasteSink: Send + Sync {
    fn enqueue_remote_paste(&self, paste: PasteData);
}

/// Schedules a newly released local paste for synchronization to connected peers.
pub trait LocalPasteSyncSink: Send + Sync {
    fn enqueue_local_sync(&self, paste_id: i64, target_app_instance_ids: Option<HashSet<String>>);
}

/// Schedules background OpenGraph metadata & preview rendering for a stored URL paste.
pub trait OpenGraphSink: Send + Sync {
    fn enqueue_open_graph(&self, paste_id: i64);
}

/// Exposes paired peer metadata needed by clipboard capture policy without depending on `sync`.
pub trait SyncPeerCatalog: Send + Sync {
    fn non_apple_peer_ids(&self) -> HashSet<String>;
}
