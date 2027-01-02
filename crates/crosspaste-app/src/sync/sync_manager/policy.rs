//! Sans-I/O peer trust merging, discovery address filtering, and per-peer FIFO event scheduling
//! for [`super::SyncManager`].
//!
//! Pure synchronous functions and state machines with no async runtime, database, or network I/O.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_storage::sync::{ConnectInfo, SyncRuntimeInfo, sync_state};

use crate::device::is_self_sync_info;
use crate::net::normalize_routable_ipv4;
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::sync::sync_event::{DiscoveryHint, DiscoverySource};

/// Pure plan produced for [`super::SyncManager::trust_sync_info`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TrustSyncInfoPlan<'a> {
    pub(super) connect_info: Option<ConnectInfo>,
    pub(super) effective_sync_info: Cow<'a, SyncInfo>,
    pub(super) should_fast_reconnect: bool,
    pub(super) v4_capable: bool,
}

/// Computes the merged `SyncInfo`, subnet-matched `ConnectInfo`, fast-reconnect trigger, and v4
/// capability flag for trusting an authenticated peer's `SyncInfo` (Kotlin `#5350`).
///
/// Returns `None` if `sync_info` identifies this local device or same-machine instance.
pub(super) fn plan_trust_sync_info<'a>(
    local_app_instance_id: &str,
    local_device_id: &str,
    sync_info: &'a SyncInfo,
    host: Option<&str>,
    observed_remote_address: Option<&str>,
    existing_runtime: Option<&SyncRuntimeInfo>,
) -> Option<TrustSyncInfoPlan<'a>> {
    if is_self_sync_info(local_app_instance_id, local_device_id, sync_info) {
        return None;
    }
    let connect_info = host.and_then(|host| {
        sync_info
            .endpoint_info
            .host_info_list
            .iter()
            .find(|host_info| host_info.filter(host))
            .map(|host_info| ConnectInfo {
                network_prefix_length: host_info.network_prefix_length,
                host_address: host_info.host_address.clone(),
            })
    });
    let normalized_remote = normalize_routable_ipv4(observed_remote_address);
    let effective_sync_info = if let Some(ref remote) = normalized_remote
        && !sync_info.endpoint_info.platform.is_extension()
        && sync_info.endpoint_info.port > 0
        && !sync_info
            .endpoint_info
            .host_info_list
            .iter()
            .any(|h| h.host_address == *remote)
    {
        let observed_host = HostInfo {
            network_prefix_length: 32,
            host_address: remote.clone(),
            last_seen: 0,
        };
        let mut merged_hosts = Vec::with_capacity(sync_info.endpoint_info.host_info_list.len() + 1);
        if connect_info.is_none() {
            merged_hosts.push(observed_host);
            merged_hosts.extend(sync_info.endpoint_info.host_info_list.iter().cloned());
        } else {
            merged_hosts.extend(sync_info.endpoint_info.host_info_list.iter().cloned());
            merged_hosts.push(observed_host);
        }
        let mut copy = sync_info.clone();
        copy.endpoint_info.host_info_list = merged_hosts;
        Cow::Owned(copy)
    } else {
        Cow::Borrowed(sync_info)
    };

    let should_fast_reconnect = existing_runtime.is_some_and(|current| {
        current.connect_state == sync_state::DISCONNECTED
            && connect_info.is_none()
            && normalized_remote.as_ref().is_some_and(|remote| {
                effective_sync_info
                    .endpoint_info
                    .host_info_list
                    .iter()
                    .any(|h| h.host_address == *remote)
                    && !current
                        .host_info_list
                        .iter()
                        .any(|h| h.host_address == *remote)
            })
    });

    let v4_capable = effective_sync_info
        .app_info
        .max_transport_version
        .is_some_and(|v| v >= MAX_TRANSPORT_VERSION);

    Some(TrustSyncInfoPlan {
        connect_info,
        effective_sync_info,
        should_fast_reconnect,
        v4_capable,
    })
}

/// Pure plan produced for [`super::SyncManager::refresh_from_discovery`].
#[derive(Debug)]
pub(super) struct DiscoveryRefreshPlan {
    pub(super) v4_capable: bool,
    pub(super) hint: Option<DiscoveryHint>,
}

