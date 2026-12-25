//! Shared manual device-add parsing, `/sync/syncInfo` discovery fallback, and `SyncInfo`
//! preparation used by both the desktop UI (`DevicesService::add_device_manually`) and the
//! running daemon's `/cli/*` endpoints (`CliPairingService`).

use std::future::Future;
use std::net::SocketAddr;

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};

use crate::config::DEFAULT_PORT;
use crate::device::is_self_sync_info;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::{
    HostAndPort, is_valid_host, is_valid_ip, normalize_host, normalize_routable_ipv4,
    resolve_hostname_to_ipv4s,
};

/// Outcome of probing a manually specified `host:port` via `GET /sync/syncInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManualAddFetchOutcome {
    /// Target peer responded, is not this device, and confirmed discoverability (with the
    /// dialed host/port prepared for initial connect and reconnect).
    Ready(Box<SyncInfo>),
    /// Target peer resolved to this local device or another instance on the same machine.
    SelfDevice,
    /// Target peer responded, but advertised no addresses (discovery is disabled).
    NotDiscoverable,
    /// Target peer could not be reached over TCP/HTTP(S).
    Unreachable,
}

/// Parses a user-supplied `<host>[:port]` manual target into a normalized [`HostAndPort`].
///
/// Accepts IPv4 literals (stripping leading octet zeros, e.g. `192.168.001.010` ->
/// `192.168.1.10`) or RFC 1123 hostnames (`myhost.local`, `ubuntu.orb.local`, `localhost`),
/// with an optional `:port` in `1..=65535` (defaulting to [`DEFAULT_PORT`]).
///
/// Rejects schemes (`http://...`), paths, credentials, whitespace, IPv6 literals, and
/// non-digit or out-of-range ports.
pub fn parse_manual_address(input: &str) -> Result<HostAndPort, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("address must not be empty; expected <host>[:port]".to_owned());
    }
    if trimmed.contains("://") {
        return Err(format!(
            "invalid address '{trimmed}': omit the scheme and pass <host>[:port]"
        ));
    }

    let (raw_host, raw_port) = match trimmed.split_once(':') {
        Some((host, port)) => {
            if port.contains(':') {
                return Err(format!(
                    "invalid address '{trimmed}': expected <host>[:port] with an IPv4 address or hostname"
                ));
            }
            (host, Some(port))
        }
        None => (trimmed, None),
    };

    if raw_host.is_empty() || !is_valid_host(raw_host) {
        return Err(format!(
            "invalid host in '{trimmed}': expected an IPv4 address or hostname"
        ));
    }

    let port = match raw_port {
        None => DEFAULT_PORT,
        Some(port_str) => {
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!(
                    "invalid port in '{trimmed}': expected a port number between 1 and 65535"
                ));
            }
            match port_str.parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => {
                    return Err(format!(
                        "invalid port in '{trimmed}': expected a port number between 1 and 65535"
                    ));
                }
            }
        }
    };

    Ok(HostAndPort::new(normalize_host(raw_host), port))
}

