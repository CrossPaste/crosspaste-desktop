//! Cohesive internal in-memory state containers for [`super::SyncResolver`].
//!
//! Consolidates the per-peer ephemeral transport/recovery maps and discovery caches into two
//! structures with explicit lifecycle cleanup entrypoints (`clear_peer`, `on_peer_exit`,
//! `clear_for_network_change`, `clear_for_system_wake`) so cross-table invariants are maintained
//! in one place.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crosspaste_crypto::SpkiSha256;
use tokio::task::AbortHandle;

use crate::net::HostAndPort;

use super::candidate::{
    CandidateEndpoint, DiscoveredPinMismatchCache, DiscoveryAttemptTracker, HeartbeatAdvertiseState,
};
use super::state_machine::ExitedWsSessionTracker;

pub(super) struct PendingWsFallback {
    pub(super) token: u64,
    pub(super) address: HostAndPort,
    pub(super) abort_handle: AbortHandle,
}

/// Aborts a single detached fallback task handle outside any state mutex.
pub(super) fn abort_handle(handle: Option<AbortHandle>) {
    if let Some(abort) = handle {
        abort.abort();
    }
}

/// Aborts detached fallback task handles outside any state mutex.
pub(super) fn abort_handles(handles: Vec<AbortHandle>) {
    for abort in handles {
        abort.abort();
    }
}

/// Aborts detached `(peer, AbortHandle)` pairs outside any state mutex and returns the
/// affected peer IDs.
pub(super) fn abort_peer_handles(entries: Vec<(String, AbortHandle)>) -> Vec<String> {
    let mut peers = Vec::with_capacity(entries.len());
    for (peer, abort) in entries {
        abort.abort();
        peers.push(peer);
    }
    peers
}

/// Cohesive per-peer ephemeral transport, return-address advertisement, Protocol v4 capability,
/// provisional recovery, and WebSocket session/fallback state for [`super::SyncResolver`].
///
/// Methods that evict [`PendingWsFallback`] timers return the detached [`AbortHandle`](s) so
/// callers always abort tasks after releasing the mutex guard.
pub(super) struct PeerEphemeralState {
    /// Sans-I/O cache of last delivered heartbeat advertisements, deferred port-0 flushes, and
    /// observed outbound routable IPv4 socket addresses.
    heartbeat_advertise: HeartbeatAdvertiseState,
    /// Provisional mDNS-discovered or manual-repair endpoint currently backing an `UNVERIFIED`
    /// peer awaiting re-verification, kept in memory so SQLite `port` and `host_info_list` stay
    /// intact until re-pairing or rotation authenticates.
    provisional_unverified_targets: HashMap<String, CandidateEndpoint>,
    /// Last `(endpoint, observed_server_spki)` that reported `PeerNotPaired` (`DECRYPT_FAIL`)
    /// while a ratcheted Protocol v4 peer was `UNVERIFIED`, so periodic polls automatically retry
    /// ECDH certificate rotation if the certificate changes while skipping redundant challenges
    /// against an unchanged wiped peer (`ForceResolve` always retries).
    unverified_observed_spki: HashMap<String, (HostAndPort, SpkiSha256)>,
    /// Peers observed advertising Protocol v4 (`max_transport_version >= 4` or responding over
    /// TLS), used to trigger seamless 2-Step TLS certificate bootstrap for already-paired peers.
    v4_capable_peers: HashSet<String>,
    /// Tracks the local WS session ID that already announced `NOTIFY_EXIT` (`MarkExit`), so an
    /// immediate `CONNECTED -> DISCONNECTED` resolve cannot resurrect a departing peer over its
    /// own dying WebSocket before the socket finishes closing.
    exited_ws_sessions: ExitedWsSessionTracker,
    /// Monotonic token counter for reverse-channel WebSocket fallback timers.
    next_ws_fallback_token: u64,
    /// Active reverse-channel WebSocket grace-period fallback timers keyed by `app_instance_id`.
    pending_ws_fallbacks: HashMap<String, PendingWsFallback>,
}

