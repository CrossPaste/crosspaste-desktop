//! Cross-subnet clipboard relay target selection, hostname-to-IPv4 resolution, and fan-out.

use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::client_api::ClientApiResult;
use crate::net::sync_api::VersionRelation;
use crate::sync::paste_sync_queue::Relay;
use crate::sync::sync_manager::SyncManager;

use super::delivery::storage_error;
use super::{MAX_RELAY_IDS, PasteSyncService};

/// Bound on DNS/mDNS lookups during relay subnet filtering so a stalled hostname never hangs
/// a relay batch (Kotlin `#5386`).
const RELAY_HOSTNAME_RESOLVE_TIMEOUT: Duration = Duration::from_millis(250);

impl PasteSyncService {
    pub(super) async fn relay(&self, relay: Relay) -> ClientApiResult<()> {
        let Some(manager) = self.sync_manager.as_ref() else {
            return Ok(());
        };
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let (paste, peers) = tokio::task::spawn_blocking(move || {
            Ok::<_, crosspaste_storage::Error>((
                dao.get_no_delete_paste_data(relay.local_paste_id)?,
                peers.get_all_sync_runtime_infos()?,
            ))
        })
        .await
        .map_err(storage_error)?
        .map_err(storage_error)?;
        let Some(paste) = paste else {
            return Ok(());
        };
        if !self.live_paste_sync_config().allows_paste(&paste) {
            return Ok(());
        }
        let Some(source) = peers
            .iter()
            .find(|peer| peer.app_instance_id == relay.source)
        else {
            return Ok(());
        };
        let source_is_extension = source.platform.is_extension();
        let source_observed_ip = observed_outbound_ip_for(manager, source);
        let source_host_info = if source_is_extension {
            None
        } else {
            resolve_relay_host_info(
                source,
                source_observed_ip.as_deref(),
                RELAY_HOSTNAME_RESOLVE_TIMEOUT,
                |h| async move { crate::net::resolve_hostname_to_ipv4s(&h).await },
            )
            .await
        };
        if !source_is_extension && source_host_info.is_none() {
            return Ok(());
        }
        let candidates: Vec<&SyncRuntimeInfo> = peers
            .iter()
            .filter(|peer| {
                peer.app_instance_id != self.local_id
                    && peer.app_instance_id != source.app_instance_id
                    && !relay.seen.contains(&peer.app_instance_id)
                    && peer.allow_send
                    && peer.connect_state == sync_state::CONNECTED
                    && !(paste.is_file_type() && peer.platform.is_extension())
                    && manager
                        .get_sync_handler(&peer.app_instance_id)
                        .is_some_and(|handler| {
                            handler.current_version_relation() == VersionRelation::EqualTo
                        })
            })
            .collect();
        let resolved_targets = futures_util::future::join_all(candidates.into_iter().map(|peer| {
            let source_host_info = source_host_info.as_ref();
            let target_observed_ip = observed_outbound_ip_for(manager, peer);
            async move {
                let allowed = if source_is_extension || peer.platform.is_extension() {
                    true
                } else {
                    let target_host_info = resolve_relay_host_info(
                        peer,
                        target_observed_ip.as_deref(),
                        RELAY_HOSTNAME_RESOLVE_TIMEOUT,
                        |h| async move { crate::net::resolve_hostname_to_ipv4s(&h).await },
                    )
                    .await;
                    match (source_host_info, target_host_info) {
                        (Some(src), Some(dst)) => !src.filter(&dst.host_address),
                        _ => false,
                    }
                };
                allowed.then(|| peer.clone())
            }
        }))
        .await;
        let targets: Vec<_> = resolved_targets.into_iter().flatten().collect();
        let mut seen = relay.seen;
        seen.extend([self.local_id.clone(), relay.source]);
        seen.extend(targets.iter().map(|peer| peer.app_instance_id.clone()));
        // Truncating would forget earlier hops and allow the paste to loop.
        if seen.len() > MAX_RELAY_IDS {
            return Ok(());
        }
        let seen: Vec<_> = seen.into_iter().collect();
        let send = targets.into_iter().map(|peer| {
            let paste = &paste;
            let seen = &seen;
            async move {
                if let Err(error) = self.send(paste, &peer, seen).await {
                    tracing::debug!(peer = %peer.app_instance_id, ?error, "Paste relay failed");
                }
            }
        });
        use futures_util::StreamExt;
        futures_util::stream::iter(send)
            .buffer_unordered(4)
            .for_each(|()| async {})
            .await;
        Ok(())
    }
}

