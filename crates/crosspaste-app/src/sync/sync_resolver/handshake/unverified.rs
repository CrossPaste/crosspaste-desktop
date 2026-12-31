//! Resolution pass for `UNVERIFIED` peers (ratcheted v4 pin recovery, provisional v3 probes, and liveness checks).

use std::collections::HashSet;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT, TelnetProbeOutcome};
use crate::sync::sync_event::ResolveCallback;

use super::super::candidate::CandidateEndpoint;
use super::super::state_machine::{
    PinMismatchBootstrapOutcome, PinMismatchIdentityVerdict, ResolveUnverifiedDecision,
    classify_pin_mismatch_bootstrap, classify_unpinned_v4_identity,
    decide_resolve_unverified_outcome, should_retry_unverified_pin_rotation,
};
use super::super::{Result, SyncResolver, port};

impl SyncResolver {
    /// An UNVERIFIED device on a poll: connect if pairing has since saved its key, otherwise
    /// check it is still there.
    pub(super) async fn resolve_unverified(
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
}
