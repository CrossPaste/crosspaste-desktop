//! Cross-subnet clipboard relay target resolution and fan-out execution.
//!
//! Pure relay eligibility, subnet comparison, seen-set building, and 3-tier host resolution rules
//! live in [`super::policy`].

use std::collections::{BTreeSet, HashSet};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::SyncRuntimeInfo;

use crate::net::client_api::ClientApiResult;
use crate::sync::paste_sync_queue::Relay;
use crate::sync::remote_paste_ingest::RemoteOrigin;
use crate::sync::sync_manager::SyncManager;
use crate::sync::target_planner::{RelayPeerCandidate, RelaySubnetFilter, SyncTargetPlanner};

use super::delivery::storage_error;
use super::policy::{
    RelayHostResolutionPlan, complete_relay_host_resolution, plan_relay_host_resolution,
};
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
        if let Some(expected) = relay.expected.as_ref()
            && !expected.matches(&paste)
        {
            tracing::debug!(
                local_paste_id = relay.local_paste_id,
                expected_rev = expected.content_revision,
                actual_rev = paste.content_revision(),
                "Dropping stale queued relay job because local row changed after enqueue"
            );
            return Ok(());
        }
        let sync_config = self.live_paste_sync_config();
        if !sync_config.allows_paste(&paste) {
            return Ok(());
        }

        let source_id = relay.origin.app_instance_id();
        let mut effective_seen: BTreeSet<String> = relay.seen.clone();
        let excluded_peer_ids: HashSet<String>;
        let source_unconstrained: bool;
        let source_host_info: Option<HostInfo>;

        match &relay.origin {
            RemoteOrigin::Cloud { account_id, .. } => {
                // Desktop cloud-to-LAN relay: relay with empty source subnet ONLY to LAN peers
                // not signed into the same cloud account (e.g. Chrome extensions or unsigned
                // LAN devices). Same-account LAN devices receive directly from cloud.
                excluded_peer_ids = self
                    .cloud_bridge
                    .as_ref()
                    .map(|bridge| bridge.same_account_peer_app_instance_ids(account_id))
                    .unwrap_or_default();
                effective_seen.extend(excluded_peer_ids.iter().cloned());
                source_unconstrained = true;
                source_host_info = None;
            }
            RemoteOrigin::Lan {
                connect_host_info, ..
            } => {
                let Some(source) = peers.iter().find(|peer| peer.app_instance_id == source_id)
                else {
                    return Ok(());
                };
                excluded_peer_ids = HashSet::new();
                let source_is_extension = source.platform.is_extension();
                let origin_numeric_host = connect_host_info
                    .as_ref()
                    .filter(|host| !host.is_hostname())
                    .cloned();
                let source_observed_ip = observed_outbound_ip_for(manager, source);
                source_host_info = if source_is_extension {
                    None
                } else if let Some(host) = origin_numeric_host {
                    Some(host)
                } else {
                    resolve_relay_host_info(
                        source,
                        source_observed_ip.as_deref(),
                        RELAY_HOSTNAME_RESOLVE_TIMEOUT,
                        |h| async move { crate::net::resolve_hostname_to_ipv4s(&h).await },
                    )
                    .await
                };
                source_unconstrained = source_is_extension;
            }
        }

        let subnet_filter = if source_unconstrained {
            RelaySubnetFilter::NoSubnetFilter
        } else {
            RelaySubnetFilter::LanHost(source_host_info.as_ref())
        };
        if matches!(subnet_filter, RelaySubnetFilter::LanHost(None)) {
            return Ok(());
        }
        let pre_candidates: Vec<RelayPeerCandidate<'_>> = peers
            .iter()
            .filter(|peer| !excluded_peer_ids.contains(&peer.app_instance_id))
            .map(|peer| RelayPeerCandidate {
                info: peer,
                version_relation: manager
                    .get_sync_handler(&peer.app_instance_id)
                    .map(|handler| handler.current_version_relation()),
                resolved_host: None,
            })
            .collect();
        let eligible_peers = SyncTargetPlanner::filter_relay_candidates(
            &self.local_id,
            source_id,
            &paste,
            &sync_config,
            &effective_seen,
            &pre_candidates,
        );
        let resolved_hosts: Vec<Option<HostInfo>> =
            futures_util::future::join_all(eligible_peers.iter().map(|peer| {
                let target_observed_ip = observed_outbound_ip_for(manager, peer);
                async move {
                    if source_unconstrained || peer.platform.is_extension() {
                        None
                    } else {
                        resolve_relay_host_info(
                            peer,
                            target_observed_ip.as_deref(),
                            RELAY_HOSTNAME_RESOLVE_TIMEOUT,
                            |h| async move { crate::net::resolve_hostname_to_ipv4s(&h).await },
                        )
                        .await
                    }
                }
            }))
            .await;
        let resolved_candidates: Vec<RelayPeerCandidate<'_>> = eligible_peers
            .iter()
            .zip(resolved_hosts.iter())
            .map(|(peer, host)| RelayPeerCandidate {
                info: peer,
                version_relation: Some(crate::net::sync_api::VersionRelation::EqualTo),
                resolved_host: host.as_ref(),
            })
            .collect();
        let plan = SyncTargetPlanner::plan_relay_sync(
            &self.local_id,
            source_id,
            &paste,
            &sync_config,
            &effective_seen,
            subnet_filter,
            &resolved_candidates,
            MAX_RELAY_IDS,
        );
        // Truncating would forget earlier hops and allow the paste to loop.
        let Some(seen) = plan.outgoing_seen else {
            return Ok(());
        };
        let send = plan.targets.into_iter().map(|peer| {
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

/// Resolves the numeric [`HostInfo`] used for same-subnet clipboard relay filtering
/// (Kotlin `SyncPasteTaskExecutor.resolveRelayHostInfo`, `#5386`).
///
/// Pure decision stages live in [`super::policy::plan_relay_host_resolution`] and
/// [`super::policy::complete_relay_host_resolution`]; this async shell executes the bounded
/// hostname lookup only when needed.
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
    match plan_relay_host_resolution(info, observed_remote_ip) {
        RelayHostResolutionPlan::Resolved(host_info) => Some(host_info),
        RelayHostResolutionPlan::LookupHostname {
            hostname,
            fallback_active,
        } => {
            let resolved = tokio::time::timeout(timeout, resolve_hostname(hostname))
                .await
                .ok();
            complete_relay_host_resolution(info, fallback_active, resolved.as_deref())
        }
        RelayHostResolutionPlan::FallbackAdvertised { fallback_active } => {
            complete_relay_host_resolution(info, fallback_active, None)
        }
    }
}
