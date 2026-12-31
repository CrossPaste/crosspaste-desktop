//! Connection state machine execution: resolve, discover/authenticate, verify, unverified
//! handling, post-pairing commit grace retries, and 2-Step Protocol v4 TLS bootstrap.
//!
//! Pure state-transition decisions live in [`super::state_machine`]; this file drives the
//! asynchronous network probes, persistence writes, and timers.

mod authenticate;
mod pin_recovery;
mod unverified;
mod verify;

use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::sync_api::VersionRelation;
use crate::sync::sync_event::ResolveCallback;

use super::discovery::HostDiscoveryOutcome;
use super::state_machine::{
    DiscoverOutcome, ResolveEntryAction, decide_discover_outcome, decide_extension_resolve,
    decide_resolve_entry, should_check_inbound_ws_reverse_channel,
    should_use_inbound_ws_reverse_channel,
};
use super::{Result, SyncResolver};

pub(super) use pin_recovery::{CandidatePinRecovery, TlsBootstrapOutcome};

/// Grace window after accepting a Pairing v3 commit during which a premature heartbeat
/// `DECRYPT_FAIL` from the initiator (still retrying commit or persisting our key) must retry
/// instead of wiping the freshly paired key. Covers the full automatic `send_commit` retry
/// budget (3 attempts × 3s timeout + retry delays + `COMMIT_ADVERTISE_TIMEOUT` slack).
pub(super) const POST_PAIRING_COMMIT_GRACE_MILLIS: i64 = 15_000;

impl SyncResolver {
    /// Returns the connect state the pass left the device in.
    pub(super) async fn resolve(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        self.resolve_with_mode(info, callback, false).await
    }

    /// Returns the connect state the pass left the device in, with `force_resolve = true` for
    /// user-initiated Refresh (`ForceResolve`) passes.
    pub(super) async fn resolve_with_mode(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
        force_resolve: bool,
    ) -> Result<i32> {
        tracing::debug!(
            "Resolve {} (state={})",
            info.app_instance_id,
            info.connect_state
        );
        // Extensions are client-only and are only reachable over the WebSocket they open.
        if info.platform.is_extension() {
            let ws_connected = self.ws_sessions().is_connected(&info.app_instance_id);
            let has_key = if ws_connected {
                self.secure_store
                    .exist_crypt_public_key(&info.app_instance_id)?
            } else {
                false
            };
            let decision = decide_extension_resolve(ws_connected, has_key, info.connect_state);
            if decision.update_version_equal {
                callback.update_version_relation(VersionRelation::EqualTo);
            }
            if decision.close_ws {
                self.ws_sessions().close_peer(&info.app_instance_id);
            }
            return if decision.persist_state {
                self.update_connect_state_async(info, decision.target_state)
                    .await
            } else {
                Ok(decision.target_state)
            };
        }

        // Try normal outbound resolution first so symmetric peers (including cross-subnet /
        // VPN peers whose connect_host_address is not yet populated or changed) still resolve
        // and persist their reachable HTTP endpoint for file pulls and catch-up sync.
        let resolved_state =
            match decide_resolve_entry(info.connect_state, info.connect_host_address.is_some()) {
                ResolveEntryAction::DiscoverAndConnect => {
                    self.discover_and_connect(info, callback).await?
                }
                ResolveEntryAction::AuthenticateCurrentHost => {
                    let host = info
                        .connect_host_address
                        .as_deref()
                        .expect("has_connect_host verified");
                    self.authenticate(info, host, info.connect_network_prefix_length, callback)
                        .await?
                }
                ResolveEntryAction::ResolveUnverified => {
                    self.resolve_unverified(info, callback, force_resolve)
                        .await?
                }
                ResolveEntryAction::VerifyConnection => {
                    self.verify_connection(info, callback).await?
                }
                ResolveEntryAction::KeepState(state) => state,
            };

        // When outbound dialing fails (asymmetric firewall / NAT, or a peer whose IP changed)
        // but an authenticated inbound WebSocket is alive (and has not already announced
        // NOTIFY_EXIT), reuse that session as a reverse channel instead of leaving the peer
        // DISCONNECTED.
        if should_check_inbound_ws_reverse_channel(resolved_state, info.connect_state) {
            let is_exited_ws = self.is_exited_ws_session(&info.app_instance_id);
            let has_crypt_key = !is_exited_ws
                && self
                    .secure_store
                    .exist_crypt_public_key(&info.app_instance_id)?;
            let ws_session_alive = has_crypt_key
                && self
                    .ws_sessions()
                    .is_session_alive(&info.app_instance_id)
                    .await;
            if should_use_inbound_ws_reverse_channel(
                resolved_state,
                info.connect_state,
                is_exited_ws,
                has_crypt_key,
                ws_session_alive,
            ) {
                self.mark_peer_authenticated(&info.app_instance_id);
                self.cancel_ws_fallback(&info.app_instance_id);
                callback.update_version_relation(VersionRelation::EqualTo);
                tracing::info!(
                    "{} unreachable outbound, marking CONNECTED via inbound WebSocket",
                    info.app_instance_id
                );
                return self
                    .update_connect_state_async(info, sync_state::CONNECTED)
                    .await;
            }
        }

        Ok(resolved_state)
    }

