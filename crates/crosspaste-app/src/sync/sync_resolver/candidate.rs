//! Sans-I/O peer candidate scoring, discovery throttling, and heartbeat return-address
//! advertisement state for [`super::SyncResolver`].
//!
//! Pure synchronous logic with no async runtime, network I/O, database access, or wall-clock
//! reads. All time-dependent operations accept an explicit monotonic `now: Duration`.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::device::is_same_app_instance_id;
use crate::net::network_interface::NetworkInterfaceInfo;
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::net::telnet_helper::TelnetResult;
use crate::net::{HostAndPort, normalize_routable_ipv4};
use crate::sync::sync_event::DiscoveryHint;

/// Snapshot of the return-address advertisement last delivered to a peer on a heartbeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeartbeatAdvertiseKey {
    pub(super) peer_host: String,
    pub(super) advertised_hosts: Vec<HostInfo>,
    pub(super) local_addresses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ObservedOutboundIp {
    host_lower: String,
    port: u16,
    ip: String,
}

/// Returns whether `(host, port)` points back at this local server instance.
pub(super) fn is_self_endpoint(
    host: &str,
    port: u16,
    local_port: u16,
    local_interfaces: &[NetworkInterfaceInfo],
) -> bool {
    if local_port == 0 || port != local_port {
        return false;
    }
    if let Ok(ip) = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        && ip.is_loopback()
    {
        return true;
    }
    local_interfaces
        .iter()
        .any(|iface| iface.host_address == host)
}

/// Orders candidate endpoints for discovery probing:
/// 1. Hostnames before literal IP addresses
/// 2. Most recently seen (`last_seen` descending)
/// 3. Current `connect_host_address` wins ties
///
/// Any candidate resolving to this local device's own endpoint is filtered out.
pub(super) fn rank_candidate_hosts(
    host_info_list: &[HostInfo],
    connect_host_address: Option<&str>,
    port: u16,
    local_port: u16,
    local_interfaces: &[NetworkInterfaceInfo],
) -> Vec<HostInfo> {
    let mut ordered = host_info_list.to_vec();
    ordered.sort_by_key(|host_info| {
        std::cmp::Reverse((
            host_info.is_hostname(),
            host_info.last_seen,
            Some(host_info.host_address.as_str()) == connect_host_address,
        ))
    });
    ordered.retain(|host_info| {
        !is_self_endpoint(&host_info.host_address, port, local_port, local_interfaces)
    });
    ordered
}

/// Whether a `/sync/telnet` probe response may represent `expected_peer_id` (rejecting self
/// identity and mismatched peer identities).
pub(super) fn telnet_identity_accepted(
    local_app_instance_id: &str,
    result: &TelnetResult,
    expected_peer_id: &str,
) -> bool {
    if result
        .peer_app_instance_id
        .as_deref()
        .is_some_and(|peer| is_same_app_instance_id(local_app_instance_id, peer))
    {
        return false;
    }
    result.identity_accepted(Some(expected_peer_id))
}

/// Whether a `/sync/telnet` probe response demonstrates Protocol v4 transport support.
pub(super) fn telnet_indicates_v4_capable(result: &TelnetResult) -> bool {
    result.used_tls
        || result
            .max_transport_version
            .is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
}

/// Evaluates whether a discovery hint should trigger endpoint probing for `info`.
pub(super) fn should_probe_discovery_hint(
    is_self_runtime: bool,
    info: &SyncRuntimeInfo,
    has_crypt_key: bool,
    hint: &DiscoveryHint,
) -> bool {
    if is_self_runtime
        || info.platform.is_extension()
        || !matches!(
            info.connect_state,
            sync_state::DISCONNECTED | sync_state::CONNECTED | sync_state::UNVERIFIED
        )
        || !has_crypt_key
    {
        return false;
    }
    if info.connect_state == sync_state::CONNECTED
        && info.port == i32::from(hint.port)
        && info
            .connect_host_address
            .as_deref()
            .and_then(|host| host.parse().ok())
            .is_some_and(|host| hint.addresses.contains(&host))
    {
        return false;
    }
    true
}