fn observed_outbound_ip_for(manager: &SyncManager, peer: &SyncRuntimeInfo) -> Option<String> {
    let host = peer
        .connect_host_address
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())?;
    let port = u16::try_from(peer.port).ok()?;
    manager.observed_outbound_ip(&peer.app_instance_id, host, port)
}

fn match_advertised_host_or_slash32(info: &SyncRuntimeInfo, ip: String) -> HostInfo {
    if let Some(matched) = info
        .host_info_list
        .iter()
        .find(|entry| entry.host_address == ip)
    {
        matched.clone()
    } else {
        HostInfo {
            network_prefix_length: 32,
            host_address: ip,
            last_seen: 0,
        }
    }
}

/// Resolves the numeric [`HostInfo`] used for same-subnet clipboard relay filtering
/// (Kotlin `SyncPasteTaskExecutor.resolveRelayHostInfo`, `#5386`).
///
/// When a peer is connected via a manually-entered hostname:
/// 1. Prefers the observed routable IPv4 socket address from the active connection, if available.
/// 2. Otherwise resolves the hostname under `timeout` and uses the IPv4 only when DNS yields a
///    single unambiguous routable IPv4 (multiple distinct IPv4 answers are treated as ambiguous
///    so relay is never suppressed on a guessed subnet).
/// 3. Falls back to the single freshest advertised numeric IP only when DNS fails or times out
///    (avoiding a guess on multi-homed ambiguity).
pub(super) async fn resolve_relay_host_info<F, Fut>(
    info: &SyncRuntimeInfo,
    observed_remote_ip: Option<&str>,
    timeout: Duration,
    resolve_hostname: F,
) -> Option<HostInfo>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Vec<String>>,
{
    let active_host = info
        .connect_host_address
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty());
    let active = active_host.and_then(|host| {
        info.connect_network_prefix_length.map(|prefix| HostInfo {
            network_prefix_length: prefix,
            host_address: host.to_owned(),
            last_seen: 0,
        })
    });
    if let Some(ref host_info) = active
        && !host_info.is_hostname()
    {
        return active;
    }
    if let Some(host) = active_host {
        let candidate = HostInfo {
            network_prefix_length: info.connect_network_prefix_length.unwrap_or(32),
            host_address: host.to_owned(),
            last_seen: 0,
        };
        if !candidate.is_hostname() {
            return Some(candidate);
        }
        if let Some(observed_ip) = crate::net::normalize_routable_ipv4(observed_remote_ip) {
            return Some(match_advertised_host_or_slash32(info, observed_ip));
        }
        if let Ok(resolved_ips) =
            tokio::time::timeout(timeout, resolve_hostname(host.to_owned())).await
        {
            match resolved_ips.as_slice() {
                [single_ip] => {
                    return Some(match_advertised_host_or_slash32(info, single_ip.clone()));
                }
                [_, _, ..] => {
                    // Multiple distinct IPv4 records without an observed socket IP: subnet
                    // membership is ambiguous, so preserve the hostname entry and do not
                    // suppress relay.
                    return active;
                }
                [] => {}
            }
        }
    }
    let numeric_hosts: Vec<&HostInfo> = info
        .host_info_list
        .iter()
        .filter(|entry| !entry.host_address.trim().is_empty() && !entry.is_hostname())
        .collect();
    let freshest_last_seen = numeric_hosts.iter().map(|entry| entry.last_seen).max();
    if let Some(max_seen) = freshest_last_seen {
        let freshest: Vec<&HostInfo> = numeric_hosts
            .into_iter()
            .filter(|entry| entry.last_seen == max_seen)
            .collect();
        if freshest.len() == 1 {
            return Some(freshest[0].clone());
        }
    }
    active
}
