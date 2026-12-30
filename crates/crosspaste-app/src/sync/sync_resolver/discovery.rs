//! Peer endpoint discovery, mDNS target refresh, and fast/full-list reachability probing.
//!
//! Candidate scoring, eligibility gating, and attempt throttling are delegated to the Sans-I/O
//! [`super::candidate`] module; this file executes the asynchronous probes and database updates.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;

use crate::net::HostAndPort;
use crate::net::sync_api::VersionRelation;
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT, TelnetProbeOutcome, TelnetResult};
use crate::sync::sync_event::{DiscoveryHint, DiscoverySource};

use super::candidate::{
    CandidateEndpoint, rank_candidate_hosts, should_probe_discovery_hint, verified_host_prefix,
};
use super::handshake::CandidatePinRecovery;
use super::{Result, SyncResolver, port};

/// Outcome of probing a peer's candidate addresses during discovery, separating a live TLS host
/// whose SPKI fingerprint mismatched our pin from an unreachable peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HostDiscoveryOutcome {
    Reachable {
        endpoint: CandidateEndpoint,
        version_relation: VersionRelation,
    },
    PinMismatch {
        mismatched_endpoints: Vec<CandidateEndpoint>,
    },
    Unreachable,
}

const DISCOVERY_RETRY_INTERVAL: Duration = Duration::from_secs(10);
const DISCOVERY_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_DISCOVERY_ATTEMPTS: usize = 1024;
const DISCOVERED_PIN_MISMATCH_TTL: Duration = Duration::from_secs(120);
const MAX_DISCOVERED_PIN_MISMATCH_PEERS: usize = 64;
const MAX_DISCOVERED_PIN_MISMATCH_PER_PEER: usize = HostInfo::MAX_RECENT;

struct DiscoveryProbe<'a> {
    peer: &'a str,
    in_flight: &'a Mutex<HashSet<String>>,
}

impl Drop for DiscoveryProbe<'_> {
    fn drop(&mut self) {
        crate::concurrency::lock(self.in_flight).remove(self.peer);
    }
}

impl SyncResolver {
    /// Processes a source-validated mDNS discovery hint for a paired peer.
    ///
    /// Returns `true` if no hinted address matched the peer's existing pin and one or more
    /// source-validated endpoints hit TLS SPKI pin mismatch and were cached provisionally for
    /// recovery (so a `DISCONNECTED` handler can wake immediately without waiting for backoff).
    pub async fn refresh_discovered_peer(&self, hint: DiscoveryHint) -> bool {
        let peer = &hint.peer;
        if self.is_self_id(peer) {
            return false;
        }
        // Drop overlapping hints for this peer instead of occupying more probe slots.
        if !crate::concurrency::lock(&self.discovery_in_flight).insert(peer.clone()) {
            return false;
        }
        let _probe = DiscoveryProbe {
            peer,
            in_flight: &self.discovery_in_flight,
        };
        match self.refresh_endpoint(&hint).await {
            Ok(recorded_pin_mismatch) => recorded_pin_mismatch,
            Err(error) => {
                tracing::warn!(peer, %error, "Could not refresh discovered peer address");
                false
            }
        }
    }

