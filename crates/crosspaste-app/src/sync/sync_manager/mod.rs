//! Port of Kotlin `GeneralSyncManager` (with its `SyncManager` and `SyncRoutingApi`
//! interfaces, which have no other desktop implementation): keeps one [`SyncHandler`] per
//! known device, following the stored device list, and feeds their events to the
//! [`SyncResolver`].
//!
//! Not ported yet: the unverified-device and pairing-credential state for the UI, and
//! `refresh`.

mod devices;
mod lifecycle;
mod policy;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::sync::SyncInfo;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::device::{is_self_runtime_info, is_self_sync_info};
use crate::net::mdns::DiscoveryTarget;
use crate::ports::SyncPeerCatalog;
use crate::sync::sync_event::{DiscoveryHint, SyncEvent};
use crate::sync::sync_handler::{EventSender, SyncHandler};
use crate::sync::sync_resolver::SyncResolver;

const DISCOVERY_QUEUE_CAPACITY: usize = 32;

/// Outcome of inserting or replacing an unpaired device's `SyncInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertUnpairedOutcome {
    /// Device was not stored locally and has been inserted as `UNVERIFIED`.
    Inserted,
    /// Device existed locally in `UNVERIFIED` state and its endpoint was replaced with the new info.
    UpdatedUnverified,
    /// Device is already paired locally; its stored endpoint was intentionally left untouched.
    AlreadyPaired,
    /// Write was skipped (e.g. device removal in progress or database error).
    Skipped,
}

