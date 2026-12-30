//! Connection state machine execution: resolve, discover/authenticate, verify, unverified
//! handling, post-pairing commit grace retries, and 2-Step Protocol v4 TLS bootstrap.
//!
//! Pure state-transition decisions live in [`super::state_machine`]; this file drives the
//! asynchronous network probes, persistence writes, and timers.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_crypto::{SecureMessageProcessor, SpkiSha256};
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT, TelnetProbeOutcome};
use crate::net::ws::VerifiedEndpoint;
use crate::sync::sync_event::ResolveCallback;

use super::candidate::CandidateEndpoint;
use super::discovery::HostDiscoveryOutcome;
use super::state_machine::{
    AuthenticateDecision, ConnectedWsVerifyAction, DiscoverOutcome, PinMismatchBootstrapOutcome,
    PinMismatchIdentityVerdict, ResolveEntryAction, ResolveUnverifiedDecision,
    ToUnverifiedDecision, VerifyHeartbeatDecision, apply_unconfirmed_commit_protection,
    classify_pin_mismatch_bootstrap, classify_unpinned_v4_identity, decide_authenticate_outcome,
    decide_connected_ws_verify, decide_discover_outcome, decide_extension_resolve,
    decide_resolve_entry, decide_resolve_unverified_outcome, decide_to_unverified_outcome,
    decide_verify_heartbeat_outcome, should_check_inbound_ws_reverse_channel,
    should_retry_post_pairing_heartbeat, should_retry_unverified_pin_rotation,
    should_use_inbound_ws_reverse_channel,
};
use super::{Result, SyncResolver, port};