    pub(super) async fn refresh_endpoint(&self, hint: &DiscoveryHint) -> Result<bool> {
        let peer = &hint.peer;
        // Only the final connection update needs the normal resolver's device lock.
        let dao = self.sync_runtime_info_dao.clone();
        let peer_owned = peer.clone();
        let Some(info) =
            tokio::task::spawn_blocking(move || dao.get_sync_runtime_info(&peer_owned))
                .await
                .map_err(|e| super::blocking_join_error("sync runtime info lookup failed", e))??
        else {
            return Ok(false);
        };
        let has_crypt_key = self.secure_store.exist_crypt_public_key(peer)?;
        if !should_probe_discovery_hint(self.is_self_runtime(&info), &info, has_crypt_key, hint) {
            return Ok(false);
        }
        // Use a fresh snapshot of the pairing. If it changes while the network probe
        // runs, a proof for the old key must not update the device's address.
        let Ok(key) = self.secure_store.get_message_processor(peer) else {
            return Ok(false);
        };
        // Only one signed session at a time: several addresses can reach the same server,
        // where a second authenticated connection would replace the first.
        let deadline = tokio::time::Instant::now() + DISCOVERY_PROBE_TIMEOUT;
        let mut current_checked = false;
        let mut pin_mismatched: Vec<CandidateEndpoint> = Vec::new();
        let mut matched_authenticated = false;
        for ip in &hint.addresses {
            let ip_str = ip.to_string();
            if self.is_self_endpoint(&ip_str, hint.port) {
                continue;
            }
            let address = HostAndPort::new(ip_str, hint.port);
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            if !self.take_discovery_attempt(peer, &address) {
                continue;
            }
            if !current_checked {
                current_checked = true;
                if info.connect_state == sync_state::CONNECTED
                    && let Some(host) = &info.connect_host_address
                    && !self.is_self_endpoint(host, port(&info))
                    && let Ok(Ok(Some(VersionRelation::EqualTo))) = tokio::time::timeout(
                        FAST_TIMEOUT,
                        self.sync_client_api.heartbeat(
                            None,
                            peer,
                            &HostAndPort::new(host, port(&info)),
                        ),
                    )
                    .await
                {
                    return Ok(false);
                }
            }
            let version = match tokio::time::timeout_at(
                deadline,
                self.telnet_helper
                    .probe_endpoint_detailed(&address, Some(peer)),
            )
            .await
            {
                Ok(TelnetProbeOutcome::Success(version)) => version,
                Ok(TelnetProbeOutcome::PinMismatch) => {
                    let matched = self
                        .network_interface_service
                        .subnet_matched_host_info(&address.host);
                    let host_info = HostInfo {
                        network_prefix_length: verified_host_prefix(&matched, *ip),
                        host_address: address.host.clone(),
                        last_seen: 0,
                    };
                    let candidate = CandidateEndpoint::from_discovery(host_info.clone(), hint.port);
                    match hint.source {
                        DiscoverySource::Mdns => {
                            pin_mismatched.push(candidate);
                        }
                        DiscoverySource::TelnetHeader => {
                            // Unauthenticated HTTP `/sync/telnet` headers must NEVER record
                            // `discovered_pin_mismatches` or move an offline Protocol v4 peer into
                            // `UNVERIFIED` / `provisional_unverified_targets`. Only allow an
                            // ECDH-authenticated certificate rotation (`Rotated`) to recover.
                            if !self.ws_sessions().is_connected(peer)
                                && self
                                    .secure_store
                                    .get_message_processor(peer)
                                    .is_ok_and(|current| Arc::ptr_eq(&current, &key))
                                && let Ok(CandidatePinRecovery::Rotated(_)) =
                                    tokio::time::timeout_at(
                                        deadline,
                                        self.evaluate_pin_mismatch_candidate(peer, &candidate),
                                    )
                                    .await
                            {
                                self.telnet_helper
                                    .invalidate_endpoint_cache(&address.host, hint.port);
                                self.ws_sessions().close_plaintext_peer(peer);
                                self.forget_last_advertised(peer);
                                let socket = if self.ws_sessions().is_connected(peer) {
                                    None
                                } else {
                                    tokio::time::timeout_at(
                                        deadline - FAST_TIMEOUT,
                                        self.ws_connector.verify_endpoint(
                                            peer,
                                            &address,
                                            key.clone(),
                                        ),
                                    )
                                    .await
                                    .ok()
                                    .flatten()
                                };
                                let verified = socket.is_some()
                                    || tokio::time::timeout_at(
                                        deadline,
                                        self.sync_client_api.verify_endpoint(peer, &address, &key),
                                    )
                                    .await
                                    .unwrap_or(false);
                                if verified {
                                    let _guard = self.device_mutex.lock(peer).await;
                                    let updated = if (socket.is_none()
                                        || !self.ws_sessions().is_connected(peer))
                                        && self
                                            .secure_store
                                            .get_message_processor(peer)
                                            .is_ok_and(|current| Arc::ptr_eq(&current, &key))
                                    {
                                        let dao = self.sync_runtime_info_dao.clone();
                                        let peer_id = peer.clone();
                                        let expected_create_time = info.create_time;
                                        let host_for_update = host_info.clone();
                                        let hint_port = hint.port;
                                        tokio::task::spawn_blocking(move || {
                                            let Some(current) =
                                                dao.get_sync_runtime_info(&peer_id)?
                                            else {
                                                return Ok(false);
                                            };
                                            if current.create_time != expected_create_time {
                                                return Ok(false);
                                            }
                                            dao.update_discovered_endpoint(
                                                &current,
                                                &host_for_update,
                                                hint_port,
                                            )
                                        })
                                        .await
                                        .map_err(|e| {
                                            super::blocking_join_error(
                                                "rotated telnet discovery endpoint update failed",
                                                e,
                                            )
                                        })??
                                    } else {
                                        false
                                    };
                                    if updated {
                                        self.clear_discovered_pin_mismatches(peer);
                                        self.clear_provisional_unverified_target(peer);
                                        self.clear_unverified_observed_spki(peer);
                                        if let Some(socket) = socket {
                                            self.ws_connector.use_verified_endpoint(peer, socket);
                                        } else {
                                            self.cancel_ws_fallback(peer);
                                        }
                                        tracing::info!(
                                            peer,
                                            host = %host_info.host_address,
                                            port = hint.port,
                                            "Rotated TLS pin and refreshed paired peer address from telnet discovery"
                                        );
                                    }
                                    matched_authenticated = true;
                                    break;
                                }
                            }
                        }
                    }
                    continue;
                }
                Ok(TelnetProbeOutcome::Failed) | Err(_) => continue,
            };
            if version.version_relation != VersionRelation::EqualTo
                || !self.telnet_identity_accepted(&version, peer)
            {
                continue;
            }
            self.note_telnet_v4_capability(peer, &version);
            // A live WebSocket can coexist with a stale HTTP address. Leave it
            // in place and verify the candidate over HTTP in that case.
            let socket = if self.ws_sessions().is_connected(peer) {
                None
            } else {
                // Reserve some of the probe budget for peers without a WebSocket server.
                tokio::time::timeout_at(
                    deadline - FAST_TIMEOUT,
                    self.ws_connector
                        .verify_endpoint(peer, &address, key.clone()),
                )
                .await
                .ok()
                .flatten()
            };
            if socket.is_none()
                && !tokio::time::timeout_at(
                    deadline,
                    self.sync_client_api.verify_endpoint(peer, &address, &key),
                )
                .await
                .unwrap_or(false)
            {
                continue;
            }
            // The proof confirms the endpoint, while the discovery payload may still have
            // been forged. Use the local subnet when recording the connection's prefix.
            let matched = self
                .network_interface_service
                .subnet_matched_host_info(&address.host);
            let verified_host = HostInfo {
                network_prefix_length: verified_host_prefix(&matched, *ip),
                host_address: address.host,
                last_seen: 0,
            };
            let _guard = self.device_mutex.lock(peer).await;
            let updated = if (socket.is_none() || !self.ws_sessions().is_connected(peer))
                && self
                    .secure_store
                    .get_message_processor(peer)
                    .is_ok_and(|current| Arc::ptr_eq(&current, &key))
            {
                let dao = self.sync_runtime_info_dao.clone();
                let info_for_update = info.clone();
                let host_for_update = verified_host.clone();
                let hint_port = hint.port;
                tokio::task::spawn_blocking(move || {
                    dao.update_discovered_endpoint(&info_for_update, &host_for_update, hint_port)
                })
                .await
                .map_err(|e| super::blocking_join_error("discovered endpoint update failed", e))??
            } else {
                false
            };
            if updated {
                self.clear_discovered_pin_mismatches(peer);
                self.clear_provisional_unverified_target(peer);
                self.clear_unverified_observed_spki(peer);
                if let Some(socket) = socket {
                    self.ws_connector.use_verified_endpoint(peer, socket);
                } else {
                    self.cancel_ws_fallback(peer);
                }
                tracing::info!(peer, host = %verified_host.host_address, port = hint.port, "Refreshed paired peer address");
            }
            matched_authenticated = true;
            break;
        }
        if !matched_authenticated
            && !pin_mismatched.is_empty()
            && !self.ws_sessions().is_connected(peer)
            && self
                .secure_store
                .get_message_processor(peer)
                .is_ok_and(|current| Arc::ptr_eq(&current, &key))
        {
            tracing::debug!(
                peer,
                count = pin_mismatched.len(),
                port = hint.port,
                "Recorded provisional mDNS pin-mismatch endpoint(s) for recovery"
            );
            return Ok(self.record_discovered_pin_mismatches(peer, pin_mismatched));
        }
        Ok(false)
    }