/// Validates a discovery payload and filters advertised hosts against verified `source_addresses`,
/// excluding self devices, port 0, unspecified/multicast addresses, and duplicates, capped at
/// [`HostInfo::MAX_RECENT`].
pub(super) fn plan_discovery_refresh(
    local_app_instance_id: &str,
    local_device_id: &str,
    info: &SyncInfo,
    source_addresses: &[IpAddr],
    source: DiscoverySource,
) -> Option<DiscoveryRefreshPlan> {
    let port = u16::try_from(info.endpoint_info.port).ok()?;
    if port == 0
        || info.app_info.app_instance_id.is_empty()
        || is_self_sync_info(local_app_instance_id, local_device_id, info)
    {
        return None;
    }
    let v4_capable = info
        .app_info
        .max_transport_version
        .is_some_and(|v| v >= MAX_TRANSPORT_VERSION);
    let mut seen = HashSet::new();
    let addresses: Vec<IpAddr> = info
        .endpoint_info
        .host_info_list
        .iter()
        .filter_map(|host| host.host_address.parse::<IpAddr>().ok())
        .filter(|address| {
            source_addresses.contains(address)
                && !address.is_unspecified()
                && !address.is_multicast()
                && seen.insert(*address)
        })
        .take(HostInfo::MAX_RECENT)
        .collect();
    let hint = (!addresses.is_empty()).then(|| DiscoveryHint {
        peer: info.app_info.app_instance_id.clone(),
        port,
        addresses,
        source,
    });
    Some(DiscoveryRefreshPlan { v4_capable, hint })
}

/// Pure Sans-I/O per-peer FIFO event scheduler: allows at most one active task per peer while
/// running different peers concurrently and preserving strict arrival order per peer.
#[derive(Debug)]
pub(super) struct PerPeerEventQueue<T> {
    active_peers: HashSet<String>,
    queued: HashMap<String, VecDeque<T>>,
}

impl<T> Default for PerPeerEventQueue<T> {
    fn default() -> Self {
        Self {
            active_peers: HashSet::new(),
            queued: HashMap::new(),
        }
    }
}

impl<T> PerPeerEventQueue<T> {
    /// Submits an event for `peer_id`. Returns `Some((peer_id, event))` when the peer is idle
    /// and the caller should immediately dispatch it; returns `None` when queued behind an
    /// active task for the same peer.
    pub(super) fn enqueue(&mut self, peer_id: String, event: T) -> Option<(String, T)> {
        if self.active_peers.insert(peer_id.clone()) {
            Some((peer_id, event))
        } else {
            self.queued.entry(peer_id).or_default().push_back(event);
            None
        }
    }

    /// Marks the active task for `peer_id` complete and returns the next queued FIFO event for
    /// that peer, or releases the peer's active slot if its queue is empty.
    pub(super) fn complete_peer(&mut self, peer_id: &str) -> Option<(String, T)> {
        if let Some(next_event) = self.queued.get_mut(peer_id).and_then(VecDeque::pop_front) {
            if self.queued.get(peer_id).is_some_and(VecDeque::is_empty) {
                self.queued.remove(peer_id);
            }
            Some((peer_id.to_owned(), next_event))
        } else {
            self.queued.remove(peer_id);
            self.active_peers.remove(peer_id);
            None
        }
    }

    #[cfg(test)]
    pub(super) fn is_active(&self, peer_id: &str) -> bool {
        self.active_peers.contains(peer_id)
    }