/// Grace window after accepting a Pairing v3 commit during which a premature heartbeat
/// `DECRYPT_FAIL` from the initiator (still retrying commit or persisting our key) must retry
/// instead of wiping the freshly paired key. Covers the full automatic `send_commit` retry
/// budget (3 attempts × 3s timeout + retry delays + `COMMIT_ADVERTISE_TIMEOUT` slack).
pub(super) const POST_PAIRING_COMMIT_GRACE_MILLIS: i64 = 15_000;
const POST_PAIRING_HEARTBEAT_RETRY_DELAY: Duration = Duration::from_millis(250);
const POST_PAIRING_HEARTBEAT_MAX_RETRIES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TlsBootstrapOutcome {
    AlreadyUpgraded,
    Upgraded,
    FailedTransient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CandidatePinRecovery {
    Rotated(VersionRelation),
    PeerNotPaired {
        relation: VersionRelation,
        observed_server_spki: SpkiSha256,
    },
    Rejected {
        evict_discovered: bool,
    },
    Failed,
}

impl SyncResolver {
    pub(super) async fn try_tls_bootstrap(
        &self,
        app_instance_id: &str,
        host: &str,
        port: u16,
    ) -> TlsBootstrapOutcome {
        if self
            .secure_store
            .peer_min_transport_version(app_instance_id)
            .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION)
        {
            return TlsBootstrapOutcome::AlreadyUpgraded;
        }
        let to = HostAndPort::new(host, port);
        match self
            .sync_client_api
            .bootstrap_tls_pin(app_instance_id, &to)
            .await
        {
            Ok(_) => {
                tracing::info!(
                    peer = %app_instance_id,
                    endpoint = %to,
                    "Upgraded paired peer to Protocol v4 mTLS via 2-Step bootstrap"
                );
                TlsBootstrapOutcome::Upgraded
            }
            Err(err) => {
                // Never treat an unauthenticated bootstrap error (including `DECRYPT_FAIL` from
                // an unpinned endpoint) as a confirmed pairing-key mismatch. Keep local pairing
                // keys intact; when no WebSocket is active, the regular heartbeat path decides
                // whether an unratcheted peer truly lost its key.
                tracing::debug!(
                    peer = %app_instance_id,
                    endpoint = %to,
                    "TLS bootstrap did not complete ({err:?}); keeping existing pairing state"
                );
                TlsBootstrapOutcome::FailedTransient
            }
        }
    }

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

    pub(super) async fn evaluate_pin_mismatch_candidate(
        &self,
        app_instance_id: &str,
        candidate: &CandidateEndpoint,
    ) -> CandidatePinRecovery {
        let host = &candidate.host_info.host_address;
        let target_port = candidate.port;
        if self.is_self_endpoint(host, target_port) {
            return CandidatePinRecovery::Failed;
        }
        let Some(probe) = self
            .telnet_helper
            .probe_unpinned_tls_identity(host, target_port, SLOW_TIMEOUT)
            .await
        else {
            return CandidatePinRecovery::Failed;
        };
        let telnet_result = &probe.telnet_result;
        match classify_unpinned_v4_identity(
            app_instance_id,
            telnet_result.peer_app_instance_id.as_deref(),
            telnet_result.max_transport_version,
            telnet_result.version_relation,
        ) {
            PinMismatchIdentityVerdict::GhostIp => {
                tracing::info!(
                    "{app_instance_id} pin mismatch on {host}:{target_port} belongs to {:?} (ghost IP), skipping",
                    telnet_result.peer_app_instance_id
                );
                return CandidatePinRecovery::Rejected {
                    evict_discovered: candidate.from_discovery,
                };
            }
            PinMismatchIdentityVerdict::DowngradeRefused => {
                tracing::warn!(
                    "{app_instance_id} pin mismatch host {host}:{target_port} does not advertise Protocol v4 ({:?}), refusing downgrade",
                    telnet_result.max_transport_version
                );
                return CandidatePinRecovery::Rejected {
                    evict_discovered: candidate.from_discovery,
                };
            }
            PinMismatchIdentityVerdict::IncompatibleV4Peer(relation) => {
                tracing::info!(
                    "{app_instance_id} pin mismatch host {host}:{target_port} has incompatible version ({relation:?}), skipping"
                );
                return CandidatePinRecovery::Failed;
            }
            PinMismatchIdentityVerdict::EligibleV4Peer => {}
        }

        self.note_peer_v4_capable(app_instance_id);
        let to = candidate.host_and_port();
        let bootstrap_result = self
            .sync_client_api
            .bootstrap_tls_pin_with_override(app_instance_id, &to, Some(probe.observed_server_spki))
            .await;
        match classify_pin_mismatch_bootstrap(&bootstrap_result) {
            PinMismatchBootstrapOutcome::Rotated => {
                CandidatePinRecovery::Rotated(telnet_result.version_relation)
            }
            PinMismatchBootstrapOutcome::PeerNotPaired => CandidatePinRecovery::PeerNotPaired {
                relation: telnet_result.version_relation,
                observed_server_spki: probe.observed_server_spki,
            },
            PinMismatchBootstrapOutcome::Failed => {
                tracing::warn!(
                    peer = %app_instance_id,
                    endpoint = %to,
                    "TLS SPKI mismatch recovery did not verify ({:?}); keeping existing credentials",
                    bootstrap_result.err()
                );
                CandidatePinRecovery::Failed
            }
        }
    }

    async fn complete_pin_rotation(
        &self,
        info: &SyncRuntimeInfo,
        candidate: &CandidateEndpoint,
        version_relation: VersionRelation,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let app_instance_id = &info.app_instance_id;
        let to = candidate.host_and_port();
        tracing::info!(
            peer = %app_instance_id,
            endpoint = %to,
            from_discovery = candidate.from_discovery,
            "Rotated TLS SPKI pin via ECDH-authenticated bootstrap"
        );
        callback.update_version_relation(version_relation);
        self.clear_unverified_observed_spki(app_instance_id);
        self.telnet_helper
            .invalidate_endpoint_cache(&candidate.host_info.host_address, candidate.port);
        self.ws_sessions().close_plaintext_peer(app_instance_id);
        self.forget_last_advertised(app_instance_id);
        if candidate.from_discovery {
            // Refresh the provisional endpoint's TTL and keep it cached until the post-rotation
            // heartbeat authenticates and persists the new endpoint to SQLite, so a transient
            // first-heartbeat failure still retries the rotated port without needing a fresh mDNS
            // broadcast.
            self.record_discovered_pin_mismatches(app_instance_id, vec![candidate.clone()]);
        } else {
            let prefix = Some(candidate.host_info.network_prefix_length);
            self.update_connect_state_at_async(
                info,
                sync_state::CONNECTING,
                &candidate.host_info.host_address,
                prefix,
            )
            .await?;
        }
        self.authenticate_endpoint(info, candidate, callback).await
    }

    /// Scans `candidates` strictly for an ECDH-authenticated certificate rotation (`Rotated`),
    /// ignoring `PeerNotPaired` / `Failed` results so an open `UNVERIFIED` dialog is never
    /// disturbed unless a candidate cryptographically proves shared key possession.
    async fn try_rotate_pin_on_candidates(
        &self,
        info: &SyncRuntimeInfo,
        candidates: &[CandidateEndpoint],
        callback: &ResolveCallback,
    ) -> Result<Option<i32>> {
        let app_instance_id = &info.app_instance_id;
        for candidate in candidates {
            match self
                .evaluate_pin_mismatch_candidate(app_instance_id, candidate)
                .await
            {
                CandidatePinRecovery::Rotated(relation) => {
                    return Ok(Some(
                        self.complete_pin_rotation(info, candidate, relation, callback)
                            .await?,
                    ));
                }
                CandidatePinRecovery::Rejected { evict_discovered } => {
                    if evict_discovered {
                        self.remove_discovered_pin_mismatch(
                            app_instance_id,
                            &candidate.host_info.host_address,
                            candidate.port,
                        );
                    }
                }
                CandidatePinRecovery::PeerNotPaired { .. } | CandidatePinRecovery::Failed => {}
            }
        }
        Ok(None)
    }

    /// Handles the case where all pinned candidate probes failed and at least one candidate
    /// answered TLS with a mismatched SPKI fingerprint:
    /// 1. Rejects Ghost IP reuse and protocol downgrades via anonymous TLS 1.3 `/sync/telnet`
    ///    (zero plaintext fallback, no address-advertisement header).
    /// 2. Scans **all** mismatched candidates for ECDH-authenticated 2-Step TLS Bootstrap
    ///    (`Rotated`) before falling back to `PeerNotPaired` (`DECRYPT_FAIL`):
    ///    - `Rotated`: peer proved shared ECDH key possession (`serverMac` valid) -> invalidates
    ///      stale caches/pools, persists verified endpoint, and reconnects directly to
    ///      `CONNECTED` + `wss://`.
    ///    - `PeerNotPaired` (`DECRYPT_FAIL`): kept as fallback while remaining candidates are
    ///      checked for rotation; if none authenticates, transitions to `UNVERIFIED` while
    ///      **preserving** existing `CryptPublicKey`, `PeerTransportSecurity`
    ///      (`min_transport_version >= 4`), and (for provisional discovery hints) SQLite
    ///      `port`/`host_info_list` until authenticated re-pairing completes.
    ///    - `Failed`: keeps existing credentials intact and stays `DISCONNECTED`.
    async fn handle_pin_mismatch_discovery(
        &self,
        info: &SyncRuntimeInfo,
        mismatched_endpoints: &[CandidateEndpoint],
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let app_instance_id = &info.app_instance_id;
        let mut first_not_paired: Option<(&CandidateEndpoint, VersionRelation, SpkiSha256)> = None;

        for candidate in mismatched_endpoints {
            match self
                .evaluate_pin_mismatch_candidate(app_instance_id, candidate)
                .await
            {
                CandidatePinRecovery::Rotated(relation) => {
                    return self
                        .complete_pin_rotation(info, candidate, relation, callback)
                        .await;
                }
                CandidatePinRecovery::PeerNotPaired {
                    relation,
                    observed_server_spki,
                } => {
                    if first_not_paired.is_none() {
                        first_not_paired = Some((candidate, relation, observed_server_spki));
                    }
                }
                CandidatePinRecovery::Rejected { evict_discovered } => {
                    if evict_discovered {
                        self.remove_discovered_pin_mismatch(
                            app_instance_id,
                            &candidate.host_info.host_address,
                            candidate.port,
                        );
                    }
                }
                CandidatePinRecovery::Failed => {}
            }
        }

        if let Some((fallback, relation, observed_server_spki)) = first_not_paired {
            callback.update_version_relation(relation);
            let to = fallback.host_and_port();
            tracing::info!(
                peer = %app_instance_id,
                endpoint = %to,
                provisional = fallback.from_discovery,
                "Peer presented a new TLS certificate and reported not paired (DECRYPT_FAIL); entering UNVERIFIED while preserving existing credentials until re-pairing succeeds"
            );
            self.set_unverified_observed_spki(app_instance_id, to, observed_server_spki);
            if fallback.from_discovery {
                self.set_provisional_unverified_target(app_instance_id, fallback.clone());
                if info.connect_state == sync_state::UNVERIFIED {
                    return Ok(sync_state::UNVERIFIED);
                }
                return self
                    .update_connect_state_async(info, sync_state::UNVERIFIED)
                    .await;
            }
            self.clear_provisional_unverified_target(app_instance_id);
            let prefix = Some(fallback.host_info.network_prefix_length);
            if info.connect_state == sync_state::UNVERIFIED
                && info.connect_host_address.as_deref()
                    == Some(fallback.host_info.host_address.as_str())
                && info.connect_network_prefix_length == prefix
            {
                return Ok(sync_state::UNVERIFIED);
            }
            return self
                .update_connect_state_at_async(
                    info,
                    sync_state::UNVERIFIED,
                    &fallback.host_info.host_address,
                    prefix,
                )
                .await;
        }

        self.clear_provisional_unverified_target(app_instance_id);
        self.clear_unverified_observed_spki(app_instance_id);
        if info.connect_state != sync_state::DISCONNECTED {
            tracing::info!(
                "{app_instance_id} no reachable host after pin-mismatch check, hostInfoList: {:?}",
                info.host_info_list
            );
            self.update_connect_state_async(info, sync_state::DISCONNECTED)
                .await?;
        }
        Ok(sync_state::DISCONNECTED)
    }

    async fn persist_authenticated_discovery_endpoint(
        &self,
        info: &SyncRuntimeInfo,
        endpoint: &CandidateEndpoint,
    ) -> Result<i32> {
        let dao = self.sync_runtime_info_dao.clone();
        let expected_create_time = info.create_time;
        let peer_id = info.app_instance_id.clone();
        let host_for_update = endpoint.host_info.clone();
        let endpoint_port = endpoint.port;
        tokio::task::spawn_blocking(move || {
            let Some(current) = dao.get_sync_runtime_info(&peer_id)? else {
                return Ok(sync_state::DISCONNECTED);
            };
            if current.create_time != expected_create_time {
                return Ok(current.connect_state);
            }
            let updated =
                dao.update_discovered_endpoint(&current, &host_for_update, endpoint_port)?;
            if updated {
                Ok(sync_state::CONNECTED)
            } else {
                Ok(dao
                    .get_sync_runtime_info(&peer_id)?
                    .map(|row| row.connect_state)
                    .unwrap_or(sync_state::DISCONNECTED))
            }
        })
        .await
        .map_err(|e| super::blocking_join_error("authenticated endpoint update failed", e))?
    }

    async fn authenticate_endpoint(
        &self,
        info: &SyncRuntimeInfo,
        endpoint: &CandidateEndpoint,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        self.authenticate_endpoint_with_ws(info, endpoint, None, callback)
            .await
    }

    async fn authenticate_endpoint_with_ws(
        &self,
        info: &SyncRuntimeInfo,
        endpoint: &CandidateEndpoint,
        verified_ws: Option<VerifiedEndpoint>,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let host = &endpoint.host_info.host_address;
        let prefix = Some(endpoint.host_info.network_prefix_length);
        if !endpoint.from_discovery {
            let state = self.authenticate(info, host, prefix, callback).await?;
            if state == sync_state::CONNECTED
                && let Some(socket) = verified_ws
                && !self.ws_sessions().is_connected(&info.app_instance_id)
            {
                self.ws_connector
                    .use_verified_endpoint(&info.app_instance_id, socket);
            }
            return Ok(state);
        }
        let app_instance_id = &info.app_instance_id;
        if !self.secure_store.exist_crypt_public_key(app_instance_id)? {
            tracing::info!("{app_instance_id} no public key");
            self.clear_provisional_unverified_target(app_instance_id);
            self.clear_unverified_observed_spki(app_instance_id);
            return self
                .update_connect_state_async(info, sync_state::DISCONNECTED)
                .await;
        }
        let heartbeat_state = self
            .heartbeat_with_pairing_grace(host, endpoint.port, app_instance_id, callback)
            .await;
        match decide_authenticate_outcome(heartbeat_state) {
            AuthenticateDecision::MarkConnectedAndUpgradeWs => {
                tracing::info!(
                    "heartbeat success {app_instance_id} {host} {} (from discovery)",
                    endpoint.port
                );
                let state = self
                    .persist_authenticated_discovery_endpoint(info, endpoint)
                    .await?;
                if state == sync_state::CONNECTED {
                    self.clear_discovered_pin_mismatches(app_instance_id);
                    self.clear_provisional_unverified_target(app_instance_id);
                    self.clear_unverified_observed_spki(app_instance_id);
                    if let Some(socket) = verified_ws
                        && !self.ws_sessions().is_connected(app_instance_id)
                    {
                        self.ws_connector
                            .use_verified_endpoint(app_instance_id, socket);
                    } else {
                        let connected_info = SyncRuntimeInfo {
                            port: i32::from(endpoint.port),
                            connect_host_address: Some(host.clone()),
                            connect_network_prefix_length: prefix,
                            connect_state: sync_state::CONNECTED,
                            ..info.clone()
                        };
                        self.attempt_websocket_upgrade(&connected_info, host);
                    }
                }
                Ok(state)
            }
            AuthenticateDecision::RevokeKeyAndToUnverified => {
                // Only a pinned mTLS transport cryptographically authenticated the server on a
                // provisional endpoint; never revoke a legacy v3 pairing key on an unauthenticated
                // plaintext `DECRYPT_FAIL` response.
                let authenticated_by_mtls = self
                    .secure_store
                    .peer_min_transport_version(app_instance_id)
                    .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION);
                if authenticated_by_mtls {
                    if info.connect_state == sync_state::UNVERIFIED {
                        // A ratcheted peer that kept its TLS certificate after unilaterally
                        // unpairing us stays UNVERIFIED while awaiting Pairing v3 re-verification,
                        // preserving local credentials and the provisional target.
                        return Ok(info.connect_state);
                    }
                    tracing::info!(
                        "heartbeat key mismatch {app_instance_id} on pinned provisional endpoint {host}:{}, re-authenticating",
                        endpoint.port
                    );
                    let store = self.secure_store.clone();
                    let peer_id = app_instance_id.to_owned();
                    tokio::task::spawn_blocking(move || store.delete_crypt_public_key(&peer_id))
                        .await
                        .map_err(|e| {
                            super::blocking_join_error("delete_crypt_public_key worker failed", e)
                        })??;
                } else {
                    tracing::warn!(
                        "ignoring unauthenticated heartbeat key mismatch for {app_instance_id} on provisional plaintext endpoint {host}:{}",
                        endpoint.port
                    );
                }
                self.clear_provisional_unverified_target(app_instance_id);
                self.clear_unverified_observed_spki(app_instance_id);
                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await
            }
            AuthenticateDecision::MarkIncompatible => {
                self.clear_provisional_unverified_target(app_instance_id);
                self.clear_unverified_observed_spki(app_instance_id);
                self.update_connect_state_async(info, sync_state::INCOMPATIBLE)
                    .await
            }
            AuthenticateDecision::MarkDisconnected => {
                if info.connect_state == sync_state::UNVERIFIED
                    && self
                        .secure_store
                        .peer_min_transport_version(app_instance_id)
                        .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION)
                {
                    // When a ratcheted peer kept its TLS cert after unilaterally unpairing us,
                    // `/sync/heartbeat` returns 401 UNTRUSTED_IDENTITY (mapped to DISCONNECTED).
                    // Probe pinned `/sync/tls/bootstrap/challenge`: if it confirms `DECRYPT_FAIL`,
                    // stay UNVERIFIED and preserve the provisional target until Pairing v3 runs.
                    let bootstrap_result = self
                        .sync_client_api
                        .bootstrap_tls_pin(app_instance_id, &endpoint.host_and_port())
                        .await;
                    if matches!(
                        classify_pin_mismatch_bootstrap(&bootstrap_result),
                        PinMismatchBootstrapOutcome::PeerNotPaired
                    ) {
                        return Ok(info.connect_state);
                    }
                }
                self.clear_provisional_unverified_target(app_instance_id);
                self.clear_unverified_observed_spki(app_instance_id);
                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await
            }
        }
    }

    async fn verify_v3_endpoint_with_ws_or_http(
        &self,
        peer_id: &str,
        target: &HostAndPort,
        key: &Arc<SecureMessageProcessor>,
    ) -> (bool, Option<VerifiedEndpoint>) {
        let socket = if self.ws_sessions().is_connected(peer_id) {
            None
        } else {
            tokio::time::timeout(
                SLOW_TIMEOUT,
                self.ws_connector
                    .verify_endpoint(peer_id, target, key.clone()),
            )
            .await
            .ok()
            .flatten()
        };
        if socket.is_some() {
            return (true, socket);
        }
        let http_ok = self
            .sync_client_api
            .verify_endpoint(peer_id, target, key)
            .await;
        (http_ok, None)
    }

    /// Heartbeats `host` with the trusted key, or, without one, offers the device for pairing.
    async fn authenticate(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let app_instance_id = &info.app_instance_id;
        if !self.secure_store.exist_crypt_public_key(app_instance_id)? {
            tracing::info!("{app_instance_id} no public key");
            return self.to_unverified(info, host, prefix).await;
        }
        let heartbeat_state = self
            .heartbeat_with_pairing_grace(host, port(info), app_instance_id, callback)
            .await;
        match decide_authenticate_outcome(heartbeat_state) {
            AuthenticateDecision::MarkConnectedAndUpgradeWs => {
                tracing::info!("heartbeat success {app_instance_id} {host} {}", info.port);
                let state = self
                    .update_connect_state_at_async(info, sync_state::CONNECTED, host, prefix)
                    .await?;
                self.clear_discovered_pin_mismatches(app_instance_id);
                self.clear_provisional_unverified_target(app_instance_id);
                self.clear_unverified_observed_spki(app_instance_id);
                self.attempt_websocket_upgrade(info, host);
                Ok(state)
            }
            AuthenticateDecision::RevokeKeyAndToUnverified => {
                tracing::info!("heartbeat key mismatch {app_instance_id}, re-authenticating");
                let store = self.secure_store.clone();
                let peer_id = app_instance_id.to_owned();
                tokio::task::spawn_blocking(move || store.delete_crypt_public_key(&peer_id))
                    .await
                    .map_err(|e| {
                        super::blocking_join_error("delete_crypt_public_key worker failed", e)
                    })??;
                self.to_unverified(info, host, prefix).await
            }
            AuthenticateDecision::MarkIncompatible => {
                self.update_connect_state_at_async(info, sync_state::INCOMPATIBLE, host, prefix)
                    .await
            }
            // At the address actually tried: reverting to the snapshot's address would make
            // the address flip within one pass, which the handler reads as a change.
            AuthenticateDecision::MarkDisconnected => {
                self.update_connect_state_at_async(info, sync_state::DISCONNECTED, host, prefix)
                    .await
            }
        }
    }

    /// Kotlin `tryTokenCacheOrUnverified` without the token cache (v1 QR pairing is not
    /// ported): offer the device for pairing if it still answers with this version.
    async fn to_unverified(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
    ) -> Result<i32> {
        let target_port = port(info);
        if self.is_self_endpoint(host, target_port) {
            return self
                .update_connect_state_async(info, sync_state::DISCONNECTED)
                .await;
        }
        let telnet = self
            .telnet_helper
            .telnet_for_peer(host, target_port, Some(&info.app_instance_id), FAST_TIMEOUT)
            .await;
        let identity_accepted = telnet
            .as_ref()
            .is_some_and(|r| self.telnet_identity_accepted(r, &info.app_instance_id));
        match decide_to_unverified_outcome(
            telnet.as_ref().map(|r| r.version_relation),
            identity_accepted,
        ) {
            ToUnverifiedDecision::Disconnected { identity_mismatch } => {
                if identity_mismatch {
                    tracing::info!(
                        "{} to_unverified identity mismatch ({:?}), disconnecting from {host}",
                        info.app_instance_id,
                        telnet.and_then(|r| r.peer_app_instance_id),
                    );
                }
                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await
            }
            ToUnverifiedDecision::Unverified => {
                tracing::info!(
                    "{} to unverified {host} {}",
                    info.app_instance_id,
                    info.port
                );
                self.update_connect_state_at_async(info, sync_state::UNVERIFIED, host, prefix)
                    .await
            }
            ToUnverifiedDecision::Incompatible => {
                self.update_connect_state_at_async(info, sync_state::INCOMPATIBLE, host, prefix)
                    .await
            }
        }
    }

    /// An UNVERIFIED device on a poll: connect if pairing has since saved its key, otherwise
    /// check it is still there.
    async fn resolve_unverified(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
        force_resolve: bool,
    ) -> Result<i32> {
        let stored_port = port(info);
        // Pairing v3 saves the peer's key outside the resolver, and SPKI-mismatch recovery
        // preserves existing credentials while waiting for re-pairing.
        if self
            .secure_store
            .exist_crypt_public_key(&info.app_instance_id)?
        {
            let is_ratcheted = self
                .secure_store
                .peer_min_transport_version(&info.app_instance_id)?
                >= MAX_TRANSPORT_VERSION;
            if is_ratcheted {
                let current_target = if let Some(provisional) =
                    self.provisional_unverified_target(&info.app_instance_id)
                {
                    provisional
                } else if let Some(host) = &info.connect_host_address {
                    CandidateEndpoint::from_stored(
                        HostInfo {
                            network_prefix_length: info
                                .connect_network_prefix_length
                                .unwrap_or(if host.contains(':') { 128 } else { 32 }),
                            host_address: host.clone(),
                            last_seen: 0,
                        },
                        stored_port,
                    )
                } else {
                    return self
                        .update_connect_state_async(info, sync_state::DISCONNECTED)
                        .await;
                };

                let current_host = &current_target.host_info.host_address;
                let current_port = current_target.port;
                if self.is_self_endpoint(current_host, current_port) {
                    self.clear_provisional_unverified_target(&info.app_instance_id);
                    self.clear_unverified_observed_spki(&info.app_instance_id);
                    return self
                        .update_connect_state_async(info, sync_state::DISCONNECTED)
                        .await;
                }

                return match self
                    .telnet_helper
                    .probe_host(
                        current_host,
                        current_port,
                        Some(&info.app_instance_id),
                        FAST_TIMEOUT,
                    )
                    .await
                {
                    TelnetProbeOutcome::Success(result) => {
                        if self.telnet_identity_accepted(&result, &info.app_instance_id) {
                            self.note_telnet_v4_capability(&info.app_instance_id, &result);
                            callback.update_version_relation(result.version_relation);
                            if result.version_relation == VersionRelation::EqualTo {
                                self.authenticate_endpoint(info, &current_target, callback)
                                    .await
                            } else {
                                self.clear_provisional_unverified_target(&info.app_instance_id);
                                self.clear_unverified_observed_spki(&info.app_instance_id);
                                if current_target.from_discovery {
                                    self.update_connect_state_async(info, sync_state::INCOMPATIBLE)
                                        .await
                                } else {
                                    self.update_connect_state_at_async(
                                        info,
                                        sync_state::INCOMPATIBLE,
                                        current_host,
                                        info.connect_network_prefix_length,
                                    )
                                    .await
                                }
                            }
                        } else {
                            self.clear_provisional_unverified_target(&info.app_instance_id);
                            self.clear_unverified_observed_spki(&info.app_instance_id);
                            self.update_connect_state_async(info, sync_state::DISCONNECTED)
                                .await
                        }
                    }
                    TelnetProbeOutcome::PinMismatch => {
                        // Priority 1: strictly probe any remaining known (DB and provisional
                        // discovery) addresses with our original pinned SPKI so an authentic
                        // returning/multi-address peer auto-recovers directly to CONNECTED.
                        let exclude_db_host =
                            (current_port == stored_port).then_some(current_host.as_str());
                        let mut other_db_candidates =
                            self.ranked_candidate_hosts_for(info, exclude_db_host);
                        if stored_port > 0
                            && let Some(stored_connect_host) = &info.connect_host_address
                            && exclude_db_host != Some(stored_connect_host.as_str())
                            && !self.is_self_endpoint(stored_connect_host, stored_port)
                            && !other_db_candidates
                                .iter()
                                .any(|h| h.host_address == *stored_connect_host)
                        {
                            other_db_candidates.push(HostInfo {
                                network_prefix_length: info
                                    .connect_network_prefix_length
                                    .unwrap_or(if stored_connect_host.contains(':') {
                                        128
                                    } else {
                                        32
                                    }),
                                host_address: stored_connect_host.clone(),
                                last_seen: 0,
                            });
                        }

                        let mut already_probed: HashSet<(String, u16)> = HashSet::new();
                        already_probed.insert((current_host.clone(), current_port));
                        for candidate in &other_db_candidates {
                            already_probed.insert((candidate.host_address.clone(), stored_port));
                        }

                        let other_outcome = if !other_db_candidates.is_empty() && stored_port > 0 {
                            Some(
                                self.telnet_helper
                                    .switch_host_detailed(
                                        &other_db_candidates,
                                        stored_port,
                                        Some(&info.app_instance_id),
                                        SLOW_TIMEOUT,
                                    )
                                    .await,
                            )
                        } else {
                            None
                        };
                        if let Some((matched_host, matched_result)) =
                            other_outcome.as_ref().and_then(|o| o.matched.clone())
                            && self.telnet_identity_accepted(&matched_result, &info.app_instance_id)
                        {
                            self.note_telnet_v4_capability(&info.app_instance_id, &matched_result);
                            callback.update_version_relation(matched_result.version_relation);
                            let matched_prefix = Some(matched_host.network_prefix_length);
                            self.clear_provisional_unverified_target(&info.app_instance_id);
                            self.clear_unverified_observed_spki(&info.app_instance_id);
                            return if matched_result.version_relation == VersionRelation::EqualTo {
                                tracing::info!(
                                    "{} authentic pinned peer recovered on {}:{stored_port} while old host {current_host}:{current_port} had SPKI mismatch",
                                    info.app_instance_id,
                                    matched_host.host_address
                                );
                                self.authenticate(
                                    info,
                                    &matched_host.host_address,
                                    matched_prefix,
                                    callback,
                                )
                                .await
                            } else {
                                self.update_connect_state_at_async(
                                    info,
                                    sync_state::INCOMPATIBLE,
                                    &matched_host.host_address,
                                    matched_prefix,
                                )
                                .await
                            };
                        }

                        let (disc_match, disc_mismatched) = self
                            .probe_discovered_pin_mismatches(
                                &info.app_instance_id,
                                &already_probed,
                                SLOW_TIMEOUT,
                            )
                            .await;
                        if let Some((matched_ep, matched_result)) = disc_match {
                            self.note_telnet_v4_capability(&info.app_instance_id, &matched_result);
                            callback.update_version_relation(matched_result.version_relation);
                            return if matched_result.version_relation == VersionRelation::EqualTo {
                                tracing::info!(
                                    "{} authentic pinned peer recovered on discovered {}:{} while old host {current_host}:{current_port} had SPKI mismatch",
                                    info.app_instance_id,
                                    matched_ep.host_info.host_address,
                                    matched_ep.port
                                );
                                self.authenticate_endpoint(info, &matched_ep, callback)
                                    .await
                            } else {
                                self.clear_provisional_unverified_target(&info.app_instance_id);
                                self.clear_unverified_observed_spki(&info.app_instance_id);
                                self.update_connect_state_async(info, sync_state::INCOMPATIBLE)
                                    .await
                            };
                        }

                        // Priority 2: if any alternate candidate presented a new certificate,
                        // attempt ECDH-authenticated cert rotation so a legitimately rotated peer
                        // on a second address/port auto-heals even while the old address keeps
                        // returning DECRYPT_FAIL. Unauthenticated alternates are ignored so any
                        // open UNVERIFIED dialog stays undisturbed.
                        let mut other_mismatched: Vec<CandidateEndpoint> = Vec::new();
                        let mut seen_other: HashSet<(String, u16)> = HashSet::new();
                        if let Some(outcome) = other_outcome {
                            for host_info in outcome.pin_mismatched_hosts {
                                if seen_other.insert((host_info.host_address.clone(), stored_port))
                                {
                                    other_mismatched.push(CandidateEndpoint::from_stored(
                                        host_info,
                                        stored_port,
                                    ));
                                }
                            }
                        }
                        for ep in disc_mismatched {
                            if seen_other.insert((ep.host_info.host_address.clone(), ep.port)) {
                                other_mismatched.push(ep);
                            }
                        }
                        if !other_mismatched.is_empty()
                            && let Some(rotated_state) = self
                                .try_rotate_pin_on_candidates(info, &other_mismatched, callback)
                                .await?
                        {
                            return Ok(rotated_state);
                        }

                        // Priority 3: verify the current UNVERIFIED target is still online with an
                        // eligible Protocol v4 identity, and retry ECDH-authenticated certificate
                        // rotation on explicit Refresh (`ForceResolve`) or whenever the observed
                        // certificate SPKI changed since the last `PeerNotPaired` observation.
                        let Some(unpinned) = self
                            .telnet_helper
                            .probe_unpinned_tls_identity(current_host, current_port, SLOW_TIMEOUT)
                            .await
                        else {
                            self.clear_provisional_unverified_target(&info.app_instance_id);
                            self.clear_unverified_observed_spki(&info.app_instance_id);
                            return self
                                .update_connect_state_async(info, sync_state::DISCONNECTED)
                                .await;
                        };
                        match classify_unpinned_v4_identity(
                            &info.app_instance_id,
                            unpinned.telnet_result.peer_app_instance_id.as_deref(),
                            unpinned.telnet_result.max_transport_version,
                            unpinned.telnet_result.version_relation,
                        ) {
                            PinMismatchIdentityVerdict::EligibleV4Peer => {
                                callback.update_version_relation(
                                    unpinned.telnet_result.version_relation,
                                );
                                let endpoint = current_target.host_and_port();
                                let observed_spki = unpinned.observed_server_spki;
                                let last_checked =
                                    self.unverified_observed_spki(&info.app_instance_id);
                                if should_retry_unverified_pin_rotation(
                                    force_resolve,
                                    last_checked.as_ref(),
                                    &endpoint,
                                    &observed_spki,
                                ) {
                                    let bootstrap_result = self
                                        .sync_client_api
                                        .bootstrap_tls_pin_with_override(
                                            &info.app_instance_id,
                                            &endpoint,
                                            Some(observed_spki),
                                        )
                                        .await;
                                    match classify_pin_mismatch_bootstrap(&bootstrap_result) {
                                        PinMismatchBootstrapOutcome::Rotated => {
                                            return self
                                                .complete_pin_rotation(
                                                    info,
                                                    &current_target,
                                                    unpinned.telnet_result.version_relation,
                                                    callback,
                                                )
                                                .await;
                                        }
                                        PinMismatchBootstrapOutcome::PeerNotPaired => {
                                            self.set_unverified_observed_spki(
                                                &info.app_instance_id,
                                                endpoint,
                                                observed_spki,
                                            );
                                        }
                                        PinMismatchBootstrapOutcome::Failed => {
                                            tracing::debug!(
                                                peer = %info.app_instance_id,
                                                endpoint = %endpoint,
                                                "UNVERIFIED current-target cert rotation retry did not verify ({:?}); staying UNVERIFIED",
                                                bootstrap_result.err()
                                            );
                                        }
                                    }
                                }
                                // Peer is still online with the new SPKI — stay UNVERIFIED
                                // without disturbing an open pairing dialog.
                                Ok(info.connect_state)
                            }
                            PinMismatchIdentityVerdict::IncompatibleV4Peer(relation) => {
                                callback.update_version_relation(relation);
                                self.clear_provisional_unverified_target(&info.app_instance_id);
                                self.clear_unverified_observed_spki(&info.app_instance_id);
                                if current_target.from_discovery {
                                    self.update_connect_state_async(info, sync_state::INCOMPATIBLE)
                                        .await
                                } else {
                                    self.update_connect_state_at_async(
                                        info,
                                        sync_state::INCOMPATIBLE,
                                        current_host,
                                        info.connect_network_prefix_length,
                                    )
                                    .await
                                }
                            }
                            PinMismatchIdentityVerdict::GhostIp
                            | PinMismatchIdentityVerdict::DowngradeRefused => {
                                if current_target.from_discovery {
                                    self.remove_discovered_pin_mismatch(
                                        &info.app_instance_id,
                                        current_host,
                                        current_port,
                                    );
                                }
                                self.clear_provisional_unverified_target(&info.app_instance_id);
                                self.clear_unverified_observed_spki(&info.app_instance_id);
                                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                                    .await
                            }
                        }
                    }
                    TelnetProbeOutcome::Failed => {
                        // Current UNVERIFIED host is gone (e.g. moved networks back to the
                        // authentic pinned peer on a different IP): clear provisional target and
                        // run normal discovery so preserved credentials can reconnect automatically.
                        self.clear_provisional_unverified_target(&info.app_instance_id);
                        self.clear_unverified_observed_spki(&info.app_instance_id);
                        self.discover_and_connect(info, callback).await
                    }
                };
            }
            if let Some(provisional) = self.provisional_unverified_target(&info.app_instance_id) {
                let prov_host = &provisional.host_info.host_address;
                let prov_port = provisional.port;
                if self.is_self_endpoint(prov_host, prov_port) {
                    self.clear_provisional_unverified_target(&info.app_instance_id);
                    return self
                        .update_connect_state_async(info, sync_state::DISCONNECTED)
                        .await;
                }
                let prov_target = provisional.host_and_port();
                if let Ok(key) = self
                    .secure_store
                    .get_message_processor(&info.app_instance_id)
                {
                    // If Pairing v3 just completed (saving the new key) or the target already holds
                    // our shared key, authenticate and persist the verified endpoint. Reuse the
                    // same bounded WebSocket proof + HTTP proof fallback used during initial manual
                    // probing so legacy Kotlin peers (which have `/ws/sync` but no HTTP
                    // `/sync/heartbeat/proof/{nonce}` route) recover cleanly.
                    let (prov_verified, prov_ws) = self
                        .verify_v3_endpoint_with_ws_or_http(
                            &info.app_instance_id,
                            &prov_target,
                            &key,
                        )
                        .await;
                    if prov_verified {
                        return self
                            .authenticate_endpoint_with_ws(info, &provisional, prov_ws, callback)
                            .await;
                    }
                    // Otherwise check whether the authentic stored peer returned on its known address
                    // so preserved credentials auto-recover without deleting any key.
                    if let Some(stored_host) = &info.connect_host_address
                        && stored_port > 0
                        && !self.is_self_endpoint(stored_host, stored_port)
                    {
                        let stored_target = HostAndPort::new(stored_host, stored_port);
                        let (stored_verified, stored_ws) = self
                            .verify_v3_endpoint_with_ws_or_http(
                                &info.app_instance_id,
                                &stored_target,
                                &key,
                            )
                            .await;
                        if stored_verified {
                            self.clear_provisional_unverified_target(&info.app_instance_id);
                            let state = self
                                .authenticate(
                                    info,
                                    stored_host,
                                    info.connect_network_prefix_length,
                                    callback,
                                )
                                .await?;
                            if state == sync_state::CONNECTED
                                && let Some(socket) = stored_ws
                                && !self.ws_sessions().is_connected(&info.app_instance_id)
                            {
                                self.ws_connector
                                    .use_verified_endpoint(&info.app_instance_id, socket);
                            }
                            return Ok(state);
                        }
                    }
                }
                let telnet = self
                    .telnet_helper
                    .telnet_for_peer(
                        prov_host,
                        prov_port,
                        Some(&info.app_instance_id),
                        FAST_TIMEOUT,
                    )
                    .await;
                let identity_accepted = telnet
                    .as_ref()
                    .is_some_and(|r| self.telnet_identity_accepted(r, &info.app_instance_id));
                return match decide_resolve_unverified_outcome(
                    telnet.as_ref().map(|r| r.version_relation),
                    identity_accepted,
                ) {
                    ResolveUnverifiedDecision::KeepUnverified { relation } => {
                        callback.update_version_relation(relation);
                        Ok(info.connect_state)
                    }
                    ResolveUnverifiedDecision::MarkIncompatible { relation } => {
                        callback.update_version_relation(relation);
                        self.clear_provisional_unverified_target(&info.app_instance_id);
                        self.update_connect_state_async(info, sync_state::INCOMPATIBLE)
                            .await
                    }
                    ResolveUnverifiedDecision::MarkDisconnected { .. } => {
                        self.clear_provisional_unverified_target(&info.app_instance_id);
                        self.discover_and_connect(info, callback).await
                    }
                };
            }
            let Some(host) = &info.connect_host_address else {
                return self
                    .update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await;
            };
            if self.is_self_endpoint(host, stored_port) {
                return self
                    .update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await;
            }
            return self
                .authenticate(info, host, info.connect_network_prefix_length, callback)
                .await;
        }

        self.clear_provisional_unverified_target(&info.app_instance_id);
        self.clear_unverified_observed_spki(&info.app_instance_id);
        let Some(host) = &info.connect_host_address else {
            return self
                .update_connect_state_async(info, sync_state::DISCONNECTED)
                .await;
        };
        if self.is_self_endpoint(host, stored_port) {
            return self
                .update_connect_state_async(info, sync_state::DISCONNECTED)
                .await;
        }
        let prefix = info.connect_network_prefix_length;
        let telnet = self
            .telnet_helper
            .telnet_for_peer(host, stored_port, Some(&info.app_instance_id), FAST_TIMEOUT)
            .await;
        let identity_accepted = telnet
            .as_ref()
            .is_some_and(|r| self.telnet_identity_accepted(r, &info.app_instance_id));
        match decide_resolve_unverified_outcome(
            telnet.as_ref().map(|r| r.version_relation),
            identity_accepted,
        ) {
            ResolveUnverifiedDecision::MarkDisconnected { identity_mismatch } => {
                if identity_mismatch {
                    tracing::info!(
                        "{} resolve_unverified identity mismatch ({:?}), disconnecting from {host}",
                        info.app_instance_id,
                        telnet.and_then(|r| r.peer_app_instance_id),
                    );
                }
                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await
            }
            ResolveUnverifiedDecision::KeepUnverified { relation } => {
                callback.update_version_relation(relation);
                Ok(info.connect_state)
            }
            ResolveUnverifiedDecision::MarkIncompatible { relation } => {
                callback.update_version_relation(relation);
                self.update_connect_state_at_async(info, sync_state::INCOMPATIBLE, host, prefix)
                    .await
            }
        }
    }

    /// A CONNECTED device on a poll: heartbeat its current address.
    async fn verify_connection(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        if self.ws_sessions().is_connected(&info.app_instance_id) {
            let has_key = self
                .secure_store
                .exist_crypt_public_key(&info.app_instance_id)?;
            if has_key {
                self.mark_peer_authenticated(&info.app_instance_id);
                self.cancel_ws_fallback(&info.app_instance_id);
            }
            let ws_is_tls = self.ws_sessions().is_session_tls(&info.app_instance_id);
            let (min_transport_version, needs_bootstrap, non_self_http_host) =
                if has_key && ws_is_tls == Some(false) {
                    let min_transport_version = self
                        .secure_store
                        .peer_min_transport_version(&info.app_instance_id)
                        .ok();
                    let needs_bootstrap = super::state_machine::needs_v4_bootstrap(
                        self.is_peer_v4_capable(&info.app_instance_id),
                        min_transport_version,
                        has_key,
                    );
                    let upgrade_possible = min_transport_version
                        .is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
                        || needs_bootstrap;
                    let non_self_http_host = if upgrade_possible {
                        info.connect_host_address
                            .as_deref()
                            .filter(|host| !self.is_self_endpoint(host, port(info)))
                    } else {
                        None
                    };
                    (min_transport_version, needs_bootstrap, non_self_http_host)
                } else {
                    (None, false, None)
                };
            let action = decide_connected_ws_verify(
                has_key,
                ws_is_tls,
                min_transport_version,
                needs_bootstrap,
                info.connect_host_address.is_some(),
                non_self_http_host.is_some(),
                self.is_pending_heartbeat_advertise(&info.app_instance_id),
            );
            match action {
                ConnectedWsVerifyAction::CloseWsAndFallbackToHttp => {
                    self.ws_sessions().close_peer(&info.app_instance_id);
                }
                ConnectedWsVerifyAction::CloseRatchetedPlaintextWs {
                    can_upgrade_http_host,
                } => {
                    if self
                        .ws_sessions()
                        .close_plaintext_peer(&info.app_instance_id)
                        && can_upgrade_http_host
                        && let Some(host) = non_self_http_host
                    {
                        self.attempt_websocket_upgrade(info, host);
                    }
                    return Ok(info.connect_state);
                }
                ConnectedWsVerifyAction::TryV4BootstrapThenUpgradeWs => {
                    if let Some(host) = non_self_http_host
                        && matches!(
                            self.try_tls_bootstrap(&info.app_instance_id, host, port(info))
                                .await,
                            TlsBootstrapOutcome::Upgraded | TlsBootstrapOutcome::AlreadyUpgraded
                        )
                    {
                        if self
                            .ws_sessions()
                            .close_plaintext_peer(&info.app_instance_id)
                        {
                            self.attempt_websocket_upgrade(info, host);
                        }
                        return Ok(info.connect_state);
                    }
                    if self.is_pending_heartbeat_advertise(&info.app_instance_id)
                        && let Some(host) = &info.connect_host_address
                    {
                        self.flush_pending_heartbeat_advertise(
                            host,
                            port(info),
                            &info.app_instance_id,
                        )
                        .await;
                    }
                    return Ok(info.connect_state);
                }
                ConnectedWsVerifyAction::FlushPendingAdvertise => {
                    if let Some(host) = &info.connect_host_address {
                        self.flush_pending_heartbeat_advertise(
                            host,
                            port(info),
                            &info.app_instance_id,
                        )
                        .await;
                    }
                    return Ok(info.connect_state);
                }
                ConnectedWsVerifyAction::StayConnected => {
                    return Ok(info.connect_state);
                }
            }
        }
        let Some(host) = &info.connect_host_address else {
            return self.discover_and_connect(info, callback).await;
        };
        if self.is_self_endpoint(host, port(info)) {
            return self.discover_and_connect(info, callback).await;
        }
        let prefix = info.connect_network_prefix_length;
        let app_instance_id = &info.app_instance_id;
        // The address itself, whether or not it is still in the host list: with the list
        // capped, a live connect address can be evicted by newer ones.
        let heartbeat_state = self
            .heartbeat_with_pairing_grace(host, port(info), app_instance_id, callback)
            .await;
        match decide_verify_heartbeat_outcome(heartbeat_state) {
            VerifyHeartbeatDecision::KeepConnectedAndUpgradeWs => {
                self.attempt_websocket_upgrade(info, host);
                Ok(info.connect_state)
            }
            VerifyHeartbeatDecision::RevokeKeyAndToUnverified => {
                tracing::info!("connection key mismatch {app_instance_id}, re-authenticating");
                let store = self.secure_store.clone();
                let peer_id = app_instance_id.to_owned();
                tokio::task::spawn_blocking(move || store.delete_crypt_public_key(&peer_id))
                    .await
                    .map_err(|e| {
                        super::blocking_join_error("delete_crypt_public_key worker failed", e)
                    })??;
                self.to_unverified(info, host, prefix).await
            }
            VerifyHeartbeatDecision::MarkIncompatible => {
                self.update_connect_state_at_async(info, sync_state::INCOMPATIBLE, host, prefix)
                    .await
            }
            VerifyHeartbeatDecision::SwitchViaDiscovery => {
                // Switch in the same pass instead of showing a disconnect first: an address
                // change goes CONNECTED → CONNECTING → CONNECTED, and with nothing reachable
                // discovery writes DISCONNECTED itself.
                tracing::info!(
                    "{app_instance_id} heartbeat failed on {host}, switching via discovery"
                );
                self.discover_and_connect(info, callback).await
            }
        }
    }

    /// Runs [`Self::heartbeat`] with post-commit protection for newly paired v3 peers:
    /// - During the short burst-retry grace immediately after accepting/re-serving a commit,
    ///   retries transient `UNMATCHED` / `DISCONNECTED` responses while the initiator finishes
    ///   validating the ACK and persisting our key.
    /// - For as long as the unconfirmed commit receipt remains retryable (receipt TTL), defers
    ///   key deletion by returning `DISCONNECTED` instead of `UNMATCHED`. Normal mismatch cleanup
    ///   resumes immediately once the peer completes an authenticated exchange or the receipt
    ///   expires (Kotlin `#5385`).
    async fn heartbeat_with_pairing_grace(
        &self,
        host: &str,
        port: u16,
        app_instance_id: &str,
        callback: &ResolveCallback,
    ) -> i32 {
        let mut state = self.heartbeat(host, port, app_instance_id, callback).await;
        if should_retry_post_pairing_heartbeat(
            state,
            self.is_within_pairing_commit_grace(app_instance_id),
        ) {
            for attempt in 1..=POST_PAIRING_HEARTBEAT_MAX_RETRIES {
                tracing::info!(
                    "heartbeat returned state={state} for {app_instance_id} during post-pairing commit grace; retrying ({attempt}/{POST_PAIRING_HEARTBEAT_MAX_RETRIES})"
                );
                tokio::time::sleep(POST_PAIRING_HEARTBEAT_RETRY_DELAY).await;
                state = self.heartbeat(host, port, app_instance_id, callback).await;
                if !should_retry_post_pairing_heartbeat(
                    state,
                    self.is_within_pairing_commit_grace(app_instance_id),
                ) {
                    break;
                }
            }
        }
        let protected = apply_unconfirmed_commit_protection(
            state,
            self.has_unconfirmed_pairing_commit(app_instance_id),
        );
        if protected != state {
            tracing::info!(
                "deferring key clear for {app_instance_id} while pairing v3 commit receipt is still retryable"
            );
        }
        protected
    }
}