impl Default for PeerEphemeralState {
    fn default() -> Self {
        Self {
            heartbeat_advertise: HeartbeatAdvertiseState::default(),
            provisional_unverified_targets: HashMap::new(),
            unverified_observed_spki: HashMap::new(),
            v4_capable_peers: HashSet::new(),
            exited_ws_sessions: ExitedWsSessionTracker::default(),
            next_ws_fallback_token: 1,
            pending_ws_fallbacks: HashMap::new(),
        }
    }
}

impl PeerEphemeralState {
    pub(super) fn heartbeat_advertise(&self) -> &HeartbeatAdvertiseState {
        &self.heartbeat_advertise
    }

    pub(super) fn heartbeat_advertise_mut(&mut self) -> &mut HeartbeatAdvertiseState {
        &mut self.heartbeat_advertise
    }

    pub(super) fn note_v4_capable(&mut self, peer: &str) -> bool {
        self.v4_capable_peers.insert(peer.to_owned())
    }

    pub(super) fn is_v4_capable(&self, peer: &str) -> bool {
        self.v4_capable_peers.contains(peer)
    }

    pub(super) fn provisional_unverified_target(&self, peer: &str) -> Option<CandidateEndpoint> {
        self.provisional_unverified_targets.get(peer).cloned()
    }

    pub(super) fn unverified_observed_spki(&self, peer: &str) -> Option<(HostAndPort, SpkiSha256)> {
        self.unverified_observed_spki.get(peer).cloned()
    }

    pub(super) fn set_unverified_observed_spki(
        &mut self,
        peer: &str,
        endpoint: HostAndPort,
        spki: SpkiSha256,
    ) {
        self.unverified_observed_spki
            .insert(peer.to_owned(), (endpoint, spki));
    }

    pub(super) fn clear_unverified_observed_spki(&mut self, peer: &str) {
        self.unverified_observed_spki.remove(peer);
    }

    /// Atomically updates unverified SPKI-mismatch state when entering `UNVERIFIED`: records the
    /// observed `(endpoint, spki)` and either stores a provisional discovery target or clears any
    /// stale provisional target when backed by a stored endpoint.
    pub(super) fn record_unverified_pin_mismatch(
        &mut self,
        peer: &str,
        endpoint: HostAndPort,
        spki: SpkiSha256,
        provisional_target: Option<CandidateEndpoint>,
    ) {
        self.unverified_observed_spki
            .insert(peer.to_owned(), (endpoint, spki));
        match provisional_target {
            Some(target) => {
                self.provisional_unverified_targets
                    .insert(peer.to_owned(), target);
            }
            None => {
                self.provisional_unverified_targets.remove(peer);
            }
        }
    }

    /// Stages a user-confirmed manual re-pairing target atomically, replacing any previous
    /// provisional target and observed SPKI state for `peer`.
    pub(super) fn stage_manual_repair_target(
        &mut self,
        peer: &str,
        target: &HostAndPort,
        candidate: CandidateEndpoint,
        observed_server_spki: Option<SpkiSha256>,
    ) {
        self.provisional_unverified_targets
            .insert(peer.to_owned(), candidate);
        match observed_server_spki {
            Some(spki) => {
                self.unverified_observed_spki
                    .insert(peer.to_owned(), (target.clone(), spki));
            }
            None => {
                self.unverified_observed_spki.remove(peer);
            }
        }
    }

    /// Clears both provisional `UNVERIFIED` target and observed-SPKI retry state for `peer`.
    pub(super) fn clear_unverified_recovery(&mut self, peer: &str) {
        self.provisional_unverified_targets.remove(peer);
        self.unverified_observed_spki.remove(peer);
    }

    pub(super) fn is_exited_ws_session_and_prune(
        &mut self,
        peer: &str,
        current_session: Option<u64>,
    ) -> bool {
        self.exited_ws_sessions
            .is_exited_and_prune(peer, current_session)
    }

    /// Handles a newly opened WebSocket session for `peer`: clears any exited-session marker and
    /// cancels any pending reverse-channel fallback timer.
    #[must_use]
    pub(super) fn on_ws_session_opened(&mut self, peer: &str) -> Option<AbortHandle> {
        self.exited_ws_sessions.remove(peer);
        self.take_ws_fallback(peer)
    }

    #[must_use]
    pub(super) fn take_ws_fallback(&mut self, peer: &str) -> Option<AbortHandle> {
        self.pending_ws_fallbacks
            .remove(peer)
            .map(|entry| entry.abort_handle)
    }