    pub(super) fn record_discovered_pin_mismatches(
        &self,
        peer: &str,
        endpoints: Vec<CandidateEndpoint>,
    ) -> bool {
        let mut guard = crate::concurrency::lock(&self.discovered_pin_mismatches);
        let origin = *guard.0.get_or_insert_with(tokio::time::Instant::now);
        let now = tokio::time::Instant::now().saturating_duration_since(origin);
        guard.1.record(
            peer,
            endpoints,
            now,
            DISCOVERED_PIN_MISMATCH_TTL,
            MAX_DISCOVERED_PIN_MISMATCH_PEERS,
            MAX_DISCOVERED_PIN_MISMATCH_PER_PEER,
        )
    }

    pub(super) fn discovered_pin_mismatches(&self, peer: &str) -> Vec<CandidateEndpoint> {
        let mut guard = crate::concurrency::lock(&self.discovered_pin_mismatches);
        let Some(origin) = guard.0 else {
            return Vec::new();
        };
        let now = tokio::time::Instant::now().saturating_duration_since(origin);
        guard.1.list(peer, now)
    }

    pub(super) fn remove_discovered_pin_mismatch(&self, peer: &str, host: &str, port: u16) {
        let mut guard = crate::concurrency::lock(&self.discovered_pin_mismatches);
        guard.1.remove_endpoint(peer, host, port);
    }

