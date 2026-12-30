//! Authenticated manual `<host>[:port]` target probing for already-paired peers.
//!
//! Manual device add and explicit manual re-pair fetch `/sync/syncInfo` over an unauthenticated
//! channel. When the reported `appInstanceId` matches a peer that is already paired locally,
//! callers must NEVER persist that unauthenticated `SyncInfo` or revoke existing pairing keys;
//! instead they probe the dialed target cryptographically here:
//!
//! - Ratcheted Protocol v4 peers: strict pinned mTLS probe + endpoint proof, or ECDH-authenticated
//!   2-Step TLS Bootstrap certificate rotation (`serverMac` verified).
//! - Legacy unratcheted v3 peers: 2-Step TLS Bootstrap if the peer upgraded to v4, or
//!   ECDH-authenticated WebSocket / `/sync/endpointProof/{nonce}` verification without ever
//!   calling `delete_crypt_public_key` on `DECRYPT_FAIL`.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::{SecureMessageProcessor, SpkiSha256};

use crate::net::HostAndPort;
use crate::net::client_api::ClientApiError;
use crate::net::manual_add::prepare_manual_add_sync_info;
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::telnet_helper::{FAST_TIMEOUT, TelnetProbeOutcome};
use crate::net::ws::VerifiedEndpoint;

use super::candidate::{CandidateEndpoint, telnet_indicates_v4_capable, verified_host_prefix};
use super::handshake::CandidatePinRecovery;
use super::state_machine::{PinMismatchBootstrapOutcome, classify_pin_mismatch_bootstrap};
use super::{Result, SyncResolver};

const MANUAL_PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// Cryptographically verified payload returned by [`ManualPairedProbeResult::Authenticated`].
pub(crate) struct AuthenticatedManualTarget {
    pub(crate) candidate: CandidateEndpoint,
    pub(crate) authenticated_sync_info: Option<SyncInfo>,
    pub(crate) verified_ws: Option<VerifiedEndpoint>,
    pub(crate) key: Arc<SecureMessageProcessor>,
}

/// Outcome of cryptographically probing a manually specified `host:port` for an already-paired
/// peer.
pub(crate) enum ManualPairedProbeResult {
    /// Target proved possession of our existing pairing credentials.
    ///
    /// `authenticated_sync_info` is populated ONLY when re-fetched over pinned mTLS (Protocol v4);
    /// legacy v3 peers persist only the cryptographically proven `(host, port)` endpoint.
    Authenticated(Box<AuthenticatedManualTarget>),
    /// Existing credentials did not authenticate `target`, and `target` is eligible for an
    /// explicit Pairing v3 re-verification flow via an in-memory provisional target.
    UnauthenticatedEligibleForRepair {
        candidate: CandidateEndpoint,
        observed_server_spki: Option<SpkiSha256>,
    },
    /// Target failed identity verification (downgrade, Ghost IP, incompatible version, invalid
    /// MAC, SPKI conflict, or unreachable).
    Failed,
}

impl SyncResolver {
    /// Snapshots the peer's pairing key and whether its transport is ratcheted to Protocol v4.
    pub(crate) fn pairing_key_snapshot(
        &self,
        app_instance_id: &str,
    ) -> Result<Option<(Arc<SecureMessageProcessor>, bool)>> {
        let Ok(key) = self.secure_store.get_message_processor(app_instance_id) else {
            return Ok(None);
        };
        let is_ratcheted = self
            .secure_store
            .peer_min_transport_version(app_instance_id)?
            >= MAX_TRANSPORT_VERSION;
        Ok(Some((key, is_ratcheted)))
    }

    /// Returns whether `app_instance_id` still holds the exact pairing key snapshot `key`.
    pub(crate) fn pairing_key_still_matches(
        &self,
        app_instance_id: &str,
        key: &Arc<SecureMessageProcessor>,
    ) -> bool {
        self.secure_store
            .get_message_processor(app_instance_id)
            .is_ok_and(|current| Arc::ptr_eq(&current, key))
    }