    #[must_use]
    pub(super) fn take_all_ws_fallbacks(&mut self) -> Vec<AbortHandle> {
        self.pending_ws_fallbacks
            .drain()
            .map(|(_, entry)| entry.abort_handle)
            .collect()
    }

    #[must_use]
    pub(super) fn take_all_ws_fallbacks_with_peers(&mut self) -> Vec<(String, AbortHandle)> {
        self.pending_ws_fallbacks
            .drain()
            .map(|(peer, entry)| (peer, entry.abort_handle))
            .collect()
    }

    pub(super) fn has_active_ws_fallback_for(&self, peer: &str, address: &HostAndPort) -> bool {
        self.pending_ws_fallbacks.get(peer).is_some_and(|existing| {
            existing.address == *address && !existing.abort_handle.is_finished()
        })
    }

    pub(super) fn allocate_ws_fallback_token(&mut self) -> u64 {
        let token = self.next_ws_fallback_token;
        self.next_ws_fallback_token = self.next_ws_fallback_token.wrapping_add(1);
        token
    }

    #[must_use]
    pub(super) fn replace_ws_fallback(
        &mut self,
        peer: String,
        entry: PendingWsFallback,
    ) -> Option<AbortHandle> {
        self.pending_ws_fallbacks
            .insert(peer, entry)
            .map(|old| old.abort_handle)
    }

    pub(super) fn is_ws_fallback_token_current(&self, peer: &str, token: u64) -> bool {
        self.pending_ws_fallbacks
            .get(peer)
            .is_some_and(|entry| entry.token == token)
    }

    pub(super) fn remove_ws_fallback_if_token(&mut self, peer: &str, token: u64) {
        if self.is_ws_fallback_token_current(peer, token) {
            self.pending_ws_fallbacks.remove(peer);
        }
    }

    #[cfg(test)]
    pub(super) fn pending_ws_fallback_address(&self, peer: &str) -> Option<HostAndPort> {
        self.pending_ws_fallbacks
            .get(peer)
            .map(|entry| entry.address.clone())
    }

    /// Purges every ephemeral table for `peer` (device removal or key revocation).
    #[must_use]
    pub(super) fn clear_peer(&mut self, peer: &str) -> Option<AbortHandle> {
        self.heartbeat_advertise.forget_all(peer);
        self.clear_unverified_recovery(peer);
        self.v4_capable_peers.remove(peer);
        self.exited_ws_sessions.remove(peer);
        self.take_ws_fallback(peer)
    }

    /// Updates ephemeral state when `peer` announces a graceful exit (`MarkExit`).
    #[must_use]
    pub(super) fn on_peer_exit(
        &mut self,
        peer: &str,
        exited_ws_session: Option<u64>,
    ) -> Option<AbortHandle> {
        let aborted = self.take_ws_fallback(peer);
        if let Some(exited_id) = exited_ws_session {
            self.exited_ws_sessions.record(peer.to_owned(), exited_id);
        }
        self.heartbeat_advertise.forget_all(peer);
        self.clear_unverified_recovery(peer);
        aborted
    }

    /// Clears network-path-scoped caches across all peers on OS network change: invalidates
    /// cached return-address advertisements, observed outbound IPs, unverified SPKI retry
    /// suppression, and pending WS fallback timers (returning each cancelled `(peer, handle)` so
    /// callers can immediately re-verify affected `CONNECTED` peers) while preserving deferred
    /// port-0 advertise flags, peer Protocol v4 capabilities, exited WS markers, and active
    /// provisional `UNVERIFIED` re-pairing targets.
    #[must_use]
    pub(super) fn clear_for_network_change(&mut self) -> Vec<(String, AbortHandle)> {
        self.heartbeat_advertise.clear_network_scoped();
        self.unverified_observed_spki.clear();
        self.take_all_ws_fallbacks_with_peers()
    }

    /// Clears stale pre-sleep caches across all peers after system wake while preserving
    /// deferred port-0 advertise flags, peer Protocol v4 capabilities, exited WS markers, and
    /// active provisional `UNVERIFIED` re-pairing targets.
    #[must_use]
    pub(super) fn clear_for_system_wake(&mut self) -> Vec<AbortHandle> {
        self.heartbeat_advertise.clear_network_scoped();
        self.unverified_observed_spki.clear();
        self.take_all_ws_fallbacks()
    }
}