    #[cfg(test)]
    pub(super) fn queued_len(&self, peer_id: &str) -> usize {
        self.queued.get(peer_id).map_or(0, VecDeque::len)
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::EndpointInfo;
    use crosspaste_core::platform::Platform;

    use super::*;

    fn macos_platform() -> Platform {
        Platform {
            name: Platform::MACOS.into(),
            arch: "arm64".into(),
            bit_mode: 64,
            version: "15.0".into(),
        }
    }

    fn peer_sync_info(id: &str, hosts: Vec<HostInfo>, max_v: Option<i32>) -> SyncInfo {
        SyncInfo {
            app_info: AppInfo {
                app_instance_id: id.into(),
                app_version: "3.0.0".into(),
                app_revision: "1".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
                max_transport_version: max_v,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: format!("dev-{id}"),
                device_name: format!("Device {id}"),
                platform: macos_platform(),
                port: 13129,
                host_info_list: hosts,
            },
        }
    }

    #[test]
    fn plan_trust_sync_info_merges_observed_remote_and_triggers_fast_reconnect() {
        let info = peer_sync_info(
            "phone",
            vec![HostInfo {
                network_prefix_length: 24,
                host_address: "192.168.1.20".into(),
                last_seen: 1,
            }],
            Some(MAX_TRANSPORT_VERSION),
        );
        let disconnected = SyncRuntimeInfo {
            app_instance_id: "phone".into(),
            app_version: "3.0.0".into(),
            user_name: "user".into(),
            device_id: "dev-phone".into(),
            device_name: "Device phone".into(),
            platform: macos_platform(),
            host_info_list: info.endpoint_info.host_info_list.clone(),
            port: 13129,
            note_name: None,
            connect_network_prefix_length: None,
            connect_host_address: None,
            connect_state: sync_state::DISCONNECTED,
            allow_send: true,
            allow_receive: true,
            create_time: 1,
            modify_time: 1,
        };

        // Cross-VPN observed IP with no matching local subnet prepends `/32` and fast-reconnects.
        let plan = plan_trust_sync_info(
            "desktop",
            "dev-desktop",
            &info,
            Some("10.0.0.1"),
            Some("100.64.0.9"),
            Some(&disconnected),
        )
        .unwrap();
        assert!(plan.connect_info.is_none());
        assert!(plan.should_fast_reconnect);
        assert!(plan.v4_capable);
        assert_eq!(
            plan.effective_sync_info.endpoint_info.host_info_list[0].host_address,
            "100.64.0.9"
        );
        assert_eq!(
            plan.effective_sync_info.endpoint_info.host_info_list[0].network_prefix_length,
            32
        );

        // Self SyncInfo is rejected.
        assert!(plan_trust_sync_info("phone", "dev-phone", &info, None, None, None).is_none());
    }

    #[test]
    fn plan_discovery_refresh_filters_to_verified_source_addresses() {
        let info = peer_sync_info(
            "phone",
            vec![
                HostInfo {
                    network_prefix_length: 24,
                    host_address: "192.168.1.20".into(),
                    last_seen: 1,
                },
                HostInfo {
                    network_prefix_length: 24,
                    host_address: "192.168.1.99".into(), // not in source_addresses
                    last_seen: 2,
                },
                HostInfo {
                    network_prefix_length: 24,
                    host_address: "0.0.0.0".into(), // unspecified
                    last_seen: 3,
                },
            ],
            Some(MAX_TRANSPORT_VERSION),
        );
        let sources: Vec<IpAddr> =
            vec!["192.168.1.20".parse().unwrap(), "0.0.0.0".parse().unwrap()];
        let plan = plan_discovery_refresh(
            "desktop",
            "dev-desktop",
            &info,
            &sources,
            DiscoverySource::Mdns,
        )
        .unwrap();
        assert!(plan.v4_capable);
        let hint = plan.hint.unwrap();
        assert_eq!(hint.source, DiscoverySource::Mdns);
        assert_eq!(
            hint.addresses,
            vec!["192.168.1.20".parse::<IpAddr>().unwrap()]
        );
    }

    #[test]
    fn per_peer_event_queue_serializes_same_peer_fifo_and_runs_other_peers_concurrently() {
        let mut q = PerPeerEventQueue::default();
        assert_eq!(q.enqueue("a".into(), 1), Some(("a".into(), 1)));
        assert_eq!(q.enqueue("a".into(), 2), None);
        assert_eq!(q.enqueue("a".into(), 3), None);
        assert_eq!(q.enqueue("b".into(), 10), Some(("b".into(), 10)));
        assert!(q.is_active("a"));
        assert!(q.is_active("b"));
        assert_eq!(q.queued_len("a"), 2);

        assert_eq!(q.complete_peer("a"), Some(("a".into(), 2)));
        assert_eq!(q.complete_peer("a"), Some(("a".into(), 3)));
        assert_eq!(q.complete_peer("a"), None);
        assert!(!q.is_active("a"));
        assert!(q.is_active("b"));
        assert_eq!(q.complete_peer("b"), None);
        assert!(!q.is_active("b"));
    }
}
