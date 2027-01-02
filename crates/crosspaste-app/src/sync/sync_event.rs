//! Ports of Kotlin `SyncEvent` and `ResolveCallback`: what a device's handler asks the
//! resolver to do.
//!
//! Discovery supplies candidate endpoints for existing peers. Active mDNS lookup and the v2
//! pairing events are pending.

use std::net::IpAddr;
use std::sync::Arc;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::SyncRuntimeInfo;
use tokio::sync::{oneshot, watch};

use crate::net::sync_api::VersionRelation;
use crate::sync::sync_polling_manager::SyncPollingManager;

#[derive(Debug)]
pub enum SyncEvent {
    /// Bring the device's connection up to date from its current state.
    Resolve {
        sync_runtime_info: SyncRuntimeInfo,
        callback: ResolveCallback,
    },
    /// The same, asked for explicitly (a user refresh, a reachability edge).
    ForceResolve {
        sync_runtime_info: SyncRuntimeInfo,
        callback: ResolveCallback,
    },
    UpdateAllowSend {
        sync_runtime_info: SyncRuntimeInfo,
        allow_send: bool,
    },
    UpdateAllowReceive {
        sync_runtime_info: SyncRuntimeInfo,
        allow_receive: bool,
    },
    UpdateNoteName {
        sync_runtime_info: SyncRuntimeInfo,
        note_name: String,
    },
    /// Tell the peer this device is going offline. `completion` is dropped when done.
    NotifyExit {
        sync_runtime_info: SyncRuntimeInfo,
        completion: oneshot::Sender<()>,
    },
    /// The peer said it is going offline. When triggered by a WebSocket `notify_exit` (or an
    /// HTTP exit while a WebSocket was active), `ws_session_id` records the local WS session ID
    /// observed when the notice arrived so a queued notice from a replaced session is ignored.
    MarkExit {
        sync_runtime_info: SyncRuntimeInfo,
        ws_session_id: Option<u64>,
    },
    /// Ask active mDNS discovery to re-query a specific peer's service records.
    RefreshSyncInfo {
        app_instance_id: String,
        host_info_list: Vec<HostInfo>,
    },
    /// Forget the device, telling it first.
    RemoveDevice { sync_runtime_info: SyncRuntimeInfo },
}

/// Origin of a [`DiscoveryHint`] so unauthenticated inbound HTTP headers cannot exert the same
/// state-machine privileges as local mDNS discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverySource {
    /// Local mDNS / Bonjour service discovery.
    Mdns,
    /// Unauthenticated inbound HTTP `GET /sync/telnet` discovery header.
    TelnetHeader,
}

/// Discovery data used for probing. Other advertised metadata remains unverified.
#[derive(Debug)]
pub struct DiscoveryHint {
    pub peer: String,
    pub port: u16,
    pub addresses: Vec<IpAddr>,
    pub source: DiscoverySource,
}

impl DiscoveryHint {
    pub fn mdns(peer: String, port: u16, addresses: Vec<IpAddr>) -> Self {
        Self {
            peer,
            port,
            addresses,
            source: DiscoverySource::Mdns,
        }
    }

    pub fn telnet_header(peer: String, port: u16, addresses: Vec<IpAddr>) -> Self {
        Self {
            peer,
            port,
            addresses,
            source: DiscoverySource::TelnetHeader,
        }
    }
}

impl SyncEvent {
    pub fn app_instance_id(&self) -> &str {
        match self {
            Self::RefreshSyncInfo {
                app_instance_id, ..
            } => app_instance_id,
            _ => {
                &self
                    .sync_runtime_info()
                    .expect("non-RefreshSyncInfo events carry SyncRuntimeInfo")
                    .app_instance_id
            }
        }
    }

    pub fn sync_runtime_info(&self) -> Option<&SyncRuntimeInfo> {
        match self {
            Self::Resolve {
                sync_runtime_info, ..
            }
            | Self::ForceResolve {
                sync_runtime_info, ..
            }
            | Self::UpdateAllowSend {
                sync_runtime_info, ..
            }
            | Self::UpdateAllowReceive {
                sync_runtime_info, ..
            }
            | Self::UpdateNoteName {
                sync_runtime_info, ..
            }
            | Self::NotifyExit {
                sync_runtime_info, ..
            }
            | Self::MarkExit {
                sync_runtime_info, ..
            }
            | Self::RemoveDevice { sync_runtime_info } => Some(sync_runtime_info),
            Self::RefreshSyncInfo { .. } => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Resolve { .. } => "Resolve",
            Self::ForceResolve { .. } => "ForceResolve",
            Self::UpdateAllowSend { .. } => "UpdateAllowSend",
            Self::UpdateAllowReceive { .. } => "UpdateAllowReceive",
            Self::UpdateNoteName { .. } => "UpdateNoteName",
            Self::NotifyExit { .. } => "NotifyExit",
            Self::MarkExit { .. } => "MarkExit",
            Self::RefreshSyncInfo { .. } => "RefreshSyncInfo",
            Self::RemoveDevice { .. } => "RemoveDevice",
        }
    }
}

/// How the resolver reports back to the handler that asked.
///
/// Kotlin's `onComplete` runs in the resolver's `finally`; here it is a oneshot sender that
/// carries the resulting `connect_state` when the resolver finishes a pass, or drops without
/// sending when the event is skipped (deleted device), fails with an error, or is cancelled.
#[derive(Debug)]
pub struct ResolveCallback {
    version_relation: Arc<watch::Sender<VersionRelation>>,
    /// Set for the polling callback only: a manual resolve never moves the backoff.
    poll_failure: Option<Arc<SyncPollingManager>>,
    /// Set for `fast_reconnect` only: schedules the first short retry step while preserving
    /// any earlier poll deadline when `ForceResolve` still ends in `DISCONNECTED`.
    reconnect_failure: Option<Arc<SyncPollingManager>>,
    on_complete: std::sync::Mutex<Option<oneshot::Sender<i32>>>,
}

impl ResolveCallback {
    pub fn new(
        version_relation: Arc<watch::Sender<VersionRelation>>,
        poll_failure: Option<Arc<SyncPollingManager>>,
        on_complete: Option<oneshot::Sender<i32>>,
    ) -> Self {
        Self {
            version_relation,
            poll_failure,
            reconnect_failure: None,
            on_complete: std::sync::Mutex::new(on_complete),
        }
    }

    pub fn with_reconnect_failure(mut self, polling: Arc<SyncPollingManager>) -> Self {
        self.reconnect_failure = Some(polling);
        self
    }

    pub fn complete(&self, final_state: i32) {
        if let Some(tx) = self
            .on_complete
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(final_state);
        }
    }

    pub fn update_version_relation(&self, relation: VersionRelation) {
        self.version_relation.send_if_modified(|current| {
            let changed = *current != relation;
            *current = relation;
            changed
        });
    }

    pub fn mark_poll_failure(&self) {
        if let Some(polling) = &self.poll_failure {
            polling.fail();
        }
    }

    pub fn mark_reconnect_failure(&self) {
        if let Some(polling) = &self.reconnect_failure {
            polling.fail_preserving_earlier_deadline();
        }
    }
}
