//! SyncManager runtime lifecycle: event/discovery/WebSocket background loops, runtime-info
//! synchronization, discovery refresh queueing, network/wake recovery, and graceful shutdown.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crosspaste_core::dto::sync::SyncInfo;
use crosspaste_storage::sync::SyncRuntimeInfo;
use tokio::task::JoinSet;

use crate::sync::sync_event::{DiscoverySource, SyncEvent};

use super::policy::{PerPeerEventQueue, plan_discovery_refresh};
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
            let mut scheduler: PerPeerEventQueue<SyncEvent> = PerPeerEventQueue::default();
            loop {
                tokio::select! {
                    event = events.recv() => {
                        let Some(event) = event else { break };
                        let peer_id = event.app_instance_id().to_owned();
                        if let Some((peer_id, event)) = scheduler.enqueue(peer_id, event) {
                            let resolver = resolver.clone();
                            let task_peer = peer_id.clone();
                            let handle = running.spawn(async move {
                                resolver.emit_event(event).await;
                                task_peer
                            });
                            active_by_task.insert(handle.id(), peer_id);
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
                        if let Some((peer_id, next_event)) = scheduler.complete_peer(&peer_id) {
                            let resolver = resolver.clone();
                            let task_peer = peer_id.clone();
                            let handle = running.spawn(async move {
                                resolver.emit_event(next_event).await;
                                task_peer
                            });
                            active_by_task.insert(handle.id(), peer_id);
                        }
                    }
                }
            }
        });
        let manager = self.clone();
        let watcher = tokio::spawn(async move { manager.collect_sync_runtime_infos().await });
        let mut hints = lock(&self.discovery_receiver).take().expect("first start");
        let resolver = self.sync_resolver.clone();
        let manager_for_discovery = self.clone();
        let discovery = tokio::spawn(async move {
            // Discovery is best effort. Bound its work independently of normal resolves.
            let mut probes = JoinSet::new();
            loop {
                tokio::select! {
                    hint = hints.recv(), if probes.len() < MAX_DISCOVERY_PROBES => {
                        let Some(hint) = hint else { break };
                        let resolver = resolver.clone();
                        let manager = manager_for_discovery.clone();
                        probes.spawn(async move {
                            let peer = hint.peer.clone();
                            if resolver.refresh_discovered_peer(hint).await
                                && let Some(handler) = manager.get_sync_handler(&peer)
                                && handler.current_sync_runtime_info().connect_state
                                    == crosspaste_storage::sync::sync_state::DISCONNECTED
                            {
                                handler.fast_reconnect();
                            }
                        });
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

    /// Queue an mDNS discovery hint. Bonjour supplies resolved addresses so the untrusted
    /// payload cannot nominate unrelated hosts for probing.
    pub fn refresh_from_discovery(&self, info: SyncInfo, source_addresses: &[IpAddr]) {
        self.refresh_from_discovery_with_source(info, source_addresses, DiscoverySource::Mdns);
    }

    /// Queue a discovery hint extracted from an unauthenticated inbound `GET /sync/telnet`
    /// header. Unlike mDNS hints, pin-mismatch outcomes from this source may only trigger
    /// ECDH-authenticated certificate rotation (`Rotated`) and must never move an offline
    /// Protocol v4 peer into `UNVERIFIED` or populate `provisional_unverified_targets`.
    pub fn refresh_from_telnet_discovery(&self, info: SyncInfo, source_addresses: &[IpAddr]) {
        self.refresh_from_discovery_with_source(
            info,
            source_addresses,
            DiscoverySource::TelnetHeader,
        );
    }

    fn refresh_from_discovery_with_source(
        &self,
        info: SyncInfo,
        source_addresses: &[IpAddr],
        source: DiscoverySource,
    ) {
        if !self.started.load(Ordering::SeqCst) {
            return;
        }
        let Some(plan) = plan_discovery_refresh(
            self.local_app_instance_id(),
            &self.local_device_id(),
            &info,
            source_addresses,
            source,
        ) else {
            return;
        };
        if plan.v4_capable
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
        if let Some(hint) = plan.hint {
            let _ = self.discovery_sender.try_send(hint);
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
            let dao = self.sync_runtime_info_dao.clone();
            let list_result =
                tokio::task::spawn_blocking(move || dao.get_all_sync_runtime_infos()).await;
            match list_result {
                Ok(Ok(list)) => {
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
                            let resolver = self.sync_resolver.clone();
                            let peer_id = info.app_instance_id.clone();
                            let revoke_res = tokio::task::spawn_blocking(move || {
                                resolver.revoke_peer_key(&peer_id)
                            })
                            .await;
                            match revoke_res {
                                Ok(Ok(())) => {}
                                Ok(Err(e)) => {
                                    tracing::error!(
                                        peer = %info.app_instance_id,
                                        "failed to revoke stale self-device trust key: {e}"
                                    );
                                    continue;
                                }
                                Err(e) => {
                                    tracing::error!(
                                        peer = %info.app_instance_id,
                                        "stale self-device trust key revocation worker failed: {e}"
                                    );
                                    continue;
                                }
                            }
                            let dao = self.sync_runtime_info_dao.clone();
                            let peer_id = info.app_instance_id.clone();
                            let delete_res = tokio::task::spawn_blocking(move || {
                                dao.delete_sync_runtime_info(&peer_id)
                            })
                            .await;
                            match delete_res {
                                Ok(Ok(_)) => {}
                                Ok(Err(e)) => {
                                    tracing::error!(
                                        peer = %info.app_instance_id,
                                        "failed to remove stale self-device row: {e}"
                                    );
                                }
                                Err(e) => {
                                    tracing::error!(
                                        peer = %info.app_instance_id,
                                        "stale self-device row removal worker failed: {e}"
                                    );
                                }
                            }
                        } else {
                            peers.push(info);
                        }
                    }
                    self.apply_sync_runtime_infos(peers);
                }
                Ok(Err(e)) => tracing::error!("failed to read the devices: {e}"),
                Err(e) => tracing::error!("device list reader worker failed: {e}"),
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
        let connected_ids: HashSet<String> = list
            .iter()
            .filter(|info| info.connect_state == crosspaste_storage::sync::sync_state::CONNECTED)
            .map(|info| info.app_instance_id.clone())
            .collect();
        drop(handlers);
        let previous = self.real_time_sync_runtime_infos.send_replace(list);
        let removed_ids: HashSet<String> = previous
            .into_iter()
            .map(|info| info.app_instance_id)
            .filter(|id| !current.contains(id))
            .collect();
        for removed_id in &removed_ids {
            self.sync_resolver.clear_peer(removed_id);
        }
        // Only after publishing the list, which discovery reads to tell whether a device is
        // still paired.
        lock(&self.removing_devices).finish_absent(&current);
        // Only prune peers that are now connected or actually disappeared from the previous
        // device snapshot so IDs pre-registered via `ignore_verify` before insertion (e.g. by
        // `CliPairingService`) survive unrelated list refreshes.
        self.ignore_verify_set.send_if_modified(|set| {
            let before = set.len();
            set.retain(|id| !removed_ids.contains(id) && !connected_ids.contains(id));
            set.len() != before
        });
    }

    /// Clears network-path-scoped resolver caches, resets polling backoff, and triggers immediate
    /// reconnect for every disconnected paired peer — plus any `CONNECTED` peer without a live
    /// WebSocket whose pending reverse-channel fallback timer was cancelled — when the host OS
    /// reports a network path change (e.g. Wi-Fi switch or VPN reconnect).
    pub fn fast_reconnect_disconnected(&self) {
        if !self.started.load(Ordering::SeqCst) {
            return;
        }
        let cancelled_fallback_peers: HashSet<String> = self
            .sync_resolver
            .clear_for_network_change()
            .into_iter()
            .collect();
        for (peer_id, handler) in self.get_sync_handlers() {
            let state = handler.current_sync_runtime_info().connect_state;
            let needs_ws_fallback_reschedule = state
                == crosspaste_storage::sync::sync_state::CONNECTED
                && cancelled_fallback_peers.contains(&peer_id)
                && !self.sync_resolver.ws_sessions().is_connected(&peer_id);
            if state == crosspaste_storage::sync::sync_state::DISCONNECTED
                || needs_ws_fallback_reschedule
            {
                handler.fast_reconnect();
            }
        }
    }

    /// Recovers all paired peers after the host machine wakes from sleep: clears stale pre-sleep
    /// resolver caches, immediately probes existing WebSocket sessions (so half-open connections
    /// close promptly and trigger `SessionChange::Closed` -> reconnect while live sessions stay
    /// intact), resets polling backoff, and triggers an immediate resolve pass for non-WebSocket /
    /// disconnected peers.
    pub fn recover_after_wake(&self) {
        if !self.started.load(Ordering::SeqCst) {
            return;
        }
        self.sync_resolver.clear_for_system_wake();
        self.sync_resolver.ws_sessions().probe_all();
        for handler in self.get_sync_handlers().values() {
            let state = handler.current_sync_runtime_info().connect_state;
            if state != crosspaste_storage::sync::sync_state::UNVERIFIED {
                handler.fast_reconnect();
            }
        }
    }
}
