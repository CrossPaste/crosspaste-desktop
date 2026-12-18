//! Port of Kotlin `SyncResolver` (with its single-implementation `SyncResolverApi`
//! interface): the connection state machine. Each event re-reads the device and moves it
//! along discover (telnet) → authenticate (heartbeat) → connected, one device at a time.
//!
//! Only the heartbeat path so far. Not ported yet: the token cache and the v1/v2 trust
//! handshakes (deferred with the v2 fallback), so a device without a trusted key goes
//! straight to UNVERIFIED; and active mDNS scans. The device settings, exit, and removal
//! events go to the [`SyncDeviceManager`].

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};

use crate::device::{is_same_app_instance_id, is_self_runtime_info};
use crate::net::client_api::ClientApiError;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::mdns::MdnsDiscovery;
use crate::net::network_interface::{NetworkInterfaceInfo, NetworkInterfaceService};
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT, TelnetHelper, TelnetResult};
use crate::net::ws::{WsClientConnector, WsSessionManager};
use crate::net::{HostAndPort, normalize_routable_ipv4};
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::secure::SecureStore;
use crate::striped_mutex::StripedMutex;
use crate::sync::sync_device_manager::SyncDeviceManager;
use crate::sync::sync_event::{DiscoveryHint, ResolveCallback, SyncEvent};

const DISCOVERY_RETRY_INTERVAL: Duration = Duration::from_secs(10);
const DISCOVERY_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_DISCOVERY_ATTEMPTS: usize = 1024;
/// Grace period a non-preferred WebSocket initiator waits for an inbound connection before
/// dialing outbound over its own path (Kotlin `SyncResolver.WS_FALLBACK_GRACE_MS`, `#5388`).
pub(crate) const WS_FALLBACK_GRACE: Duration = Duration::from_secs(5);

type Result<T> = std::result::Result<T, crosspaste_storage::Error>;

struct PendingWsFallback {
    token: u64,
    address: HostAndPort,
    abort_handle: tokio::task::AbortHandle,
}

type PendingWsFallbackMap = Arc<Mutex<HashMap<String, PendingWsFallback>>>;

fn cancel_ws_fallback_in(pending: &PendingWsFallbackMap, peer: &str) {
    let abort = crate::pairing::lock(pending)
        .remove(peer)
        .map(|entry| entry.abort_handle);
    if let Some(abort) = abort {
        abort.abort();
    }
}

fn cancel_all_ws_fallbacks_in(pending: &PendingWsFallbackMap) {
    let aborts: Vec<_> = {
        let mut map = crate::pairing::lock(pending);
        map.drain().map(|(_, entry)| entry.abort_handle).collect()
    };
    for abort in aborts {
        abort.abort();
    }
}

struct FallbackEntryGuard {
    pending: PendingWsFallbackMap,
    peer: String,
    token: u64,
}