    /// Builds a provisional [`CandidateEndpoint`] for a manually dialed `target`, computing the
    /// matching local subnet prefix for IP literals and `/32` for hostnames.
    fn manual_candidate_endpoint(&self, target: &HostAndPort) -> CandidateEndpoint {
        let prefix = if let Ok(ip) = target.host.parse::<IpAddr>() {
            let matched = self
                .network_interface_service
                .subnet_matched_host_info(&target.host);
            verified_host_prefix(&matched, ip)
        } else {
            32
        };
        CandidateEndpoint::from_discovery(
            HostInfo {
                network_prefix_length: prefix,
                host_address: target.host.clone(),
                last_seen: 0,
            },
            target.port,
        )
    }

    /// Cryptographically probes a manually dialed `target` for an already-paired peer without
    /// modifying SQLite or revoking existing pairing keys.
    pub(crate) async fn probe_paired_manual_target(
        &self,
        peer_id: &str,
        unverified_sync_info: &SyncInfo,
        target: &HostAndPort,
        key: Arc<SecureMessageProcessor>,
        is_ratcheted: bool,
    ) -> ManualPairedProbeResult {
        if self.is_self_endpoint(&target.host, target.port) {
            return ManualPairedProbeResult::Failed;
        }
        let candidate = self.manual_candidate_endpoint(target);
        let deadline = tokio::time::Instant::now() + MANUAL_PROBE_TIMEOUT;
        match tokio::time::timeout_at(
            deadline,
            self.probe_paired_manual_target_inner(
                peer_id,
                unverified_sync_info,
                target,
                candidate,
                key,
                is_ratcheted,
                deadline,
            ),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => {
                tracing::debug!(
                    peer = %peer_id,
                    endpoint = %target,
                    "Authenticated manual target probe timed out"
                );
                ManualPairedProbeResult::Failed
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn probe_paired_manual_target_inner(
        &self,
        peer_id: &str,
        unverified_sync_info: &SyncInfo,
        target: &HostAndPort,
        candidate: CandidateEndpoint,
        key: Arc<SecureMessageProcessor>,
        is_ratcheted: bool,
        deadline: tokio::time::Instant,
    ) -> ManualPairedProbeResult {
        if is_ratcheted {
            return self
                .probe_ratcheted_manual_target(peer_id, target, candidate, key, deadline)
                .await;
        }
        self.probe_legacy_v3_manual_target(
            peer_id,
            unverified_sync_info,
            target,
            candidate,
            key,
            deadline,
        )
        .await
    }

    async fn probe_ratcheted_manual_target(
        &self,
        peer_id: &str,
        target: &HostAndPort,
        candidate: CandidateEndpoint,
        key: Arc<SecureMessageProcessor>,
        deadline: tokio::time::Instant,
    ) -> ManualPairedProbeResult {
        match self
            .telnet_helper
            .probe_endpoint_detailed(target, Some(peer_id))
            .await
        {
            TelnetProbeOutcome::Success(telnet) => {
                if telnet.version_relation != VersionRelation::EqualTo
                    || !self.telnet_identity_accepted(&telnet, peer_id)
                {
                    return ManualPairedProbeResult::Failed;
                }
                self.note_telnet_v4_capability(peer_id, &telnet);
                self.verify_authenticated_mtls_manual_target(
                    peer_id, target, candidate, key, deadline, true,
                )
                .await
            }
            TelnetProbeOutcome::PinMismatch => {
                match self
                    .evaluate_pin_mismatch_candidate(peer_id, &candidate)
                    .await
                {
                    CandidatePinRecovery::Rotated(_) => {
                        self.telnet_helper
                            .invalidate_endpoint_cache(&target.host, target.port);
                        self.ws_sessions().close_plaintext_peer(peer_id);
                        self.forget_last_advertised(peer_id);
                        self.verify_authenticated_mtls_manual_target(
                            peer_id, target, candidate, key, deadline, false,
                        )
                        .await
                    }
                    CandidatePinRecovery::PeerNotPaired {
                        observed_server_spki,
                        ..
                    } => ManualPairedProbeResult::UnauthenticatedEligibleForRepair {
                        candidate,
                        observed_server_spki: Some(observed_server_spki),
                    },
                    CandidatePinRecovery::Rejected { .. } | CandidatePinRecovery::Failed => {
                        ManualPairedProbeResult::Failed
                    }
                }
            }
            TelnetProbeOutcome::Failed => ManualPairedProbeResult::Failed,
        }
    }

    async fn verify_authenticated_mtls_manual_target(
        &self,
        peer_id: &str,
        target: &HostAndPort,
        candidate: CandidateEndpoint,
        key: Arc<SecureMessageProcessor>,
        deadline: tokio::time::Instant,
        check_unilateral_unpair: bool,
    ) -> ManualPairedProbeResult {
        let verified_ws = if self.ws_sessions().is_connected(peer_id) {
            None
        } else {
            tokio::time::timeout_at(
                deadline - FAST_TIMEOUT,
                self.ws_connector
                    .verify_endpoint(peer_id, target, key.clone()),
            )
            .await
            .ok()
            .flatten()
        };
        if verified_ws.is_none()
            && !self
                .sync_client_api
                .verify_endpoint(peer_id, target, &key)
                .await
        {
            if check_unilateral_unpair {
                // The remote peer's TLS certificate still matched our pinned SPKI (e.g. the peer
                // unilaterally deleted our pairing via `remove_device` while keeping its own TLS
                // identity), so protected WS / endpointProof routes rejected us. Probe the pinned
                // `/sync/tls/bootstrap/challenge` route to separate a genuine unilateral unpair
                // (`DECRYPT_FAIL`) from transient network failures.
                let bootstrap_result = self
                    .sync_client_api
                    .bootstrap_tls_pin(peer_id, target)
                    .await;
                match classify_pin_mismatch_bootstrap(&bootstrap_result) {
                    PinMismatchBootstrapOutcome::PeerNotPaired => {
                        let pinned_spki = self
                            .secure_store
                            .get_peer_transport_security(peer_id)
                            .ok()
                            .flatten()
                            .and_then(|entry| entry.pinned_spki_sha256);
                        return ManualPairedProbeResult::UnauthenticatedEligibleForRepair {
                            candidate,
                            observed_server_spki: pinned_spki,
                        };
                    }
                    PinMismatchBootstrapOutcome::Rotated => {
                        // Peer still holds our key and completed idempotent bootstrap replay;
                        // verify endpoint once over pinned mTLS.
                        if self
                            .sync_client_api
                            .verify_endpoint(peer_id, target, &key)
                            .await
                        {
                            let authenticated_sync_info = self
                                .sync_client_api
                                .sync_info_for_peer(target, Some(peer_id), false)
                                .await
                                .ok()
                                .map(|(info, _)| {
                                    prepare_manual_add_sync_info(info, &target.host, target.port)
                                });
                            return ManualPairedProbeResult::Authenticated(Box::new(
                                AuthenticatedManualTarget {
                                    candidate,
                                    authenticated_sync_info,
                                    verified_ws: None,
                                    key,
                                },
                            ));
                        }
                    }
                    PinMismatchBootstrapOutcome::Failed => {}
                }
            }
            return ManualPairedProbeResult::Failed;
        }
        let authenticated_sync_info = self
            .sync_client_api
            .sync_info_for_peer(target, Some(peer_id), false)
            .await
            .ok()
            .map(|(info, _)| prepare_manual_add_sync_info(info, &target.host, target.port));
        ManualPairedProbeResult::Authenticated(Box::new(AuthenticatedManualTarget {
            candidate,
            authenticated_sync_info,
            verified_ws,
            key,
        }))
    }

    async fn probe_legacy_v3_manual_target(
        &self,
        peer_id: &str,
        unverified_sync_info: &SyncInfo,
        target: &HostAndPort,
        candidate: CandidateEndpoint,
        key: Arc<SecureMessageProcessor>,
        deadline: tokio::time::Instant,
    ) -> ManualPairedProbeResult {
        // Clear any stale plaintext-fallback cache entry so an in-place v3 -> v4 upgrade on the
        // same port is detected immediately via TLS-First.
        self.telnet_helper
            .invalidate_endpoint_cache(&target.host, target.port);
        let TelnetProbeOutcome::Success(telnet) = self
            .telnet_helper
            .probe_endpoint_detailed(target, Some(peer_id))
            .await
        else {
            return ManualPairedProbeResult::Failed;
        };
        if telnet.version_relation != VersionRelation::EqualTo
            || !self.telnet_identity_accepted(&telnet, peer_id)
        {
            return ManualPairedProbeResult::Failed;
        }

        let eligible_v3_repair = unverified_sync_info
            .app_info
            .pairing_version
            .is_some_and(|v| v >= 3);

        if telnet_indicates_v4_capable(&telnet) {
            self.note_peer_v4_capable(peer_id);
            match self
                .sync_client_api
                .bootstrap_tls_pin(peer_id, target)
                .await
            {
                Ok(_) => {
                    self.telnet_helper
                        .invalidate_endpoint_cache(&target.host, target.port);
                    self.ws_sessions().close_plaintext_peer(peer_id);
                    self.forget_last_advertised(peer_id);
                    return self
                        .verify_authenticated_mtls_manual_target(
                            peer_id, target, candidate, key, deadline, false,
                        )
                        .await;
                }
                Err(ClientApiError::Failure(fail))
                    if fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() =>
                {
                    // Never revoke `CryptPublicKey` from an unauthenticated manual probe; only
                    // hand back a provisional re-pairing candidate for explicit re-pair flows.
                    return if eligible_v3_repair {
                        ManualPairedProbeResult::UnauthenticatedEligibleForRepair {
                            candidate,
                            observed_server_spki: None,
                        }
                    } else {
                        ManualPairedProbeResult::Failed
                    };
                }
                Err(err) => {
                    tracing::debug!(
                        peer = %peer_id,
                        endpoint = %target,
                        used_tls = telnet.used_tls,
                        "Manual probe TLS bootstrap failed ({err:?}); preserving existing v3 pairing"
                    );
                    if telnet.used_tls {
                        return ManualPairedProbeResult::Failed;
                    }
                    // When `/sync/telnet` answered over plaintext HTTP (e.g. TLS degraded or
                    // plaintext-only server) for an unratcheted peer, fall through to
                    // ECDH-authenticated v3 endpoint proof rather than aborting reconnect.
                }
            }
        }

        // Pure legacy v3 plaintext peer: require cryptographic proof of shared ECDH key possession
        // (authenticated WS handshake or `/sync/endpointProof/{nonce}` HMAC) and NEVER call
        // `delete_crypt_public_key` on failure or `DECRYPT_FAIL`.
        let verified_ws = if self.ws_sessions().is_connected(peer_id) {
            None
        } else {
            tokio::time::timeout_at(
                deadline - FAST_TIMEOUT,
                self.ws_connector
                    .verify_endpoint(peer_id, target, key.clone()),
            )
            .await
            .ok()
            .flatten()
        };
        if verified_ws.is_some()
            || self
                .sync_client_api
                .verify_endpoint(peer_id, target, &key)
                .await
        {
            return ManualPairedProbeResult::Authenticated(Box::new(AuthenticatedManualTarget {
                candidate,
                authenticated_sync_info: None,
                verified_ws,
                key,
            }));
        }

        if eligible_v3_repair {
            ManualPairedProbeResult::UnauthenticatedEligibleForRepair {
                candidate,
                observed_server_spki: None,
            }
        } else {
            ManualPairedProbeResult::Failed
        }
    }

    /// Finalizes resolver-side caches and WebSocket state after persisting an authenticated manual
    /// endpoint update.
    pub(crate) fn complete_authenticated_manual_target(
        &self,
        peer_id: &str,
        verified_ws: Option<VerifiedEndpoint>,
    ) {
        self.clear_discovered_pin_mismatches(peer_id);
        self.clear_provisional_unverified_target(peer_id);
        self.clear_unverified_observed_spki(peer_id);
        self.forget_last_advertised(peer_id);
        if let Some(socket) = verified_ws
            && !self.ws_sessions().is_connected(peer_id)
        {
            self.ws_connector.use_verified_endpoint(peer_id, socket);
        } else {
            self.cancel_ws_fallback(peer_id);
        }
    }

    /// Replaces any stale discovery pin-mismatch and provisional `UNVERIFIED` target with the
    /// user-confirmed manual re-pairing target without modifying SQLite endpoints or keys.
    pub(crate) fn stage_provisional_manual_repair_target(
        &self,
        peer_id: &str,
        target: &HostAndPort,
        candidate: CandidateEndpoint,
        observed_server_spki: Option<SpkiSha256>,
    ) {
        self.clear_discovered_pin_mismatches(peer_id);
        self.clear_unverified_observed_spki(peer_id);
        self.set_provisional_unverified_target(peer_id, candidate);
        if let Some(spki) = observed_server_spki {
            self.set_unverified_observed_spki(peer_id, target.clone(), spki);
        }
    }
}