/// Fetches `/sync/syncInfo` for manual device add, with a connected/resolved-IPv4 fallback for
/// older peers (e.g. Kotlin `2.3.2.2845`) whose server only matches literal IPv4 `Host` headers
/// and thus returns an empty `host_info_list` for hostname requests even when discovery is enabled.
/// Discovery-off peers still return an empty list on the IPv4 query, preserving the `#5000` guard.
pub async fn fetch_manual_add_sync_info<FFetch, FetchFut, FResolve, ResolveFut>(
    dialed_host: &str,
    dialed_port: u16,
    local_app_instance_id: &str,
    local_device_id: &str,
    fetch_sync_info: FFetch,
    resolve_ipv4s: FResolve,
) -> Option<SyncInfo>
where
    FFetch: Fn(HostAndPort) -> FetchFut,
    FetchFut: Future<Output = Option<(SyncInfo, Option<SocketAddr>)>>,
    FResolve: FnOnce(String) -> ResolveFut,
    ResolveFut: Future<Output = Vec<String>>,
{
    let (initial, remote_addr) =
        fetch_sync_info(HostAndPort::new(dialed_host, dialed_port)).await?;
    if is_self_sync_info(local_app_instance_id, local_device_id, &initial) {
        return Some(initial);
    }
    if !initial.endpoint_info.host_info_list.is_empty() || is_valid_ip(dialed_host) {
        return Some(initial);
    }

    // Prefer the exact IPv4 socket address that answered the initial hostname request so
    // multi-homed hostnames (e.g. unreachable LAN + reachable VPN) retry the reachable peer
    // instead of guessing the first DNS record.
    let connected_ip =
        remote_addr.and_then(|addr| normalize_routable_ipv4(Some(&addr.ip().to_string())));
    let candidates = if let Some(ip) = connected_ip {
        vec![ip]
    } else {
        resolve_ipv4s(dialed_host.to_owned()).await
    };

    for candidate_ip in candidates.into_iter().take(4) {
        let Some((fallback, _)) =
            fetch_sync_info(HostAndPort::new(candidate_ip, dialed_port)).await
        else {
            continue;
        };
        if fallback.app_info.app_instance_id == initial.app_info.app_instance_id {
            if !fallback.endpoint_info.host_info_list.is_empty() {
                return Some(fallback);
            }
            return Some(initial);
        }
    }
    Some(initial)
}

/// Prepares a confirmed-discoverable `SyncInfo` for persistence and reconnection:
///
/// - When the user dialed a hostname, prepends it as a `/32` candidate ahead of advertised IPs
///   so initial connect and DHCP reconnect prefer the stable name (Kotlin `#5386`).
/// - When the user dialed an IPv4 literal that is not in the peer's advertised `host_info_list`
///   (e.g. Docker/VM NAT or an SSH/loopback port-forward where the peer only sees its internal
///   interface IP), prepends the dialed IPv4 as a `/32` candidate so the resolver dials the
///   reachable address first.
/// - When the dialed port differs from the peer's self-reported listening port (e.g. Docker
///   `-p 23129:13129`), records the dialed port so subsequent probes reach the forwarded port.
///
/// Must only be called after confirming `!sync_info.endpoint_info.host_info_list.is_empty()`,
/// preserving the `#4996`/`#5000` discovery-off guard.
pub fn prepare_manual_add_sync_info(
    mut sync_info: SyncInfo,
    dialed_host: &str,
    dialed_port: u16,
) -> SyncInfo {
    let dialed_is_ip = is_valid_ip(dialed_host);
    let already_listed = sync_info
        .endpoint_info
        .host_info_list
        .iter()
        .any(|existing| existing.host_address.eq_ignore_ascii_case(dialed_host));

    if !dialed_is_ip || !already_listed {
        let mut hosts = Vec::with_capacity(sync_info.endpoint_info.host_info_list.len() + 1);
        hosts.push(HostInfo {
            network_prefix_length: 32,
            host_address: dialed_host.to_owned(),
            last_seen: 0,
        });
        for existing in sync_info.endpoint_info.host_info_list {
            if !existing.host_address.eq_ignore_ascii_case(dialed_host) {
                hosts.push(existing);
            }
        }
        sync_info.endpoint_info.host_info_list = hosts;
    }

    if dialed_port > 0 && sync_info.endpoint_info.port != i32::from(dialed_port) {
        sync_info.endpoint_info.port = i32::from(dialed_port);
    }
    sync_info
}