/// Cohesive discovery probe deduplication, retry throttling, and provisional mDNS SPKI
/// pin-mismatch cache for [`super::SyncResolver`].
///
/// Shares one lazy monotonic clock origin across time-bounded discovery caches and centralizes
/// per-peer, network-change, and system-wake invalidation while keeping `in_flight` probe slots
/// RAII-owned by active discovery tasks.
#[derive(Debug, Default)]
pub(super) struct PeerDiscoveryCache {
    in_flight: HashSet<String>,
    clock_origin: Option<tokio::time::Instant>,
    attempts: DiscoveryAttemptTracker,
    pin_mismatches: DiscoveredPinMismatchCache,
}

impl PeerDiscoveryCache {
    fn elapsed_now(&mut self) -> Duration {
        let origin = *self
            .clock_origin
            .get_or_insert_with(tokio::time::Instant::now);
        tokio::time::Instant::now().saturating_duration_since(origin)
    }

    pub(super) fn try_enter_in_flight(&mut self, peer: &str) -> bool {
        self.in_flight.insert(peer.to_owned())
    }

    pub(super) fn leave_in_flight(&mut self, peer: &str) {
        self.in_flight.remove(peer);
    }

    #[cfg(test)]
    pub(super) fn is_in_flight(&self, peer: &str) -> bool {
        self.in_flight.contains(peer)
    }

    pub(super) fn take_attempt(
        &mut self,
        peer: &str,
        address: &HostAndPort,
        retry_interval: Duration,
        max_entries: usize,
    ) -> bool {
        let now = self.elapsed_now();
        self.attempts
            .try_take(peer, address, now, retry_interval, max_entries)
    }

    pub(super) fn record_pin_mismatches(
        &mut self,
        peer: &str,
        endpoints: Vec<CandidateEndpoint>,
        ttl: Duration,
        max_peers: usize,
        max_per_peer: usize,
    ) -> bool {
        let now = self.elapsed_now();
        self.pin_mismatches
            .record(peer, endpoints, now, ttl, max_peers, max_per_peer)
    }

    pub(super) fn list_pin_mismatches(&mut self, peer: &str) -> Vec<CandidateEndpoint> {
        let Some(origin) = self.clock_origin else {
            return Vec::new();
        };
        let now = tokio::time::Instant::now().saturating_duration_since(origin);
        self.pin_mismatches.list(peer, now)
    }

    pub(super) fn remove_pin_mismatch(&mut self, peer: &str, host: &str, port: u16) {
        self.pin_mismatches.remove_endpoint(peer, host, port);
    }

    pub(super) fn clear_pin_mismatches(&mut self, peer: &str) {
        self.pin_mismatches.clear_peer(peer);
    }

    /// Clears discovery attempt throttles and provisional pin-mismatch hints for `peer` without
    /// disturbing any RAII-guarded `in_flight` probe slot.
    pub(super) fn clear_peer(&mut self, peer: &str) {
        self.attempts.clear_peer(peer);
        self.pin_mismatches.clear_peer(peer);
    }

    /// Clears all discovery attempt throttles and stale LAN pin-mismatch hints on network change
    /// without disturbing RAII-guarded `in_flight` probe slots.
    pub(super) fn clear_for_network_change(&mut self) {
        self.attempts.clear_all();
        self.pin_mismatches.clear_all();
        self.clock_origin = None;
    }