impl Drop for FallbackEntryGuard {
    fn drop(&mut self) {
        let mut map = crate::pairing::lock(&self.pending);
        if map
            .get(&self.peer)
            .is_some_and(|entry| entry.token == self.token)
        {
            map.remove(&self.peer);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HeartbeatAdvertiseKey {
    peer_host: String,
    advertised_hosts: Vec<HostInfo>,
    local_addresses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ObservedOutboundIp {
    host_lower: String,
    port: u16,
    ip: String,
}

pub struct SyncResolver {
    network_interface_service: Arc<NetworkInterfaceService>,
    secure_store: Arc<SecureStore>,
    sync_client_api: Arc<SyncClientApi>,
    sync_device_manager: Arc<SyncDeviceManager>,
    sync_info_factory: Arc<SyncInfoFactory>,
    sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    telnet_helper: Arc<TelnetHelper>,
    ws_connector: WsClientConnector,
    device_mutex: StripedMutex,
    discovery_in_flight: Mutex<HashSet<String>>,
    /// The advertisement snapshot last delivered to each peer on a heartbeat, so a steady
    /// connection tells each peer its return address once (each advertisement reruns the peer's
    /// `trustSyncInfo`, a database write). For cross-subnet/VPN peers where `advertised_hosts`
    /// is empty, `local_addresses` tracks all local interface IPs so VPN/route changes or
    /// `ForceResolve` re-advertise once; any failed heartbeat forgets the entry so a reconnect
    /// re-advertises too.
    last_heartbeat_advertised: Mutex<HashMap<String, HeartbeatAdvertiseKey>>,
    /// Peers whose heartbeat `SyncInfo` advertisement was deferred because the local inbound
    /// server had not bound a listening port yet (`port == 0`), flushed once `port > 0` even on
    /// healthy WebSocket paths (Kotlin `#5353`).
    pending_heartbeat_advertise: Mutex<HashSet<String>>,
    /// Most recent observed routable IPv4 socket address for each peer's outbound heartbeat,
    /// scoped to the dialed `(host, port)` so inbound heartbeats over another interface or a
    /// changed outbound endpoint can never contaminate clipboard relay subnet filtering.
    observed_remote_ips: Mutex<HashMap<String, ObservedOutboundIp>>,
    discovery_attempts: Mutex<HashMap<(String, HostAndPort), tokio::time::Instant>>,
    /// Tracks the local WS session ID that already announced `NOTIFY_EXIT` (`MarkExit`), so an
    /// immediate `CONNECTED -> DISCONNECTED` resolve cannot resurrect a departing peer over its
    /// own dying WebSocket before the socket finishes closing. Cleared once a new WS session
    /// opens, outbound connection succeeds, or the device is removed.
    exited_ws_sessions: Arc<Mutex<HashMap<String, u64>>>,
    /// Peers observed advertising Protocol v4 (`max_transport_version >= 4` or responding over
    /// TLS), used to trigger seamless 2-Step TLS certificate bootstrap for already-paired peers.
    v4_capable_peers: Mutex<HashSet<String>>,
    ws_fallback_grace: Duration,
    ws_fallback_seq: AtomicU64,
    pending_ws_fallbacks: PendingWsFallbackMap,
    mdns: OnceLock<Weak<MdnsDiscovery>>,
    pairing_v3: OnceLock<Weak<PairingProtocolV3Service>>,
}

/// Grace window after accepting a Pairing v3 commit during which a premature heartbeat
/// `DECRYPT_FAIL` from the initiator (still retrying commit or persisting our key) must retry
/// instead of wiping the freshly paired key. Covers the full automatic `send_commit` retry
/// budget (3 attempts × 3s timeout + retry delays + `COMMIT_ADVERTISE_TIMEOUT` slack).
const POST_PAIRING_COMMIT_GRACE_MILLIS: i64 = 15_000;
const POST_PAIRING_HEARTBEAT_RETRY_DELAY: Duration = Duration::from_millis(250);
const POST_PAIRING_HEARTBEAT_MAX_RETRIES: usize = 3;

impl SyncResolver {
    pub fn attach_mdns(&self, mdns: &Arc<MdnsDiscovery>) {
        let _ = self.mdns.set(Arc::downgrade(mdns));
    }

    pub fn attach_pairing_v3(&self, service: &Arc<PairingProtocolV3Service>) {
        let _ = self.pairing_v3.set(Arc::downgrade(service));
    }

    fn is_within_pairing_commit_grace(&self, app_instance_id: &str) -> bool {
        self.pairing_v3
            .get()
            .and_then(Weak::upgrade)
            .is_some_and(|svc| {
                svc.is_within_commit_grace(app_instance_id, POST_PAIRING_COMMIT_GRACE_MILLIS)
            })
    }

    fn has_unconfirmed_pairing_commit(&self, app_instance_id: &str) -> bool {
        self.pairing_v3
            .get()
            .and_then(Weak::upgrade)
            .is_some_and(|svc| svc.has_unconfirmed_commit(app_instance_id))
    }

    fn mark_peer_authenticated(&self, app_instance_id: &str) {
        if let Some(svc) = self.pairing_v3.get().and_then(Weak::upgrade) {
            svc.mark_peer_authenticated(app_instance_id);
        }
    }

    /// Active local interfaces for authenticated peer communication: uses the bound discovery
    /// selection on the fast path, and falls back to all live interfaces when discovery is
    /// switched off so an online machine still reconnects and advertises return addresses to
    /// already-paired peers. Empty only when truly offline (Kotlin `#5385`).
    ///
    /// Returns `(interfaces, enumerated_all)` so callers building an advertise key do not
    /// enumerate system interfaces a second time when the fallback already ran.
    fn resolve_effective_local_interfaces(&self) -> (Vec<NetworkInterfaceInfo>, bool) {
        let selected = self
            .network_interface_service
            .get_current_use_network_interfaces();
        if !selected.is_empty() {
            return (selected, false);
        }
        (
            self.network_interface_service
                .get_all_network_interface_info(),
            true,
        )
    }

    pub fn ws_sessions(&self) -> &Arc<WsSessionManager> {
        self.ws_connector.sessions()
    }

    pub fn local_app_instance_id(&self) -> &str {
        self.sync_info_factory.app_instance_id()
    }

    pub fn local_device_id(&self) -> String {
        self.sync_info_factory.device_id()
    }

    fn is_self_id(&self, app_instance_id: &str) -> bool {
        is_same_app_instance_id(self.local_app_instance_id(), app_instance_id)
    }

    fn is_self_runtime(&self, info: &SyncRuntimeInfo) -> bool {
        is_self_runtime_info(self.local_app_instance_id(), &self.local_device_id(), info)
    }

    fn is_self_endpoint(&self, host: &str, port: u16) -> bool {
        let local_port = self.sync_info_factory.current_port();
        if local_port == 0 || port != local_port {
            return false;
        }
        if let Ok(ip) = host.parse::<std::net::IpAddr>()
            && ip.is_loopback()
        {
            return true;
        }
        self.network_interface_service
            .get_all_network_interface_info()
            .iter()
            .any(|iface| iface.host_address == host)
    }

    fn telnet_identity_accepted(&self, result: &TelnetResult, expected_peer_id: &str) -> bool {
        if result
            .peer_app_instance_id
            .as_deref()
            .is_some_and(|peer| self.is_self_id(peer))
        {
            return false;
        }
        result.identity_accepted(Some(expected_peer_id))
    }

    /// Whether this device holds a trusted pairing key for `app_instance_id`.
    pub fn is_paired(&self, app_instance_id: &str) -> Result<bool> {
        self.secure_store.exist_crypt_public_key(app_instance_id)
    }

    /// Revokes any persisted pairing key and cached cipher for `app_instance_id` without
    /// sending a removal notice to the peer.
    pub fn revoke_peer_key(&self, app_instance_id: &str) -> Result<()> {
        self.secure_store.delete_crypt_public_key(app_instance_id)
    }

    /// Acquires the per-peer mutex that serializes resolve passes and endpoint writes
    /// for `app_instance_id`.
    pub async fn lock_device(&self, app_instance_id: &str) -> tokio::sync::MutexGuard<'_, ()> {
        self.device_mutex.lock(app_instance_id).await
    }

    /// Kotlin wires these through its DI module; every one is a separate service.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        network_interface_service: Arc<NetworkInterfaceService>,
        secure_store: Arc<SecureStore>,
        sync_client_api: Arc<SyncClientApi>,
        sync_device_manager: Arc<SyncDeviceManager>,
        sync_info_factory: Arc<SyncInfoFactory>,
        sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
        telnet_helper: Arc<TelnetHelper>,
        ws_connector: WsClientConnector,
    ) -> Self {
        let pending_ws_fallbacks: PendingWsFallbackMap = Arc::default();
        let exited_ws_sessions: Arc<Mutex<HashMap<String, u64>>> = Arc::default();
        let pause_pending = Arc::downgrade(&pending_ws_fallbacks);
        ws_connector.sessions().add_on_paused_listener(move || {
            let Some(pending) = pause_pending.upgrade() else {
                return false;
            };
            cancel_all_ws_fallbacks_in(&pending);
            true
        });
        let opened_pending = Arc::downgrade(&pending_ws_fallbacks);
        let opened_exited = Arc::downgrade(&exited_ws_sessions);
        ws_connector
            .sessions()
            .add_on_session_opened_listener(move |peer| {
                let mut alive = false;
                if let Some(pending) = opened_pending.upgrade() {
                    cancel_ws_fallback_in(&pending, peer);
                    alive = true;
                }
                if let Some(exited) = opened_exited.upgrade() {
                    crate::pairing::lock(&exited).remove(peer);
                    alive = true;
                }
                alive
            });
        Self {
            network_interface_service,
            secure_store,
            sync_client_api,
            sync_device_manager,
            sync_info_factory,
            sync_runtime_info_dao,
            telnet_helper,
            ws_connector,
            device_mutex: StripedMutex::default(),
            discovery_in_flight: Mutex::default(),
            last_heartbeat_advertised: Mutex::default(),
            pending_heartbeat_advertise: Mutex::default(),
            observed_remote_ips: Mutex::default(),
            discovery_attempts: Mutex::default(),
            exited_ws_sessions,
            v4_capable_peers: Mutex::default(),
            ws_fallback_grace: WS_FALLBACK_GRACE,
            ws_fallback_seq: AtomicU64::new(1),
            pending_ws_fallbacks,
            mdns: OnceLock::new(),
            pairing_v3: OnceLock::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_ws_fallback_grace(mut self, grace: Duration) -> Self {
        self.ws_fallback_grace = grace;
        self
    }

    #[cfg(test)]
    pub(crate) fn pending_ws_fallback_address(&self, peer: &str) -> Option<HostAndPort> {
        crate::pairing::lock(&self.pending_ws_fallbacks)
            .get(peer)
            .map(|entry| entry.address.clone())
    }

    pub(crate) fn cancel_all_ws_fallbacks(&self) {
        cancel_all_ws_fallbacks_in(&self.pending_ws_fallbacks);
    }

    /// Marks `app_instance_id` as supporting Protocol v4 transport. Returns `true` if this is the
    /// first time v4 capability was observed for the peer.
    pub fn note_peer_v4_capable(&self, app_instance_id: &str) -> bool {
        crate::pairing::lock(&self.v4_capable_peers).insert(app_instance_id.to_owned())
    }

    fn is_peer_v4_capable(&self, app_instance_id: &str) -> bool {
        crate::pairing::lock(&self.v4_capable_peers).contains(app_instance_id)
    }

    fn note_telnet_v4_capability(&self, peer: &str, result: &TelnetResult) {
        if result.used_tls
            || result
                .max_transport_version
                .is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
        {
            self.note_peer_v4_capable(peer);
        }
    }

    /// Returns `true` when `app_instance_id` is an already-paired peer observed to support
    /// Protocol v4 whose local transport ratchet is still below v4.
    pub fn needs_v4_bootstrap(&self, app_instance_id: &str) -> bool {
        self.is_peer_v4_capable(app_instance_id)
            && self
                .secure_store
                .peer_min_transport_version(app_instance_id)
                .is_ok_and(|v| v < MAX_TRANSPORT_VERSION)
            && self
                .secure_store
                .exist_crypt_public_key(app_instance_id)
                .unwrap_or(false)
    }

    async fn try_tls_bootstrap(
        &self,
        app_instance_id: &str,
        host: &str,
        port: u16,
    ) -> TlsBootstrapOutcome {
        if self
            .secure_store
            .peer_min_transport_version(app_instance_id)
            .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION)
        {
            return TlsBootstrapOutcome::AlreadyUpgraded;
        }
        let to = HostAndPort::new(host, port);
        match self
            .sync_client_api
            .bootstrap_tls_pin(app_instance_id, &to)
            .await
        {
            Ok(_) => {
                tracing::info!(
                    peer = %app_instance_id,
                    endpoint = %to,
                    "Upgraded paired peer to Protocol v4 mTLS via 2-Step bootstrap"
                );
                TlsBootstrapOutcome::Upgraded
            }
            Err(err) => {
                // Never treat an unauthenticated bootstrap error (including `DECRYPT_FAIL` from
                // an unpinned endpoint) as a confirmed pairing-key mismatch. Keep local pairing
                // keys intact; when no WebSocket is active, the regular heartbeat path decides
                // whether an unratcheted peer truly lost its key.
                tracing::debug!(
                    peer = %app_instance_id,
                    endpoint = %to,
                    "TLS bootstrap did not complete ({err:?}); keeping existing pairing state"
                );
                TlsBootstrapOutcome::FailedTransient
            }
        }
    }

    fn is_exited_ws_session(&self, peer: &str) -> bool {
        let current = self.ws_sessions().current_session_id(peer);
        let mut exited = crate::pairing::lock(&self.exited_ws_sessions);
        match (current, exited.get(peer).copied()) {
            (Some(current_id), Some(exited_id)) if current_id == exited_id => true,
            (_, Some(_)) => {
                exited.remove(peer);
                false
            }
            _ => false,
        }
    }

    fn cancel_ws_fallback(&self, peer: &str) {
        cancel_ws_fallback_in(&self.pending_ws_fallbacks, peer);
    }

    /// Handles `event` under the device's lock, so events for that device run serially. The
    /// event's callback is dropped (completing its waiter) when this returns.
    pub async fn emit_event(&self, event: SyncEvent) {
        if self.is_self_id(event.app_instance_id())
            && !matches!(event, SyncEvent::RemoveDevice { .. })
        {
            tracing::warn!(
                "Ignoring sync event {} for self {}",
                event.name(),
                event.app_instance_id()
            );
            return;
        }
        tracing::debug!("Event: {} {}", event.name(), event.app_instance_id());
        let _guard = self.device_mutex.lock(event.app_instance_id()).await;
        if let Err(e) = self.process_event(&event).await {
            tracing::error!(
                "Failed to process event: {} {}: {e}",
                event.name(),
                event.app_instance_id()
            );
        }
    }

    pub async fn refresh_discovered_peer(&self, hint: DiscoveryHint) {
        let peer = &hint.peer;
        if self.is_self_id(peer) {
            return;
        }
        // Drop overlapping hints for this peer instead of occupying more probe slots.
        if !crate::pairing::lock(&self.discovery_in_flight).insert(peer.clone()) {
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

    async fn refresh_endpoint(&self, hint: &DiscoveryHint) -> Result<()> {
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

    fn take_discovery_attempt(&self, peer: &str, address: &HostAndPort) -> bool {
        let now = tokio::time::Instant::now();
        let mut attempts = crate::pairing::lock(&self.discovery_attempts);
        attempts.retain(|_, until| *until > now);
        let key = (peer.to_owned(), address.clone());
        if attempts.contains_key(&key) || attempts.len() >= MAX_DISCOVERY_ATTEMPTS {
            return false;
        }
        attempts.insert(key, now + DISCOVERY_RETRY_INTERVAL);
        true
    }

    async fn process_event(&self, event: &SyncEvent) -> Result<()> {
        // Re-read: the event was queued, and the device may have changed (or gone) since.
        let Some(info) = self
            .sync_runtime_info_dao
            .get_sync_runtime_info(event.app_instance_id())?
        else {
            return Ok(());
        };
        if self.is_self_runtime(&info) && !matches!(event, SyncEvent::RemoveDevice { .. }) {
            tracing::warn!(
                "Skipping sync event {} for self device {}",
                event.name(),
                info.app_instance_id
            );
            return Ok(());
        }
        match event {
            SyncEvent::Resolve { callback, .. } => {
                // The backoff is settled once per pass, from where it landed: an unreachable
                // peer retries on the short schedule; CONNECTED resets it in the handler, and
                // INCOMPATIBLE/UNVERIFIED wait on the user at the default interval. Only the
                // polling callback moves it.
                let final_state = self.resolve(&info, callback).await?;
                if final_state == sync_state::DISCONNECTED {
                    callback.mark_poll_failure();
                }
                callback.complete(final_state);
            }
            SyncEvent::ForceResolve { callback, .. } => {
                tracing::info!("Force resolve {}", info.app_instance_id);
                // Invalidate heartbeat advertisement cache so explicit refreshes, fast reconnects,
                // and WS drop recoveries re-send one authenticated SyncInfo heartbeat (allowing
                // cross-subnet/VPN peers to learn a changed source IP even when subnet-matched
                // hosts stay empty).
                self.forget_last_advertised(&info.app_instance_id);
                self.refresh_sync_info(&info.app_instance_id, &info.host_info_list);
                let final_state = self.resolve(&info, callback).await?;
                if final_state == sync_state::DISCONNECTED {
                    callback.mark_reconnect_failure();
                }
                callback.complete(final_state);
            }
            SyncEvent::RefreshSyncInfo {
                app_instance_id,
                host_info_list,
            } => {
                self.refresh_sync_info(app_instance_id, host_info_list);
            }
            SyncEvent::UpdateAllowSend { allow_send, .. } => {
                self.sync_device_manager
                    .update_allow_send(&info, *allow_send)?;
            }
            SyncEvent::UpdateAllowReceive { allow_receive, .. } => {
                self.sync_device_manager
                    .update_allow_receive(&info, *allow_receive)?;
            }
            SyncEvent::UpdateNoteName { note_name, .. } => {
                self.sync_device_manager
                    .update_note_name(&info, note_name.clone())?;
            }
            // `completion` is dropped with the event, after this returns.
            SyncEvent::NotifyExit { .. } => {
                self.cancel_ws_fallback(&info.app_instance_id);
                self.sync_device_manager.notify_exit(&info).await;
            }
            SyncEvent::MarkExit { ws_session_id, .. } => {
                let current_session = self.ws_sessions().current_session_id(&info.app_instance_id);
                if let Some(exited_id) = *ws_session_id
                    && current_session.is_some_and(|current_id| current_id != exited_id)
                {
                    tracing::debug!(
                        peer = %info.app_instance_id,
                        exited_session_id = exited_id,
                        current_session_id = ?current_session,
                        "Ignoring stale MarkExit from replaced WebSocket session"
                    );
                    return Ok(());
                }
                // No heartbeat will come to clear this entry, so a graceful exit leaves
                // nothing behind and a reconnect advertises again.
                self.cancel_ws_fallback(&info.app_instance_id);
                if let Some(exited_id) = *ws_session_id
                    && current_session == Some(exited_id)
                {
                    crate::pairing::lock(&self.exited_ws_sessions)
                        .insert(info.app_instance_id.clone(), exited_id);
                }
                self.forget_advertised(&info.app_instance_id);
                self.sync_device_manager.mark_exit(&info)?;
            }
            SyncEvent::RemoveDevice { .. } => {
                self.cancel_ws_fallback(&info.app_instance_id);
                crate::pairing::lock(&self.exited_ws_sessions).remove(&info.app_instance_id);
                crate::pairing::lock(&self.v4_capable_peers).remove(&info.app_instance_id);
                self.forget_advertised(&info.app_instance_id);
                self.sync_device_manager.remove_device(&info).await?;
            }
        }
        Ok(())
    }

    /// Returns the connect state the pass left the device in.
    async fn resolve(&self, info: &SyncRuntimeInfo, callback: &ResolveCallback) -> Result<i32> {
        tracing::debug!(
            "Resolve {} (state={})",
            info.app_instance_id,
            info.connect_state
        );
        // Extensions are client-only and are only reachable over the WebSocket they open.
        if info.platform.is_extension() {
            let connected = self.ws_sessions().is_connected(&info.app_instance_id);
            let state = if connected
                && self
                    .secure_store
                    .exist_crypt_public_key(&info.app_instance_id)?
            {
                callback.update_version_relation(VersionRelation::EqualTo);
                sync_state::CONNECTED
            } else {
                if connected {
                    self.ws_sessions().close_peer(&info.app_instance_id);
                }
                sync_state::DISCONNECTED
            };
            return if state == info.connect_state {
                Ok(state)
            } else {
                self.update_connect_state(info, state)
            };
        }
        // Try normal outbound resolution first so symmetric peers (including cross-subnet /
        // VPN peers whose connect_host_address is not yet populated or changed) still resolve
        // and persist their reachable HTTP endpoint for file pulls and catch-up sync.
        let resolved_state = match info.connect_state {
            sync_state::DISCONNECTED | sync_state::INCOMPATIBLE => {
                self.discover_and_connect(info, callback).await?
            }
            sync_state::CONNECTING | sync_state::UNMATCHED => match &info.connect_host_address {
                Some(host) => {
                    self.authenticate(info, host, info.connect_network_prefix_length, callback)
                        .await?
                }
                None => self.discover_and_connect(info, callback).await?,
            },
            sync_state::UNVERIFIED => self.resolve_unverified(info, callback).await?,
            sync_state::CONNECTED => self.verify_connection(info, callback).await?,
            state => state,
        };

        // When outbound dialing fails (asymmetric firewall / NAT, or a peer whose IP changed)
        // but an authenticated inbound WebSocket is alive (and has not already announced
        // NOTIFY_EXIT), reuse that session as a reverse channel instead of leaving the peer
        // DISCONNECTED.
        if resolved_state == sync_state::DISCONNECTED
            && info.connect_state != sync_state::CONNECTED
            && !self.is_exited_ws_session(&info.app_instance_id)
            && self
                .secure_store
                .exist_crypt_public_key(&info.app_instance_id)?
            && self
                .ws_sessions()
                .is_session_alive(&info.app_instance_id)
                .await
        {
            self.mark_peer_authenticated(&info.app_instance_id);
            self.cancel_ws_fallback(&info.app_instance_id);
            callback.update_version_relation(VersionRelation::EqualTo);
            tracing::info!(
                "{} unreachable outbound, marking CONNECTED via inbound WebSocket",
                info.app_instance_id
            );
            return self.update_connect_state(info, sync_state::CONNECTED);
        }

        Ok(resolved_state)
    }

    /// Finds a reachable address and connects in the same pass (telnet, then heartbeat).
    async fn discover_and_connect(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        // Gate discovery only when the machine is truly offline (no usable interface at all:
        // startup before the network, sleep, cable pulled). The bound discovery selection is
        // empty both when offline and when the user switched discovery off; falling back to all
        // live interfaces lets a discovery-off but online machine keep reconnecting paired peers.
        if self.resolve_effective_local_interfaces().0.is_empty() {
            tracing::debug!(
                "{} offline (no local interface), skipping discovery",
                info.app_instance_id
            );
            if info.connect_state != sync_state::DISCONNECTED {
                self.update_connect_state(info, sync_state::DISCONNECTED)?;
            }
            return Ok(sync_state::DISCONNECTED);
        }

        let Some((host_info, version_relation)) = self.discover_reachable_host(info).await else {
            // Logged and written only on the way into DISCONNECTED: rewriting it every poll
            // would churn the handler and flood the log.
            if info.connect_state != sync_state::DISCONNECTED {
                tracing::info!(
                    "{} no reachable host, hostInfoList: {:?}",
                    info.app_instance_id,
                    info.host_info_list
                );
                self.update_connect_state(info, sync_state::DISCONNECTED)?;
            }
            return Ok(sync_state::DISCONNECTED);
        };
        callback.update_version_relation(version_relation);
        let host = host_info.host_address;
        let prefix = Some(host_info.network_prefix_length);

        if version_relation != VersionRelation::EqualTo {
            if info.connect_state != sync_state::INCOMPATIBLE {
                tracing::info!(
                    "{} version incompatible: {version_relation:?}",
                    info.app_instance_id
                );
            }
            return self.update_connect_state_at(info, sync_state::INCOMPATIBLE, &host, prefix);
        }

        tracing::info!("{} {host} to connecting", info.app_instance_id);
        self.update_connect_state_at(info, sync_state::CONNECTING, &host, prefix)?;
        self.authenticate(info, &host, prefix, callback).await
    }

    /// Heartbeats `host` with the trusted key, or, without one, offers the device for pairing.
    async fn authenticate(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let app_instance_id = &info.app_instance_id;
        if !self.secure_store.exist_crypt_public_key(app_instance_id)? {
            tracing::info!("{app_instance_id} no public key");
            return self.to_unverified(info, host, prefix).await;
        }
        match self
            .heartbeat_with_pairing_grace(host, port(info), app_instance_id, callback)
            .await
        {
            sync_state::CONNECTED => {
                tracing::info!("heartbeat success {app_instance_id} {host} {}", info.port);
                let state =
                    self.update_connect_state_at(info, sync_state::CONNECTED, host, prefix)?;
                self.attempt_websocket_upgrade(info, host);
                Ok(state)
            }
            sync_state::UNMATCHED => {
                tracing::info!("heartbeat key mismatch {app_instance_id}, re-authenticating");
                self.secure_store.delete_crypt_public_key(app_instance_id)?;
                self.to_unverified(info, host, prefix).await
            }
            sync_state::INCOMPATIBLE => {
                self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
            }
            // At the address actually tried: reverting to the snapshot's address would make
            // the address flip within one pass, which the handler reads as a change.
            _ => self.update_connect_state_at(info, sync_state::DISCONNECTED, host, prefix),
        }
    }

    /// Kotlin `tryTokenCacheOrUnverified` without the token cache (v1 QR pairing is not
    /// ported): offer the device for pairing if it still answers with this version.
    async fn to_unverified(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
    ) -> Result<i32> {
        let target_port = port(info);
        if self.is_self_endpoint(host, target_port) {
            return self.update_connect_state(info, sync_state::DISCONNECTED);
        }
        let telnet = self
            .telnet_helper
            .telnet_for_peer(host, target_port, Some(&info.app_instance_id), FAST_TIMEOUT)
            .await;
        match telnet {
            Some(result) if !self.telnet_identity_accepted(&result, &info.app_instance_id) => {
                tracing::info!(
                    "{} to_unverified identity mismatch ({:?}), disconnecting from {host}",
                    info.app_instance_id,
                    result.peer_app_instance_id,
                );
                self.update_connect_state(info, sync_state::DISCONNECTED)
            }
            Some(result) if result.version_relation == VersionRelation::EqualTo => {
                tracing::info!(
                    "{} to unverified {host} {}",
                    info.app_instance_id,
                    info.port
                );
                self.update_connect_state_at(info, sync_state::UNVERIFIED, host, prefix)
            }
            Some(_) => self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix),
            None => self.update_connect_state(info, sync_state::DISCONNECTED),
        }
    }

    /// An UNVERIFIED device on a poll: connect if pairing has since saved its key, otherwise
    /// check it is still there.
    async fn resolve_unverified(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let Some(host) = &info.connect_host_address else {
            return self.update_connect_state(info, sync_state::DISCONNECTED);
        };
        let target_port = port(info);
        if self.is_self_endpoint(host, target_port) {
            return self.update_connect_state(info, sync_state::DISCONNECTED);
        }
        let prefix = info.connect_network_prefix_length;
        // Pairing v3 saves the peer's key outside the resolver; the refresh that follows
        // finds the device still UNVERIFIED.
        if self
            .secure_store
            .exist_crypt_public_key(&info.app_instance_id)?
        {
            return self.authenticate(info, host, prefix, callback).await;
        }
        let telnet = self
            .telnet_helper
            .telnet_for_peer(host, target_port, Some(&info.app_instance_id), FAST_TIMEOUT)
            .await;
        match telnet {
            Some(result) if !self.telnet_identity_accepted(&result, &info.app_instance_id) => {
                tracing::info!(
                    "{} resolve_unverified identity mismatch ({:?}), disconnecting from {host}",
                    info.app_instance_id,
                    result.peer_app_instance_id,
                );
                self.update_connect_state(info, sync_state::DISCONNECTED)
            }
            Some(result) => {
                callback.update_version_relation(result.version_relation);
                if result.version_relation == VersionRelation::EqualTo {
                    // Still UNVERIFIED: nothing to write
                    Ok(info.connect_state)
                } else {
                    self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
                }
            }
            None => self.update_connect_state(info, sync_state::DISCONNECTED),
        }
    }

    /// A CONNECTED device on a poll: heartbeat its current address.
    async fn verify_connection(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        if self.ws_sessions().is_connected(&info.app_instance_id) {
            if self
                .secure_store
                .exist_crypt_public_key(&info.app_instance_id)?
            {
                self.mark_peer_authenticated(&info.app_instance_id);
                self.cancel_ws_fallback(&info.app_instance_id);
                if self.ws_sessions().is_session_tls(&info.app_instance_id) == Some(false) {
                    let already_ratcheted = self
                        .secure_store
                        .peer_min_transport_version(&info.app_instance_id)
                        .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION);
                    if already_ratcheted {
                        if self
                            .ws_sessions()
                            .close_plaintext_peer(&info.app_instance_id)
                            && let Some(host) = &info.connect_host_address
                            && !self.is_self_endpoint(host, port(info))
                        {
                            self.attempt_websocket_upgrade(info, host);
                        }
                        return Ok(info.connect_state);
                    }
                    if self.needs_v4_bootstrap(&info.app_instance_id)
                        && let Some(host) = &info.connect_host_address
                        && !self.is_self_endpoint(host, port(info))
                        && matches!(
                            self.try_tls_bootstrap(&info.app_instance_id, host, port(info))
                                .await,
                            TlsBootstrapOutcome::Upgraded | TlsBootstrapOutcome::AlreadyUpgraded
                        )
                    {
                        if self
                            .ws_sessions()
                            .close_plaintext_peer(&info.app_instance_id)
                        {
                            self.attempt_websocket_upgrade(info, host);
                        }
                        return Ok(info.connect_state);
                    }
                }
                if self.is_pending_heartbeat_advertise(&info.app_instance_id)
                    && let Some(host) = &info.connect_host_address
                {
                    self.flush_pending_heartbeat_advertise(host, port(info), &info.app_instance_id)
                        .await;
                }
                return Ok(info.connect_state);
            }
            self.ws_sessions().close_peer(&info.app_instance_id);
        }
        let Some(host) = &info.connect_host_address else {
            return self.discover_and_connect(info, callback).await;
        };
        if self.is_self_endpoint(host, port(info)) {
            return self.discover_and_connect(info, callback).await;
        }
        let prefix = info.connect_network_prefix_length;
        let app_instance_id = &info.app_instance_id;
        // The address itself, whether or not it is still in the host list: with the list
        // capped, a live connect address can be evicted by newer ones.
        match self
            .heartbeat_with_pairing_grace(host, port(info), app_instance_id, callback)
            .await
        {
            sync_state::CONNECTED => {
                self.attempt_websocket_upgrade(info, host);
                Ok(info.connect_state)
            }
            sync_state::UNMATCHED => {
                tracing::info!("connection key mismatch {app_instance_id}, re-authenticating");
                self.secure_store.delete_crypt_public_key(app_instance_id)?;
                self.to_unverified(info, host, prefix).await
            }
            sync_state::INCOMPATIBLE => {
                self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
            }
            _ => {
                // Switch in the same pass instead of showing a disconnect first: an address
                // change goes CONNECTED → CONNECTING → CONNECTED, and with nothing reachable
                // discovery writes DISCONNECTED itself.
                tracing::info!(
                    "{app_instance_id} heartbeat failed on {host}, switching via discovery"
                );
                self.discover_and_connect(info, callback).await
            }
        }
    }

    /// Runs [`Self::heartbeat`] with post-commit protection for newly paired v3 peers:
    /// - During the short burst-retry grace immediately after accepting/re-serving a commit,
    ///   retries transient `UNMATCHED` / `DISCONNECTED` responses while the initiator finishes
    ///   validating the ACK and persisting our key.
    /// - For as long as the unconfirmed commit receipt remains retryable (receipt TTL), defers
    ///   key deletion by returning `DISCONNECTED` instead of `UNMATCHED`. Normal mismatch cleanup
    ///   resumes immediately once the peer completes an authenticated exchange or the receipt
    ///   expires (Kotlin `#5385`).
    async fn heartbeat_with_pairing_grace(
        &self,
        host: &str,
        port: u16,
        app_instance_id: &str,
        callback: &ResolveCallback,
    ) -> i32 {
        let mut state = self.heartbeat(host, port, app_instance_id, callback).await;
        if matches!(state, sync_state::UNMATCHED | sync_state::DISCONNECTED)
            && self.is_within_pairing_commit_grace(app_instance_id)
        {
            for attempt in 1..=POST_PAIRING_HEARTBEAT_MAX_RETRIES {
                tracing::info!(
                    "heartbeat returned state={state} for {app_instance_id} during post-pairing commit grace; retrying ({attempt}/{POST_PAIRING_HEARTBEAT_MAX_RETRIES})"
                );
                tokio::time::sleep(POST_PAIRING_HEARTBEAT_RETRY_DELAY).await;
                state = self.heartbeat(host, port, app_instance_id, callback).await;
                if !matches!(state, sync_state::UNMATCHED | sync_state::DISCONNECTED)
                    || !self.is_within_pairing_commit_grace(app_instance_id)
                {
                    break;
                }
            }
        }
        if state == sync_state::UNMATCHED && self.has_unconfirmed_pairing_commit(app_instance_id) {
            tracing::info!(
                "deferring key clear for {app_instance_id} while pairing v3 commit receipt is still retryable"
            );
            sync_state::DISCONNECTED
        } else {
            state
        }
    }

    /// The most recently advertised address first, alone and quickly (the connect address
    /// wins a tie), then the whole list raced with a longer timeout. Only an address
    /// answering with this device's identity (or none, from an older peer) is taken.
    async fn discover_reachable_host(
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

    fn attempt_websocket_upgrade(&self, info: &SyncRuntimeInfo, host: &str) {
        let peer = &info.app_instance_id;
        if self.ws_sessions().is_connected(peer) {
            self.cancel_ws_fallback(peer);
            return;
        }
        let address = HostAndPort::new(host, port(info));
        if self
            .ws_connector
            .should_initiate_connection(peer, &info.platform)
        {
            self.cancel_ws_fallback(peer);
            tracing::info!("Attempting WebSocket upgrade to {peer} at {address}");
            self.ws_connector.connect_now(peer, address);
            return;
        }
        if self.is_self_id(peer) {
            return;
        }
        // Not the preferred initiator: normally the peer dials us. If no inbound session
        // arrives within the grace period (asymmetric firewall / NAT), open the reverse
        // channel ourselves so the peer can push to us over our outbound connection.
        self.schedule_ws_fallback(peer, address);
    }

    fn schedule_ws_fallback(&self, peer: &str, address: HostAndPort) {
        if !self.ws_sessions().is_accepting_sessions() {
            return;
        }
        let previous_abort = {
            let mut map = crate::pairing::lock(&self.pending_ws_fallbacks);
            if let Some(existing) = map.get(peer)
                && existing.address == address
                && !existing.abort_handle.is_finished()
            {
                return;
            }
            let token = self.ws_fallback_seq.fetch_add(1, Ordering::Relaxed);
            let pending = self.pending_ws_fallbacks.clone();
            let ws_connector = self.ws_connector.clone();
            let dao = self.sync_runtime_info_dao.clone();
            let grace = self.ws_fallback_grace;
            let peer_owned = peer.to_owned();
            let dial_address = address.clone();
            let handle = tokio::spawn(async move {
                let _guard = FallbackEntryGuard {
                    pending: pending.clone(),
                    peer: peer_owned.clone(),
                    token,
                };
                tokio::time::sleep(grace).await;
                let is_still_latest = || {
                    crate::pairing::lock(&pending)
                        .get(&peer_owned)
                        .is_some_and(|entry| entry.token == token)
                };
                if !is_still_latest()
                    || !ws_connector.sessions().is_accepting_sessions()
                    || ws_connector.sessions().is_connected(&peer_owned)
                {
                    return;
                }
                let latest_info = tokio::task::spawn_blocking({
                    let dao = dao.clone();
                    let peer = peer_owned.clone();
                    move || dao.get_sync_runtime_info(&peer)
                })
                .await
                .ok()
                .and_then(|res| res.ok())
                .flatten();
                let Some(latest_info) = latest_info else {
                    return;
                };
                if latest_info.connect_state != sync_state::CONNECTED {
                    return;
                }
                let latest_address = latest_info
                    .connect_host_address
                    .as_deref()
                    .zip(u16::try_from(latest_info.port).ok().filter(|&p| p > 0))
                    .map(|(host, port)| HostAndPort::new(host, port));
                if latest_address.as_ref() != Some(&dial_address) {
                    tracing::debug!(
                        peer = %peer_owned,
                        scheduled = %dial_address,
                        current = ?latest_address,
                        "WebSocket: skipping stale grace-period dial because peer endpoint changed"
                    );
                    return;
                }
                if !is_still_latest()
                    || !ws_connector.sessions().is_accepting_sessions()
                    || ws_connector.sessions().is_connected(&peer_owned)
                {
                    return;
                }
                tracing::info!(
                    "WebSocket: no inbound from {peer_owned} after grace, initiating reverse channel to {dial_address}"
                );
                ws_connector.connect_now(&peer_owned, dial_address);
            });
            map.insert(
                peer.to_owned(),
                PendingWsFallback {
                    token,
                    address,
                    abort_handle: handle.abort_handle(),
                },
            )
            .map(|old| old.abort_handle)
        };
        if let Some(previous) = previous_abort {
            previous.abort();
        }
    }

    /// One heartbeat, as the state it shows: CONNECTED, INCOMPATIBLE, UNMATCHED (the keys
    /// differ), or DISCONNECTED.
    async fn heartbeat(
        &self,
        host: &str,
        port: u16,
        target_app_instance_id: &str,
        callback: &ResolveCallback,
    ) -> i32 {
        let to = HostAndPort::new(host, port);
        // Carry this device's return address (on the peer's subnet) — and on first contact /
        // reconnect with a cross-subnet or VPN peer (where subnet-matched hosts are empty),
        // still send one authenticated `POST /sync/heartbeat/syncInfo` so the peer can observe
        // our real TCP source IP. Non-blocking: if the local inbound server port is not bound
        // yet (`port == 0`), fall back to plain `GET` and defer advertisement until ready.
        let (current_interfaces, enumerated_all_interfaces) =
            self.resolve_effective_local_interfaces();
        let has_local_interface = !current_interfaces.is_empty();
        let advertise_host_info = subnet_matched_host_info(host, &current_interfaces);
        let advertise_key = self.build_heartbeat_advertise_key(
            host,
            &current_interfaces,
            &advertise_host_info,
            enumerated_all_interfaces,
        );
        let advertise_sync_info: Option<SyncInfo> = if has_local_interface
            && self.last_advertised(target_app_instance_id).as_ref() != Some(&advertise_key)
        {
            let ready = self
                .sync_info_factory
                .create_sync_info_if_ready(advertise_host_info);
            if ready.is_none() {
                self.pending_heartbeat_advertise
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(target_app_instance_id.to_owned());
            }
            ready
        } else {
            None
        };

        let mut proactive_bootstrap_tried = false;
        if self.needs_v4_bootstrap(target_app_instance_id) {
            proactive_bootstrap_tried = true;
            if matches!(
                self.try_tls_bootstrap(target_app_instance_id, host, port)
                    .await,
                TlsBootstrapOutcome::Upgraded
            ) {
                self.ws_sessions()
                    .close_plaintext_peer(target_app_instance_id);
            }
        }

        let mut result = self
            .sync_client_api
            .heartbeat_with_details(advertise_sync_info.as_ref(), target_app_instance_id, &to)
            .await;

        let should_reactive_bootstrap = match &result {
            Err(ClientApiError::Failure(fail))
                if fail.error_code == StandardErrorCode::TLS_BOOTSTRAP_REQUIRED.code() =>
            {
                true
            }
            Err(ClientApiError::Failure(fail))
                if fail.error_code == StandardErrorCode::UNTRUSTED_IDENTITY.code()
                    && self
                        .secure_store
                        .peer_min_transport_version(target_app_instance_id)
                        .is_ok_and(|v| v < MAX_TRANSPORT_VERSION) =>
            {
                true
            }
            _ => false,
        };
        if should_reactive_bootstrap {
            let had_pinned_server_spki = self
                .secure_store
                .get_peer_transport_security(target_app_instance_id)
                .ok()
                .flatten()
                .and_then(|entry| entry.pinned_spki_sha256)
                .is_some();
            self.note_peer_v4_capable(target_app_instance_id);
            tracing::info!(
                peer = %target_app_instance_id,
                endpoint = %to,
                "Peer requires TLS bootstrap before heartbeat; running 2-Step bootstrap"
            );
            match self
                .sync_client_api
                .bootstrap_tls_pin(target_app_instance_id, &to)
                .await
            {
                Ok(_) => {
                    self.ws_sessions()
                        .close_plaintext_peer(target_app_instance_id);
                    result = self
                        .sync_client_api
                        .heartbeat_with_details(
                            advertise_sync_info.as_ref(),
                            target_app_instance_id,
                            &to,
                        )
                        .await;
                }
                Err(ClientApiError::Failure(fail))
                    if had_pinned_server_spki
                        && fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() =>
                {
                    // `bootstrap_tls_pin` verified the server certificate against the local pin
                    // before parsing the response, so `DECRYPT_FAIL` is authenticated by the
                    // pinned peer itself.
                    self.forget_last_advertised(target_app_instance_id);
                    self.clear_observed_outbound_ip(target_app_instance_id);
                    return sync_state::UNMATCHED;
                }
                Err(ClientApiError::EncryptFail) => {
                    self.forget_last_advertised(target_app_instance_id);
                    self.clear_observed_outbound_ip(target_app_instance_id);
                    return sync_state::UNMATCHED;
                }
                Err(err) => {
                    tracing::info!(
                        peer = %target_app_instance_id,
                        endpoint = %to,
                        "Reactive TLS bootstrap failed transiently ({err:?}); preserving keys"
                    );
                    self.forget_last_advertised(target_app_instance_id);
                    self.clear_observed_outbound_ip(target_app_instance_id);
                    return sync_state::DISCONNECTED;
                }
            }
        }

        {
            let mut advertised = self
                .last_heartbeat_advertised
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if result.is_ok() {
                if advertise_sync_info.is_some() {
                    // Only an encrypted `POST /sync/heartbeat/syncInfo` proves the peer holds our
                    // current pairing key; a plain `GET /sync/heartbeat` only checks key existence
                    // and must not clear unconfirmed Pairing v3 commit protection.
                    self.mark_peer_authenticated(target_app_instance_id);
                    advertised.insert(target_app_instance_id.to_owned(), advertise_key);
                    self.pending_heartbeat_advertise
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(target_app_instance_id);
                }
            } else {
                advertised.remove(target_app_instance_id);
            }
        }

        match result {
            Ok((Some(version_relation), remote_addr, max_transport_version)) => {
                let remote_ip = remote_addr.map(|addr| addr.ip().to_string());
                self.record_observed_outbound_ip(target_app_instance_id, &to, remote_ip.as_deref());
                callback.update_version_relation(version_relation);
                if max_transport_version.is_some_and(|v| v >= MAX_TRANSPORT_VERSION) {
                    self.note_peer_v4_capable(target_app_instance_id);
                    if !proactive_bootstrap_tried
                        && version_relation == VersionRelation::EqualTo
                        && self
                            .secure_store
                            .peer_min_transport_version(target_app_instance_id)
                            .is_ok_and(|v| v < MAX_TRANSPORT_VERSION)
                        && matches!(
                            self.try_tls_bootstrap(target_app_instance_id, host, port)
                                .await,
                            TlsBootstrapOutcome::Upgraded
                        )
                    {
                        self.ws_sessions()
                            .close_plaintext_peer(target_app_instance_id);
                    }
                }
                if version_relation == VersionRelation::EqualTo {
                    sync_state::CONNECTED
                } else {
                    sync_state::INCOMPATIBLE
                }
            }
            Ok((None, _, _)) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat success but versionRelation is null {to}");
                sync_state::DISCONNECTED
            }
            Err(ClientApiError::Failure(fail)) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                if fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() {
                    tracing::info!("heartbeat decrypt fail, state to unmatched {to}");
                    sync_state::UNMATCHED
                } else {
                    // NOT_MATCH_APP_INSTANCE_ID included: another device holds the address
                    tracing::info!("heartbeat fail, errorCode: {} {to}", fail.error_code);
                    sync_state::DISCONNECTED
                }
            }
            Err(ClientApiError::EncryptFail) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat encrypt fail {to}");
                sync_state::UNMATCHED
            }
            Err(ClientApiError::DecryptFail) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat decrypt fail {to}");
                sync_state::UNMATCHED
            }
            Err(_) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat connect fail, state to disconnected {to}");
                sync_state::DISCONNECTED
            }
        }
    }

