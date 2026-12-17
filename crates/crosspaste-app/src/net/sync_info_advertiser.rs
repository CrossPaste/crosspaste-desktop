//! Port of Kotlin `SyncInfoAdvertiser`: the `crosspaste-sync-info` hint piggybacked on a
//! request so a peer learns where to reach this device without waiting for an mDNS round.
//! Shared by the `/sync/telnet` probe and the pairing v3 commit.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::net::sync_info_header;

use crate::net::network_interface::{NetworkInterfaceInfo, NetworkInterfaceService};
use crate::net::sync_info_factory::SyncInfoFactory;

/// Building the hint waits for this device's server port, which is instant once the server
/// listens but stalls during startup; a probe then simply goes without a hint.
pub const PROBE_BUILD_TIMEOUT: Duration = Duration::from_millis(100);

pub struct SyncInfoAdvertiser {
    network_interface_service: Arc<NetworkInterfaceService>,
    sync_info_factory: Arc<SyncInfoFactory>,
}

impl SyncInfoAdvertiser {
    pub fn new(
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
    ) -> Self {
        Self {
            network_interface_service,
            sync_info_factory,
        }
    }

    /// Local addresses this device currently listens on. Returns only the bound discovery
    /// selection (for unauthenticated probes such as `/sync/telnet`).
    pub fn all_host_info(&self) -> Vec<HostInfo> {
        self.all_host_info_with_fallback(false)
    }

    /// Local addresses this device currently listens on. When `fallback_to_all_interfaces` is
    /// `true` and the bound discovery selection is empty (discovery switched off), falls back
    /// to all live local interfaces so authenticated pairing paths still advertise reachable
    /// return addresses.
    pub fn all_host_info_with_fallback(&self, fallback_to_all_interfaces: bool) -> Vec<HostInfo> {
        let selected = self
            .network_interface_service
            .get_current_use_network_interfaces();
        let effective = if selected.is_empty() && fallback_to_all_interfaces {
            self.network_interface_service
                .get_all_network_interface_info()
        } else {
            selected
        };
        effective
            .iter()
            .map(NetworkInterfaceInfo::to_host_info)
            .collect()
    }

    /// This device's address(es) on `peer_address`'s subnet.
    pub fn subnet_matched_host_info(&self, peer_address: &str) -> Vec<HostInfo> {
        self.subnet_matched_host_info_with_fallback(peer_address, false)
    }

    /// This device's address(es) on `peer_address`'s subnet, optionally falling back to all
    /// live local interfaces when discovery is switched off.
    pub fn subnet_matched_host_info_with_fallback(
        &self,
        peer_address: &str,
        fallback_to_all_interfaces: bool,
    ) -> Vec<HostInfo> {
        self.all_host_info_with_fallback(fallback_to_all_interfaces)
            .into_iter()
            .filter(|host_info| host_info.filter(peer_address))
            .collect()
    }

    /// The header value advertising `host_info_list`, or `None` when it cannot be built in
    /// time: the hint is best-effort and never holds up the request it rides on.
    pub async fn build_header(&self, host_info_list: Vec<HostInfo>) -> Option<String> {
        self.build_header_with_timeout(host_info_list, PROBE_BUILD_TIMEOUT)
            .await
    }

    /// Same as [`Self::build_header`] with a caller-specified timeout (used by pairing v3
    /// commit, which allows a slightly longer port wait than a hot telnet probe).
    pub async fn build_header_with_timeout(
        &self,
        host_info_list: Vec<HostInfo>,
        timeout: Duration,
    ) -> Option<String> {
        let sync_info = tokio::time::timeout(
            timeout,
            self.sync_info_factory.create_sync_info(host_info_list),
        )
        .await
        .ok()?;
        sync_info_header::encode(&sync_info)
            .inspect_err(|e| tracing::debug!("failed to build advertise header: {e}"))
            .ok()
    }
}
