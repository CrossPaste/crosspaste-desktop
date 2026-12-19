//! WebSocket upgrade initiation, non-preferred initiator grace-period reverse-channel fallback,
//! and exited-session guarding.
//!
//! Pure upgrade gating, exited-session pruning, and fallback firing preconditions live in
//! [`super::state_machine`].

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_storage::sync::SyncRuntimeInfo;

use crate::net::HostAndPort;

use super::state_machine::{WsUpgradeDecision, decide_ws_upgrade, should_fire_ws_fallback};
use super::{SyncResolver, port};

/// Grace period a non-preferred WebSocket initiator waits for an inbound connection before
/// dialing outbound over its own path (Kotlin `SyncResolver.WS_FALLBACK_GRACE_MS`, `#5388`).
pub(crate) const WS_FALLBACK_GRACE: Duration = Duration::from_secs(5);

pub(super) struct PendingWsFallback {
    token: u64,
    address: HostAndPort,
    abort_handle: tokio::task::AbortHandle,
}

pub(super) type PendingWsFallbackMap = Arc<Mutex<HashMap<String, PendingWsFallback>>>;

pub(super) fn cancel_ws_fallback_in(pending: &PendingWsFallbackMap, peer: &str) {
    let abort = crate::concurrency::lock(pending)
        .remove(peer)
        .map(|entry| entry.abort_handle);
    if let Some(abort) = abort {
        abort.abort();
    }
}

pub(super) fn cancel_all_ws_fallbacks_in(pending: &PendingWsFallbackMap) {
    let aborts: Vec<_> = {
        let mut map = crate::concurrency::lock(pending);
        map.drain().map(|(_, entry)| entry.abort_handle).collect()
    };
    for abort in aborts {
        abort.abort();
    }
}

struct FallbackEntryGuard {
    pending: PendingWsFallbackMap,
    peer: String,
    token: u64,
}

impl Drop for FallbackEntryGuard {
    fn drop(&mut self) {
        let mut map = crate::concurrency::lock(&self.pending);
        if map
            .get(&self.peer)
            .is_some_and(|entry| entry.token == self.token)
        {
            map.remove(&self.peer);
        }
    }
}

impl SyncResolver {
    #[cfg(test)]
    pub(crate) fn pending_ws_fallback_address(&self, peer: &str) -> Option<HostAndPort> {
        crate::concurrency::lock(&self.pending_ws_fallbacks)
            .get(peer)
            .map(|entry| entry.address.clone())
    }

    pub(crate) fn cancel_all_ws_fallbacks(&self) {
        cancel_all_ws_fallbacks_in(&self.pending_ws_fallbacks);
    }

    pub(super) fn is_exited_ws_session(&self, peer: &str) -> bool {
        let current = self.ws_sessions().current_session_id(peer);
        crate::concurrency::lock(&self.exited_ws_sessions).is_exited_and_prune(peer, current)
    }

    pub(super) fn cancel_ws_fallback(&self, peer: &str) {
        cancel_ws_fallback_in(&self.pending_ws_fallbacks, peer);
    }

    pub(super) fn attempt_websocket_upgrade(&self, info: &SyncRuntimeInfo, host: &str) {
        let peer = &info.app_instance_id;
        let decision = decide_ws_upgrade(
            self.ws_sessions().is_connected(peer),
            self.ws_connector
                .should_initiate_connection(peer, &info.platform),
            self.is_self_id(peer),
        );
        match decision {
            WsUpgradeDecision::AlreadyConnectedCancelFallback => {
                self.cancel_ws_fallback(peer);
            }
            WsUpgradeDecision::ConnectImmediately => {
                let address = HostAndPort::new(host, port(info));
                self.cancel_ws_fallback(peer);
                tracing::info!("Attempting WebSocket upgrade to {peer} at {address}");
                self.ws_connector.connect_now(peer, address);
            }
            WsUpgradeDecision::IgnoreSelf => {}
            WsUpgradeDecision::ScheduleReverseFallback => {
                // Not the preferred initiator: normally the peer dials us. If no inbound session
                // arrives within the grace period (asymmetric firewall / NAT), open the reverse
                // channel ourselves so the peer can push to us over our outbound connection.
                self.schedule_ws_fallback(peer, HostAndPort::new(host, port(info)));
            }
        }
    }

    fn schedule_ws_fallback(&self, peer: &str, address: HostAndPort) {
        if !self.ws_sessions().is_accepting_sessions() {
            return;
        }
        let previous_abort = {
            let mut map = crate::concurrency::lock(&self.pending_ws_fallbacks);
            if let Some(existing) = map.get(peer)
                && existing.address == address
                && !existing.abort_handle.is_finished()
            {
                return;
            }
            let token = self.ws_fallback_seq.fetch_add(1, Ordering::Relaxed);
            let pending = self.pending_ws_fallbacks.clone();
            let ws_connector = self.ws_connector.clone();
            let dao = self.sync_runtime_info_dao.clone();
            let grace = self.ws_fallback_grace;
            let peer_owned = peer.to_owned();
            let dial_address = address.clone();
            let handle = tokio::spawn(async move {
                let _guard = FallbackEntryGuard {
                    pending: pending.clone(),
                    peer: peer_owned.clone(),
                    token,
                };
                tokio::time::sleep(grace).await;
                let is_still_latest = || {
                    crate::concurrency::lock(&pending)
                        .get(&peer_owned)
                        .is_some_and(|entry| entry.token == token)
                };
                if !is_still_latest()
                    || !ws_connector.sessions().is_accepting_sessions()
                    || ws_connector.sessions().is_connected(&peer_owned)
                {
                    return;
                }
                let latest_info = tokio::task::spawn_blocking({
                    let dao = dao.clone();
                    let peer = peer_owned.clone();
                    move || dao.get_sync_runtime_info(&peer)
                })
                .await
                .ok()
                .and_then(|res| res.ok())
                .flatten();
                let latest_state = latest_info.as_ref().map(|info| info.connect_state);
                let latest_address = latest_info.as_ref().and_then(|info| {
                    info.connect_host_address
                        .as_deref()
                        .zip(u16::try_from(info.port).ok().filter(|&p| p > 0))
                        .map(|(host, port)| HostAndPort::new(host, port))
                });
                if !should_fire_ws_fallback(
                    is_still_latest(),
                    ws_connector.sessions().is_accepting_sessions(),
                    ws_connector.sessions().is_connected(&peer_owned),
                    latest_state,
                    latest_address.as_ref(),
                    &dial_address,
                ) {
                    if latest_address.as_ref() != Some(&dial_address) {
                        tracing::debug!(
                            peer = %peer_owned,
                            scheduled = %dial_address,
                            current = ?latest_address,
                            "WebSocket: skipping stale grace-period dial because peer endpoint changed"
                        );
                    }
                    return;
                }
                tracing::info!(
                    "WebSocket: no inbound from {peer_owned} after grace, initiating reverse channel to {dial_address}"
                );
                ws_connector.connect_now(&peer_owned, dial_address);
            });
            map.insert(
                peer.to_owned(),
                PendingWsFallback {
                    token,
                    address,
                    abort_handle: handle.abort_handle(),
                },
            )
            .map(|old| old.abort_handle)
        };
        if let Some(previous) = previous_abort {
            previous.abort();
        }
    }
}
