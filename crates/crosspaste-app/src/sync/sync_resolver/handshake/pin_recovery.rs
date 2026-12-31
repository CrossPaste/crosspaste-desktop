//! Protocol v4 2-Step TLS bootstrap and SPKI pin-mismatch recovery.

use crosspaste_crypto::SpkiSha256;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::telnet_helper::SLOW_TIMEOUT;
use crate::sync::sync_event::ResolveCallback;

use super::super::candidate::CandidateEndpoint;
use super::super::state_machine::{
    PinMismatchBootstrapOutcome, PinMismatchIdentityVerdict, classify_pin_mismatch_bootstrap,
    classify_unpinned_v4_identity,
};
use super::super::{Result, SyncResolver};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum TlsBootstrapOutcome {
    AlreadyUpgraded,
    Upgraded,
    FailedTransient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum CandidatePinRecovery {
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
    pub(in super::super) async fn try_tls_bootstrap(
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

    pub(in super::super) async fn evaluate_pin_mismatch_candidate(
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

    pub(super) async fn complete_pin_rotation(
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
    pub(super) async fn try_rotate_pin_on_candidates(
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
    pub(super) async fn handle_pin_mismatch_discovery(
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
}
