use std::collections::HashSet;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::app_info::AppInfo;
use crate::codec::base64_bytes;
use crate::platform::Platform;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlChallenge {
    #[serde(with = "base64_bytes")]
    pub id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub nonce: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlOperation {
    NotifyExit,
    NotifyRemove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticatedControlRequest {
    #[serde(with = "base64_bytes")]
    pub challenge_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub challenge_nonce: Vec<u8>,
    pub target_app_instance_id: String,
    pub operation: ControlOperation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub network_prefix_length: i16,
    pub host_address: String,
    /// Receive-side recency stamp; the value carried on the wire is meaningless across clocks.
    #[serde(default)]
    pub last_seen: i64,
}

impl HostInfo {
    /// Cap on retained addresses per peer: covers several interfaces plus a little history.
    pub const MAX_RECENT: usize = 8;

    /// Kotlin `HostInfo.filter` (`HostInfoFilter`): whether `host` is an IP literal on this
    /// address's subnet. The prefix length is clamped to the address width; a host name, or
    /// a host of the other IP family, never matches.
    pub fn filter(&self, host: &str) -> bool {
        let (Some(own), Some(other)) = (ip_literal(&self.host_address), ip_literal(host)) else {
            return false;
        };
        let (own, other) = match (own, other) {
            (IpAddr::V4(own), IpAddr::V4(other)) => {
                (own.octets().to_vec(), other.octets().to_vec())
            }
            (IpAddr::V6(own), IpAddr::V6(other)) => {
                (own.octets().to_vec(), other.octets().to_vec())
            }
            _ => return false,
        };
        let prefix_length = i32::from(self.network_prefix_length).clamp(0, own.len() as i32 * 8);
        same_prefix(&own, &other, prefix_length as usize)
    }

    /// Whether `host_address` is a DNS/mDNS hostname rather than an IPv4/IPv6 literal.
    /// Peers only ever advertise interface IP literals, so hostname entries come from explicit
    /// manual device entry and are preserved ahead of IP-history LRU eviction (Kotlin `#5386`).
    pub fn is_hostname(&self) -> bool {
        self.host_address.chars().any(char::is_alphabetic) && !self.host_address.contains(':')
    }

    /// Merges freshly advertised `incoming` addresses into `existing`, newest first.
    ///
    /// Incoming entries are de-duplicated by address and stamped `now`; they replace
    /// existing entries with the same address. The result is ordered by `last_seen`
    /// descending, de-duplicated by address and capped at `max`. Eviction is purely
    /// capacity-based, so a still-advertised address is never aged out by a clock.
    /// Manually-entered hostnames are retained ahead of IP-history eviction so DHCP/mDNS
    /// IP churn cannot drop the stable name the user configured.
    pub fn merge_recent(
        existing: &[HostInfo],
        incoming: &[HostInfo],
        now: i64,
        max: usize,
    ) -> Vec<HostInfo> {
        let fresh: Vec<HostInfo> = distinct_by_address(incoming.iter().cloned())
            .into_iter()
            .map(|h| HostInfo {
                last_seen: now,
                ..h
            })
            .collect();
        let incoming_addresses: HashSet<&str> =
            fresh.iter().map(|h| h.host_address.as_str()).collect();
        let retained = existing
            .iter()
            .filter(|h| !incoming_addresses.contains(h.host_address.as_str()))
            .cloned();
        let mut merged: Vec<HostInfo> = fresh.iter().cloned().chain(retained).collect();
        merged.sort_by_key(|h| std::cmp::Reverse(h.last_seen));
        let merged = distinct_by_address(merged);
        let (mut hostnames, mut ips): (Vec<HostInfo>, Vec<HostInfo>) =
            merged.into_iter().partition(HostInfo::is_hostname);
        hostnames.truncate(max);
        ips.truncate(max.saturating_sub(hostnames.len()));
        hostnames.extend(ips);
        hostnames
    }
}

fn distinct_by_address(hosts: impl IntoIterator<Item = HostInfo>) -> Vec<HostInfo> {
    let mut seen = HashSet::new();
    hosts
        .into_iter()
        .filter(|h| seen.insert(h.host_address.clone()))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointInfo {
    pub device_id: String,
    pub device_name: String,
    pub platform: Platform,
    pub host_info_list: Vec<HostInfo>,
    pub port: i32,
}

/// What a peer advertises about itself (mDNS TXT record, sync handshake).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncInfo {
    pub app_info: AppInfo,
    pub endpoint_info: EndpointInfo,
}

impl SyncInfo {
    /// Takes `other`'s metadata and merges host lists (`other`'s addresses stamped `now`).
    pub fn merge(&self, other: &SyncInfo, now: i64) -> SyncInfo {
        let host_info_list = HostInfo::merge_recent(
            &self.endpoint_info.host_info_list,
            &other.endpoint_info.host_info_list,
            now,
            HostInfo::MAX_RECENT,
        );
        SyncInfo {
            app_info: other.app_info.clone(),
            endpoint_info: EndpointInfo {
                host_info_list,
                ..other.endpoint_info.clone()
            },
        }
    }

    /// First sight of a peer: stamp and cap its advertised host list.
    pub fn with_stamped_host_info(&self, now: i64) -> SyncInfo {
        let host_info_list = HostInfo::merge_recent(
            &[],
            &self.endpoint_info.host_info_list,
            now,
            HostInfo::MAX_RECENT,
        );
        SyncInfo {
            app_info: self.app_info.clone(),
            endpoint_info: EndpointInfo {
                host_info_list,
                ..self.endpoint_info.clone()
            },
        }
    }
}

/// Kotlin `looksLikeIpLiteral` then resolution: only digits and dots (IPv4) or hex digits
/// and colons (IPv6) are tried, so a name is never resolved.
fn ip_literal(host: &str) -> Option<IpAddr> {
    let ipv4 = host.contains('.') && host.chars().all(|c| c.is_ascii_digit() || c == '.');
    let ipv6 = host.contains(':') && host.chars().all(|c| c.is_ascii_hexdigit() || c == ':');
    if ipv4 || ipv6 {
        host.parse().ok()
    } else {
        None
    }
}

fn same_prefix(a: &[u8], b: &[u8], prefix_length: usize) -> bool {
    let full_bytes = prefix_length / 8;
    let remaining_bits = prefix_length % 8;
    if a[..full_bytes] != b[..full_bytes] {
        return false;
    }
    if remaining_bits == 0 {
        return true;
    }
    let mask = 0xFFu8 << (8 - remaining_bits);
    a[full_bytes] & mask == b[full_bytes] & mask
}

#[cfg(test)]
mod tests {
    use super::HostInfo;

    fn host(address: &str, last_seen: i64) -> HostInfo {
        HostInfo {
            network_prefix_length: 24,
            host_address: address.into(),
            last_seen,
        }
    }

    fn merge(existing: &[HostInfo], incoming: &[HostInfo], now: i64) -> Vec<HostInfo> {
        HostInfo::merge_recent(existing, incoming, now, HostInfo::MAX_RECENT)
    }

    fn addresses(hosts: &[HostInfo]) -> Vec<&str> {
        hosts.iter().map(|h| h.host_address.as_str()).collect()
    }

    /// Kotlin `HostInfoFilterTest`.
    fn on_subnet(address: &str, prefix_length: i16, host: &str) -> bool {
        HostInfo {
            network_prefix_length: prefix_length,
            host_address: address.into(),
            last_seen: 0,
        }
        .filter(host)
    }

    #[test]
    fn filter_matches_ipv4_subnets() {
        let own = "192.168.1.100";
        for host in ["192.168.1.1", "192.168.1.50", "192.168.1.255", own] {
            assert!(on_subnet(own, 24, host), "{host}");
        }
        for host in ["192.168.2.1", "10.0.0.1", "172.16.0.1", "1.1.1.1"] {
            assert!(!on_subnet(own, 24, host), "{host}");
        }
        for host in ["192.168.1.1", "192.168.255.255", "192.168.0.1"] {
            assert!(on_subnet(own, 16, host), "{host}");
        }
        for host in ["192.167.1.1", "192.169.1.1", "10.0.1.1"] {
            assert!(!on_subnet(own, 16, host), "{host}");
        }
        for host in [
            "192.168.1.100",
            "192.168.1.101",
            "192.168.1.102",
            "192.168.1.103",
        ] {
            assert!(on_subnet(own, 30, host), "{host}");
        }
        for host in ["192.168.1.104", "192.168.1.99", "192.168.1.1"] {
            assert!(!on_subnet(own, 30, host), "{host}");
        }
    }

    #[test]
    fn filter_matches_ipv6_subnets() {
        let own = "2001:db8:85a3::8a2e:370:7334";
        for host in [
            "2001:db8:85a3::1",
            "2001:db8:85a3::ffff",
            "2001:db8:85a3:0:1234:5678:9abc:def0",
        ] {
            assert!(on_subnet(own, 64, host), "{host}");
        }
        for host in ["2001:db8:85a4::1", "2001:db8:85a2::1", "fe80::1", "::1"] {
            assert!(!on_subnet(own, 64, host), "{host}");
        }
        assert!(on_subnet(own, 128, own));
        assert!(!on_subnet(own, 128, "2001:db8:85a3::8a2e:370:7335"));
    }

    #[test]
    fn filter_refuses_mixed_families_and_non_literals() {
        assert!(!on_subnet("192.168.1.100", 24, "2001:db8:85a3::1"));
        assert!(!on_subnet("2001:db8:85a3::1", 64, "192.168.1.1"));
        for host in [
            "invalid-ip",
            "999.999.999.999",
            "192.168.1",
            "192.168.1.1.1",
            "",
        ] {
            assert!(!on_subnet("192.168.1.100", 24, host), "{host}");
        }
        assert!(!on_subnet("invalid-ip", 24, "192.168.1.1"));
        assert!(!on_subnet("invalid-ip", 24, "invalid-ip"));
    }

    #[test]
    fn filter_clamps_the_prefix_length() {
        for host in ["192.168.1.1", "10.0.0.1", "172.16.0.1", "1.1.1.1"] {
            assert!(on_subnet("192.168.1.100", 0, host), "{host}");
        }
        assert!(on_subnet("192.168.1.100", -5, "10.0.0.1"));
        assert!(on_subnet("192.168.1.100", 32, "192.168.1.100"));
        assert!(!on_subnet("192.168.1.100", 32, "192.168.1.101"));
        assert!(on_subnet("192.168.1.100", 50, "192.168.1.100"));
        assert!(!on_subnet("192.168.1.100", 50, "192.168.1.101"));
    }

    #[test]
    fn incoming_first_and_stamped_now() {
        let merged = merge(&[host("192.168.1.1", 100)], &[host("192.168.1.2", 0)], 5000);
        assert_eq!(
            merged,
            vec![host("192.168.1.2", 5000), host("192.168.1.1", 100)]
        );
    }

    #[test]
    fn same_address_refreshed() {
        let merged = merge(&[host("192.168.1.1", 100)], &[host("192.168.1.1", 0)], 5000);
        assert_eq!(merged, vec![host("192.168.1.1", 5000)]);
    }

    #[test]
    fn capped_by_evicting_oldest() {
        let existing: Vec<_> = (1..=8).map(|i| host(&format!("10.0.0.{i}"), i)).collect();
        let merged = merge(&existing, &[host("10.0.0.99", 0)], 1000);
        assert_eq!(merged.len(), HostInfo::MAX_RECENT);
        assert_eq!(merged[0].host_address, "10.0.0.99");
        assert!(!addresses(&merged).contains(&"10.0.0.1"));
    }

    #[test]
    fn repeated_incoming_address_does_not_crowd_out_history() {
        let incoming = vec![host("10.0.0.5", 0); HostInfo::MAX_RECENT];
        let merged = merge(&[host("10.0.0.1", 1)], &incoming, 100);
        assert_eq!(addresses(&merged), vec!["10.0.0.5", "10.0.0.1"]);
    }

    #[test]
    fn legacy_duplicates_in_existing_collapse_to_freshest() {
        let existing = vec![
            host("10.0.0.1", 5),
            HostInfo {
                network_prefix_length: 16,
                ..host("10.0.0.1", 9)
            },
        ];
        let merged = merge(&existing, &[], 100);
        assert_eq!(
            merged,
            vec![HostInfo {
                network_prefix_length: 16,
                ..host("10.0.0.1", 9)
            }]
        );
    }

    #[test]
    fn stale_but_present_address_is_never_time_pruned() {
        let merged = merge(&[host("10.0.0.1", 1)], &[], i64::MAX);
        assert_eq!(addresses(&merged), vec!["10.0.0.1"]);
    }

    #[test]
    fn hostnames_are_retained_ahead_of_ip_lru_eviction() {
        let mut existing = vec![HostInfo {
            network_prefix_length: 32,
            host_address: "myhost.local".into(),
            last_seen: 1,
        }];
        existing.extend((1..=8).map(|i| host(&format!("10.0.0.{i}"), i + 10)));
        let merged = merge(&existing, &[host("10.0.0.99", 0)], 1000);
        assert_eq!(merged.len(), HostInfo::MAX_RECENT);
        assert_eq!(merged[0].host_address, "myhost.local");
        assert!(merged[0].is_hostname());
        assert!(!host("192.168.1.1", 0).is_hostname());
        assert!(!host("fe80::1", 0).is_hostname());
        assert!(addresses(&merged).contains(&"10.0.0.99"));
    }
}