    pub(super) fn clear_discovered_pin_mismatches(&self, peer: &str) {
        let mut guard = crate::concurrency::lock(&self.discovered_pin_mismatches);
        guard.1.clear_peer(peer);
    }

    /// Probes non-expired provisional mDNS endpoints in parallel using strict pinned TLS (no
    /// fallback), skipping self endpoints and any `(host, port)` already probed in `already_probed`.
    /// Returns either the first identity-accepted match or the subset hitting `PinMismatch` in
    /// candidate priority order.
    pub(super) async fn probe_discovered_pin_mismatches(
        &self,
        app_instance_id: &str,
        already_probed: &HashSet<(String, u16)>,
        timeout: Duration,
    ) -> (
        Option<(CandidateEndpoint, TelnetResult)>,
        Vec<CandidateEndpoint>,
    ) {
        let candidates: Vec<CandidateEndpoint> = self
            .discovered_pin_mismatches(app_instance_id)
            .into_iter()
            .filter(|ep| {
                !self.is_self_endpoint(&ep.host_info.host_address, ep.port)
                    && !already_probed.contains(&(ep.host_info.host_address.clone(), ep.port))
            })
            .collect();
        if candidates.is_empty() {
            return (None, Vec::new());
        }
        let mismatched_indices = Mutex::new(BTreeSet::<usize>::new());
        let mut probes: FuturesUnordered<_> = candidates
            .iter()
            .enumerate()
            .map(|(index, ep)| async move {
                let outcome = self
                    .telnet_helper
                    .probe_host(
                        &ep.host_info.host_address,
                        ep.port,
                        Some(app_instance_id),
                        timeout,
                    )
                    .await;
                (index, ep, outcome)
            })
            .collect();
        let race = async {
            while let Some((index, ep, outcome)) = probes.next().await {
                match outcome {
                    TelnetProbeOutcome::Success(result) => {
                        if self.telnet_identity_accepted(&result, app_instance_id) {
                            return Some((ep.clone(), result));
                        }
                    }
                    TelnetProbeOutcome::PinMismatch => {
                        crate::concurrency::lock(&mismatched_indices).insert(index);
                    }
                    TelnetProbeOutcome::Failed => {}
                }
            }
            None
        };
        if let Some(matched) = tokio::time::timeout(timeout, race).await.ok().flatten() {
            return (Some(matched), Vec::new());
        }
        let indices = mismatched_indices
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        let mismatched = indices
            .into_iter()
            .filter_map(|index| candidates.get(index).cloned())
            .collect();
        (None, mismatched)
    }