/// Computes the network prefix length for a verified discovered endpoint using local subnet
/// matches, falling back to host-route prefix (`/32` for IPv4, `/128` for IPv6).
pub(super) fn verified_host_prefix(matched_hosts: &[HostInfo], ip: IpAddr) -> i16 {
    matched_hosts
        .iter()
        .map(|host| host.network_prefix_length)
        .max()
        .unwrap_or(if ip.is_ipv4() { 32 } else { 128 })
}

/// Candidate endpoint (`HostInfo` + port) carried through discovery and SPKI pin-mismatch
/// recovery. `from_discovery` marks source-validated mDNS hints kept strictly provisional in
/// memory until authentication or re-verification succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CandidateEndpoint {
    pub(crate) host_info: HostInfo,
    pub(crate) port: u16,
    pub(super) from_discovery: bool,
}

impl CandidateEndpoint {
    pub(super) fn from_stored(host_info: HostInfo, port: u16) -> Self {
        Self {
            host_info,
            port,
            from_discovery: false,
        }
    }

    pub(super) fn from_discovery(host_info: HostInfo, port: u16) -> Self {
        Self {
            host_info,
            port,
            from_discovery: true,
        }
    }

    pub(super) fn host_and_port(&self) -> HostAndPort {
        HostAndPort::new(&self.host_info.host_address, self.port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedPinMismatch {
    endpoint: CandidateEndpoint,
    expires_at: Duration,
}

/// Pure, time-parameterized bounded TTL cache holding provisional mDNS endpoints that failed
/// pinned TLS probing with `PinMismatch`. Never written to SQLite before cryptographic
/// verification succeeds.
#[derive(Debug, Default)]
pub(super) struct DiscoveredPinMismatchCache {
    entries: HashMap<String, Vec<CachedPinMismatch>>,
}

impl DiscoveredPinMismatchCache {
    pub(super) fn record(
        &mut self,
        peer: &str,
        endpoints: Vec<CandidateEndpoint>,
        now: Duration,
        ttl: Duration,
        max_peers: usize,
        max_per_peer: usize,
    ) -> bool {
        if endpoints.is_empty() || max_peers == 0 || max_per_peer == 0 {
            return false;
        }
        self.prune_expired(now);
        if !self.entries.contains_key(peer)
            && self.entries.len() >= max_peers
            && let Some(evict_peer) = self
                .entries
                .iter()
                .min_by_key(|(_, list)| {
                    list.iter()
                        .map(|item| item.expires_at)
                        .max()
                        .unwrap_or(Duration::ZERO)
                })
                .map(|(id, _)| id.clone())
        {
            self.entries.remove(&evict_peer);
        }

        let expires_at = now + ttl;
        let existing = self.entries.remove(peer).unwrap_or_default();
        let mut merged = Vec::with_capacity(max_per_peer);
        let mut seen: HashSet<(String, u16)> = HashSet::new();
        for endpoint in endpoints {
            let key = (endpoint.host_info.host_address.clone(), endpoint.port);
            if seen.insert(key) {
                merged.push(CachedPinMismatch {
                    endpoint,
                    expires_at,
                });
                if merged.len() >= max_per_peer {
                    break;
                }
            }
        }
        if merged.len() < max_per_peer {
            for item in existing {
                let key = (
                    item.endpoint.host_info.host_address.clone(),
                    item.endpoint.port,
                );
                if seen.insert(key) {
                    merged.push(item);
                    if merged.len() >= max_per_peer {
                        break;
                    }
                }
            }
        }
        self.entries.insert(peer.to_owned(), merged);
        true
    }

    pub(super) fn list(&mut self, peer: &str, now: Duration) -> Vec<CandidateEndpoint> {
        let Some(list) = self.entries.get_mut(peer) else {
            return Vec::new();
        };
        list.retain(|item| item.expires_at > now);
        if list.is_empty() {
            self.entries.remove(peer);
            return Vec::new();
        }
        list.iter().map(|item| item.endpoint.clone()).collect()
    }

    pub(super) fn remove_endpoint(&mut self, peer: &str, host: &str, port: u16) {
        if let Some(list) = self.entries.get_mut(peer) {
            list.retain(|item| {
                !(item.endpoint.host_info.host_address == host && item.endpoint.port == port)
            });
            if list.is_empty() {
                self.entries.remove(peer);
            }
        }
    }

    pub(super) fn clear_peer(&mut self, peer: &str) {
        self.entries.remove(peer);
    }

    pub(super) fn clear_all(&mut self) {
        self.entries.clear();
    }

    fn prune_expired(&mut self, now: Duration) {
        self.entries.retain(|_, list| {
            list.retain(|item| item.expires_at > now);
            !list.is_empty()
        });
    }
}

/// Pure, time-parameterized deduplication and rate throttle for discovery endpoint probes.
#[derive(Debug, Default)]
pub(super) struct DiscoveryAttemptTracker {
    attempts: HashMap<(String, HostAndPort), Duration>,
}

impl DiscoveryAttemptTracker {
    pub(super) fn try_take(
        &mut self,
        peer: &str,
        address: &HostAndPort,
        now: Duration,
        retry_interval: Duration,
        max_entries: usize,
    ) -> bool {
        self.attempts.retain(|_, until| *until > now);
        let key = (peer.to_owned(), address.clone());
        if self.attempts.contains_key(&key) || self.attempts.len() >= max_entries {
            return false;
        }
        self.attempts.insert(key, now + retry_interval);
        true
    }

    pub(super) fn clear_peer(&mut self, peer: &str) {
        self.attempts
            .retain(|(entry_peer, _), _| entry_peer != peer);
    }

    pub(super) fn clear_all(&mut self) {
        self.attempts.clear();
    }
}

/// Filters `interfaces` to the local addresses matching `peer_host`'s subnet.
pub(super) fn subnet_matched_host_info(
    peer_host: &str,
    interfaces: &[NetworkInterfaceInfo],
) -> Vec<HostInfo> {
    interfaces
        .iter()
        .map(NetworkInterfaceInfo::to_host_info)
        .filter(|host_info| host_info.filter(peer_host))
        .collect()
}

/// Builds the deduplication key for heartbeat return-address advertisement.
///
/// For cross-subnet/VPN peers (`advertised_hosts` is empty), tracks the sorted set of all local
/// interface addresses so VPN/route changes re-advertise once.
pub(super) fn build_heartbeat_advertise_key(
    peer_host: &str,
    current_interfaces: &[NetworkInterfaceInfo],
    advertised_hosts: &[HostInfo],
    fallback_all_interfaces: Option<&[NetworkInterfaceInfo]>,
) -> HeartbeatAdvertiseKey {
    let local_addresses = if advertised_hosts.is_empty() {
        let source = match fallback_all_interfaces {
            Some(all) if !all.is_empty() => all,
            _ => current_interfaces,
        };
        let mut addrs: Vec<String> = source.iter().map(|i| i.host_address.clone()).collect();
        addrs.sort();
        addrs
    } else {
        Vec::new()
    };
    HeartbeatAdvertiseKey {
        peer_host: peer_host.to_owned(),
        advertised_hosts: advertised_hosts.to_vec(),
        local_addresses,
    }
}

/// Pure Sans-I/O cache tracking per-peer heartbeat advertisements, deferred port-0 flushes, and
/// observed outbound routable IPv4 addresses.
#[derive(Debug, Default)]
pub(super) struct HeartbeatAdvertiseState {
    last_advertised: HashMap<String, HeartbeatAdvertiseKey>,
    pending_advertise: HashSet<String>,
    observed_remote_ips: HashMap<String, ObservedOutboundIp>,
}

impl HeartbeatAdvertiseState {
    pub(super) fn should_advertise(
        &self,
        peer: &str,
        has_local_interface: bool,
        key: &HeartbeatAdvertiseKey,
    ) -> bool {
        has_local_interface && self.last_advertised.get(peer) != Some(key)
    }

    pub(super) fn mark_pending(&mut self, peer: &str) {
        self.pending_advertise.insert(peer.to_owned());
    }

    pub(super) fn clear_pending(&mut self, peer: &str) {
        self.pending_advertise.remove(peer);
    }

    pub(super) fn is_pending(&self, peer: &str) -> bool {
        self.pending_advertise.contains(peer)
    }

    pub(super) fn last_advertised(&self, peer: &str) -> Option<HeartbeatAdvertiseKey> {
        self.last_advertised.get(peer).cloned()
    }

    pub(super) fn forget_last_advertised(&mut self, peer: &str) {
        self.last_advertised.remove(peer);
    }

    /// Updates advertisement cache after a heartbeat attempt. Returns `true` when an encrypted
    /// `SyncInfo` advertisement succeeded (signaling that the peer proved key possession).
    pub(super) fn record_heartbeat_outcome(
        &mut self,
        peer: &str,
        succeeded: bool,
        advertised_key: Option<HeartbeatAdvertiseKey>,
    ) -> bool {
        if succeeded {
            if let Some(key) = advertised_key {
                self.last_advertised.insert(peer.to_owned(), key);
                self.pending_advertise.remove(peer);
                return true;
            }
        } else {
            self.last_advertised.remove(peer);
        }
        false
    }

    pub(super) fn record_observed_ip(
        &mut self,
        peer: &str,
        to: &HostAndPort,
        remote_ip: Option<&str>,
    ) {
        if let Some(ip) = normalize_routable_ipv4(remote_ip) {
            self.observed_remote_ips.insert(
                peer.to_owned(),
                ObservedOutboundIp {
                    host_lower: to.host.trim().to_ascii_lowercase(),
                    port: to.port,
                    ip,
                },
            );
        } else {
            self.observed_remote_ips.remove(peer);
        }
    }

    pub(super) fn clear_observed_ip(&mut self, peer: &str) {
        self.observed_remote_ips.remove(peer);
    }

    pub(super) fn observed_ip(&self, peer: &str, host: &str, port: u16) -> Option<String> {
        let expected_host = host.trim().to_ascii_lowercase();
        self.observed_remote_ips
            .get(peer)
            .filter(|entry| entry.host_lower == expected_host && entry.port == port)
            .map(|entry| entry.ip.clone())
    }

    pub(super) fn forget_all(&mut self, peer: &str) {
        self.last_advertised.remove(peer);
        self.observed_remote_ips.remove(peer);
        self.pending_advertise.remove(peer);
    }

    /// Invalidates network-path-scoped caches across all peers while preserving deferred port-0
    /// `pending_advertise` markers.
    pub(super) fn clear_network_scoped(&mut self) {
        self.last_advertised.clear();
        self.observed_remote_ips.clear();
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::platform::Platform;

    use crate::net::network_interface::NetworkInterfaceKind;

    use super::*;

    fn platform(name: &str) -> Platform {
        Platform {
            name: name.into(),
            arch: "arm64".into(),
            bit_mode: 64,
            version: "15.0".into(),
        }
    }

    fn iface(ip: &str, prefix: i16) -> NetworkInterfaceInfo {
        NetworkInterfaceInfo {
            name: "en0".into(),
            host_address: ip.into(),
            network_prefix_length: prefix,
            is_likely_virtual: false,
            kind: NetworkInterfaceKind::Ethernet,
        }
    }

    fn host_info(addr: &str, last_seen: i64) -> HostInfo {
        HostInfo {
            network_prefix_length: 24,
            host_address: addr.into(),
            last_seen,
        }
    }

    fn runtime_info(id: &str, port: i32, state: i32, host: Option<&str>) -> SyncRuntimeInfo {
        SyncRuntimeInfo {
            app_instance_id: id.into(),
            app_version: "3.0.0".into(),
            user_name: "user".into(),
            device_id: format!("dev-{id}"),
            device_name: format!("Device {id}"),
            platform: platform(Platform::MACOS),
            host_info_list: Vec::new(),
            port,
            note_name: None,
            connect_network_prefix_length: Some(24),
            connect_host_address: host.map(Into::into),
            connect_state: state,
            allow_send: true,
            allow_receive: true,
            create_time: 1,
            modify_time: 1,
        }
    }

    #[test]
    fn rank_candidate_hosts_prioritizes_hostname_recency_connect_tie_and_filters_self() {
        let local_ifaces = vec![iface("192.168.1.10", 24)];
        let candidates = vec![
            host_info("192.168.1.20", 10),
            host_info("192.168.1.21", 10),
            host_info("192.168.1.10", 99), // self interface on same port -> filtered
            host_info("127.0.0.1", 99),    // loopback on same port -> filtered
            host_info("192.168.1.22", 20),
            host_info("macbook.local", 5), // hostname always wins over literal IP
        ];
        let ranked = rank_candidate_hosts(
            &candidates,
            Some("192.168.1.21"),
            13129,
            13129,
            &local_ifaces,
        );
        let addrs: Vec<&str> = ranked.iter().map(|h| h.host_address.as_str()).collect();
        assert_eq!(
            addrs,
            vec![
                "macbook.local",
                "192.168.1.22",
                "192.168.1.21",
                "192.168.1.20"
            ]
        );

        // Different port keeps loopback & local interface addresses (e.g. second local instance/test).
        let diff_port = rank_candidate_hosts(&candidates, None, 14000, 13129, &local_ifaces);
        assert_eq!(diff_port.len(), candidates.len());
    }

    #[test]
    fn discovery_hint_gating_and_throttle_are_deterministic() {
        let mut info = runtime_info("peer-1", 13129, sync_state::CONNECTED, Some("10.0.0.2"));
        let same_hint =
            DiscoveryHint::mdns("peer-1".into(), 13129, vec!["10.0.0.2".parse().unwrap()]);
        // Already connected on the hinted (host, port) -> skip.
        assert!(!should_probe_discovery_hint(false, &info, true, &same_hint));
        // Port changed -> probe.
        let moved_hint =
            DiscoveryHint::mdns("peer-1".into(), 13130, vec!["10.0.0.2".parse().unwrap()]);
        assert!(should_probe_discovery_hint(false, &info, true, &moved_hint));
        // Unpaired, self, or extension -> skip.
        assert!(!should_probe_discovery_hint(
            false,
            &info,
            false,
            &moved_hint
        ));
        assert!(!should_probe_discovery_hint(true, &info, true, &moved_hint));
        info.platform = platform(Platform::CHROME_EXTENSION);
        assert!(!should_probe_discovery_hint(
            false,
            &info,
            true,
            &moved_hint
        ));

        // DiscoveryAttemptTracker enforces cooldown and capacity cap with pure time.
        let mut tracker = DiscoveryAttemptTracker::default();
        let addr_a = HostAndPort::new("10.0.0.2", 13129);
        let addr_b = HostAndPort::new("10.0.0.3", 13129);
        let interval = Duration::from_secs(10);
        assert!(tracker.try_take("p1", &addr_a, Duration::from_secs(0), interval, 1));
        assert!(!tracker.try_take("p1", &addr_a, Duration::from_secs(9), interval, 1));
        assert!(!tracker.try_take("p2", &addr_b, Duration::from_secs(9), interval, 1));
        // At t=10s old entry evicts, allowing capacity reuse.
        assert!(tracker.try_take("p2", &addr_b, Duration::from_secs(10), interval, 1));

        // Clearing one peer only lifts that peer's cooldown; clear_all lifts everyone.
        assert!(tracker.try_take("p1", &addr_a, Duration::from_secs(10), interval, 4));
        tracker.clear_peer("p1");
        assert!(tracker.try_take("p1", &addr_a, Duration::from_secs(11), interval, 4));
        assert!(!tracker.try_take("p2", &addr_b, Duration::from_secs(11), interval, 4));
        tracker.clear_all();
        assert!(tracker.try_take("p2", &addr_b, Duration::from_secs(11), interval, 4));
    }

    #[test]
    fn heartbeat_advertise_state_tracks_cross_subnet_keys_pending_and_observed_ip() {
        let mut state = HeartbeatAdvertiseState::default();
        let ifaces = vec![iface("192.168.1.5", 24), iface("100.64.0.2", 32)];
        let matched = subnet_matched_host_info("10.20.30.40", &ifaces);
        assert!(matched.is_empty());
        let key1 = build_heartbeat_advertise_key("10.20.30.40", &ifaces, &matched, None);
        assert_eq!(key1.local_addresses, vec!["100.64.0.2", "192.168.1.5"]);

        assert!(state.should_advertise("peer", true, &key1));
        state.mark_pending("peer");
        assert!(state.is_pending("peer"));
        assert!(state.record_heartbeat_outcome("peer", true, Some(key1.clone())));
        assert!(!state.is_pending("peer"));
        assert!(!state.should_advertise("peer", true, &key1));

        // Failure forgets last_advertised so reconnect re-advertises.
        assert!(!state.record_heartbeat_outcome("peer", false, None));
        assert!(state.should_advertise("peer", true, &key1));

        // Observed IP is scoped to case-insensitive (host, port) and rejects loopback.
        let to = HostAndPort::new("Peer.Local", 13129);
        state.record_observed_ip("peer", &to, Some("100.64.0.9"));
        assert_eq!(
            state.observed_ip("peer", "peer.local", 13129).as_deref(),
            Some("100.64.0.9")
        );
        assert_eq!(state.observed_ip("peer", "peer.local", 13130), None);
        state.record_observed_ip("peer", &to, Some("127.0.0.1"));
        assert_eq!(state.observed_ip("peer", "peer.local", 13129), None);

        // Network-scoped clear drops advertised & observed IP caches while keeping pending flags.
        state.record_heartbeat_outcome("peer", true, Some(key1.clone()));
        state.mark_pending("peer");
        state.record_observed_ip("peer", &to, Some("100.64.0.9"));
        state.clear_network_scoped();
        assert!(state.last_advertised("peer").is_none());
        assert_eq!(state.observed_ip("peer", "peer.local", 13129), None);
        assert!(state.is_pending("peer"));
    }

    #[test]
    fn discovered_pin_mismatch_cache_enforces_ttl_priority_and_bounds() {
        let mut cache = DiscoveredPinMismatchCache::default();
        let ttl = Duration::from_secs(120);
        let ep1 = CandidateEndpoint::from_discovery(host_info("10.0.0.2", 0), 14001);
        let ep2 = CandidateEndpoint::from_discovery(host_info("10.0.0.3", 0), 14002);
        let ep3 = CandidateEndpoint::from_discovery(host_info("10.0.0.4", 0), 14003);

        assert!(cache.record(
            "peer-1",
            vec![ep1.clone(), ep2.clone()],
            Duration::from_secs(0),
            ttl,
            2,
            2,
        ));
        assert_eq!(
            cache.list("peer-1", Duration::from_secs(10)),
            vec![ep1.clone(), ep2.clone()]
        );

        // Recording a newer endpoint puts it first and caps at `max_per_peer`.
        assert!(cache.record(
            "peer-1",
            vec![ep3.clone()],
            Duration::from_secs(20),
            ttl,
            2,
            2,
        ));
        assert_eq!(
            cache.list("peer-1", Duration::from_secs(25)),
            vec![ep3.clone(), ep1.clone()]
        );

        // Removing a single rejected endpoint leaves remaining candidates intact.
        cache.remove_endpoint("peer-1", "10.0.0.4", 14003);
        assert_eq!(
            cache.list("peer-1", Duration::from_secs(25)),
            vec![ep1.clone()]
        );

        // Exceeding `max_peers` evicts the stalest peer.
        assert!(cache.record(
            "peer-2",
            vec![ep2.clone()],
            Duration::from_secs(30),
            ttl,
            2,
            2,
        ));
        assert!(cache.record(
            "peer-3",
            vec![ep3.clone()],
            Duration::from_secs(40),
            ttl,
            2,
            2,
        ));
        assert!(cache.list("peer-1", Duration::from_secs(45)).is_empty());
        assert_eq!(cache.list("peer-2", Duration::from_secs(45)), vec![ep2]);
        assert_eq!(cache.list("peer-3", Duration::from_secs(45)), vec![ep3]);

        // Entries expire once `now >= expires_at`.
        assert!(cache.list("peer-3", Duration::from_secs(160)).is_empty());
    }
}
