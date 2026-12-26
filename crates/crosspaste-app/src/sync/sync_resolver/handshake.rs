//! Connection state machine execution: resolve, discover/authenticate, verify, unverified
//! handling, post-pairing commit grace retries, and 2-Step Protocol v4 TLS bootstrap.
//!
//! Pure state-transition decisions live in [`super::state_machine`]; this file drives the
//! asynchronous network probes, persistence writes, and timers.

use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT, TelnetProbeOutcome};
use crate::sync::sync_event::ResolveCallback;

use super::discovery::HostDiscoveryOutcome;
use super::state_machine::{
    AuthenticateDecision, ConnectedWsVerifyAction, DiscoverOutcome, PinMismatchBootstrapOutcome,
    PinMismatchIdentityVerdict, ResolveEntryAction, ResolveUnverifiedDecision,
    ToUnverifiedDecision, VerifyHeartbeatDecision, apply_unconfirmed_commit_protection,
    classify_pin_mismatch_bootstrap, classify_unpinned_v4_identity, decide_authenticate_outcome,
    decide_connected_ws_verify, decide_discover_outcome, decide_extension_resolve,
    decide_resolve_entry, decide_resolve_unverified_outcome, decide_to_unverified_outcome,
    decide_verify_heartbeat_outcome, should_check_inbound_ws_reverse_channel,
    should_retry_post_pairing_heartbeat, should_use_inbound_ws_reverse_channel,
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
                    self.resolve_unverified(info, callback).await?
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
                host_info,
                version_relation,
            } => Some((host_info, version_relation)),
            HostDiscoveryOutcome::PinMismatch { mismatched_hosts } => {
                return self
                    .handle_pin_mismatch_discovery(info, &mismatched_hosts, callback)
                    .await;
            }
            HostDiscoveryOutcome::Unreachable => None,
        };
        match decide_discover_outcome(discovered.as_ref().map(|(_, rel)| *rel), info.connect_state)
        {
            DiscoverOutcome::Unreachable {
                persist_disconnected,
            } => {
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
                let (host_info, version_relation) =
                    discovered.expect("incompatible outcome carries discovered host");
                callback.update_version_relation(version_relation);
                let host = host_info.host_address;
                let prefix = Some(host_info.network_prefix_length);
                if log_change {
                    tracing::info!(
                        "{} version incompatible: {version_relation:?}",
                        info.app_instance_id
                    );
                }
                self.update_connect_state_at_async(info, sync_state::INCOMPATIBLE, &host, prefix)
                    .await
            }
            DiscoverOutcome::ProceedToAuthenticate => {
                let (host_info, version_relation) =
                    discovered.expect("proceed outcome carries discovered host");
                callback.update_version_relation(version_relation);
                let host = host_info.host_address;
                let prefix = Some(host_info.network_prefix_length);
                tracing::info!("{} {host} to connecting", info.app_instance_id);
                self.update_connect_state_at_async(info, sync_state::CONNECTING, &host, prefix)
                    .await?;
                self.authenticate(info, &host, prefix, callback).await
            }
        }
    }

    /// Handles the case where all pinned candidate probes failed and at least one candidate
    /// answered TLS with a mismatched SPKI fingerprint:
    /// 1. Rejects Ghost IP reuse and protocol downgrades via anonymous TLS 1.3 `/sync/telnet`
    ///    (zero plaintext fallback, no address-advertisement header).
    /// 2. Runs ECDH-authenticated 2-Step TLS Bootstrap pinned to the observed candidate SPKI:
    ///    - `Rotated`: peer proved shared ECDH key possession (`serverMac` valid) -> invalidates
    ///      stale caches/pools and reconnects directly to `CONNECTED` + `wss://`.
    ///    - `PeerNotPaired` (`DECRYPT_FAIL`): peer wiped/reinstalled -> transitions to
    ///      `UNVERIFIED` so the user can re-verify via Pairing v3 or QR without removing the
    ///      device, while **preserving** existing `CryptPublicKey` and `PeerTransportSecurity`
    ///      (`min_transport_version >= 4`) until authenticated re-pairing completes.
    ///    - `Failed`: keeps existing credentials intact and stays `DISCONNECTED`.
    async fn handle_pin_mismatch_discovery(
        &self,
        info: &SyncRuntimeInfo,
        mismatched_hosts: &[HostInfo],
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let app_instance_id = &info.app_instance_id;
        let target_port = port(info);

        for host_info in mismatched_hosts {
            if self.is_self_endpoint(&host_info.host_address, target_port) {
                continue;
            }
            let Some(probe) = self
                .telnet_helper
                .probe_unpinned_tls_identity(&host_info.host_address, target_port, SLOW_TIMEOUT)
                .await
            else {
                continue;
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
                        "{app_instance_id} pin mismatch on {}:{target_port} belongs to {:?} (ghost IP), skipping",
                        host_info.host_address,
                        telnet_result.peer_app_instance_id
                    );
                    continue;
                }
                PinMismatchIdentityVerdict::DowngradeRefused => {
                    tracing::warn!(
                        "{app_instance_id} pin mismatch host {}:{target_port} does not advertise Protocol v4 ({:?}), refusing downgrade",
                        host_info.host_address,
                        telnet_result.max_transport_version
                    );
                    continue;
                }
                PinMismatchIdentityVerdict::IncompatibleV4Peer(relation) => {
                    tracing::info!(
                        "{app_instance_id} pin mismatch host {}:{target_port} has incompatible version ({relation:?}), skipping",
                        host_info.host_address
                    );
                    continue;
                }
                PinMismatchIdentityVerdict::EligibleV4Peer => {}
            }

            self.note_peer_v4_capable(app_instance_id);
            callback.update_version_relation(telnet_result.version_relation);

            let to = HostAndPort::new(&host_info.host_address, target_port);
            let bootstrap_result = self
                .sync_client_api
                .bootstrap_tls_pin_with_override(
                    app_instance_id,
                    &to,
                    Some(probe.observed_server_spki),
                )
                .await;
            match classify_pin_mismatch_bootstrap(&bootstrap_result) {
                PinMismatchBootstrapOutcome::Rotated => {
                    tracing::info!(
                        peer = %app_instance_id,
                        endpoint = %to,
                        "Rotated TLS SPKI pin via ECDH-authenticated bootstrap"
                    );
                    self.telnet_helper
                        .invalidate_endpoint_cache(&host_info.host_address, target_port);
                    self.ws_sessions().close_plaintext_peer(app_instance_id);
                    self.forget_last_advertised(app_instance_id);
                    let prefix = Some(host_info.network_prefix_length);
                    self.update_connect_state_at_async(
                        info,
                        sync_state::CONNECTING,
                        &host_info.host_address,
                        prefix,
                    )
                    .await?;
                    return self
                        .authenticate(info, &host_info.host_address, prefix, callback)
                        .await;
                }
                PinMismatchBootstrapOutcome::PeerNotPaired => {
                    tracing::info!(
                        peer = %app_instance_id,
                        endpoint = %to,
                        "Peer presented a new TLS certificate and reported not paired (DECRYPT_FAIL); entering UNVERIFIED while preserving existing credentials until re-pairing succeeds"
                    );
                    let prefix = Some(host_info.network_prefix_length);
                    if info.connect_state == sync_state::UNVERIFIED
                        && info.connect_host_address.as_deref()
                            == Some(host_info.host_address.as_str())
                        && info.connect_network_prefix_length == prefix
                    {
                        return Ok(sync_state::UNVERIFIED);
                    }
                    return self
                        .update_connect_state_at_async(
                            info,
                            sync_state::UNVERIFIED,
                            &host_info.host_address,
                            prefix,
                        )
                        .await;
                }
                PinMismatchBootstrapOutcome::Failed => {
                    tracing::warn!(
                        peer = %app_instance_id,
                        endpoint = %to,
                        "TLS SPKI mismatch recovery did not verify ({:?}); keeping existing credentials",
                        bootstrap_result.err()
                    );
                }
            }
        }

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
    ) -> Result<i32> {
        let Some(host) = &info.connect_host_address else {
            return self
                .update_connect_state_async(info, sync_state::DISCONNECTED)
                .await;
        };
        let target_port = port(info);
        if self.is_self_endpoint(host, target_port) {
            return self
                .update_connect_state_async(info, sync_state::DISCONNECTED)
                .await;
        }
        let prefix = info.connect_network_prefix_length;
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
                return match self
                    .telnet_helper
                    .probe_host(host, target_port, Some(&info.app_instance_id), FAST_TIMEOUT)
                    .await
                {
                    TelnetProbeOutcome::Success(result) => {
                        if self.telnet_identity_accepted(&result, &info.app_instance_id) {
                            self.note_telnet_v4_capability(&info.app_instance_id, &result);
                            callback.update_version_relation(result.version_relation);
                            if result.version_relation == VersionRelation::EqualTo {
                                self.authenticate(info, host, prefix, callback).await
                            } else {
                                self.update_connect_state_at_async(
                                    info,
                                    sync_state::INCOMPATIBLE,
                                    host,
                                    prefix,
                                )
                                .await
                            }
                        } else {
                            self.update_connect_state_async(info, sync_state::DISCONNECTED)
                                .await
                        }
                    }
                    TelnetProbeOutcome::PinMismatch => {
                        // Before staying UNVERIFIED on the mismatched host, strictly probe any
                        // remaining known addresses with our original pinned SPKI: if the
                        // authentic peer is reachable on another IP while the old IP still
                        // answers with a different cert (dual-NIC, IP move, or MITM holding the
                        // old IP), recover directly to CONNECTED using preserved credentials.
                        let other_candidates = self.ranked_candidate_hosts_for(info, Some(host));
                        let other_match = if !other_candidates.is_empty() {
                            self.telnet_helper
                                .switch_host_detailed(
                                    &other_candidates,
                                    target_port,
                                    Some(&info.app_instance_id),
                                    SLOW_TIMEOUT,
                                )
                                .await
                                .matched
                        } else {
                            None
                        };
                        if let Some((matched_host, matched_result)) = other_match
                            && self.telnet_identity_accepted(&matched_result, &info.app_instance_id)
                        {
                            self.note_telnet_v4_capability(&info.app_instance_id, &matched_result);
                            callback.update_version_relation(matched_result.version_relation);
                            let matched_prefix = Some(matched_host.network_prefix_length);
                            return if matched_result.version_relation == VersionRelation::EqualTo {
                                tracing::info!(
                                    "{} authentic pinned peer recovered on {}:{target_port} while old host {host} had SPKI mismatch",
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
                        let Some(unpinned) = self
                            .telnet_helper
                            .probe_unpinned_tls_identity(host, target_port, SLOW_TIMEOUT)
                            .await
                        else {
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
                                // Peer is still online with the new SPKI — stay UNVERIFIED
                                // without disturbing an open pairing dialog.
                                Ok(info.connect_state)
                            }
                            PinMismatchIdentityVerdict::IncompatibleV4Peer(relation) => {
                                callback.update_version_relation(relation);
                                self.update_connect_state_at_async(
                                    info,
                                    sync_state::INCOMPATIBLE,
                                    host,
                                    prefix,
                                )
                                .await
                            }
                            PinMismatchIdentityVerdict::GhostIp
                            | PinMismatchIdentityVerdict::DowngradeRefused => {
                                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                                    .await
                            }
                        }
                    }
                    TelnetProbeOutcome::Failed => {
                        // Current UNVERIFIED host is gone (e.g. moved networks back to the
                        // authentic pinned peer on a different IP): run normal discovery so
                        // preserved credentials can reconnect automatically.
                        self.discover_and_connect(info, callback).await
                    }
                };
            }
            return self.authenticate(info, host, prefix, callback).await;
        }
        let telnet = self
            .telnet_helper
            .telnet_for_peer(host, target_port, Some(&info.app_instance_id), FAST_TIMEOUT)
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