    #[cfg(test)]
    pub(crate) fn is_discovery_in_flight(&self, peer: &str) -> bool {
        crate::concurrency::lock(&self.discovery_in_flight).contains(peer)
    }

    pub(super) fn take_discovery_attempt(&self, peer: &str, address: &HostAndPort) -> bool {
        let mut guard = crate::concurrency::lock(&self.discovery_attempts);
        let origin = *guard.0.get_or_insert_with(tokio::time::Instant::now);
        let now = tokio::time::Instant::now().saturating_duration_since(origin);
        guard.1.try_take(
            peer,
            address,
            now,
            DISCOVERY_RETRY_INTERVAL,
            MAX_DISCOVERY_ATTEMPTS,
        )
    }

    /// Ranks all non-self candidate hosts for `info`, optionally excluding one address (used when
    /// probing alternate addresses after a pin mismatch on the current `UNVERIFIED` host).
    pub(super) fn ranked_candidate_hosts_for(
        &self,
        info: &SyncRuntimeInfo,
        exclude_host: Option<&str>,
    ) -> Vec<HostInfo> {
        let target_port = port(info);
        let local_port = self.sync_info_factory.current_port();
        let local_interfaces = if local_port > 0 && target_port == local_port {
            self.network_interface_service
                .get_all_network_interface_info()
        } else {
            Vec::new()
        };
        let mut ordered = rank_candidate_hosts(
            &info.host_info_list,
            info.connect_host_address.as_deref(),
            target_port,
            local_port,
            &local_interfaces,
        );
        if let Some(excluded) = exclude_host {
            ordered.retain(|candidate| candidate.host_address != excluded);
        }
        ordered
    }