    fn build_heartbeat_advertise_key(
        &self,
        peer_host: &str,
        current_interfaces: &[NetworkInterfaceInfo],
        advertised_hosts: &[HostInfo],
        already_enumerated_all: bool,
    ) -> HeartbeatAdvertiseKey {
        let local_addresses = if advertised_hosts.is_empty() {
            let mut addrs: Vec<String> = if already_enumerated_all {
                current_interfaces
                    .iter()
                    .map(|i| i.host_address.clone())
                    .collect()
            } else {
                let all = self
                    .network_interface_service
                    .get_all_network_interface_info();
                if all.is_empty() {
                    current_interfaces
                        .iter()
                        .map(|i| i.host_address.clone())
                        .collect()
                } else {
                    all.into_iter().map(|i| i.host_address).collect()
                }
            };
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

    async fn flush_pending_heartbeat_advertise(
        &self,
        host: &str,
        port: u16,
        target_app_instance_id: &str,
    ) {
        let (current_interfaces, enumerated_all_interfaces) =
            self.resolve_effective_local_interfaces();
        if current_interfaces.is_empty() {
            return;
        }
        let advertise_host_info = subnet_matched_host_info(host, &current_interfaces);
        let advertise_key = self.build_heartbeat_advertise_key(
            host,
            &current_interfaces,
            &advertise_host_info,
            enumerated_all_interfaces,
        );
        if self.last_advertised(target_app_instance_id).as_ref() == Some(&advertise_key) {
            self.pending_heartbeat_advertise
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(target_app_instance_id);
            return;
        }
        let Some(advertise_sync_info) = self
            .sync_info_factory
            .create_sync_info_if_ready(advertise_host_info)
        else {
            return;
        };
        let to = HostAndPort::new(host, port);
        if let Ok((relation, remote_addr, max_transport_version)) = self
            .sync_client_api
            .heartbeat_with_details(Some(&advertise_sync_info), target_app_instance_id, &to)
            .await
        {
            if max_transport_version.is_some_and(|v| v >= MAX_TRANSPORT_VERSION) {
                self.note_peer_v4_capable(target_app_instance_id);
            }
            self.mark_peer_authenticated(target_app_instance_id);
            if relation.is_some() {
                let remote_ip = remote_addr.map(|addr| addr.ip().to_string());
                self.record_observed_outbound_ip(target_app_instance_id, &to, remote_ip.as_deref());
            }
            self.last_heartbeat_advertised
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(target_app_instance_id.to_owned(), advertise_key);
            self.pending_heartbeat_advertise
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(target_app_instance_id);
        }
    }

    fn is_pending_heartbeat_advertise(&self, app_instance_id: &str) -> bool {
        self.pending_heartbeat_advertise
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(app_instance_id)
    }

    fn refresh_sync_info(&self, app_instance_id: &str, host_info_list: &[HostInfo]) {
        if let Some(mdns) = self.mdns.get().and_then(Weak::upgrade) {
            mdns.refresh_target(app_instance_id, host_info_list);
        }
    }

    fn forget_last_advertised(&self, app_instance_id: &str) {
        self.last_heartbeat_advertised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(app_instance_id);
    }

    pub(crate) fn record_observed_outbound_ip(
        &self,
        app_instance_id: &str,
        to: &HostAndPort,
        remote_ip: Option<&str>,
    ) {
        let mut observed = self
            .observed_remote_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ip) = normalize_routable_ipv4(remote_ip) {
            observed.insert(
                app_instance_id.to_owned(),
                ObservedOutboundIp {
                    host_lower: to.host.trim().to_ascii_lowercase(),
                    port: to.port,
                    ip,
                },
            );
        } else {
            observed.remove(app_instance_id);
        }
    }

    pub(crate) fn clear_observed_outbound_ip(&self, app_instance_id: &str) {
        self.observed_remote_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(app_instance_id);
    }

    pub fn observed_outbound_ip(
        &self,
        app_instance_id: &str,
        host: &str,
        port: u16,
    ) -> Option<String> {
        let expected_host = host.trim().to_ascii_lowercase();
        self.observed_remote_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(app_instance_id)
            .filter(|entry| entry.host_lower == expected_host && entry.port == port)
            .map(|entry| entry.ip.clone())
    }

    fn forget_advertised(&self, app_instance_id: &str) {
        self.forget_last_advertised(app_instance_id);
        self.clear_observed_outbound_ip(app_instance_id);
        self.pending_heartbeat_advertise
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(app_instance_id);
    }

    fn last_advertised(&self, app_instance_id: &str) -> Option<HeartbeatAdvertiseKey> {
        self.last_heartbeat_advertised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(app_instance_id)
            .cloned()
    }

    /// Kotlin `updateConnectState(state)`: the state at the snapshot's own address.
    fn update_connect_state(&self, info: &SyncRuntimeInfo, state: i32) -> Result<i32> {
        self.write_connect_state(
            info,
            state,
            info.connect_host_address.clone(),
            info.connect_network_prefix_length,
        )
    }

    /// Kotlin `updateConnectState(state, hostAddress, networkPrefixLength)`.
    fn update_connect_state_at(
        &self,
        info: &SyncRuntimeInfo,
        state: i32,
        host: &str,
        prefix: Option<i16>,
    ) -> Result<i32> {
        self.write_connect_state(info, state, Some(host.to_owned()), prefix)
    }

    fn write_connect_state(
        &self,
        info: &SyncRuntimeInfo,
        state: i32,
        host: Option<String>,
        prefix: Option<i16>,
    ) -> Result<i32> {
        if state != sync_state::CONNECTED {
            self.cancel_ws_fallback(&info.app_instance_id);
        }
        self.sync_runtime_info_dao
            .update_connect_info(&SyncRuntimeInfo {
                connect_host_address: host,
                connect_network_prefix_length: prefix,
                connect_state: state,
                ..info.clone()
            })?;
        Ok(state)
    }
}

impl Drop for SyncResolver {
    fn drop(&mut self) {
        self.cancel_all_ws_fallbacks();
    }
}

struct DiscoveryProbe<'a> {
    peer: &'a str,
    in_flight: &'a Mutex<HashSet<String>>,
}