pub struct SyncManager {
    sync_resolver: Arc<SyncResolver>,
    sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    real_time_sync_runtime_infos: watch::Sender<Vec<SyncRuntimeInfo>>,
    ignore_verify_set: watch::Sender<HashSet<String>>,
    internal_sync_handlers: Mutex<HashMap<String, Arc<SyncHandler>>>,
    event_sender: EventSender,
    /// Taken by `start`, which runs the event loop on it.
    event_receiver: Mutex<Option<mpsc::UnboundedReceiver<SyncEvent>>>,
    discovery_sender: mpsc::Sender<DiscoveryHint>,
    discovery_receiver: Mutex<Option<mpsc::Receiver<DiscoveryHint>>>,
    started: AtomicBool,
    /// Devices with a removal in flight, from the remove request until the device list
    /// drops the row. Removal tells the peer over the network before deleting, so an
    /// automatic write started in that window (an inbound heartbeat's `SyncInfo`) would
    /// otherwise land after the delete and bring the device back. Writes hold this lock, so
    /// checking the marker and writing are atomic with respect to marking.
    removing_devices: Arc<Mutex<HashSet<String>>>,
    /// The event loop and the device-list watcher. This lock also serializes `start` and `stop`.
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl SyncManager {
    pub fn new(
        sync_resolver: Arc<SyncResolver>,
        sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    ) -> Self {
        let (event_sender, event_receiver) = mpsc::unbounded_channel();
        let (discovery_sender, discovery_receiver) = mpsc::channel(DISCOVERY_QUEUE_CAPACITY);
        Self {
            sync_resolver,
            sync_runtime_info_dao,
            real_time_sync_runtime_infos: watch::Sender::new(Vec::new()),
            ignore_verify_set: watch::Sender::new(HashSet::new()),
            internal_sync_handlers: Mutex::default(),
            event_sender,
            event_receiver: Mutex::new(Some(event_receiver)),
            discovery_sender,
            discovery_receiver: Mutex::new(Some(discovery_receiver)),
            started: AtomicBool::new(false),
            removing_devices: Arc::new(Mutex::default()),
            tasks: Mutex::default(),
        }
    }

    pub fn local_app_instance_id(&self) -> &str {
        self.sync_resolver.local_app_instance_id()
    }

    pub fn local_device_id(&self) -> String {
        self.sync_resolver.local_device_id()
    }

    pub(crate) fn close_plaintext_ws(&self, app_instance_id: &str) -> bool {
        self.sync_resolver
            .ws_sessions()
            .close_plaintext_peer(app_instance_id)
    }

    fn is_self_sync_info(&self, info: &SyncInfo) -> bool {
        is_self_sync_info(self.local_app_instance_id(), &self.local_device_id(), info)
    }

    fn is_self_runtime_info(&self, info: &SyncRuntimeInfo) -> bool {
        is_self_runtime_info(self.local_app_instance_id(), &self.local_device_id(), info)
    }

    pub fn create_sync_handler(&self, sync_runtime_info: SyncRuntimeInfo) -> SyncHandler {
        SyncHandler::new(sync_runtime_info, self.event_sender.clone())
    }

    /// The known devices, as last read.
    pub fn subscribe_real_time_sync_runtime_infos(&self) -> watch::Receiver<Vec<SyncRuntimeInfo>> {
        self.real_time_sync_runtime_infos.subscribe()
    }

    pub fn current_real_time_sync_runtime_infos(&self) -> Vec<SyncRuntimeInfo> {
        self.real_time_sync_runtime_infos.borrow().clone()
    }

    /// Suppresses the automatic verification dialog for `app_instance_id` (Kotlin `ignoreVerify`).
    pub fn ignore_verify(&self, app_instance_id: &str) {
        self.ignore_verify_set.send_modify(|set| {
            set.insert(app_instance_id.to_owned());
        });
    }

    /// Re-enables the verification dialog for `app_instance_id` (Kotlin `toVerify`).
    pub fn to_verify(&self, app_instance_id: &str) {
        self.ignore_verify_set.send_modify(|set| {
            set.remove(app_instance_id);
        });
    }

    pub fn subscribe_ignore_verify(&self) -> watch::Receiver<HashSet<String>> {
        self.ignore_verify_set.subscribe()
    }

    pub fn current_ignore_verify(&self) -> HashSet<String> {
        self.ignore_verify_set.borrow().clone()
    }

    pub fn get_sync_handlers(&self) -> HashMap<String, Arc<SyncHandler>> {
        lock(&self.internal_sync_handlers).clone()
    }

    pub fn get_sync_handler(&self, app_instance_id: &str) -> Option<Arc<SyncHandler>> {
        lock(&self.internal_sync_handlers)
            .get(app_instance_id)
            .cloned()
    }

    /// Returns the most recent observed routable IPv4 socket address from an outbound heartbeat
    /// matching `(host, port)`, if any.
    pub fn observed_outbound_ip(
        &self,
        app_instance_id: &str,
        host: &str,
        port: u16,
    ) -> Option<String> {
        self.sync_resolver
            .observed_outbound_ip(app_instance_id, host, port)
    }
}

impl DiscoveryTarget for SyncManager {
    fn on_discovery_refresh(&self, info: SyncInfo, source_addresses: &[IpAddr]) {
        self.refresh_from_discovery(info, source_addresses);
    }
}

impl SyncPeerCatalog for SyncManager {
    fn non_apple_peer_ids(&self) -> HashSet<String> {
        self.get_sync_handlers()
            .into_iter()
            .filter(|(_, handler)| !handler.current_sync_runtime_info().platform.is_apple())
            .map(|(id, _)| id)
            .collect()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::net::network_interface::NetworkInterfaceService;
    use crate::net::sync_info_factory::SyncInfoFactory;
    use crate::secure::SecureStore;

    /// A manager wired as `AppModule` wires it, for the device `app_instance_id`.
    pub fn sync_manager(
        app_instance_id: &str,
        dao: Arc<SqlSyncRuntimeInfoDao>,
        secure_store: Arc<SecureStore>,
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
    ) -> Arc<SyncManager> {
        Arc::new(SyncManager::new(
            Arc::new(crate::sync::sync_resolver::test_support::sync_resolver(
                app_instance_id,
                dao.clone(),
                secure_store,
                network_interface_service,
                sync_info_factory,
            )),
            dao,
        ))
    }
}