    /// Finds a reachable address and connects in the same pass (telnet, then heartbeat).
    async fn discover_and_connect(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        // Gate discovery only when the machine is truly offline (no usable interface at all:
        // startup before the network, sleep, cable pulled). The bound discovery selection is
        // empty both when offline and when the user switched discovery off; falling back to all
        // live interfaces lets a discovery-off but online machine keep reconnecting paired peers.
        if self.resolve_effective_local_interfaces().0.is_empty() {
            tracing::debug!(
                "{} offline (no local interface), skipping discovery",
                info.app_instance_id
            );
            if info.connect_state != sync_state::DISCONNECTED {
                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await?;
            }
            return Ok(sync_state::DISCONNECTED);
        }

        let discovered = match self.discover_reachable_host(info).await {
            HostDiscoveryOutcome::Reachable {
                endpoint,
                version_relation,
            } => Some((endpoint, version_relation)),
            HostDiscoveryOutcome::PinMismatch {
                mismatched_endpoints,
            } => {
                return self
                    .handle_pin_mismatch_discovery(info, &mismatched_endpoints, callback)
                    .await;
            }
            HostDiscoveryOutcome::Unreachable => None,
        };
        match decide_discover_outcome(discovered.as_ref().map(|(_, rel)| *rel), info.connect_state)
        {
            DiscoverOutcome::Unreachable {
                persist_disconnected,
            } => {
                self.clear_provisional_unverified_target(&info.app_instance_id);
                self.clear_unverified_observed_spki(&info.app_instance_id);
                if persist_disconnected {
                    tracing::info!(
                        "{} no reachable host, hostInfoList: {:?}",
                        info.app_instance_id,
                        info.host_info_list
                    );
                    self.update_connect_state_async(info, sync_state::DISCONNECTED)
                        .await?;
                }
                Ok(sync_state::DISCONNECTED)
            }
            DiscoverOutcome::Incompatible { log_change } => {
                let (endpoint, version_relation) =
                    discovered.expect("incompatible outcome carries discovered endpoint");
                callback.update_version_relation(version_relation);
                self.clear_provisional_unverified_target(&info.app_instance_id);
                self.clear_unverified_observed_spki(&info.app_instance_id);
                if log_change {
                    tracing::info!(
                        "{} version incompatible: {version_relation:?}",
                        info.app_instance_id
                    );
                }
                if endpoint.from_discovery {
                    self.update_connect_state_async(info, sync_state::INCOMPATIBLE)
                        .await
                } else {
                    let host = endpoint.host_info.host_address;
                    let prefix = Some(endpoint.host_info.network_prefix_length);
                    self.update_connect_state_at_async(
                        info,
                        sync_state::INCOMPATIBLE,
                        &host,
                        prefix,
                    )
                    .await
                }
            }
            DiscoverOutcome::ProceedToAuthenticate => {
                let (endpoint, version_relation) =
                    discovered.expect("proceed outcome carries discovered endpoint");
                callback.update_version_relation(version_relation);
                if endpoint.from_discovery {
                    tracing::info!(
                        "{} {} (port {}) to connecting (from discovery)",
                        info.app_instance_id,
                        endpoint.host_info.host_address,
                        endpoint.port
                    );
                    self.authenticate_endpoint(info, &endpoint, callback).await
                } else {
                    let host = endpoint.host_info.host_address;
                    let prefix = Some(endpoint.host_info.network_prefix_length);
                    tracing::info!("{} {host} to connecting", info.app_instance_id);
                    self.update_connect_state_at_async(info, sync_state::CONNECTING, &host, prefix)
                        .await?;
                    self.authenticate(info, &host, prefix, callback).await
                }
            }
        }
    }
}