    /// The most recently advertised address first, alone and quickly (the connect address
    /// wins a tie), then the remaining list raced with a longer timeout, and finally any
    /// provisional mDNS-discovered pin-mismatch candidates (strictly pinned first). Only an
    /// address answering with this device's identity (or none, from an older peer) is taken.
    pub(super) async fn discover_reachable_host(
        &self,
        info: &SyncRuntimeInfo,
    ) -> HostDiscoveryOutcome {
        let app_instance_id = &info.app_instance_id;
        let stored_port = port(info);
        let ordered = self.ranked_candidate_hosts_for(info, None);

        let mut mismatched_endpoints: Vec<CandidateEndpoint> = Vec::new();
        let mut seen_mismatched: HashSet<(String, u16)> = HashSet::new();
        let mut already_probed: HashSet<(String, u16)> = HashSet::new();

        if !ordered.is_empty() && stored_port > 0 {
            let mut slow_candidates = ordered.as_slice();

            // Fast path: probe the freshest stored address first.
            let freshest = &ordered[0];
            already_probed.insert((freshest.host_address.clone(), stored_port));
            tracing::debug!(
                "{app_instance_id} fast probe {}:{stored_port} (lastSeen={})",
                freshest.host_address,
                freshest.last_seen
            );
            match self
                .telnet_helper
                .probe_host(
                    &freshest.host_address,
                    stored_port,
                    Some(app_instance_id),
                    FAST_TIMEOUT,
                )
                .await
            {
                TelnetProbeOutcome::Success(result) => {
                    if self.telnet_identity_accepted(&result, app_instance_id) {
                        self.note_telnet_v4_capability(app_instance_id, &result);
                        return HostDiscoveryOutcome::Reachable {
                            endpoint: CandidateEndpoint::from_stored(freshest.clone(), stored_port),
                            version_relation: result.version_relation,
                        };
                    }
                    // The only sign that tells "reached the wrong device" from "unreachable"
                    tracing::info!(
                        "{app_instance_id} fast probe identity mismatch ({:?}), skipping {}",
                        result.peer_app_instance_id,
                        freshest.host_address
                    );
                }
                TelnetProbeOutcome::PinMismatch => {
                    // Avoid immediately re-probing the exact same pin-mismatched address in the slow
                    // race; still check any remaining candidate addresses in case the authentic peer
                    // moved to another IP.
                    seen_mismatched.insert((freshest.host_address.clone(), stored_port));
                    mismatched_endpoints.push(CandidateEndpoint::from_stored(
                        freshest.clone(),
                        stored_port,
                    ));
                    slow_candidates = &ordered[1..];
                }
                TelnetProbeOutcome::Failed => {
                    tracing::debug!(
                        "{app_instance_id} fast probe failed, falling back to full list"
                    );
                }
            }

            // Slow path: race the remaining recency-ordered stored list in parallel.
            for host_info in slow_candidates {
                already_probed.insert((host_info.host_address.clone(), stored_port));
            }
            let slow_outcome = if !slow_candidates.is_empty() {
                Some(
                    self.telnet_helper
                        .switch_host_detailed(
                            slow_candidates,
                            stored_port,
                            Some(app_instance_id),
                            SLOW_TIMEOUT,
                        )
                        .await,
                )
            } else {
                None
            };
            if let Some((host_info, result)) = slow_outcome.as_ref().and_then(|s| s.matched.clone())
                && self.telnet_identity_accepted(&result, app_instance_id)
            {
                self.note_telnet_v4_capability(app_instance_id, &result);
                return HostDiscoveryOutcome::Reachable {
                    endpoint: CandidateEndpoint::from_stored(host_info, stored_port),
                    version_relation: result.version_relation,
                };
            }

            if let Some(slow) = slow_outcome {
                for host_info in slow.pin_mismatched_hosts {
                    if seen_mismatched.insert((host_info.host_address.clone(), stored_port)) {
                        mismatched_endpoints
                            .push(CandidateEndpoint::from_stored(host_info, stored_port));
                    }
                }
            }
        }

        // Only after all stored pinned candidates fail, consult provisional mDNS-discovered
        // endpoints (strictly pinned first; pin mismatches are appended after stored candidates).
        let (disc_match, disc_mismatched) = self
            .probe_discovered_pin_mismatches(app_instance_id, &already_probed, SLOW_TIMEOUT)
            .await;
        if let Some((endpoint, result)) = disc_match {
            self.note_telnet_v4_capability(app_instance_id, &result);
            return HostDiscoveryOutcome::Reachable {
                endpoint,
                version_relation: result.version_relation,
            };
        }
        for endpoint in disc_mismatched {
            if seen_mismatched.insert((endpoint.host_info.host_address.clone(), endpoint.port)) {
                mismatched_endpoints.push(endpoint);
            }
        }

        if !mismatched_endpoints.is_empty() {
            HostDiscoveryOutcome::PinMismatch {
                mismatched_endpoints,
            }
        } else {
            HostDiscoveryOutcome::Unreachable
        }
    }

    pub(super) fn refresh_sync_info(&self, app_instance_id: &str, host_info_list: &[HostInfo]) {
        if let Some(mdns) = &self.mdns {
            mdns.refresh_target(app_instance_id, host_info_list);
        }
    }
}
