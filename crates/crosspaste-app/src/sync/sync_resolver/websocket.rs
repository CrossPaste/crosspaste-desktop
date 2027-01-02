//! WebSocket upgrade initiation, non-preferred initiator grace-period reverse-channel fallback,
//! and exited-session guarding.
//!
//! Pure upgrade gating, exited-session pruning, and fallback firing preconditions live in
//! [`super::state_machine`].

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_storage::sync::SyncRuntimeInfo;

use crate::net::HostAndPort;

use super::state::{PeerEphemeralState, PendingWsFallback, abort_handle, abort_handles};
use super::state_machine::{WsUpgradeDecision, decide_ws_upgrade, should_fire_ws_fallback};
use super::{SyncResolver, port};

/// Grace period a non-preferred WebSocket initiator waits for an inbound connection before
/// dialing outbound over its own path (Kotlin `SyncResolver.WS_FALLBACK_GRACE_MS`, `#5388`).
pub(crate) const WS_FALLBACK_GRACE: Duration = Duration::from_secs(5);

struct FallbackEntryGuard {
    peer_state: Arc<Mutex<PeerEphemeralState>>,
    peer: String,
    token: u64,
}

impl Drop for FallbackEntryGuard {
    fn drop(&mut self) {
        crate::concurrency::lock(&self.peer_state)
            .remove_ws_fallback_if_token(&self.peer, self.token);
    }
}

impl SyncResolver {
    #[cfg(test)]
    pub(crate) fn pending_ws_fallback_address(&self, peer: &str) -> Option<HostAndPort> {
        crate::concurrency::lock(&self.peer_state).pending_ws_fallback_address(peer)
    }

    pub(crate) fn cancel_all_ws_fallbacks(&self) {
        let aborted = crate::concurrency::lock(&self.peer_state).take_all_ws_fallbacks();
        abort_handles(aborted);
    }

    pub(super) fn is_exited_ws_session(&self, peer: &str) -> bool {
        let current = self.ws_sessions().current_session_id(peer);
        crate::concurrency::lock(&self.peer_state).is_exited_ws_session_and_prune(peer, current)
    }

    pub(super) fn cancel_ws_fallback(&self, peer: &str) {
        let aborted = crate::concurrency::lock(&self.peer_state).take_ws_fallback(peer);
        abort_handle(aborted);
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
            let mut state = crate::concurrency::lock(&self.peer_state);
            if state.has_active_ws_fallback_for(peer, &address) {
                return;
            }
            let token = state.allocate_ws_fallback_token();
            let peer_state = self.peer_state.clone();
            let ws_connector = self.ws_connector.clone();
            let dao = self.sync_runtime_info_dao.clone();
            let grace = self.ws_fallback_grace;
            let peer_owned = peer.to_owned();
            let dial_address = address.clone();
            let handle = tokio::spawn(async move {
                let _guard = FallbackEntryGuard {
                    peer_state: peer_state.clone(),
                    peer: peer_owned.clone(),
                    token,
                };
                tokio::time::sleep(grace).await;
                let is_still_latest = || {
                    crate::concurrency::lock(&peer_state)
                        .is_ws_fallback_token_current(&peer_owned, token)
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
            state.replace_ws_fallback(
                peer.to_owned(),
                PendingWsFallback {
                    token,
                    address,
                    abort_handle: handle.abort_handle(),
                },
            )
        };
        abort_handle(previous_abort);
    }
}