/// Probes `target` via `/sync/syncInfo`, enforces self-device and discoverability checks, and
/// returns a ready-to-persist `SyncInfo`.
pub async fn fetch_and_prepare_manual_add(
    sync_client_api: &SyncClientApi,
    local_app_instance_id: &str,
    local_device_id: &str,
    target: &HostAndPort,
) -> ManualAddFetchOutcome {
    let dialed_host = normalize_host(target.host.trim());
    let fetched = fetch_manual_add_sync_info(
        &dialed_host,
        target.port,
        local_app_instance_id,
        local_device_id,
        |probe_target| async move {
            sync_client_api
                .sync_info_with_remote_addr(&probe_target)
                .await
                .ok()
        },
        |name| async move { resolve_hostname_to_ipv4s(&name).await },
    )
    .await;

    match fetched {
        Some(sync_info)
            if is_self_sync_info(local_app_instance_id, local_device_id, &sync_info) =>
        {
            ManualAddFetchOutcome::SelfDevice
        }
        Some(sync_info) if !sync_info.endpoint_info.host_info_list.is_empty() => {
            ManualAddFetchOutcome::Ready(Box::new(prepare_manual_add_sync_info(
                sync_info,
                &dialed_host,
                target.port,
            )))
        }
        Some(_) => ManualAddFetchOutcome::NotDiscoverable,
        None => ManualAddFetchOutcome::Unreachable,
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::EndpointInfo;
    use crosspaste_core::platform::Platform;

    use super::*;

    fn sample_sync_info(id: &str, hosts: Vec<HostInfo>, port: i32) -> SyncInfo {
        SyncInfo {
            app_info: AppInfo {
                app_instance_id: id.into(),
                app_version: "3.0.0".into(),
                app_revision: "1".into(),
                user_name: "peer".into(),
                pairing_version: Some(3),
                max_transport_version: Some(4),
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: format!("dev-{id}"),
                device_name: "Peer".into(),
                platform: Platform {
                    name: Platform::LINUX.into(),
                    arch: "x86_64".into(),
                    bit_mode: 64,
                    version: "6.8".into(),
                },
                host_info_list: hosts,
                port,
            },
        }
    }

    #[test]
    fn parse_manual_address_accepts_ipv4_and_hostnames_with_optional_port() {
        assert_eq!(
            parse_manual_address("192.168.1.20").unwrap(),
            HostAndPort::new("192.168.1.20", DEFAULT_PORT)
        );
        assert_eq!(
            parse_manual_address("  192.168.001.020:13200  ").unwrap(),
            HostAndPort::new("192.168.1.20", 13200)
        );
        assert_eq!(
            parse_manual_address("ubuntu.orb.local").unwrap(),
            HostAndPort::new("ubuntu.orb.local", DEFAULT_PORT)
        );
        assert_eq!(
            parse_manual_address("ubuntu.orb.local:23129").unwrap(),
            HostAndPort::new("ubuntu.orb.local", 23129)
        );
        assert_eq!(
            parse_manual_address("localhost:1").unwrap(),
            HostAndPort::new("localhost", 1)
        );
        assert_eq!(
            parse_manual_address("myhost:65535").unwrap(),
            HostAndPort::new("myhost", 65535)
        );
    }

    #[test]
    fn parse_manual_address_rejects_malformed_inputs() {
        for invalid in [
            "",
            "   ",
            ":13129",
            "192.168.1.20:",
            "192.168.1.20:0",
            "192.168.1.20:65536",
            "192.168.1.20:+13129",
            "192.168.1.20:-1",
            "192.168.1.20:abc",
            "192.168.1.20:13129:extra",
            "http://192.168.1.20:13129",
            "https://ubuntu.orb.local",
            "192.168.1.20:13129/sync",
            "999.1.2.3:13129",
            "bad..host:13129",
            "-bad:13129",
            "host name:13129",
            "[::1]:13129",
            "fe80::1",
            "user@192.168.1.20:13129",
        ] {
            assert!(
                parse_manual_address(invalid).is_err(),
                "expected invalid address: {invalid}"
            );
        }
    }

    #[test]
    fn prepare_manual_add_sync_info_handles_direct_ip_hostname_nat_and_port_forwarding() {
        let lan_ip = HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.20".into(),
            last_seen: 0,
        };
        let existing_name = HostInfo {
            network_prefix_length: 32,
            host_address: "MYHOST.LOCAL".into(),
            last_seen: 0,
        };
        let sample = sample_sync_info("peer-1", vec![lan_ip.clone(), existing_name], 13129);

        // 1. Direct IP already present + same port -> unchanged (preserves /24 prefix).
        let direct_ip = prepare_manual_add_sync_info(sample.clone(), "192.168.1.20", 13129);
        assert_eq!(direct_ip, sample);

        // 2. Hostname -> prepended as /32 and deduplicated case-insensitively.
        let hostname = prepare_manual_add_sync_info(sample.clone(), "myhost.local", 13129);
        assert_eq!(
            hostname.endpoint_info.host_info_list,
            vec![
                HostInfo {
                    network_prefix_length: 32,
                    host_address: "myhost.local".into(),
                    last_seen: 0,
                },
                lan_ip.clone(),
            ]
        );
        assert_eq!(hostname.endpoint_info.port, 13129);

        // 3. Docker/NAT IP not in container's advertised list + forwarded port -> both prepended/overridden.
        let container_ip = HostInfo {
            network_prefix_length: 16,
            host_address: "172.17.0.2".into(),
            last_seen: 0,
        };
        let container_info = sample_sync_info("peer-docker", vec![container_ip.clone()], 13129);
        let nat = prepare_manual_add_sync_info(container_info, "192.168.1.50", 23129);
        assert_eq!(
            nat.endpoint_info.host_info_list,
            vec![
                HostInfo {
                    network_prefix_length: 32,
                    host_address: "192.168.1.50".into(),
                    last_seen: 0,
                },
                container_ip,
            ]
        );
        assert_eq!(nat.endpoint_info.port, 23129);
    }

    #[tokio::test]
    async fn fetch_manual_add_sync_info_falls_back_to_connected_or_resolved_ipv4() {
        let advertised = HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.20".into(),
            last_seen: 0,
        };
        let vpn_advertised = HostInfo {
            network_prefix_length: 24,
            host_address: "100.64.0.20".into(),
            last_seen: 0,
        };

        // 1. Connected remote_addr takes precedence over DNS list.
        let connected = fetch_manual_add_sync_info(
            "dual-homed.local",
            13129,
            "local-id",
            "local-dev",
            |target| {
                let response = match target.host.as_str() {
                    "dual-homed.local" => Some((
                        sample_sync_info("peer-1", vec![], 13129),
                        Some("100.64.0.20:13129".parse::<SocketAddr>().unwrap()),
                    )),
                    "100.64.0.20" => Some((
                        sample_sync_info("peer-1", vec![vpn_advertised.clone()], 13129),
                        Some("100.64.0.20:13129".parse::<SocketAddr>().unwrap()),
                    )),
                    _ => None,
                };
                async move { response }
            },
            |_| async { panic!("DNS must not override connected remote_addr") },
        )
        .await
        .unwrap();
        assert_eq!(connected.endpoint_info.host_info_list, vec![vpn_advertised]);

        // 2. DNS fallback iterates up to 4 IPv4s when remote_addr is unavailable.
        let dns = fetch_manual_add_sync_info(
            "legacy.local",
            13129,
            "local-id",
            "local-dev",
            |target| {
                let response = match target.host.as_str() {
                    "legacy.local" => Some((sample_sync_info("peer-1", vec![], 13129), None)),
                    "192.168.1.20" => Some((
                        sample_sync_info("peer-1", vec![advertised.clone()], 13129),
                        None,
                    )),
                    _ => None,
                };
                async move { response }
            },
            |_| async { vec!["192.168.1.99".into(), "192.168.1.20".into()] },
        )
        .await
        .unwrap();
        assert_eq!(dns.endpoint_info.host_info_list, vec![advertised]);

        // 3. Discovery-off peer still returns empty -> guard preserved.
        let discovery_off = fetch_manual_add_sync_info(
            "private.local",
            13129,
            "local-id",
            "local-dev",
            |_| {
                let info = sample_sync_info("peer-2", vec![], 13129);
                let remote = Some("192.168.1.21:13129".parse::<SocketAddr>().unwrap());
                async move { Some((info, remote)) }
            },
            |_| async { vec!["192.168.1.21".into()] },
        )
        .await
        .unwrap();
        assert!(discovery_off.endpoint_info.host_info_list.is_empty());
    }
}
