//! SyncManager runtime lifecycle: event/discovery/WebSocket background loops, runtime-info
//! synchronization, discovery refresh queueing, network/wake recovery, and graceful shutdown.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_storage::sync::SyncRuntimeInfo;
use tokio::task::JoinSet;

use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::sync::sync_event::{DiscoveryHint, SyncEvent};

use super::{SyncManager, lock};

const MAX_DISCOVERY_PROBES: usize = 4;
/// How long shutdown waits for every peer to be told this device is leaving.
const NOTIFY_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

impl SyncManager {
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

    pub(super) fn apply_sync_runtime_infos(&self, list: Vec<SyncRuntimeInfo>) {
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
}