impl Drop for DiscoveryProbe<'_> {
    fn drop(&mut self) {
        crate::pairing::lock(self.in_flight).remove(self.peer);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TlsBootstrapOutcome {
    AlreadyUpgraded,
    Upgraded,
    FailedTransient,
}

/// The device's server port. A stored port out of range can only fail to connect.
fn port(info: &SyncRuntimeInfo) -> u16 {
    u16::try_from(info.port).unwrap_or(0)
}

fn subnet_matched_host_info(host: &str, interfaces: &[NetworkInterfaceInfo]) -> Vec<HostInfo> {
    interfaces
        .iter()
        .map(NetworkInterfaceInfo::to_host_info)
        .filter(|host_info| host_info.filter(host))
        .collect()
}

#[cfg(test)]
pub(crate) mod test_support {
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::app_info_factory::create_app_info;
    use crate::net::paste_client::PasteClient;

    /// A resolver wired as `AppModule` wires it, for the device `app_instance_id`.
    pub fn sync_resolver(
        app_instance_id: &str,
        dao: Arc<SqlSyncRuntimeInfoDao>,
        secure_store: Arc<SecureStore>,
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
    ) -> SyncResolver {
        let ws_connector = WsClientConnector::new(
            crate::app_info_factory::create_app_info(app_instance_id.into()),
            secure_store.clone(),
            Arc::default(),
        );
        sync_resolver_with_websocket(
            app_instance_id,
            dao,
            secure_store,
            network_interface_service,
            sync_info_factory,
            ws_connector,
        )
    }

    pub fn sync_resolver_with_websocket(
        app_instance_id: &str,
        dao: Arc<SqlSyncRuntimeInfoDao>,
        secure_store: Arc<SecureStore>,
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
        ws_connector: WsClientConnector,
    ) -> SyncResolver {
        let paste_client = Arc::new(PasteClient::new(
            app_instance_id.to_owned(),
            secure_store.clone(),
        ));
        let sync_client_api = Arc::new(SyncClientApi::new(paste_client.clone()));
        let paste_dao = Arc::new(SqlPasteDao::new(
            create_app_info(app_instance_id.into()),
            dao.database().clone(),
            Arc::new(UserDataPathProvider::new(
                std::env::temp_dir().join(format!("crosspaste-test-unused-{app_instance_id}")),
            )),
        ));
        let sync_device_manager = Arc::new(SyncDeviceManager::new(
            paste_dao,
            secure_store.clone(),
            sync_client_api.clone(),
            dao.clone(),
            ws_connector.sessions().clone(),
        ));
        SyncResolver::new(
            network_interface_service.clone(),
            secure_store,
            sync_client_api,
            sync_device_manager,
            sync_info_factory.clone(),
            dao,
            Arc::new(TelnetHelper::new(
                network_interface_service,
                paste_client,
                sync_info_factory,
            )),
            ws_connector,
        )
    }
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::HeaderValue;
    use axum::response::IntoResponse;
    use axum::routing::get;

    use super::*;
    use crate::net::paste_client::HEADER_APP_INSTANCE_ID;
    use crate::net::response::{fail_response, success_json};
    use crate::sync::test_support::{
        Callback, Device, LOOPBACK, REFUSING, closed_port, host, serve,
    };

    async fn resolve(device: &Device, peer_id: &str, callback: ResolveCallback) -> i32 {
        let resolver = device.resolver();
        let info = device.stored(peer_id);
        let state = resolver.resolve(&info, &callback).await.unwrap();
        if state == sync_state::DISCONNECTED {
            callback.mark_poll_failure();
        }
        state
    }

    #[tokio::test]
    async fn discovery_refreshes_a_changed_endpoint_and_reconnects_at_the_same_address() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let connector = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let listening = peer
            .serve_routes(
                peer.sync_manager(),
                crate::net::ws::ws_routing(connector.clone()),
            )
            .await;
        let hint = DiscoveryHint {
            peer: peer.id().into(),
            port: listening.port,
            addresses: vec![LOOPBACK.parse().unwrap()],
        };

        for (old_address, old_port, state) in [
            (REFUSING, 1, sync_state::CONNECTED),
            (LOOPBACK, listening.port, sync_state::DISCONNECTED),
        ] {
            local.know(
                &peer,
                old_port,
                vec![host(old_address, 0)],
                state,
                Some(old_address),
            );
            let resolver = local.resolver();
            let changes = local.dao.subscribe();
            let before = *changes.borrow();
            resolver.refresh_endpoint(&hint).await.unwrap();
            let stored = local.stored(peer.id());
            assert_eq!(stored.connect_state, sync_state::CONNECTED);
            assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
            assert_eq!(stored.port, i32::from(listening.port));
            assert_eq!(*changes.borrow(), before + 1);
            crate::sync::test_support::wait_until(|| {
                resolver.ws_sessions().is_connected(peer.id())
            })
            .await;
            resolver.refresh_endpoint(&hint).await.unwrap();
            assert_eq!(*changes.borrow(), before + 1);
            resolver.ws_sessions().stop().await;
        }
        connector.sessions().stop().await;
    }

    #[tokio::test]
    async fn discovery_authenticates_and_refreshes_an_http_only_endpoint() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let listening = peer.serve().await;
        let original = local.know(
            &peer,
            closed_port().await,
            vec![host(REFUSING, 0)],
            sync_state::DISCONNECTED,
            Some(REFUSING),
        );
        let resolver = local.resolver();
        let changes = local.dao.subscribe();
        let before = *changes.borrow();
        resolver
            .refresh_discovered_peer(DiscoveryHint {
                peer: peer.id().into(),
                port: listening.port,
                addresses: vec![LOOPBACK.parse().unwrap()],
            })
            .await;
        let stored = local.stored(peer.id());
        assert_eq!(stored.connect_state, sync_state::CONNECTED);
        assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
        assert_eq!(stored.port, i32::from(listening.port));
        assert_ne!(stored.port, original.port);
        assert_eq!(*changes.borrow(), before + 1);
        assert!(!resolver.ws_sessions().is_connected(peer.id()));
    }

    #[tokio::test]
    async fn discovery_rejects_unsigned_wrong_key_replayed_and_redirected_http_proofs() {
        use axum::extract::Path;
        use axum::response::Redirect;

        use crate::net::sync_api::{ENDPOINT_PROOF_PREFIX, VERSION, endpoint_proof_message};

        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let original = local.know(
            &peer,
            closed_port().await,
            vec![host(REFUSING, 0)],
            sync_state::DISCONNECTED,
            Some(REFUSING),
        );
        let impostor = Device::new(peer.id());
        impostor.trust(local.id(), &local);
        let wrong_key = impostor.serve().await;
        let unsigned = serve(fake_peer(VERSION, "peer", None)).await;
        let route = format!("{ENDPOINT_PROOF_PREFIX}{{nonce}}");
        let stale_proof = peer
            .secure_store
            .get_message_processor(local.id())
            .unwrap()
            .authentication_code(&endpoint_proof_message(
                local.id(),
                peer.id(),
                uuid::Uuid::nil(),
            ));
        let replay = serve(
            fake_peer(VERSION, "peer", None)
                .route(&route, get(move || async move { stale_proof.to_vec() })),
        )
        .await;
        let real = peer.serve().await;
        let redirect = serve(fake_peer(VERSION, "peer", None).route(
            &route,
            get(move |Path(nonce): Path<String>| async move {
                Redirect::temporary(&format!(
                    "http://{LOOPBACK}:{}{ENDPOINT_PROOF_PREFIX}{nonce}",
                    real.port
                ))
            }),
        ))
        .await;
        let resolver = local.resolver();
        for listener in [&unsigned, &wrong_key, &replay, &redirect] {
            resolver
                .refresh_discovered_peer(DiscoveryHint {
                    peer: peer.id().into(),
                    port: listener.port,
                    addresses: vec![LOOPBACK.parse().unwrap()],
                })
                .await;
            assert_eq!(local.stored(peer.id()), original);
        }
    }

    #[tokio::test]
    async fn failed_discovery_proof_preserves_connection_and_throttles_duplicates() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let local = Device::new("local");
        let peer = Device::new("peer");
        let impersonator = Device::new(peer.id());
        local.pair(&peer);
        impersonator.trust(local.id(), &local);
        local.know(
            &peer,
            1,
            vec![host(REFUSING, 0)],
            sync_state::CONNECTED,
            Some(REFUSING),
        );
        let connector = WsClientConnector::new(
            impersonator.app_info.clone(),
            impersonator.secure_store.clone(),
            Arc::default(),
        );
        let probes = Arc::new(AtomicUsize::new(0));
        let routes = fake_peer(crate::net::sync_api::VERSION, "peer", None)
            .merge(crate::net::ws::ws_routing(connector))
            .layer(axum::middleware::from_fn({
                let probes = probes.clone();
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let probes = probes.clone();
                    async move {
                        if request.uri().path() == "/ws/sync" {
                            probes.fetch_add(1, Ordering::Relaxed);
                        }
                        next.run(request).await
                    }
                }
            }));
        let listening = serve(routes).await;
        let resolver = local.resolver();
        let hint = DiscoveryHint {
            peer: peer.id().into(),
            port: listening.port,
            addresses: vec![LOOPBACK.parse().unwrap()],
        };
        let before = local.stored(peer.id());
        let key = local.secure_store.get_message_processor(peer.id()).unwrap();
        for _ in 0..2 {
            resolver.refresh_endpoint(&hint).await.unwrap();
        }
        assert_eq!(probes.load(Ordering::Relaxed), 1);
        assert_eq!(local.stored(peer.id()), before);
        assert!(Arc::ptr_eq(
            &key,
            &local.secure_store.get_message_processor(peer.id()).unwrap()
        ));

        let other_peer = Device::new("other-peer");
        local.pair(&other_peer);
        local.know(&other_peer, 1, Vec::new(), sync_state::DISCONNECTED, None);
        let address = HostAndPort::new(LOOPBACK, listening.port);
        assert!(!resolver.take_discovery_attempt(peer.id(), &address));
        assert!(resolver.take_discovery_attempt(other_peer.id(), &address));
        assert!(resolver.take_discovery_attempt(peer.id(), &HostAndPort::new(LOOPBACK, 32123)));
    }

    #[tokio::test]
    async fn discovery_probes_do_not_block_resolve_or_overwrite_a_newer_endpoint() {
        use tokio::sync::Notify;

        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let connector = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let probing = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let candidate = peer
            .serve_routes(
                peer.sync_manager(),
                crate::net::ws::ws_routing(connector.clone()).layer(axum::middleware::from_fn({
                    let (probing, release) = (probing.clone(), release.clone());
                    move |request, next: axum::middleware::Next| {
                        let (probing, release) = (probing.clone(), release.clone());
                        async move {
                            probing.notify_one();
                            release.notified().await;
                            next.run(request).await
                        }
                    }
                })),
            )
            .await;
        let old_port = closed_port().await;
        let original = local.know(&peer, old_port, Vec::new(), sync_state::DISCONNECTED, None);
        let resolver = local.resolver();
        let refreshing = resolver.refresh_discovered_peer(DiscoveryHint {
            peer: peer.id().into(),
            port: candidate.port,
            addresses: vec![LOOPBACK.parse().unwrap()],
        });
        let concurrent = async {
            probing.notified().await;
            tokio::time::timeout(
                Duration::from_secs(1),
                resolver.emit_event(SyncEvent::ForceResolve {
                    sync_runtime_info: original.clone(),
                    callback: Callback::new().manual(),
                }),
            )
            .await
            .expect("Resolve must finish while discovery is still waiting on the network");
            local
                .dao
                .update_connect_info(&SyncRuntimeInfo {
                    port: 32123,
                    ..original.clone()
                })
                .unwrap();
            release.notify_one();
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(refreshing, concurrent);
        })
        .await
        .unwrap();
        assert_eq!(local.stored(peer.id()).port, 32123);
        assert_eq!(local.state_of(peer.id()), sync_state::DISCONNECTED);
        assert!(!resolver.ws_sessions().is_connected(peer.id()));
        connector.sessions().stop().await;
    }

    #[tokio::test]
    async fn discovery_keeps_a_reachable_http_endpoint() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let current = peer.serve().await;
        let connector = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let candidate = peer
            .serve_routes(
                peer.sync_manager(),
                crate::net::ws::ws_routing(connector.clone()),
            )
            .await;
        let original = local.know(
            &peer,
            current.port,
            vec![host(LOOPBACK, 0)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let resolver = local.resolver();
        resolver
            .refresh_discovered_peer(DiscoveryHint {
                peer: peer.id().into(),
                port: candidate.port,
                addresses: vec![LOOPBACK.parse().unwrap()],
            })
            .await;
        assert_eq!(local.stored(peer.id()), original);
        assert!(!resolver.ws_sessions().is_connected(peer.id()));
        connector.sessions().stop().await;
    }

    /// A peer answering telnet with `version` as `identity`, and the heartbeat with `heartbeat`.
    fn fake_peer(
        version: i32,
        identity: &'static str,
        heartbeat: Option<StandardErrorCode>,
    ) -> Router {
        Router::new()
            .route(
                "/sync/telnet",
                get(move || async move {
                    let mut response = success_json(version);
                    response
                        .headers_mut()
                        .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static(identity));
                    response
                }),
            )
            .route(
                "/sync/heartbeat",
                get(move || async move {
                    match heartbeat {
                        Some(code) => fail_response(code),
                        None => success_json(version).into_response(),
                    }
                }),
            )
    }

    #[tokio::test]
    async fn a_reachable_paired_peer_connects_in_one_pass() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::CONNECTED
        );
        let stored = desktop.stored("phone");
        assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
        assert_eq!(stored.connect_network_prefix_length, Some(8));
        assert_eq!(callback.version_relation(), VersionRelation::EqualTo);
        assert_eq!(callback.polling.current_fail_count(), 0);
    }

    #[tokio::test]
    async fn the_fast_probe_skips_another_device_and_the_race_finds_the_peer() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        // The freshest address refuses; the older one is the peer
        desktop.know(
            &phone,
            served.port,
            vec![host(REFUSING, 2), host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::CONNECTED
        );
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );

        // An address answering as another device is never taken
        let ghost = serve(fake_peer(VERSION_FOR_TESTS, "ghost", None)).await;
        desktop.know(
            &phone,
            ghost.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTING,
            None,
        );
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::DISCONNECTED
        );
    }

    const VERSION_FOR_TESTS: i32 = crate::net::sync_api::VERSION;

    #[tokio::test]
    async fn an_unreachable_peer_is_written_disconnected_once_and_backs_off() {
        let desktop = Device::new("desktop");
        let port = closed_port().await;
        desktop.know_as(
            "phone",
            port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTING,
            None,
        );

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::DISCONNECTED
        );
        assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
        assert_eq!(callback.polling.current_fail_count(), 1);

        // Already DISCONNECTED: nothing is written
        let mut changes = desktop.dao.subscribe();
        changes.mark_unchanged();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::DISCONNECTED
        );
        assert!(!changes.has_changed().unwrap());
        assert_eq!(callback.polling.current_fail_count(), 2);

        // A manual resolve never moves the backoff
        resolve(&desktop, "phone", callback.manual()).await;
        assert_eq!(callback.polling.current_fail_count(), 2);
    }

    #[tokio::test]
    async fn without_a_local_interface_nothing_is_probed() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTING,
            None,
        );
        desktop.interfaces.lock().unwrap().clear();

        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::DISCONNECTED
        );
        assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
        // The peer was never told about this device
        assert!(
            phone
                .dao
                .get_sync_runtime_info("desktop")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn another_protocol_version_is_incompatible() {
        let desktop = Device::new("desktop");
        let older = serve(fake_peer(VERSION_FOR_TESTS - 1, "phone", None)).await;
        desktop.know_as(
            "phone",
            older.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.manual()).await,
            sync_state::INCOMPATIBLE
        );
        assert_eq!(callback.version_relation(), VersionRelation::HigherThan);
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
    }

    #[tokio::test]
    async fn without_a_key_a_reachable_peer_waits_for_pairing() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::UNVERIFIED
        );
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );

        // Still there: stays UNVERIFIED without a write, and no backoff
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::UNVERIFIED
        );
        assert_eq!(callback.polling.current_fail_count(), 0);

        // Pairing saved the keys: the next pass connects
        desktop.pair(&phone);
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::CONNECTED
        );

        // Gone while unverified
        let desktop = Device::new("desktop");
        let port = closed_port().await;
        desktop.know_as(
            "phone",
            port,
            Vec::new(),
            sync_state::UNVERIFIED,
            Some(LOOPBACK),
        );
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::DISCONNECTED
        );
    }

    #[tokio::test]
    async fn a_peer_that_lost_this_device_s_key_is_unmatched_and_re_pairs() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.trust("phone", &phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );

        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::UNVERIFIED
        );
        assert!(!desktop.trusts("phone"), "the stale key is deleted");
    }

    /// The fake peer only answers plain heartbeats: no local interface, so nothing to
    /// advertise.
    #[tokio::test]
    async fn heartbeat_failures_map_to_states() {
        for (code, expected) in [
            (
                StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID,
                sync_state::DISCONNECTED,
            ),
            (StandardErrorCode::UNKNOWN_ERROR, sync_state::DISCONNECTED),
        ] {
            let desktop = Device::new("desktop");
            desktop.interfaces.lock().unwrap().clear();
            desktop.trust("phone", &Device::new("phone"));
            let peer = serve(fake_peer(VERSION_FOR_TESTS, "phone", Some(code))).await;
            desktop.know_as(
                "phone",
                peer.port,
                Vec::new(),
                sync_state::CONNECTING,
                Some(LOOPBACK),
            );
            assert_eq!(
                resolve(&desktop, "phone", Callback::new().manual()).await,
                expected,
                "{code:?}"
            );
            // At the address tried
            assert_eq!(
                desktop.stored("phone").connect_host_address.as_deref(),
                Some(LOOPBACK)
            );
        }

        // A heartbeat answered with another version
        let desktop = Device::new("desktop");
        desktop.interfaces.lock().unwrap().clear();
        desktop.trust("phone", &Device::new("phone"));
        let newer = serve(fake_peer(VERSION_FOR_TESTS + 1, "phone", None)).await;
        desktop.know_as(
            "phone",
            newer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.manual()).await,
            sync_state::INCOMPATIBLE
        );
        assert_eq!(callback.version_relation(), VersionRelation::LowerThan);
    }

    #[tokio::test]
    async fn a_connected_peer_that_moved_is_switched_without_a_disconnect() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(REFUSING),
        );
        let changes = desktop.dao.subscribe();
        let before = *changes.borrow();

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::CONNECTED
        );
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
        // The successful switch writes CONNECTING and CONNECTED.
        assert_eq!(*changes.borrow(), before + 2);
        assert_eq!(callback.polling.current_fail_count(), 0);

        // Nothing reachable at all
        drop(served);
        let port = closed_port().await;
        desktop.know(
            &phone,
            port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::DISCONNECTED
        );
        assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
        assert_eq!(callback.polling.current_fail_count(), 1);
    }

    #[tokio::test]
    async fn a_connected_peer_s_address_counts_even_when_evicted_from_its_list() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(REFUSING, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let mut changes = desktop.dao.subscribe();
        changes.mark_unchanged();
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::CONNECTED
        );
        assert!(
            !changes.has_changed().unwrap(),
            "still connected: nothing written"
        );
    }

    #[tokio::test]
    async fn the_heartbeat_advertises_this_device_once_per_address_change() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let resolver = desktop.resolver();
        async fn pass_with(resolver: &SyncResolver, desktop: &Device) -> i32 {
            let info = desktop.stored("phone");
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap()
        }
        let pass = |resolver| pass_with(resolver, &desktop);

        assert_eq!(pass(&resolver).await, sync_state::CONNECTED);
        assert_eq!(phone.state_of("desktop"), sync_state::CONNECTED);
        let advertised = resolver.last_advertised("phone").unwrap();
        assert_eq!(advertised.advertised_hosts[0].host_address, LOOPBACK);

        // The same address: a plain heartbeat, the peer's record is not rewritten
        let mut peer_changes = phone.dao.subscribe();
        peer_changes.mark_unchanged();
        pass(&resolver).await;
        assert!(!peer_changes.has_changed().unwrap());

        // A new local address (another prefix on the same subnet) is advertised again
        desktop.interfaces.lock().unwrap()[0].network_prefix_length = 16;
        pass(&resolver).await;
        assert_eq!(
            resolver.last_advertised("phone").unwrap().advertised_hosts[0].network_prefix_length,
            16
        );

        // A failed heartbeat forgets it, so a reconnect advertises again
        drop(served);
        pass(&resolver).await;
        assert!(resolver.last_advertised("phone").is_none());
    }

    #[tokio::test]
    async fn an_event_for_a_removed_device_does_nothing_and_still_completes() {
        let desktop = Device::new("desktop");
        let resolver = desktop.resolver();
        let callback = Callback::new();
        let (on_complete, completed) = tokio::sync::oneshot::channel();
        let event = SyncEvent::Resolve {
            sync_runtime_info: desktop.know_as(
                "phone",
                1,
                Vec::new(),
                sync_state::UNVERIFIED,
                None,
            ),
            callback: ResolveCallback::new(
                callback.version_relation.clone(),
                None,
                Some(on_complete),
            ),
        };
        desktop.dao.delete_sync_runtime_info("phone").unwrap();
        resolver.emit_event(event).await;
        assert!(completed.await.is_err(), "completion is the dropped sender");
    }

    #[tokio::test]
    async fn cross_subnet_heartbeat_advertises_once_then_uses_get_until_force_resolve() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        // Put desktop on a different subnet from LOOPBACK (127.0.0.1) so subnet_matched_host_info
        // is empty (simulating a cross-subnet / VPN peer).
        *desktop.interfaces.lock().unwrap() = vec![NetworkInterfaceInfo {
            name: "en0".into(),
            network_prefix_length: 24,
            host_address: "192.168.50.10".into(),
            is_likely_virtual: false,
            kind: Default::default(),
        }];
        desktop.port.send_replace(13129);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let resolver = desktop.resolver();

        // First contact sends one authenticated POST /sync/heartbeat/syncInfo even though
        // subnet_matched_host_info is empty, recording the peer on phone.
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::CONNECTED
        );
        assert!(resolver.last_advertised("phone").is_some());
        assert!(
            resolver
                .last_advertised("phone")
                .unwrap()
                .advertised_hosts
                .is_empty()
        );
        assert!(
            phone
                .dao
                .get_sync_runtime_info("desktop")
                .unwrap()
                .is_some()
        );

        // Steady-state second heartbeat drops back to plain GET (peer DB not rewritten).
        let mut peer_changes = phone.dao.subscribe();
        peer_changes.mark_unchanged();
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::CONNECTED
        );
        assert!(!peer_changes.has_changed().unwrap());

        // ForceResolve invalidates the heartbeat advertisement cache and re-advertises once.
        let callback = Callback::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        resolver
            .emit_event(SyncEvent::ForceResolve {
                sync_runtime_info: desktop.stored("phone"),
                callback: ResolveCallback::new(callback.version_relation, None, Some(tx)),
            })
            .await;
        assert_eq!(rx.await.unwrap(), sync_state::CONNECTED);
        assert!(resolver.last_advertised("phone").is_some());
    }

    #[tokio::test]
    async fn heartbeat_does_not_block_when_port_unready_and_flushes_over_ws_when_ready() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        // Local inbound server port is NOT ready yet (0).
        desktop.port.send_replace(0);
        let phone_ws = WsClientConnector::new(
            phone.app_info.clone(),
            phone.secure_store.clone(),
            Arc::default(),
        );
        let served = phone
            .serve_routes(
                phone.sync_manager(),
                crate::net::ws::ws_routing(phone_ws.clone()),
            )
            .await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let resolver = desktop.resolver();

        // Must NOT stall waiting on desktop.port > 0; falls back to plain GET and marks pending.
        let info = desktop.stored("phone");
        let state = tokio::time::timeout(
            Duration::from_secs(2),
            resolver.resolve(&info, &Callback::new().manual()),
        )
        .await
        .expect("heartbeat must not block while local port == 0")
        .unwrap();
        assert_eq!(state, sync_state::CONNECTED);
        assert!(resolver.is_pending_heartbeat_advertise("phone"));
        assert!(resolver.last_advertised("phone").is_none());
        assert!(
            phone
                .dao
                .get_sync_runtime_info("desktop")
                .unwrap()
                .is_none()
        );

        // Even if WebSocket upgrades while port == 0, verify_connection keeps pending until port > 0
        // and then flushes the deferred POST /sync/heartbeat/syncInfo without closing WS.
        crate::sync::test_support::wait_until(|| resolver.ws_sessions().is_connected("phone"))
            .await;
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::CONNECTED
        );
        assert!(resolver.is_pending_heartbeat_advertise("phone"));

        desktop.port.send_replace(14567);
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::CONNECTED
        );
        assert!(!resolver.is_pending_heartbeat_advertise("phone"));
        assert!(resolver.last_advertised("phone").is_some());
        assert!(resolver.ws_sessions().is_connected("phone"));
        assert_eq!(
            phone
                .dao
                .get_sync_runtime_info("desktop")
                .unwrap()
                .unwrap()
                .port,
            14567
        );

        resolver.ws_sessions().stop().await;
        phone_ws.sessions().stop().await;
    }

    #[tokio::test]
    async fn post_pairing_commit_grace_retries_decrypt_fail_and_preserves_key() {
        use crosspaste_core::dto::pairing_v3::PairingCommitAckV3;
        use crosspaste_crypto::pairing::Spake2PakeProvider;

        use crate::net::client_api::pairing_v3::PairingV3ClientApi;
        use crate::net::paste_client::PasteClient;
        use crate::pairing::acceptance_window::PairingAcceptanceWindow;
        use crate::pairing::protocol_service::PairingV3Timings;
        use crate::pairing::rate_limiter::PairingRateLimiter;
        use crate::pairing::receipt_cache::{Lookup, PairingReceiptCache};
        use crate::pairing::session_store::PairingSessionStore;
        use crate::pairing::test_clock::ManualClock;

        let desktop = Device::new("desktop");
        desktop.interfaces.lock().unwrap().clear();
        let phone = Device::new("phone");
        desktop.pair(&phone);

        let clock = ManualClock::default();
        let receipt_cache = Arc::new(PairingReceiptCache::new(60_000, 8, clock.clock()));
        let paste_client = Arc::new(PasteClient::new(
            desktop.app_info.app_instance_id.clone(),
            desktop.secure_store.clone(),
        ));
        let pairing_v3 = Arc::new(PairingProtocolV3Service::new(
            desktop.app_info.clone(),
            Arc::new(PairingV3ClientApi::new(paste_client)),
            Arc::new(Spake2PakeProvider::new()),
            receipt_cache.clone(),
            Arc::new(PairingRateLimiter::with_defaults(clock.clock())),
            desktop.secure_store.clone(),
            Arc::new(PairingSessionStore::with_defaults(clock.clock())),
            Arc::new(PairingAcceptanceWindow::with_defaults(clock.clock())),
            Arc::new(|| true),
            PairingV3Timings::default(),
            clock.clock(),
        ));

        let ack = PairingCommitAckV3 {
            session_id: b"s1".to_vec(),
            transcript_hash: vec![1; 32],
            receipt_mac: vec![2; 32],
        };
        receipt_cache.record_or_lookup("s1", "phone", "mac-1", &ack);

        // Configurable peer that returns `DECRYPT_FAIL` for the next `remaining_failures`
        // heartbeats and `200 OK` afterwards (serving both plain GET and encrypted POST routes).
        let remaining_failures = Arc::new(Mutex::new(1usize));
        let failures_for_get = remaining_failures.clone();
        let failures_for_post = remaining_failures.clone();
        let peer = serve(
            Router::new()
                .route(
                    "/sync/telnet",
                    get(|| async {
                        let mut response = success_json(VERSION_FOR_TESTS);
                        response
                            .headers_mut()
                            .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static("phone"));
                        response
                    }),
                )
                .route(
                    "/sync/heartbeat",
                    get(move || {
                        let failures = failures_for_get.clone();
                        async move {
                            let should_fail = {
                                let mut remaining = failures.lock().unwrap();
                                if *remaining > 0 {
                                    *remaining -= 1;
                                    true
                                } else {
                                    false
                                }
                            };
                            if should_fail {
                                fail_response(StandardErrorCode::DECRYPT_FAIL)
                            } else {
                                success_json(VERSION_FOR_TESTS).into_response()
                            }
                        }
                    }),
                )
                .route(
                    "/sync/heartbeat/syncInfo",
                    axum::routing::post(move || {
                        let failures = failures_for_post.clone();
                        async move {
                            let should_fail = {
                                let mut remaining = failures.lock().unwrap();
                                if *remaining > 0 {
                                    *remaining -= 1;
                                    true
                                } else {
                                    false
                                }
                            };
                            if should_fail {
                                fail_response(StandardErrorCode::DECRYPT_FAIL)
                            } else {
                                success_json(VERSION_FOR_TESTS).into_response()
                            }
                        }
                    }),
                )
                .layer(axum::middleware::from_fn_with_state(
                    phone.secure_store.clone(),
                    crate::net::plugin::server_encryption::server_encryption,
                )),
        )
        .await;

        let resolver = desktop.resolver();
        resolver.attach_pairing_v3(&pairing_v3);
        desktop.know(
            &phone,
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );

        // 1. Past 5s (before a 3rd automatic commit retry arrives at ~6.6s), persistent
        //    DECRYPT_FAIL is still within the initial grace window and defers key deletion.
        clock.advance(6_000);
        assert!(pairing_v3.is_within_commit_grace("phone", POST_PAIRING_COMMIT_GRACE_MILLIS));
        *remaining_failures.lock().unwrap() = 10;
        desktop.know(
            &phone,
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::DISCONNECTED
        );
        assert!(desktop.trusts("phone"));

        // 2. Past the 15s burst-retry grace window, while still inside the 60s receipt TTL and
        //    unconfirmed, DECRYPT_FAIL still defers key deletion instead of wiping the key.
        clock.advance(POST_PAIRING_COMMIT_GRACE_MILLIS);
        assert!(!pairing_v3.is_within_commit_grace("phone", POST_PAIRING_COMMIT_GRACE_MILLIS));
        assert!(pairing_v3.has_unconfirmed_commit("phone"));
        *remaining_failures.lock().unwrap() = 10;
        desktop.know(
            &phone,
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::DISCONNECTED
        );
        assert!(desktop.trusts("phone"));

        // 3. An authenticated commit retry (`Lookup::Hit`) re-arms the 15s burst-retry grace so a
        //    transient DECRYPT_FAIL retries and connects without wiping the key. Because local
        //    interfaces are empty here, this sends a plain `GET /sync/heartbeat`, which does NOT
        //    prove possession of the new key — so unconfirmed-commit protection stays armed.
        assert_eq!(
            receipt_cache.lookup("s1", "phone", "mac-1"),
            Lookup::Hit(ack)
        );
        assert!(pairing_v3.is_within_commit_grace("phone", POST_PAIRING_COMMIT_GRACE_MILLIS));

        *remaining_failures.lock().unwrap() = 1;
        desktop.know(
            &phone,
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::CONNECTED
        );
        assert!(desktop.trusts("phone"));
        assert!(
            pairing_v3.has_unconfirmed_commit("phone"),
            "a plain GET heartbeat must not clear unconfirmed Pairing v3 commit protection"
        );

        // A subsequent DECRYPT_FAIL after only a plain GET heartbeat still preserves the key.
        clock.advance(POST_PAIRING_COMMIT_GRACE_MILLIS + 1);
        *remaining_failures.lock().unwrap() = 10;
        desktop.know(
            &phone,
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::DISCONNECTED
        );
        assert!(desktop.trusts("phone"));

        // 4. Once the peer completes an encrypted `POST /sync/heartbeat/syncInfo`, unconfirmed
        //    commit protection is cleared immediately — a subsequent real DECRYPT_FAIL (e.g. peer
        //    unpaired) deletes the key even while still inside receipt TTL.
        desktop
            .interfaces
            .lock()
            .unwrap()
            .push(NetworkInterfaceInfo {
                name: "lo0".into(),
                network_prefix_length: 8,
                host_address: LOOPBACK.into(),
                is_likely_virtual: false,
                kind: Default::default(),
            });
        *remaining_failures.lock().unwrap() = 0;
        desktop.know(
            &phone,
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::CONNECTED
        );
        assert!(!pairing_v3.has_unconfirmed_commit("phone"));
        assert!(!pairing_v3.is_within_commit_grace("phone", POST_PAIRING_COMMIT_GRACE_MILLIS));
        clock.advance(2_000);
        *remaining_failures.lock().unwrap() = 1;
        desktop.know(
            &phone,
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::UNVERIFIED
        );
        assert!(!desktop.trusts("phone"));

        // 5. If an unconfirmed receipt expires past its TTL without ever authenticating,
        //    DECRYPT_FAIL resumes normal stale-key cleanup.
        desktop.trust("phone", &phone);
        let ack2 = PairingCommitAckV3 {
            session_id: b"s2".to_vec(),
            transcript_hash: vec![3; 32],
            receipt_mac: vec![4; 32],
        };
        receipt_cache.record_or_lookup("s2", "phone", "mac-2", &ack2);
        assert!(pairing_v3.has_unconfirmed_commit("phone"));
        clock.advance(60_001);
        assert!(!pairing_v3.has_unconfirmed_commit("phone"));
        *remaining_failures.lock().unwrap() = 1;
        desktop.know(
            &phone,
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let info = desktop.stored("phone");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::UNVERIFIED
        );
        assert!(!desktop.trusts("phone"));
    }

    #[tokio::test]
    async fn discovery_off_but_online_reconnects_paired_peer_and_advertises_return_address() {
        use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceService};

        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let listening = phone.serve().await;
        desktop.port.send(15555).unwrap();

        // Discovery switched off leaves `get_current_use_network_interfaces()` empty while the
        // machine still has a live interface returned by `get_all_network_interface_info()`.
        let discovery_off_interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: false,
                use_network_interfaces: "[]".into(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".into(),
                    network_prefix_length: 8,
                    host_address: LOOPBACK.into(),
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        assert!(
            discovery_off_interfaces
                .get_current_use_network_interfaces()
                .is_empty()
        );

        let resolver = test_support::sync_resolver(
            desktop.id(),
            desktop.dao.clone(),
            desktop.secure_store.clone(),
            discovery_off_interfaces,
            desktop.sync_info_factory.clone(),
        );
        let info = desktop.know(
            &phone,
            listening.port,
            vec![host(LOOPBACK, 0)],
            sync_state::DISCONNECTED,
            None,
        );

        let resolved = resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap();
        assert_eq!(resolved, sync_state::CONNECTED);
        let advertised = resolver
            .last_advertised(phone.id())
            .expect("discovery-off online peer must still advertise its live return address");
        assert_eq!(advertised.advertised_hosts.len(), 1);
        assert_eq!(advertised.advertised_hosts[0].host_address, LOOPBACK);
    }

    #[tokio::test]
    async fn refuses_to_connect_to_local_endpoint_or_mismatched_unverified_identity() {
        let local = Device::new("local");
        let own_server = local.serve().await;
        let resolver = local.resolver();

        // 1. A peer row pointing at this device's own listening (LOOPBACK, own_server.port) must
        //    never enter UNVERIFIED.
        local.know_as(
            "stale-peer",
            own_server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let info = local.stored("stale-peer");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::DISCONNECTED
        );

        // 2. An already-UNVERIFIED peer whose cached address now answers with a different
        //    peer's identity must drop to DISCONNECTED on resolve_unverified.
        let other = Device::new("other-peer");
        let other_server = other.serve().await;
        local.know_as(
            "expected-peer",
            other_server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::UNVERIFIED,
            Some(LOOPBACK),
        );
        let info = local.stored("expected-peer");
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::DISCONNECTED
        );
    }

    #[tokio::test]
    async fn resolve_falls_back_to_live_inbound_ws_when_outbound_unreachable_and_preserves_symmetric_discovery()
     {
        // Scenario 1: Asymmetric firewall — outbound HTTP port is closed, but initiator opened
        // an authenticated inbound WebSocket to responder.
        let responder = Device::new("responder");
        let initiator = Device::new("initiator");
        responder.pair(&initiator);

        let responder_ws = WsClientConnector::new(
            responder.app_info.clone(),
            responder.secure_store.clone(),
            Arc::default(),
        );
        let initiator_ws = WsClientConnector::new(
            initiator.app_info.clone(),
            initiator.secure_store.clone(),
            Arc::default(),
        );
        let responder_server = responder
            .serve_routes(
                responder.sync_manager(),
                crate::net::ws::ws_routing(responder_ws.clone()),
            )
            .await;

        initiator_ws.connect_now(
            responder.id(),
            HostAndPort::new(LOOPBACK, responder_server.port),
        );
        crate::sync::test_support::wait_until(|| responder_ws.sessions().is_connected("initiator"))
            .await;

        let unreachable_port = closed_port().await;
        responder.know(
            &initiator,
            unreachable_port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let resolver = responder.resolver_with_websocket(responder_ws.clone());
        let cb = Callback::new();
        let info = responder.stored("initiator");
        assert_eq!(
            resolver.resolve(&info, &cb.manual()).await.unwrap(),
            sync_state::CONNECTED
        );
        assert_eq!(cb.version_relation(), VersionRelation::EqualTo);
        let stored = responder.stored("initiator");
        assert_eq!(stored.connect_state, sync_state::CONNECTED);
        assert_eq!(stored.connect_host_address, None);

        // Scenario 2: Symmetric cross-subnet/VPN peer with an active inbound WS AND a
        // reachable outbound HTTP server must still run outbound discovery and persist
        // connect_host_address.
        let initiator_server = initiator.serve().await;
        responder.know(
            &initiator,
            initiator_server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let cb_sym = Callback::new();
        let info_sym = responder.stored("initiator");
        assert_eq!(
            resolver.resolve(&info_sym, &cb_sym.manual()).await.unwrap(),
            sync_state::CONNECTED
        );
        assert_eq!(cb_sym.version_relation(), VersionRelation::EqualTo);
        let stored_sym = responder.stored("initiator");
        assert_eq!(stored_sym.connect_state, sync_state::CONNECTED);
        assert_eq!(stored_sym.connect_host_address.as_deref(), Some(LOOPBACK));

        initiator_ws.sessions().stop().await;
        responder_ws.sessions().stop().await;
    }

    #[tokio::test]
    async fn non_preferred_peer_grace_period_dial_replaces_endpoint_and_cancels_on_lifecycle_events()
     {
        // On the same desktop platform weight, local_id > peer_id makes local the NON-preferred
        // WebSocket initiator (`should_initiate_connection == false`).
        let local = Device::new("z-local");
        let peer = Device::new("a-peer");
        local.pair(&peer);

        let peer_ws_1 = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let peer_server_1 = peer
            .serve_routes(
                peer.sync_manager(),
                crate::net::ws::ws_routing(peer_ws_1.clone()),
            )
            .await;

        let local_ws = WsClientConnector::new(
            local.app_info.clone(),
            local.secure_store.clone(),
            Arc::default(),
        );
        assert!(!local_ws.should_initiate_connection(peer.id(), crate::platform_utils::platform()));

        // 1. Grace period expires with no inbound WS -> local dials outbound and connects.
        local.know(
            &peer,
            peer_server_1.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let resolver = local
            .resolver_with_websocket(local_ws.clone())
            .with_ws_fallback_grace(Duration::from_millis(60));
        let info = local.stored(peer.id());
        assert_eq!(
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap(),
            sync_state::CONNECTED
        );
        assert_eq!(
            resolver.pending_ws_fallback_address(peer.id()),
            Some(HostAndPort::new(LOOPBACK, peer_server_1.port))
        );
        crate::sync::test_support::wait_until(|| {
            local_ws.sessions().is_connected(peer.id())
                && peer_ws_1.sessions().is_connected(local.id())
        })
        .await;
        assert_eq!(resolver.pending_ws_fallback_address(peer.id()), None);
        local_ws.sessions().close_peer(peer.id());
        crate::sync::test_support::wait_until(|| !local_ws.sessions().is_connected(peer.id()))
            .await;

        // 2. Endpoint update during grace window replaces the old timer and dials the new port.
        let peer_ws_2 = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let peer_server_2 = peer
            .serve_routes(
                peer.sync_manager(),
                crate::net::ws::ws_routing(peer_ws_2.clone()),
            )
            .await;
        let resolver = local
            .resolver_with_websocket(local_ws.clone())
            .with_ws_fallback_grace(Duration::from_millis(120));
        local.know(
            &peer,
            peer_server_1.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let info1 = local.stored(peer.id());
        resolver.attempt_websocket_upgrade(&info1, LOOPBACK);
        assert_eq!(
            resolver.pending_ws_fallback_address(peer.id()),
            Some(HostAndPort::new(LOOPBACK, peer_server_1.port))
        );
        local.know(
            &peer,
            peer_server_2.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let info2 = local.stored(peer.id());
        resolver.attempt_websocket_upgrade(&info2, LOOPBACK);
        assert_eq!(
            resolver.pending_ws_fallback_address(peer.id()),
            Some(HostAndPort::new(LOOPBACK, peer_server_2.port))
        );
        crate::sync::test_support::wait_until(|| {
            peer_ws_2.sessions().is_connected(local.id())
                && local_ws.sessions().is_connected(peer.id())
        })
        .await;
        assert!(!peer_ws_1.sessions().is_connected(local.id()));
        local_ws.sessions().close_peer(peer.id());
        crate::sync::test_support::wait_until(|| !local_ws.sessions().is_connected(peer.id()))
            .await;

        // 3. Cancellation on MarkExit, NotifyExit, transition to non-CONNECTED, pause(), and
        //    RemoveDevice immediately aborts the pending timer so it never dials.
        let resolver = local
            .resolver_with_websocket(local_ws.clone())
            .with_ws_fallback_grace(Duration::from_secs(30));

        // 3a. MarkExit
        local.know(
            &peer,
            peer_server_1.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
        resolver
            .emit_event(SyncEvent::MarkExit {
                sync_runtime_info: local.stored(peer.id()),
                ws_session_id: None,
            })
            .await;
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

        // 3b. NotifyExit
        local.know(
            &peer,
            peer_server_1.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
        let (_done_tx, _done_rx) = tokio::sync::oneshot::channel::<()>();
        resolver
            .emit_event(SyncEvent::NotifyExit {
                sync_runtime_info: local.stored(peer.id()),
                completion: _done_tx,
            })
            .await;
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

        // 3c. Transition to non-CONNECTED cancels pending fallback.
        resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
        resolver
            .update_connect_state(&local.stored(peer.id()), sync_state::DISCONNECTED)
            .unwrap();
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

        // 3d. WsSessionManager::pause() cancels all pending fallbacks immediately.
        local.know(
            &peer,
            peer_server_1.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
        local_ws.sessions().pause().await;
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());
        local_ws.sessions().resume();

        // 3e. Inbound session opening cancels pending fallback immediately.
        let local_ws_server = local
            .serve_routes(
                local.sync_manager(),
                crate::net::ws::ws_routing(local_ws.clone()),
            )
            .await;
        resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
        peer_ws_1.connect_now(local.id(), HostAndPort::new(LOOPBACK, local_ws_server.port));
        crate::sync::test_support::wait_until(|| local_ws.sessions().is_connected(peer.id())).await;
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());
        peer_ws_1.sessions().close_peer(local.id());
        crate::sync::test_support::wait_until(|| !local_ws.sessions().is_connected(peer.id()))
            .await;

        // 3f. RemoveDevice cancels pending fallback.
        resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
        resolver
            .emit_event(SyncEvent::RemoveDevice {
                sync_runtime_info: local.stored(peer.id()),
            })
            .await;
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

        // 3g. WsSessionManager::stop() cancels all pending fallbacks immediately.
        local.know(
            &peer,
            peer_server_1.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
        local_ws.sessions().stop().await;
        assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

        peer_ws_1.sessions().stop().await;
        peer_ws_2.sessions().stop().await;
    }

    #[tokio::test]
    async fn stale_mark_exit_from_replaced_session_does_not_block_new_session_recovery() {
        let responder = Device::new("responder");
        let initiator = Device::new("initiator");
        responder.pair(&initiator);

        let responder_ws = WsClientConnector::new(
            responder.app_info.clone(),
            responder.secure_store.clone(),
            Arc::default(),
        );
        let responder_server = responder
            .serve_routes(
                responder.sync_manager(),
                crate::net::ws::ws_routing(responder_ws.clone()),
            )
            .await;

        let init_ws_old = WsClientConnector::new(
            initiator.app_info.clone(),
            initiator.secure_store.clone(),
            Arc::default(),
        );
        init_ws_old.connect_now(
            responder.id(),
            HostAndPort::new(LOOPBACK, responder_server.port),
        );
        crate::sync::test_support::wait_until(|| {
            responder_ws.sessions().is_connected(initiator.id())
        })
        .await;
        let old_session_id = responder_ws
            .sessions()
            .current_session_id(initiator.id())
            .unwrap();

        // Peer reconnects with a fresh session before the queued MarkExit from `old_session_id`
        // reaches the resolver.
        let init_ws_new = WsClientConnector::new(
            initiator.app_info.clone(),
            initiator.secure_store.clone(),
            Arc::default(),
        );
        init_ws_new.connect_now(
            responder.id(),
            HostAndPort::new(LOOPBACK, responder_server.port),
        );
        crate::sync::test_support::wait_until(|| {
            responder_ws
                .sessions()
                .current_session_id(initiator.id())
                .is_some_and(|id| id != old_session_id)
        })
        .await;

        let dead_port = closed_port().await;
        responder.know(
            &initiator,
            dead_port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let resolver = responder.resolver_with_websocket(responder_ws.clone());

        // Stale MarkExit referencing old_session_id must be ignored and must not disconnect or
        // mark the new session as exited.
        resolver
            .emit_event(SyncEvent::MarkExit {
                sync_runtime_info: responder.stored(initiator.id()),
                ws_session_id: Some(old_session_id),
            })
            .await;
        assert_eq!(
            responder.stored(initiator.id()).connect_state,
            sync_state::CONNECTED
        );

        // Even if the peer record is DISCONNECTED with an unreachable HTTP port, the new
        // session remains eligible for inbound WS reverse-channel recovery.
        responder.know(
            &initiator,
            dead_port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );
        let cb = Callback::new();
        assert_eq!(
            resolver
                .resolve(&responder.stored(initiator.id()), &cb.manual())
                .await
                .unwrap(),
            sync_state::CONNECTED
        );
        assert_eq!(cb.version_relation(), VersionRelation::EqualTo);

        init_ws_old.sessions().stop().await;
        init_ws_new.sessions().stop().await;
        responder_ws.sessions().stop().await;
    }

    #[tokio::test]
    async fn grace_period_dial_skips_stale_address_when_db_endpoint_changed() {
        let local = Device::new("z-local");
        let peer = Device::new("a-peer");
        local.pair(&peer);

        let peer_ws_old = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let peer_server_old = peer
            .serve_routes(
                peer.sync_manager(),
                crate::net::ws::ws_routing(peer_ws_old.clone()),
            )
            .await;
        let new_port = closed_port().await;

        let local_ws = WsClientConnector::new(
            local.app_info.clone(),
            local.secure_store.clone(),
            Arc::default(),
        );
        let resolver = local
            .resolver_with_websocket(local_ws.clone())
            .with_ws_fallback_grace(Duration::from_millis(80));

        local.know(
            &peer,
            peer_server_old.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
        assert_eq!(
            resolver.pending_ws_fallback_address(peer.id()),
            Some(HostAndPort::new(LOOPBACK, peer_server_old.port))
        );

        // Simulate DB endpoint updating to a new port before the resolver re-verifies and
        // installs a replacement fallback timer.
        local.know(
            &peer,
            new_port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );

        // Wait past the grace window: the stale timer must observe the DB endpoint mismatch and
        // skip dialing peer_server_old.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!peer_ws_old.sessions().is_connected(local.id()));
        assert!(!local_ws.sessions().is_connected(peer.id()));
        assert_eq!(resolver.pending_ws_fallback_address(peer.id()), None);

        peer_ws_old.sessions().stop().await;
        local_ws.sessions().stop().await;
    }
}