    /// Clears all pre-sleep discovery attempt throttles and stale LAN pin-mismatch hints after
    /// system wake without disturbing RAII-guarded `in_flight` probe slots.
    pub(super) fn clear_for_system_wake(&mut self) {
        self.attempts.clear_all();
        self.pin_mismatches.clear_all();
        self.clock_origin = None;
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::dto::sync::HostInfo;

    use super::super::candidate::HeartbeatAdvertiseKey;
    use super::*;

    fn sample_endpoint(host: &str, port: u16) -> CandidateEndpoint {
        CandidateEndpoint::from_discovery(
            HostInfo {
                network_prefix_length: 24,
                host_address: host.into(),
                last_seen: 0,
            },
            port,
        )
    }

    fn sample_adv_key(peer_host: &str) -> HeartbeatAdvertiseKey {
        HeartbeatAdvertiseKey {
            peer_host: peer_host.into(),
            advertised_hosts: Vec::new(),
            local_addresses: vec!["192.168.1.10".into()],
        }
    }

    #[tokio::test]
    async fn clear_peer_purges_all_peer_tables_without_affecting_other_peers_or_in_flight() {
        let mut ephemeral = PeerEphemeralState::default();
        let mut discovery = PeerDiscoveryCache::default();

        let ep_a = sample_endpoint("10.0.0.2", 13129);
        let ep_b = sample_endpoint("10.0.0.3", 13130);
        let addr_a = ep_a.host_and_port();
        let addr_b = ep_b.host_and_port();
        let spki_a: SpkiSha256 = [0xAA; 32];
        let spki_b: SpkiSha256 = [0xBB; 32];

        // Populate every table for both peer-a and peer-b.
        for (peer, ep, addr, spki) in [
            ("peer-a", ep_a.clone(), addr_a.clone(), spki_a),
            ("peer-b", ep_b.clone(), addr_b.clone(), spki_b),
        ] {
            ephemeral
                .heartbeat_advertise_mut()
                .record_heartbeat_outcome(peer, true, Some(sample_adv_key(&addr.host)));
            ephemeral.heartbeat_advertise_mut().mark_pending(peer);
            ephemeral
                .heartbeat_advertise_mut()
                .record_observed_ip(peer, &addr, Some("100.64.0.9"));
            ephemeral.record_unverified_pin_mismatch(peer, addr.clone(), spki, Some(ep.clone()));
            ephemeral.note_v4_capable(peer);
            let _ = ephemeral.on_peer_exit(peer, Some(42));
            // Re-populate fields cleared by `on_peer_exit` so every table is non-empty before `clear_peer`.
            ephemeral
                .heartbeat_advertise_mut()
                .record_heartbeat_outcome(peer, true, Some(sample_adv_key(&addr.host)));
            ephemeral.heartbeat_advertise_mut().mark_pending(peer);
            ephemeral
                .heartbeat_advertise_mut()
                .record_observed_ip(peer, &addr, Some("100.64.0.9"));
            ephemeral.record_unverified_pin_mismatch(peer, addr.clone(), spki, Some(ep.clone()));

            let task = tokio::spawn(async {
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
            let token = ephemeral.allocate_ws_fallback_token();
            let _ = ephemeral.replace_ws_fallback(
                peer.into(),
                PendingWsFallback {
                    token,
                    address: addr.clone(),
                    abort_handle: task.abort_handle(),
                },
            );

            assert!(discovery.try_enter_in_flight(peer));
            assert!(discovery.take_attempt(peer, &addr, Duration::from_secs(10), 16));
            assert!(discovery.record_pin_mismatches(
                peer,
                vec![ep],
                Duration::from_secs(120),
                16,
                4,
            ));
        }

        abort_handle(ephemeral.clear_peer("peer-a"));
        discovery.clear_peer("peer-a");

        // peer-a is completely purged across every table except RAII-owned `in_flight`.
        assert!(
            ephemeral
                .heartbeat_advertise()
                .last_advertised("peer-a")
                .is_none()
        );
        assert!(!ephemeral.heartbeat_advertise().is_pending("peer-a"));
        assert!(
            ephemeral
                .heartbeat_advertise()
                .observed_ip("peer-a", &addr_a.host, addr_a.port)
                .is_none()
        );
        assert!(ephemeral.provisional_unverified_target("peer-a").is_none());
        assert!(ephemeral.unverified_observed_spki("peer-a").is_none());
        assert!(!ephemeral.is_v4_capable("peer-a"));
        assert!(!ephemeral.is_exited_ws_session_and_prune("peer-a", Some(42)));
        assert!(ephemeral.pending_ws_fallback_address("peer-a").is_none());
        assert!(discovery.list_pin_mismatches("peer-a").is_empty());
        assert!(discovery.take_attempt("peer-a", &addr_a, Duration::from_secs(10), 16));
        assert!(discovery.is_in_flight("peer-a"));

        // peer-b remains completely intact.
        assert!(
            ephemeral
                .heartbeat_advertise()
                .last_advertised("peer-b")
                .is_some()
        );
        assert!(ephemeral.heartbeat_advertise().is_pending("peer-b"));
        assert_eq!(
            ephemeral
                .heartbeat_advertise()
                .observed_ip("peer-b", &addr_b.host, addr_b.port)
                .as_deref(),
            Some("100.64.0.9")
        );
        assert_eq!(
            ephemeral.provisional_unverified_target("peer-b"),
            Some(ep_b.clone())
        );
        assert_eq!(
            ephemeral.unverified_observed_spki("peer-b"),
            Some((addr_b.clone(), spki_b))
        );
        assert!(ephemeral.is_v4_capable("peer-b"));
        assert!(ephemeral.is_exited_ws_session_and_prune("peer-b", Some(42)));
        assert_eq!(
            ephemeral.pending_ws_fallback_address("peer-b"),
            Some(addr_b.clone())
        );
        assert_eq!(discovery.list_pin_mismatches("peer-b"), vec![ep_b]);
        assert!(!discovery.take_attempt("peer-b", &addr_b, Duration::from_secs(10), 16));
        assert!(discovery.is_in_flight("peer-b"));

        abort_handles(ephemeral.take_all_ws_fallbacks());
    }

    #[tokio::test]
    async fn network_change_and_system_wake_clear_stale_caches_while_preserving_invariants() {
        for mode in ["network_change", "system_wake"] {
            let mut ephemeral = PeerEphemeralState::default();
            let mut discovery = PeerDiscoveryCache::default();
            let ep = sample_endpoint("10.0.0.5", 14129);
            let addr = ep.host_and_port();
            let spki: SpkiSha256 = [0xCC; 32];

            ephemeral
                .heartbeat_advertise_mut()
                .record_heartbeat_outcome("peer", true, Some(sample_adv_key(&addr.host)));
            ephemeral.heartbeat_advertise_mut().mark_pending("peer");
            ephemeral.heartbeat_advertise_mut().record_observed_ip(
                "peer",
                &addr,
                Some("100.64.0.12"),
            );
            ephemeral.record_unverified_pin_mismatch("peer", addr.clone(), spki, Some(ep.clone()));
            ephemeral.note_v4_capable("peer");
            let task = tokio::spawn(async {
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
            let token = ephemeral.allocate_ws_fallback_token();
            let _ = ephemeral.replace_ws_fallback(
                "peer".into(),
                PendingWsFallback {
                    token,
                    address: addr.clone(),
                    abort_handle: task.abort_handle(),
                },
            );

            assert!(discovery.try_enter_in_flight("peer"));
            assert!(discovery.take_attempt("peer", &addr, Duration::from_secs(10), 16));
            assert!(discovery.record_pin_mismatches(
                "peer",
                vec![ep.clone()],
                Duration::from_secs(120),
                16,
                4,
            ));

            if mode == "network_change" {
                let cancelled = abort_peer_handles(ephemeral.clear_for_network_change());
                assert_eq!(cancelled, vec!["peer".to_owned()]);
                discovery.clear_for_network_change();
            } else {
                abort_handles(ephemeral.clear_for_system_wake());
                discovery.clear_for_system_wake();
            }

            // Network/sleep-stale entries are cleared.
            assert!(
                ephemeral
                    .heartbeat_advertise()
                    .last_advertised("peer")
                    .is_none()
            );
            assert!(
                ephemeral
                    .heartbeat_advertise()
                    .observed_ip("peer", &addr.host, addr.port)
                    .is_none()
            );
            assert!(ephemeral.unverified_observed_spki("peer").is_none());
            assert!(ephemeral.pending_ws_fallback_address("peer").is_none());
            assert!(discovery.list_pin_mismatches("peer").is_empty());
            assert!(discovery.take_attempt("peer", &addr, Duration::from_secs(10), 16));

            // Cross-network/sleep invariants are preserved.
            assert!(ephemeral.heartbeat_advertise().is_pending("peer"));
            assert!(ephemeral.is_v4_capable("peer"));
            assert_eq!(ephemeral.provisional_unverified_target("peer"), Some(ep));
            assert!(discovery.is_in_flight("peer"));
        }
    }
}
