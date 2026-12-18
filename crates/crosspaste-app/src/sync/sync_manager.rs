//! Port of Kotlin `GeneralSyncManager` (with its `SyncManager` and `SyncRoutingApi`
//! interfaces, which have no other desktop implementation): keeps one [`SyncHandler`] per
//! known device, following the stored device list, and feeds their events to the
//! [`SyncResolver`].
//!
//! Not ported yet: the unverified-device and pairing-credential state for the UI, and
//! `refresh`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_storage::sync::{ConnectInfo, SqlSyncRuntimeInfoDao, SyncRuntimeInfo};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::device::{is_self_runtime_info, is_self_sync_info};
use crate::net::mdns::DiscoveryTarget;
use crate::net::normalize_routable_ipv4;
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::ports::SyncPeerCatalog;
use crate::sync::sync_event::{DiscoveryHint, SyncEvent};
use crate::sync::sync_handler::{EventSender, SyncHandler};
use crate::sync::sync_resolver::SyncResolver;

const DISCOVERY_QUEUE_CAPACITY: usize = 32;
const MAX_DISCOVERY_PROBES: usize = 4;
/// How long shutdown waits for every peer to be told this device is leaving.
const NOTIFY_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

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
    removing_devices: Mutex<HashSet<String>>,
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
            removing_devices: Mutex::default(),
            tasks: Mutex::default(),
        }
    }

    /// Starts resolving events and following the device list. Only the first call does
    /// anything; a stopped manager does not start again.
    pub fn start(self: &Arc<Self>) {
        let mut tasks = lock(&self.tasks);
        let Some(mut events) = lock(&self.event_receiver).take() else {
            return;
        };
        self.started.store(true, Ordering::SeqCst);
        let resolver = self.sync_resolver.clone();
        let event_loop = tokio::spawn(async move {
            // Run at most one active task per device so events for the same device execute
            // strictly in arrival (FIFO) order while different devices proceed concurrently.
            // Dropping the set aborts any events still running on shutdown.
            let mut running: JoinSet<String> = JoinSet::new();
            let mut active_by_task: HashMap<tokio::task::Id, String> = HashMap::new();
            let mut active_peers: HashSet<String> = HashSet::new();
            let mut queued: HashMap<String, VecDeque<SyncEvent>> = HashMap::new();
            loop {
                tokio::select! {
                    event = events.recv() => {
                        let Some(event) = event else { break };
                        let peer_id = event.app_instance_id().to_owned();
                        if active_peers.insert(peer_id.clone()) {
                            let resolver = resolver.clone();
                            let task_peer = peer_id.clone();
                            let handle = running.spawn(async move {
                                resolver.emit_event(event).await;
                                task_peer
                            });
                            active_by_task.insert(handle.id(), peer_id);
                        } else {
                            queued.entry(peer_id).or_default().push_back(event);
                        }
                    }
                    Some(done) = running.join_next() => {
                        let peer_id = match done {
                            Ok(peer_id) => {
                                active_by_task.retain(|_, p| p != &peer_id);
                                peer_id
                            }
                            Err(err) => {
                                let Some(peer_id) = active_by_task.remove(&err.id()) else {
                                    continue;
                                };
                                peer_id
                            }
                        };
                        if let Some(next_event) = queued.get_mut(&peer_id).and_then(VecDeque::pop_front) {
                            if queued.get(&peer_id).is_some_and(VecDeque::is_empty) {
                                queued.remove(&peer_id);
                            }
                            let resolver = resolver.clone();
                            let task_peer = peer_id.clone();
                            let handle = running.spawn(async move {
                                resolver.emit_event(next_event).await;
                                task_peer
                            });
                            active_by_task.insert(handle.id(), peer_id);
                        } else {
                            queued.remove(&peer_id);
                            active_peers.remove(&peer_id);
                        }
                    }
                }
            }
        });
        let manager = self.clone();
        let watcher = tokio::spawn(async move { manager.collect_sync_runtime_infos().await });
        let mut hints = lock(&self.discovery_receiver).take().expect("first start");
        let resolver = self.sync_resolver.clone();
        let discovery = tokio::spawn(async move {
            // Discovery is best effort. Bound its work independently of normal resolves.
            let mut probes = JoinSet::new();
            loop {
                tokio::select! {
                    hint = hints.recv(), if probes.len() < MAX_DISCOVERY_PROBES => {
                        let Some(hint) = hint else { break };
                        let resolver = resolver.clone();
                        probes.spawn(async move { resolver.refresh_discovered_peer(hint).await });
                    }
                    Some(_) = probes.join_next() => {}
                }
            }
        });
        let sessions = self.sync_resolver.ws_sessions().clone();
        let mut session_changes = sessions.subscribe();
        let manager = self.clone();
        let sessions = tokio::spawn(async move {
            use crate::net::ws::SessionChange;
            use tokio::sync::broadcast::error::RecvError;

            loop {
                match session_changes.recv().await {
                    Ok(SessionChange::Opened(peer)) => {
                        if let Some(handler) = manager.get_sync_handler(&peer) {
                            handler.fast_reconnect();
                        }
                    }
                    Ok(SessionChange::Closed(peer)) => {
                        if let Some(handler) = manager.get_sync_handler(&peer) {
                            handler.force_resolve();
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        for (peer, handler) in manager.get_sync_handlers() {
                            if sessions.is_connected(&peer) {
                                handler.fast_reconnect();
                            } else {
                                handler.force_resolve();
                            }
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        tasks.extend([event_loop, watcher, discovery, sessions]);
        if let Some(mut notices) = self.sync_resolver.ws_sessions().take_notices() {
            let manager = self.clone();
            tasks.push(tokio::spawn(async move {
                use crate::net::ws::PeerNotice;

                while let Some(notice) = notices.recv().await {
                    match notice {
                        PeerNotice::Exit { peer, session_id } => {
                            manager.mark_exit_for_session(&peer, Some(session_id));
                        }
                        PeerNotice::Remove(peer) => manager.remove_sync_handler(&peer),
                    }
                }
            }));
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

    /// Queue a discovery hint. Telnet supplies the request IP and Bonjour supplies resolved
    /// addresses, so the untrusted payload cannot nominate unrelated hosts for probing.
    pub fn refresh_from_discovery(&self, info: SyncInfo, source_addresses: &[IpAddr]) {
        let Ok(port) = u16::try_from(info.endpoint_info.port) else {
            return;
        };
        if port == 0
            || info.app_info.app_instance_id.is_empty()
            || self.is_self_sync_info(&info)
            || !self.started.load(Ordering::SeqCst)
        {
            return;
        }
        if info
            .app_info
            .max_transport_version
            .is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
            && let Some(handler) = self.get_sync_handler(&info.app_info.app_instance_id)
        {
            let newly_noted = self
                .sync_resolver
                .note_peer_v4_capable(&info.app_info.app_instance_id);
            if newly_noted
                && self
                    .sync_resolver
                    .needs_v4_bootstrap(&info.app_info.app_instance_id)
            {
                handler.fast_reconnect();
            }
        }
        let mut seen = HashSet::new();
        let addresses = info
            .endpoint_info
            .host_info_list
            .iter()
            .filter_map(|host| host.host_address.parse::<IpAddr>().ok())
            .filter(|address| {
                source_addresses.contains(address)
                    && !address.is_unspecified()
                    && !address.is_multicast()
                    && seen.insert(*address)
            })
            .take(HostInfo::MAX_RECENT)
            .collect::<Vec<_>>();
        if !addresses.is_empty() {
            let _ = self.discovery_sender.try_send(DiscoveryHint {
                peer: info.app_info.app_instance_id,
                port,
                addresses,
            });
        }
    }

    /// Tells every connected peer this device is leaving, waiting up to five seconds in all,
    /// then stops every handler, told or not. Kotlin does this at the start of `stop`; here
    /// shutdown calls it first, while the WebSocket sessions are still open.
    pub async fn notify_exit(&self) {
        let handlers = self.get_sync_handlers();
        let mut notices = JoinSet::new();
        for handler in handlers.values() {
            let handler = handler.clone();
            notices.spawn(async move { handler.notify_exit().await });
        }
        if tokio::time::timeout(NOTIFY_EXIT_TIMEOUT, notices.join_all())
            .await
            .is_err()
        {
            tracing::warn!("notifyExit timed out");
        }
        for handler in handlers.values() {
            handler.cancel_scope();
        }
    }

    /// Stops the event loop, the device-list watcher, and every handler.
    pub fn stop(&self) {
        self.sync_resolver.cancel_all_ws_fallbacks();
        let mut tasks = lock(&self.tasks);
        if !self.started.swap(false, Ordering::SeqCst) {
            return;
        }
        for task in tasks.drain(..) {
            task.abort();
        }
        for (_, handler) in lock(&self.internal_sync_handlers).drain() {
            handler.cancel_scope();
        }
    }

    /// Kotlin's collector of `getAllSyncRuntimeInfosFlow`: re-reads the device list on every
    /// change and keeps one handler per device.
    async fn collect_sync_runtime_infos(&self) {
        // Subscribed before the first read, so no write between the two is missed
        let mut changes = self.sync_runtime_info_dao.subscribe();
        loop {
            match self.sync_runtime_info_dao.get_all_sync_runtime_infos() {
                Ok(list) => {
                    let mut peers = Vec::with_capacity(list.len());
                    for info in list {
                        if self.is_self_runtime_info(&info) {
                            tracing::warn!(
                                peer = %info.app_instance_id,
                                device_id = %info.device_id,
                                "Removing stale self-device row from SyncRuntimeInfoEntity"
                            );
                            self.sync_resolver
                                .ws_sessions()
                                .close_peer(&info.app_instance_id);
                            if let Err(e) =
                                self.sync_resolver.revoke_peer_key(&info.app_instance_id)
                            {
                                tracing::error!(
                                    peer = %info.app_instance_id,
                                    "failed to revoke stale self-device trust key: {e}"
                                );
                                continue;
                            }
                            if let Err(e) = self
                                .sync_runtime_info_dao
                                .delete_sync_runtime_info(&info.app_instance_id)
                            {
                                tracing::error!(
                                    peer = %info.app_instance_id,
                                    "failed to remove stale self-device row: {e}"
                                );
                            }
                        } else {
                            peers.push(info);
                        }
                    }
                    self.apply_sync_runtime_infos(peers);
                }
                Err(e) => tracing::error!("failed to read the devices: {e}"),
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    fn apply_sync_runtime_infos(&self, list: Vec<SyncRuntimeInfo>) {
        let list: Vec<SyncRuntimeInfo> = list
            .into_iter()
            .filter(|info| !self.is_self_runtime_info(info))
            .collect();
        let current: HashSet<String> = list
            .iter()
            .map(|info| info.app_instance_id.clone())
            .collect();
        let mut handlers = lock(&self.internal_sync_handlers);
        // A watcher refresh can reach this lock after `stop` has drained the handlers.
        if !self.started.load(Ordering::SeqCst) {
            return;
        }
        handlers.retain(|app_instance_id, handler| {
            let keep = current.contains(app_instance_id);
            if !keep {
                handler.cancel_scope();
                self.sync_resolver.ws_sessions().close_peer(app_instance_id);
            }
            keep
        });
        for info in &list {
            match handlers.get(&info.app_instance_id) {
                Some(handler) => handler.update_sync_runtime_info(info.clone()),
                None => {
                    let handler = self.create_sync_handler(info.clone());
                    handlers.insert(info.app_instance_id.clone(), Arc::new(handler));
                }
            }
        }
        drop(handlers);
        self.real_time_sync_runtime_infos.send_replace(list);
        // Only after publishing the list, which discovery reads to tell whether a device is
        // still paired.
        lock(&self.removing_devices).retain(|id| current.contains(id));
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

    /// Inserts a newly discovered or manually added peer's `SyncInfo`, or replaces an
    /// existing `UNVERIFIED` (not-yet-paired) record so a peer that changed port before
    /// first pairing can be recovered via manual add.
    ///
    /// Existing paired devices (any state other than `UNVERIFIED`) are never overwritten
    /// with unauthenticated payloads; they must update endpoints via the authenticated
    /// `refresh_endpoint` / heartbeat paths.
    pub async fn upsert_unpaired_sync_info(&self, sync_info: &SyncInfo) -> UpsertUnpairedOutcome {
        if self.is_self_sync_info(sync_info) {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to upsert self SyncInfo"
            );
            return UpsertUnpairedOutcome::Skipped;
        }
        let app_instance_id = &sync_info.app_info.app_instance_id;
        // Serialize with in-flight resolver passes for this peer so a stale probe finishing
        // against the old port cannot overwrite the newly committed endpoint.
        let _peer_guard = self.sync_resolver.lock_device(app_instance_id).await;
        let outcome = {
            let removing = lock(&self.removing_devices);
            if removing.contains(app_instance_id) {
                tracing::info!("Drop SyncInfo upsert for {app_instance_id}: removal in progress");
                return UpsertUnpairedOutcome::Skipped;
            }
            let is_paired = match self.sync_resolver.is_paired(app_instance_id) {
                Ok(paired) => paired,
                Err(e) => {
                    tracing::error!("failed to check pairing key for {app_instance_id}: {e}");
                    return UpsertUnpairedOutcome::Skipped;
                }
            };
            if is_paired {
                tracing::info!(
                    "Skip unauthenticated SyncInfo overwrite for paired device {app_instance_id}"
                );
                return UpsertUnpairedOutcome::AlreadyPaired;
            }
            match self
                .sync_runtime_info_dao
                .replace_unpaired_sync_info(sync_info)
            {
                Ok(true) => UpsertUnpairedOutcome::UpdatedUnverified,
                Ok(false) => UpsertUnpairedOutcome::Inserted,
                Err(e) => {
                    tracing::error!(
                        "failed to upsert unpaired sync info of {app_instance_id}: {e}"
                    );
                    UpsertUnpairedOutcome::Skipped
                }
            }
        };
        drop(_peer_guard);

        if outcome == UpsertUnpairedOutcome::UpdatedUnverified
            && let Some(handler) = self.get_sync_handler(app_instance_id)
        {
            if let Ok(Some(fresh)) = self
                .sync_runtime_info_dao
                .get_sync_runtime_info(app_instance_id)
            {
                handler.update_sync_runtime_info(fresh);
            }
            handler.fast_reconnect();
        }
        outcome
    }

    /// Forces an immediate sync resolve for `ids` (or all known handlers when `ids` is empty)
    /// and waits for all resolves to finish (Kotlin `SyncManager.refresh`).
    pub async fn refresh(&self, ids: &[String]) {
        let handlers: Vec<Arc<SyncHandler>> = if ids.is_empty() {
            self.get_sync_handlers().into_values().collect()
        } else {
            let map = self.get_sync_handlers();
            ids.iter().filter_map(|id| map.get(id).cloned()).collect()
        };
        let mut set = JoinSet::new();
        for handler in handlers {
            set.spawn(async move {
                let _ = handler.refresh_resolve().await;
            });
        }
        while set.join_next().await.is_some() {}
    }

    /// Refreshes a single device and reports whether the resolve completed in a
    /// non-disconnected state (returns `false` when the handler is missing, the resolve
    /// was skipped/errored/cancelled, or the peer remained `DISCONNECTED`).
    pub async fn refresh_one(&self, app_instance_id: &str) -> bool {
        let Some(handler) = self.get_sync_handler(app_instance_id) else {
            return false;
        };
        let Some(final_state) = handler.refresh_resolve().await else {
            return false;
        };
        final_state != crosspaste_storage::sync::sync_state::DISCONNECTED
    }

    /// Resets polling backoff and triggers immediate reconnect for every disconnected paired peer
    /// when the host OS reports a network path change (e.g. Wi-Fi switch or VPN reconnect).
    pub fn fast_reconnect_disconnected(&self) {
        if !self.started.load(Ordering::SeqCst) {
            return;
        }
        for handler in self.get_sync_handlers().values() {
            let state = handler.current_sync_runtime_info().connect_state;
            if state == crosspaste_storage::sync::sync_state::DISCONNECTED {
                handler.fast_reconnect();
            }
        }
    }

    /// Recovers all paired peers after the host machine wakes from sleep: immediately probes
    /// existing WebSocket sessions (so half-open connections close promptly and trigger
    /// `SessionChange::Closed` -> reconnect while live sessions stay intact), resets polling
    /// backoff, and triggers an immediate resolve pass for non-WebSocket / disconnected peers.
    pub fn recover_after_wake(&self) {
        if !self.started.load(Ordering::SeqCst) {
            return;
        }
        self.sync_resolver.ws_sessions().probe_all();
        for handler in self.get_sync_handlers().values() {
            let state = handler.current_sync_runtime_info().connect_state;
            if state != crosspaste_storage::sync::sync_state::UNVERIFIED {
                handler.fast_reconnect();
            }
        }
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

    /// The peer said it is going offline (e.g. via HTTP `/sync/notifyExit`). Captures any
    /// currently active WS session ID at arrival time so a queued notice cannot poison a newer
    /// reconnect session.
    pub fn mark_exit(&self, app_instance_id: &str) {
        let session_id = self
            .sync_resolver
            .ws_sessions()
            .current_session_id(app_instance_id);
        self.mark_exit_for_session(app_instance_id, session_id);
    }

    fn mark_exit_for_session(&self, app_instance_id: &str, ws_session_id: Option<u64>) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            handler.mark_exit(ws_session_id);
        }
    }

    /// Forgets a device, telling it first: asked by the user, or by the peer itself.
    pub fn remove_sync_handler(&self, app_instance_id: &str) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            lock(&self.removing_devices).insert(app_instance_id.to_owned());
            handler.remove_device();
        }
    }

    pub fn update_allow_send(&self, app_instance_id: &str, allow_send: bool) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            handler.update_allow_send(allow_send);
        }
    }

    pub fn update_allow_receive(&self, app_instance_id: &str, allow_receive: bool) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            handler.update_allow_receive(allow_receive);
        }
    }

    pub fn update_note_name(&self, app_instance_id: &str, note_name: String) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            handler.update_note_name(note_name);
        }
    }

    /// Persists an updated `SyncInfo` (merging candidate hosts without forcing `CONNECTED`)
    /// and immediately triggers `fast_reconnect()` if the peer already has a `DISCONNECTED`
    /// handler (Kotlin `GeneralSyncManager.updateSyncInfoAndReconnect`, used by Add Device).
    pub fn update_sync_info_and_reconnect(&self, sync_info: &SyncInfo) {
        if self.is_self_sync_info(sync_info) {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to update self SyncInfo"
            );
            return;
        }
        let app_instance_id = &sync_info.app_info.app_instance_id;
        let written = {
            let removing = lock(&self.removing_devices);
            if removing.contains(app_instance_id) {
                tracing::info!("Drop SyncInfo write for {app_instance_id}: removal in progress");
                false
            } else {
                match self
                    .sync_runtime_info_dao
                    .insert_or_update_sync_info(sync_info, None)
                {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::error!("failed to save the sync info of {app_instance_id}: {e}");
                        false
                    }
                }
            }
        };
        if written
            && let Some(handler) = self.get_sync_handler(app_instance_id)
            && handler.current_sync_runtime_info().connect_state
                == crosspaste_storage::sync::sync_state::DISCONNECTED
        {
            handler.fast_reconnect();
        }
    }

    /// Records a trusted peer's `SyncInfo`. With the `host` it reached us at, the peer is
    /// marked connected on its own address in that subnet. When `observed_remote_address` is a
    /// routable non-loopback IPv4 address (e.g. across a VPN/Tailscale link), it is recorded as
    /// a `/32` candidate host without forcing `CONNECTED`, and triggers `fast_reconnect()` if a
    /// `DISCONNECTED` peer just learned a new candidate address.
    ///
    /// Port of Kotlin `GeneralSyncManager.trustSyncInfo` (#5350).
    pub fn trust_sync_info(
        &self,
        sync_info: &SyncInfo,
        host: Option<&str>,
        observed_remote_address: Option<&str>,
    ) {
        if self.is_self_sync_info(sync_info) {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to trust self SyncInfo"
            );
            return;
        }
        let connect_info = host.and_then(|host| {
            sync_info
                .endpoint_info
                .host_info_list
                .iter()
                .find(|host_info| host_info.filter(host))
                .map(|host_info| ConnectInfo {
                    network_prefix_length: host_info.network_prefix_length,
                    host_address: host_info.host_address.clone(),
                })
        });
        let normalized_remote = normalize_routable_ipv4(observed_remote_address);
        let effective_sync_info = if let Some(ref remote) = normalized_remote
            && !sync_info.endpoint_info.platform.is_extension()
            && sync_info.endpoint_info.port > 0
            && !sync_info
                .endpoint_info
                .host_info_list
                .iter()
                .any(|h| h.host_address == *remote)
        {
            let observed_host = HostInfo {
                network_prefix_length: 32,
                host_address: remote.clone(),
                last_seen: 0,
            };
            let mut merged_hosts =
                Vec::with_capacity(sync_info.endpoint_info.host_info_list.len() + 1);
            if connect_info.is_none() {
                merged_hosts.push(observed_host);
                merged_hosts.extend(sync_info.endpoint_info.host_info_list.iter().cloned());
            } else {
                merged_hosts.extend(sync_info.endpoint_info.host_info_list.iter().cloned());
                merged_hosts.push(observed_host);
            }
            let mut copy = sync_info.clone();
            copy.endpoint_info.host_info_list = merged_hosts;
            std::borrow::Cow::Owned(copy)
        } else {
            std::borrow::Cow::Borrowed(sync_info)
        };

        let app_instance_id = &effective_sync_info.app_info.app_instance_id;
        let existing_handler = self.get_sync_handler(app_instance_id);
        let should_fast_reconnect = existing_handler.as_ref().is_some_and(|handler| {
            let current = handler.current_sync_runtime_info();
            current.connect_state == crosspaste_storage::sync::sync_state::DISCONNECTED
                && connect_info.is_none()
                && normalized_remote.as_ref().is_some_and(|remote| {
                    effective_sync_info
                        .endpoint_info
                        .host_info_list
                        .iter()
                        .any(|h| h.host_address == *remote)
                        && !current
                            .host_info_list
                            .iter()
                            .any(|h| h.host_address == *remote)
                })
        });

        let written = {
            let removing = lock(&self.removing_devices);
            if removing.contains(app_instance_id) {
                tracing::info!("Drop SyncInfo write for {app_instance_id}: removal in progress");
                return;
            }
            match self
                .sync_runtime_info_dao
                .insert_or_update_sync_info(&effective_sync_info, connect_info.as_ref())
            {
                Ok(()) => true,
                Err(e) => {
                    tracing::error!(
                        "failed to save the sync info of {}: {e}",
                        effective_sync_info.app_info.app_instance_id
                    );
                    false
                }
            }
        };
        let v4_capable = effective_sync_info
            .app_info
            .max_transport_version
            .is_some_and(|v| v >= MAX_TRANSPORT_VERSION);
        let newly_noted_v4 = v4_capable && self.sync_resolver.note_peer_v4_capable(app_instance_id);
        if written
            && let Some(handler) = existing_handler
            && (should_fast_reconnect
                || (newly_noted_v4 && self.sync_resolver.needs_v4_bootstrap(app_instance_id)))
        {
            handler.fast_reconnect();
        }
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

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::{EndpointInfo, HostInfo};
    use crosspaste_storage::sync::sync_state;

    use super::*;
    use crate::sync::test_support::{Device, LOOPBACK, host, wait_until};

    fn host_at(address: &str, prefix: i16) -> HostInfo {
        HostInfo {
            network_prefix_length: prefix,
            host_address: address.into(),
            last_seen: 0,
        }
    }

    fn sync_info(app_instance_id: &str, hosts: Vec<HostInfo>) -> SyncInfo {
        SyncInfo {
            app_info: AppInfo {
                app_instance_id: app_instance_id.into(),
                app_version: "1.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: "device".into(),
                device_name: "Phone".into(),
                platform: crate::platform_utils::platform().clone(),
                host_info_list: hosts,
                port: 13129,
            },
        }
    }

    #[test]
    fn trusting_marks_the_peer_connected_on_the_dialed_subnet() {
        let desktop = Device::new("desktop");
        let manager = desktop.sync_manager();
        let peer = sync_info(
            "phone",
            vec![host_at("10.0.0.7", 8), host_at("192.168.1.20", 24)],
        );

        manager.trust_sync_info(&peer, Some("192.168.1.5"), None);
        let stored = desktop.stored("phone");
        assert_eq!(stored.connect_host_address.as_deref(), Some("192.168.1.20"));
        assert_eq!(stored.connect_network_prefix_length, Some(24));
        assert_eq!(stored.connect_state, sync_state::CONNECTED);

        // No host: the addresses are saved, the connect state is not touched.
        let other = sync_info("tablet", vec![host_at("192.168.1.30", 24)]);
        manager.trust_sync_info(&other, None, None);
        let stored = desktop.stored("tablet");
        assert_eq!(stored.connect_host_address, None);
        assert_eq!(stored.host_info_list.len(), 1);
    }

    #[tokio::test]
    async fn upsert_unpaired_sync_info_replaces_unverified_but_protects_paired_endpoint() {
        let desktop = Device::new("desktop");
        let manager = desktop.sync_manager();

        // 1. Brand new peer -> Inserted
        let original = sync_info("phone", vec![host_at("192.168.1.20", 24)]);
        assert_eq!(
            manager.upsert_unpaired_sync_info(&original).await,
            UpsertUnpairedOutcome::Inserted
        );
        assert_eq!(desktop.stored("phone").port, 13129);

        // Customize local settings (note name, allow_send, allow_receive) and cached host
        // before the unpaired peer changes port.
        let mut customized = desktop.stored("phone");
        customized.note_name = Some("Work Phone".into());
        customized.allow_send = false;
        customized.allow_receive = false;
        customized.connect_host_address = Some("192.168.1.20".into());
        customized.connect_network_prefix_length = Some(24);
        desktop.dao.update_note_name(&customized).unwrap();
        desktop.dao.update_allow_send(&customized).unwrap();
        desktop.dao.update_allow_receive(&customized).unwrap();
        desktop.dao.update_connect_info(&customized).unwrap();

        // 2. Peer is still unpaired and changes port -> UpdatedUnverified replaces endpoint
        // in place while preserving note_name, allow_send, and allow_receive.
        let mut rotated = sync_info("phone", vec![host_at("192.168.1.25", 24)]);
        rotated.endpoint_info.port = 14444;
        assert_eq!(
            manager.upsert_unpaired_sync_info(&rotated).await,
            UpsertUnpairedOutcome::UpdatedUnverified
        );
        let stored = desktop.stored("phone");
        assert_eq!(stored.port, 14444);
        assert_eq!(stored.host_info_list.len(), 1);
        assert_eq!(stored.host_info_list[0].host_address, "192.168.1.25");
        assert_eq!(stored.connect_host_address, None);
        assert_eq!(stored.connect_network_prefix_length, None);
        assert_eq!(stored.note_name.as_deref(), Some("Work Phone"));
        assert!(!stored.allow_send);
        assert!(!stored.allow_receive);

        // 3. Once paired (trusted key stored), an unauthenticated payload must NOT overwrite its endpoint
        let tablet = Device::new("tablet");
        desktop.pair(&tablet);
        let paired_peer = sync_info("tablet", vec![host_at("192.168.1.30", 24)]);
        manager.trust_sync_info(&paired_peer, Some("192.168.1.5"), None);
        let mut spoofed = sync_info("tablet", vec![host_at("10.99.99.99", 8)]);
        spoofed.endpoint_info.port = 55555;
        assert_eq!(
            manager.upsert_unpaired_sync_info(&spoofed).await,
            UpsertUnpairedOutcome::AlreadyPaired
        );
        let stored_tablet = desktop.stored("tablet");
        assert_eq!(stored_tablet.port, 13129);
        assert_eq!(stored_tablet.host_info_list.len(), 1);
        assert_eq!(stored_tablet.host_info_list[0].host_address, "192.168.1.30");
    }

    #[tokio::test]
    async fn refresh_one_returns_true_for_reachable_peer_and_false_for_unreachable() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        desktop.know_as(
            "ghost",
            1,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| {
            manager.get_sync_handler("phone").is_some()
                && manager.get_sync_handler("ghost").is_some()
        })
        .await;

        assert!(
            manager.refresh_one("phone").await,
            "refresh_one must return true when the peer is reachable and connects"
        );
        assert_eq!(desktop.state_of("phone"), sync_state::CONNECTED);

        assert!(
            !manager.refresh_one("ghost").await,
            "refresh_one must return false when the peer remains unreachable/DISCONNECTED"
        );
        assert!(!manager.refresh_one("nonexistent").await);

        manager.stop();
    }

    #[tokio::test]
    async fn unverified_peer_port_change_re_probes_immediately_and_recovers_to_unverified() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        // Intentionally NOT paired: phone is listening on a fresh port while desktop still
        // holds a stale UNVERIFIED record pointing at a dead port.
        let served = phone.serve().await;
        desktop.know(
            &phone,
            1,
            vec![host(LOOPBACK, 1)],
            sync_state::UNVERIFIED,
            Some(LOOPBACK),
        );
        let mut customized = desktop.stored("phone");
        customized.note_name = Some("New Phone".into());
        customized.allow_send = false;
        desktop.dao.update_note_name(&customized).unwrap();
        desktop.dao.update_allow_send(&customized).unwrap();

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler("phone").is_some()).await;

        let mut updated_info = sync_info("phone", vec![host(LOOPBACK, 1)]);
        updated_info.endpoint_info.port = i32::from(served.port);
        assert_eq!(
            manager.upsert_unpaired_sync_info(&updated_info).await,
            UpsertUnpairedOutcome::UpdatedUnverified
        );

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            let stored = desktop.stored("phone");
            if stored.connect_state == sync_state::UNVERIFIED
                && stored.port == i32::from(served.port)
                && stored.connect_host_address.as_deref() == Some(LOOPBACK)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let stored = desktop.stored("phone");
        assert_eq!(
            stored.connect_state,
            sync_state::UNVERIFIED,
            "stored={stored:?}"
        );
        assert_eq!(stored.port, i32::from(served.port));
        assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
        assert_eq!(stored.note_name.as_deref(), Some("New Phone"));
        assert!(!stored.allow_send);
        manager.stop();
    }

    #[tokio::test]
    async fn handlers_follow_the_stored_devices() {
        let desktop = Device::new("desktop");
        desktop.know_as("phone", 1, Vec::new(), sync_state::UNVERIFIED, None);
        let manager = desktop.sync_manager();
        let mut devices = manager.subscribe_real_time_sync_runtime_infos();
        manager.start();
        manager.start();

        wait_until(|| manager.get_sync_handler("phone").is_some()).await;
        devices
            .wait_for(|devices| devices.len() == 1)
            .await
            .unwrap();

        desktop.know_as("tablet", 1, Vec::new(), sync_state::UNVERIFIED, None);
        wait_until(|| manager.get_sync_handlers().len() == 2).await;

        // A changed record reaches the existing handler
        let phone = manager.get_sync_handler("phone").unwrap();
        let renamed = SyncRuntimeInfo {
            note_name: Some("Mine".into()),
            ..desktop.stored("phone")
        };
        desktop.dao.update_note_name(&renamed).unwrap();
        wait_until(|| phone.current_sync_runtime_info().note_name.is_some()).await;

        desktop.dao.delete_sync_runtime_info("phone").unwrap();
        wait_until(|| manager.get_sync_handler("phone").is_none()).await;
        assert!(manager.get_sync_handler("tablet").is_some());

        manager.stop();
        assert!(manager.get_sync_handlers().is_empty());

        // A refresh already in flight can reach the handler table after stop has drained it.
        manager.apply_sync_runtime_infos(vec![desktop.stored("tablet")]);
        assert!(manager.get_sync_handlers().is_empty());

        manager.start();
        assert!(!manager.started.load(Ordering::SeqCst));
    }

    /// End to end: a started manager connects a paired peer it knows as disconnected, and the
    /// heartbeat tells the peer where this device is.
    #[tokio::test]
    async fn a_started_manager_connects_a_paired_peer() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| desktop.state_of("phone") == sync_state::CONNECTED).await;
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
        let handler = manager.get_sync_handler("phone").unwrap();
        assert_eq!(
            handler.get_connect_host_address().await.as_deref(),
            Some(LOOPBACK)
        );

        // The peer learned this device's address from the heartbeat
        assert_eq!(phone.state_of("desktop"), sync_state::CONNECTED);
        assert_eq!(
            phone.stored("desktop").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
        manager.stop();
    }

    mod lifecycle {
        use std::time::Duration;

        use axum::Router;
        use axum::http::StatusCode;
        use crosspaste_core::dto::sync::{
            AuthenticatedControlRequest, ControlChallenge, ControlOperation,
        };

        use super::*;
        use crate::net::HostAndPort;
        use crate::net::client_api::sync::SyncClientApi;
        use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
        use crate::sync::sync_device_manager::test_support::recording_peer;
        use crate::sync::test_support::{REFUSING, Served, closed_port};

        /// `local` serving its routes with a started manager that knows `peer`, which it
        /// cannot reach.
        async fn serving(local: &Device, peer: &Device) -> (Arc<SyncManager>, Served) {
            local.pair(peer);
            local.know(
                peer,
                closed_port().await,
                Vec::new(),
                sync_state::DISCONNECTED,
                Some(REFUSING),
            );
            let manager = local.sync_manager();
            let served = local.serve_routes(manager.clone(), Router::new()).await;
            manager.start();
            wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
            (manager, served)
        }

        fn client(device: &Device) -> PasteClient {
            PasteClient::new(device.id().to_owned(), device.secure_store.clone())
        }

        fn known(device: &Device, peer: &str) -> bool {
            device.dao.get_sync_runtime_info(peer).unwrap().is_some()
        }

        #[tokio::test]
        async fn an_authenticated_removal_notice_makes_the_peer_forget_this_device() {
            let local = Device::new("local");
            let peer = Device::new("peer");
            let (manager, served) = serving(&local, &peer).await;

            SyncClientApi::new(Arc::new(client(&peer)))
                .notify_remove(local.id(), &HostAndPort::new(LOOPBACK, served.port))
                .await
                .unwrap();

            wait_until(|| !known(&local, peer.id())).await;
            assert!(!local.trusts(peer.id()));
            manager.stop();
        }

        #[tokio::test]
        async fn an_authenticated_exit_notice_disconnects_the_peer() {
            let local = Device::new("local");
            let peer = Device::new("peer");
            local.pair(&peer);
            // The peer answers heartbeats until it exits.
            let peer_served = peer.serve().await;
            local.know(
                &peer,
                peer_served.port,
                vec![host(LOOPBACK, 1)],
                sync_state::CONNECTED,
                Some(LOOPBACK),
            );
            let manager = local.sync_manager();
            let served = local.serve_routes(manager.clone(), Router::new()).await;
            manager.start();
            // The first heartbeat tells the peer this device's address: the pass is done.
            wait_until(|| known(&peer, local.id())).await;
            assert_eq!(local.state_of(peer.id()), sync_state::CONNECTED);
            drop(peer_served);

            SyncClientApi::new(Arc::new(client(&peer)))
                .notify_exit(local.id(), &HostAndPort::new(LOOPBACK, served.port))
                .await
                .unwrap();

            wait_until(|| local.state_of(peer.id()) == sync_state::DISCONNECTED).await;
            assert!(local.trusts(peer.id()));
            manager.stop();
        }

        #[tokio::test]
        async fn unauthenticated_replayed_or_mismatched_notices_change_nothing() {
            let local = Device::new("local");
            let peer = Device::new("peer");
            let (manager, served) = serving(&local, &peer).await;
            let client = client(&peer);
            let local_id = local.id();
            let url = |path: &str| HostAndPort::new(LOOPBACK, served.port).url(path);
            let challenge = || async {
                let target = Target {
                    app_instance_id: local_id,
                    secure: false,
                };
                let response = client
                    .get(
                        Some(target),
                        &url("sync/control/challenge"),
                        DEFAULT_TIMEOUT,
                    )
                    .await
                    .unwrap();
                serde_json::from_slice::<ControlChallenge>(&response.body).unwrap()
            };
            let send = |request: AuthenticatedControlRequest, path: &'static str, secure| {
                let client = &client;
                let url = url(path);
                async move {
                    let target = Target {
                        app_instance_id: local_id,
                        secure,
                    };
                    client
                        .post(&request, Some(target), &url, DEFAULT_TIMEOUT)
                        .await
                        .unwrap()
                }
            };
            // As in Kotlin, every rejection is `DECRYPT_FAIL`.
            let assert_rejected = |response: crate::net::paste_client::PasteResponse| {
                assert_eq!(response.status, StatusCode::BAD_REQUEST);
                let fail: crosspaste_core::net::fail::FailResponse =
                    serde_json::from_slice(&response.body).unwrap();
                assert_eq!(
                    fail.error_code,
                    crosspaste_core::exception::StandardErrorCode::DECRYPT_FAIL.code()
                );
            };
            let request = |challenge: ControlChallenge, operation| AuthenticatedControlRequest {
                challenge_id: challenge.id,
                challenge_nonce: challenge.nonce,
                target_app_instance_id: local_id.to_owned(),
                operation,
            };

            // The legacy notice is acknowledged and ignored.
            let legacy = client
                .get(None, &url("sync/notifyRemove"), DEFAULT_TIMEOUT)
                .await
                .unwrap();
            assert_eq!(legacy.status, StatusCode::OK);
            // Not encrypted.
            let plain = request(challenge().await, ControlOperation::NotifyRemove);
            assert_rejected(send(plain, "sync/control/notifyRemove", false).await);
            // Another operation than the route's.
            let exit = request(challenge().await, ControlOperation::NotifyExit);
            assert_rejected(send(exit, "sync/control/notifyRemove", true).await);
            // Another target.
            let mut other = request(challenge().await, ControlOperation::NotifyRemove);
            other.target_app_instance_id = "someone-else".into();
            assert_rejected(send(other, "sync/control/notifyRemove", true).await);

            // A replay. The first notice is an exit, so the device is still there to check.
            let exit = request(challenge().await, ControlOperation::NotifyExit);
            assert_eq!(
                send(exit.clone(), "sync/control/notifyExit", true)
                    .await
                    .status,
                StatusCode::OK
            );
            assert_rejected(send(exit.clone(), "sync/control/notifyExit", true).await);
            let replayed = AuthenticatedControlRequest {
                operation: ControlOperation::NotifyRemove,
                ..exit
            };
            assert_rejected(send(replayed, "sync/control/notifyRemove", true).await);

            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(known(&local, peer.id()));
            assert!(local.trusts(peer.id()));
            manager.stop();
        }

        #[tokio::test]
        async fn a_removal_in_flight_drops_a_racing_sync_info_write() {
            let local = Device::new("local");
            let peer = Device::new("peer");
            local.pair(&peer);
            // The peer is slow to answer the removal notice.
            let (peer_served, recorded) = recording_peer(Duration::from_millis(200)).await;
            let info = local.know(
                &peer,
                peer_served.port,
                Vec::new(),
                sync_state::DISCONNECTED,
                Some(LOOPBACK),
            );
            let manager = local.sync_manager();
            manager.start();
            wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
            let sync_info = SyncInfo {
                app_info: AppInfo {
                    app_instance_id: peer.id().into(),
                    ..peer.app_info.clone()
                },
                endpoint_info: EndpointInfo {
                    device_id: "device".into(),
                    device_name: "Renamed".into(),
                    platform: info.platform.clone(),
                    host_info_list: vec![host(LOOPBACK, 1)],
                    port: info.port,
                },
            };

            manager.remove_sync_handler(peer.id());
            // Arrives while the peer is being told: dropped, or it could land after the
            // delete and bring the device back.
            manager.trust_sync_info(&sync_info, Some(LOOPBACK), None);
            assert_eq!(local.stored(peer.id()).device_name, info.device_name);

            wait_until(|| !known(&local, peer.id())).await;
            assert!(
                recorded
                    .lock()
                    .unwrap()
                    .contains(&"/sync/notifyRemove".to_owned())
            );
            // The handler is gone and the marker with it: a later write is a new pairing.
            wait_until(|| manager.get_sync_handler(peer.id()).is_none()).await;
            manager.trust_sync_info(&sync_info, Some(LOOPBACK), None);
            assert!(known(&local, peer.id()));
            manager.stop();
        }

        #[tokio::test]
        async fn shutdown_tells_connected_peers_and_stops_their_handlers() {
            let local = Device::new("local");
            let peer = Device::new("peer");
            local.pair(&peer);
            let peer_manager = peer.sync_manager();
            let peer_served = peer.serve_routes(peer_manager.clone(), Router::new()).await;
            local.know(
                &peer,
                peer_served.port,
                vec![host(LOOPBACK, 1)],
                sync_state::CONNECTED,
                Some(LOOPBACK),
            );
            let manager = local.sync_manager();
            let local_served = local.serve_routes(manager.clone(), Router::new()).await;
            manager.start();
            // The first heartbeat tells the peer this device's address.
            wait_until(|| known(&peer, local.id())).await;
            peer_manager.start();
            wait_until(|| peer_manager.get_sync_handler(local.id()).is_some()).await;
            // Let the peer's first pass verify this device.
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(peer.state_of(local.id()), sync_state::CONNECTED);
            // Shutting down: nothing serves this device any more, but the peer has not
            // noticed yet.
            drop(local_served);

            manager.notify_exit().await;

            wait_until(|| peer.state_of(local.id()) == sync_state::DISCONNECTED).await;
            assert!(
                manager
                    .get_sync_handler(peer.id())
                    .is_some_and(|handler| { handler.tasks_finished() })
            );
            manager.stop();
            peer_manager.stop();
        }

        #[tokio::test]
        async fn settings_reach_the_device_through_its_handler() {
            let local = Device::new("local");
            let peer = Device::new("peer");
            let (manager, _served) = serving(&local, &peer).await;

            manager.update_allow_send(peer.id(), false);
            manager.update_allow_receive(peer.id(), false);
            manager.update_note_name(peer.id(), "Desk".into());

            wait_until(|| {
                let stored = local.stored(peer.id());
                !stored.allow_send
                    && !stored.allow_receive
                    && stored.note_name.as_deref() == Some("Desk")
            })
            .await;
            // A device with no handler is ignored.
            manager.update_allow_send("unknown", false);
            manager.stop();
        }

        #[tokio::test]
        async fn rapid_permission_toggles_preserve_fifo_order_in_database() {
            let local = Device::new("local");
            let peer = Device::new("peer");
            let (manager, _served) = serving(&local, &peer).await;

            // Start from disabled so toggling enable -> disable tests whether the last
            // operation always wins in SQLite across many rapid iterations.
            manager.update_allow_send(peer.id(), false);
            manager.update_allow_receive(peer.id(), false);
            wait_until(|| {
                let stored = local.stored(peer.id());
                !stored.allow_send && !stored.allow_receive
            })
            .await;

            for round in 0..32 {
                let sentinel = format!("round-{round}");
                manager.update_allow_send(peer.id(), true);
                manager.update_allow_send(peer.id(), false);
                manager.update_allow_receive(peer.id(), true);
                manager.update_allow_receive(peer.id(), false);
                // Trailing note update acts as a per-device FIFO barrier so we assert the
                // database only after every preceding permission write has committed.
                manager.update_note_name(peer.id(), sentinel.clone());

                wait_until(|| local.stored(peer.id()).note_name.as_deref() == Some(&sentinel))
                    .await;

                let stored = local.stored(peer.id());
                assert!(
                    !stored.allow_send,
                    "round {round}: final allow_send must remain false"
                );
                assert!(
                    !stored.allow_receive,
                    "round {round}: final allow_receive must remain false"
                );
            }

            manager.stop();
        }

        #[tokio::test]
        async fn websocket_notices_disconnect_then_remove_the_peer() {
            use crate::net::ws::{PeerNotice, ws_routing};
            use crate::sync::test_support::serve;
            use crosspaste_core::net::ws::message_type;

            // The lower ID dials: the peer connects to this device's WebSocket.
            let local = Device::new("b-local");
            let peer = Device::new("a-peer");
            local.pair(&peer);
            let (manager, local_ws) = local.sync_manager_with_websocket();
            let local_ws_server = serve(ws_routing(local_ws.clone())).await;
            // The peer's HTTP server answers heartbeats until it exits.
            let peer_http = peer.serve().await;
            local.know(
                &peer,
                peer_http.port,
                vec![host(LOOPBACK, 1)],
                sync_state::CONNECTED,
                Some(LOOPBACK),
            );
            manager.start();
            wait_until(|| known(&peer, local.id())).await;
            let peer_ws = crate::net::ws::WsClientConnector::new(
                peer.app_info.clone(),
                peer.secure_store.clone(),
                Arc::default(),
            );
            let mut peer_notices = peer_ws.sessions().take_notices().unwrap();
            peer_ws.connect_after_heartbeat(
                local.id(),
                crate::platform_utils::platform(),
                HostAndPort::new(LOOPBACK, local_ws_server.port),
            );
            wait_until(|| {
                peer_ws.sessions().is_connected(local.id())
                    && local_ws.sessions().is_connected(peer.id())
            })
            .await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(local.state_of(peer.id()), sync_state::CONNECTED);
            // Without its notice, nothing would tell this device before the next poll.
            drop(peer_http);

            let exit = peer_ws.sessions().send_control(
                local.id(),
                message_type::NOTIFY_EXIT,
                Duration::from_secs(5),
            );
            assert!(exit.await);
            wait_until(|| local.state_of(peer.id()) == sync_state::DISCONNECTED).await;
            assert!(local.trusts(peer.id()));

            let remove = peer_ws.sessions().send_control(
                local.id(),
                message_type::NOTIFY_REMOVE,
                Duration::from_secs(5),
            );
            assert!(remove.await);
            wait_until(|| !known(&local, peer.id()) && !local.trusts(peer.id())).await;
            // Removal tells the peer back over the same session before closing it.
            let notice = tokio::time::timeout(Duration::from_secs(5), peer_notices.recv())
                .await
                .unwrap();
            assert_eq!(notice, Some(PeerNotice::Remove(local.id().into())));
            manager.stop();
            peer_ws.sessions().stop().await;
            local_ws.sessions().stop().await;
        }

        #[tokio::test]
        async fn recover_after_wake_probes_existing_websocket_immediately() {
            use crate::net::ws::test_support::ExtensionSession;
            use crate::net::ws::ws_routing;
            use crate::sync::test_support::serve;
            use tokio_tungstenite::tungstenite::Message as Wire;

            let local = Device::new("b-local-wake");
            let peer = Device::new("a-peer-wake");
            local.pair(&peer);
            let (manager, local_ws) = local.sync_manager_with_websocket();
            let local_ws_server = serve(ws_routing(local_ws.clone())).await;
            local.know(
                &peer,
                1,
                vec![host(LOOPBACK, 1)],
                sync_state::CONNECTED,
                Some(LOOPBACK),
            );
            // Establish the WebSocket session before starting SyncManager so its initial poll
            // sees an active WebSocket (simulating a peer already connected before sleep).
            let mut session =
                ExtensionSession::connect(local_ws_server.port, &peer, local.id()).await;
            wait_until(|| local_ws.sessions().is_connected(peer.id())).await;
            manager.start();
            wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
            assert_eq!(local.state_of(peer.id()), sync_state::CONNECTED);

            // Wake recovery must immediately probe the existing WebSocket with a Ping frame
            // rather than waiting 30 s for the idle keepalive interval.
            manager.recover_after_wake();
            let frame = tokio::time::timeout(Duration::from_millis(500), session.next_raw())
                .await
                .expect("expected immediate wake ping within 500ms")
                .unwrap()
                .unwrap();
            assert!(
                matches!(frame, Wire::Ping(_)),
                "expected Ping frame on wake, got {frame:?}"
            );

            // Once the unresponsive/broken socket closes, SyncManager resolves and marks DISCONNECTED.
            drop(session);
            wait_until(|| local.state_of(peer.id()) == sync_state::DISCONNECTED).await;

            manager.stop();
            local_ws.sessions().stop().await;
        }

        #[tokio::test]
        async fn trust_sync_info_records_observed_remote_ip_and_updates_without_forcing_connected()
        {
            let desktop = Device::new("desktop");
            let peer = sync_info("vpn-peer", vec![host_at("192.168.1.20", 24)]);
            let manager = desktop.sync_manager();

            // Cross-subnet/VPN peer: host doesn't match LAN list, observed source IP is added as /32
            // candidate at the front without forcing CONNECTED.
            manager.trust_sync_info(&peer, None, Some("::ffff:100.64.0.5"));
            let stored = desktop.stored("vpn-peer");
            assert_eq!(stored.connect_state, sync_state::DISCONNECTED);
            assert_eq!(stored.connect_host_address, None);
            assert_eq!(stored.host_info_list[0].host_address, "100.64.0.5");
            assert_eq!(stored.host_info_list[0].network_prefix_length, 32);
            assert!(
                stored
                    .host_info_list
                    .iter()
                    .any(|h| h.host_address == "192.168.1.20")
            );

            // Loopback observed remote IP is ignored.
            let peer2 = sync_info("loopback-peer", vec![host_at("192.168.1.30", 24)]);
            manager.trust_sync_info(&peer2, None, Some("127.0.0.1"));
            let stored2 = desktop.stored("loopback-peer");
            assert_eq!(stored2.host_info_list.len(), 1);
            assert_eq!(stored2.host_info_list[0].host_address, "192.168.1.30");
        }

        #[tokio::test]
        async fn update_sync_info_and_reconnect_reconnects_disconnected_paired_peer() {
            let desktop = Device::new("desktop");
            let phone = Device::new("phone");
            desktop.pair(&phone);
            let served = phone.serve().await;
            desktop.know(
                &phone,
                1,
                vec![host(REFUSING, 1)],
                sync_state::DISCONNECTED,
                None,
            );
            let manager = desktop.sync_manager();
            manager.start();
            wait_until(|| manager.get_sync_handler("phone").is_some()).await;
            assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);

            let mut updated = sync_info("phone", vec![host_at(LOOPBACK, 8)]);
            updated.endpoint_info.port = i32::from(served.port);
            manager.update_sync_info_and_reconnect(&updated);

            wait_until(|| desktop.state_of("phone") == sync_state::CONNECTED).await;
            manager.stop();
        }

        #[tokio::test]
        async fn rejects_self_sync_info_writes_and_purges_stale_self_rows() {
            let desktop = Device::new("desktop");
            let local_device_id = desktop.sync_info_factory.device_id();
            let manager = desktop.sync_manager();

            // 1. Same appInstanceId is rejected by all write paths.
            let self_by_id = sync_info("desktop", vec![host_at("192.168.0.106", 24)]);
            assert_eq!(
                manager.upsert_unpaired_sync_info(&self_by_id).await,
                UpsertUnpairedOutcome::Skipped
            );
            manager.update_sync_info_and_reconnect(&self_by_id);
            manager.trust_sync_info(&self_by_id, Some("192.168.0.106"), None);
            assert!(
                desktop
                    .dao
                    .get_sync_runtime_info("desktop")
                    .unwrap()
                    .is_none()
            );

            // 2. Different appInstanceId with identical hardware deviceId is also rejected.
            let mut self_by_device =
                sync_info("other-instance", vec![host_at("192.168.0.106", 24)]);
            self_by_device.endpoint_info.device_id = local_device_id.clone();
            assert_eq!(
                manager.upsert_unpaired_sync_info(&self_by_device).await,
                UpsertUnpairedOutcome::Skipped
            );
            manager.update_sync_info_and_reconnect(&self_by_device);
            manager.trust_sync_info(&self_by_device, Some("192.168.0.106"), None);
            assert!(
                desktop
                    .dao
                    .get_sync_runtime_info("other-instance")
                    .unwrap()
                    .is_none()
            );

            // 3. Stale self rows already present in SQLite (including any persisted trust key and
            //    cached cipher for a same-machine instance) are purged on start, never get
            //    handlers, and never appear in real_time_sync_runtime_infos.
            let same_machine_keys = crosspaste_crypto::SecureKeyPair::generate();
            desktop
                .secure_store
                .save_crypt_public_key(
                    "other-instance",
                    &same_machine_keys.crypt_public_key_bytes(),
                )
                .unwrap();
            assert!(
                desktop
                    .secure_store
                    .get_message_processor("other-instance")
                    .is_ok()
            );
            let remote_keys = crosspaste_crypto::SecureKeyPair::generate();
            desktop
                .secure_store
                .save_crypt_public_key("remote-peer", &remote_keys.crypt_public_key_bytes())
                .unwrap();

            desktop
                .dao
                .insert_or_update_sync_info(&self_by_id, None)
                .unwrap();
            desktop
                .dao
                .insert_or_update_sync_info(&self_by_device, None)
                .unwrap();
            let remote = sync_info("remote-peer", vec![host_at("192.168.0.121", 24)]);
            desktop
                .dao
                .insert_or_update_sync_info(&remote, None)
                .unwrap();

            manager.start();
            wait_until(|| {
                desktop
                    .dao
                    .get_sync_runtime_info("desktop")
                    .unwrap()
                    .is_none()
                    && desktop
                        .dao
                        .get_sync_runtime_info("other-instance")
                        .unwrap()
                        .is_none()
                    && !desktop
                        .secure_store
                        .exist_crypt_public_key("other-instance")
                        .unwrap()
                    && manager.get_sync_handler("remote-peer").is_some()
            })
            .await;

            assert!(
                desktop
                    .secure_store
                    .get_message_processor("other-instance")
                    .is_err()
            );
            assert!(
                desktop
                    .secure_store
                    .exist_crypt_public_key("remote-peer")
                    .unwrap()
            );
            assert!(manager.get_sync_handler("desktop").is_none());
            assert!(manager.get_sync_handler("other-instance").is_none());
            let published_ids: Vec<String> = manager
                .current_real_time_sync_runtime_infos()
                .into_iter()
                .map(|info| info.app_instance_id)
                .collect();
            assert_eq!(published_ids, vec!["remote-peer".to_owned()]);
            manager.stop();
        }

        #[tokio::test]
        async fn inbound_trust_sync_info_does_not_overwrite_outbound_observed_ip_and_lookup_is_endpoint_scoped()
         {
            let desktop = Device::new("desktop");
            let manager = desktop.sync_manager();

            // Record an outbound VPN observation for ("vpn-peer.ts.net", 13129).
            manager.sync_resolver.record_observed_outbound_ip(
                "peer-1",
                &crate::net::HostAndPort::new("vpn-peer.ts.net", 13129),
                Some("100.64.0.20"),
            );
            assert_eq!(
                manager.observed_outbound_ip("peer-1", "VPN-PEER.TS.NET", 13129),
                Some("100.64.0.20".into())
            );
            assert_eq!(
                manager.observed_outbound_ip("peer-1", "lan-peer.local", 13129),
                None
            );
            assert_eq!(
                manager.observed_outbound_ip("peer-1", "vpn-peer.ts.net", 13130),
                None
            );

            // An inbound heartbeat over LAN keeps the LAN IP as a return-address candidate
            // without replacing the outbound VPN observation.
            let mut inbound = sync_info("peer-1", vec![host_at("vpn-peer.ts.net", 32)]);
            inbound.endpoint_info.port = 13129;
            manager.trust_sync_info(&inbound, Some("lan-host.local"), Some("192.168.1.50"));

            let stored = desktop
                .dao
                .get_sync_runtime_info("peer-1")
                .unwrap()
                .unwrap();
            assert!(
                stored
                    .host_info_list
                    .iter()
                    .any(|h| h.host_address == "192.168.1.50"),
                "inbound LAN IP must still be recorded as a return-address candidate"
            );
            assert_eq!(
                manager.observed_outbound_ip("peer-1", "vpn-peer.ts.net", 13129),
                Some("100.64.0.20".into()),
                "inbound LAN heartbeat must not overwrite outbound VPN observation"
            );
        }
    }
}
