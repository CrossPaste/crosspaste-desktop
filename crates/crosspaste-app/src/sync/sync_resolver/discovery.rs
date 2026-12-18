//! Peer endpoint discovery, mDNS target refresh, and fast/full-list reachability probing.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::sync_api::VersionRelation;
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT};
use crate::sync::sync_event::DiscoveryHint;

use super::{Result, SyncResolver, port};

const DISCOVERY_RETRY_INTERVAL: Duration = Duration::from_secs(10);
const DISCOVERY_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_DISCOVERY_ATTEMPTS: usize = 1024;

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
    pub async fn refresh_discovered_peer(&self, hint: DiscoveryHint) {
        let peer = &hint.peer;
        if self.is_self_id(peer) {
            return;
        }
        // Drop overlapping hints for this peer instead of occupying more probe slots.
        if !crate::concurrency::lock(&self.discovery_in_flight).insert(peer.clone()) {
            return;
        }
        let _probe = DiscoveryProbe {
            peer,
            in_flight: &self.discovery_in_flight,
        };
        if let Err(error) = self.refresh_endpoint(&hint).await {
            tracing::warn!(peer, %error, "Could not refresh discovered peer address");
        }
    }

    pub(super) async fn refresh_endpoint(&self, hint: &DiscoveryHint) -> Result<()> {
        let peer = &hint.peer;
        // Only the final connection update needs the normal resolver's device lock.
        let Some(info) = self.sync_runtime_info_dao.get_sync_runtime_info(peer)? else {
            return Ok(());
        };
        if self.is_self_runtime(&info)
            || info.platform.is_extension()
            || !matches!(
                info.connect_state,
                sync_state::DISCONNECTED | sync_state::CONNECTED
            )
            || !self.secure_store.exist_crypt_public_key(peer)?
        {
            return Ok(());
        }
        // Use a fresh snapshot of the pairing. If it changes while the network probe
        // runs, a proof for the old key must not update the device's address.
        let Ok(key) = self.secure_store.get_message_processor(peer) else {
            return Ok(());
        };
        if info.connect_state == sync_state::CONNECTED
            && info.port == i32::from(hint.port)
            && info
                .connect_host_address
                .as_deref()
                .and_then(|host| host.parse().ok())
                .is_some_and(|host| hint.addresses.contains(&host))
        {
            return Ok(());
        }
        // Only one signed session at a time: several addresses can reach the same server,
        // where a second authenticated connection would replace the first.
        let deadline = tokio::time::Instant::now() + DISCOVERY_PROBE_TIMEOUT;
        let mut current_checked = false;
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
                    return Ok(());
                }
            }
            let Ok(Some(version)) = tokio::time::timeout_at(
                deadline,
                self.telnet_helper
                    .probe_endpoint_for_peer(&address, Some(peer)),
            )
            .await
            else {
                continue;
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
            let verified_host = HostInfo {
                network_prefix_length: self
                    .network_interface_service
                    .subnet_matched_host_info(&address.host)
                    .into_iter()
                    .map(|host| host.network_prefix_length)
                    .max()
                    .unwrap_or(if ip.is_ipv4() { 32 } else { 128 }),
                host_address: address.host,
                last_seen: 0,
            };
            let _guard = self.device_mutex.lock(peer).await;
            if (socket.is_none() || !self.ws_sessions().is_connected(peer))
                && self
                    .secure_store
                    .get_message_processor(peer)
                    .is_ok_and(|current| Arc::ptr_eq(&current, &key))
                && self.sync_runtime_info_dao.update_discovered_endpoint(
                    &info,
                    &verified_host,
                    hint.port,
                )?
            {
                if let Some(socket) = socket {
                    self.ws_connector.use_verified_endpoint(peer, socket);
                } else {
                    self.cancel_ws_fallback(peer);
                }
                tracing::info!(peer, host = %verified_host.host_address, port = hint.port, "Refreshed paired peer address");
            }
            break;
        }
        Ok(())
    }

    pub(super) fn take_discovery_attempt(&self, peer: &str, address: &HostAndPort) -> bool {
        let now = tokio::time::Instant::now();
        let mut attempts = crate::concurrency::lock(&self.discovery_attempts);
        attempts.retain(|_, until| *until > now);
        let key = (peer.to_owned(), address.clone());
        if attempts.contains_key(&key) || attempts.len() >= MAX_DISCOVERY_ATTEMPTS {
            return false;
        }
        attempts.insert(key, now + DISCOVERY_RETRY_INTERVAL);
        true
    }

    /// The most recently advertised address first, alone and quickly (the connect address
    /// wins a tie), then the whole list raced with a longer timeout. Only an address
    /// answering with this device's identity (or none, from an older peer) is taken.
    pub(super) async fn discover_reachable_host(
        &self,
        info: &SyncRuntimeInfo,
    ) -> Option<(HostInfo, VersionRelation)> {
        let app_instance_id = &info.app_instance_id;
        let mut ordered = info.host_info_list.clone();
        ordered.sort_by_key(|host_info| {
            std::cmp::Reverse((
                host_info.is_hostname(),
                host_info.last_seen,
                Some(&host_info.host_address) == info.connect_host_address.as_ref(),
            ))
        });
        let port = port(info);
        ordered.retain(|host_info| !self.is_self_endpoint(&host_info.host_address, port));

        if let Some(freshest) = ordered.first() {
            tracing::debug!(
                "{app_instance_id} fast probe {}:{port} (lastSeen={})",
                freshest.host_address,
                freshest.last_seen
            );
            if let Some(result) = self
                .telnet_helper
                .telnet_for_peer(
                    &freshest.host_address,
                    port,
                    Some(app_instance_id),
                    FAST_TIMEOUT,
                )
                .await
            {
                if self.telnet_identity_accepted(&result, app_instance_id) {
                    self.note_telnet_v4_capability(app_instance_id, &result);
                    return Some((freshest.clone(), result.version_relation));
                }
                // The only sign that tells "reached the wrong device" from "unreachable"
                tracing::info!(
                    "{app_instance_id} fast probe identity mismatch ({:?}), skipping {}",
                    result.peer_app_instance_id,
                    freshest.host_address
                );
            }
            tracing::debug!("{app_instance_id} fast probe failed, falling back to full list");
        }

        self.telnet_helper
            .switch_host(&ordered, port, Some(app_instance_id), SLOW_TIMEOUT)
            .await
            .map(|(host_info, result)| {
                self.note_telnet_v4_capability(app_instance_id, &result);
                (host_info, result.version_relation)
            })
    }

    pub(super) fn refresh_sync_info(&self, app_instance_id: &str, host_info_list: &[HostInfo]) {
        if let Some(mdns) = &self.mdns {
            mdns.refresh_target(app_instance_id, host_info_list);
        }
    }
}
