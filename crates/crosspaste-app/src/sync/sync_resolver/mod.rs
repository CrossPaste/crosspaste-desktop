//! Port of Kotlin `SyncResolver` (with its single-implementation `SyncResolverApi`
//! interface): the connection state machine. Each event re-reads the device and moves it
//! along discover (telnet) → authenticate (heartbeat) → connected, one device at a time.
//!
//! Pure candidate scoring, connection state transitions, Protocol v4 TLS bootstrap rules, and
//! WebSocket upgrade policies live in `candidate` and `state_machine` (Sans-I/O); this module
//! and its async siblings (`discovery`, `handshake`, `heartbeat`, `websocket`) orchestrate I/O,
//! locks, persistence, and timers around them.

mod candidate;
mod discovery;
mod handshake;
mod heartbeat;
mod manual_target;
mod state_machine;
mod websocket;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_crypto::SpkiSha256;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};

use crate::device::{is_same_app_instance_id, is_self_runtime_info};
use crate::net::HostAndPort;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::mdns::MdnsDiscovery;
use crate::net::network_interface::{NetworkInterfaceInfo, NetworkInterfaceService};
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::net::telnet_helper::{TelnetHelper, TelnetResult};
use crate::net::ws::{WsClientConnector, WsSessionManager};
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::secure::SecureStore;
use crate::striped_mutex::StripedMutex;
use crate::sync::sync_device_manager::SyncDeviceManager;
use crate::sync::sync_event::SyncEvent;

use self::candidate::{
    CandidateEndpoint, DiscoveredPinMismatchCache, DiscoveryAttemptTracker, HeartbeatAdvertiseState,
};
use self::handshake::POST_PAIRING_COMMIT_GRACE_MILLIS;
pub(crate) use self::manual_target::{AuthenticatedManualTarget, ManualPairedProbeResult};
use self::state_machine::{ExitedWsSessionTracker, MarkExitDecision};
pub(crate) use self::websocket::WS_FALLBACK_GRACE;
use self::websocket::{PendingWsFallbackMap, cancel_all_ws_fallbacks_in, cancel_ws_fallback_in};

type Result<T> = std::result::Result<T, crosspaste_storage::Error>;

pub(super) fn blocking_join_error(
    context: &str,
    err: tokio::task::JoinError,
) -> crosspaste_storage::Error {
    crosspaste_storage::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(format!(
        "{context}: {err}"
    ))))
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
    /// Sans-I/O cache of last delivered heartbeat advertisements, deferred port-0 flushes, and
    /// observed outbound routable IPv4 socket addresses.
    heartbeat_advertise: Mutex<HeartbeatAdvertiseState>,
    /// Lazy monotonic clock origin + Sans-I/O discovery probe throttle.
    discovery_attempts: Mutex<(Option<tokio::time::Instant>, DiscoveryAttemptTracker)>,
    /// Lazy monotonic clock origin + bounded TTL cache of source-validated mDNS endpoints that
    /// hit TLS SPKI pin mismatch during discovery (never persisted to SQLite before verification).
    discovered_pin_mismatches: Mutex<(Option<tokio::time::Instant>, DiscoveredPinMismatchCache)>,
    /// Provisional mDNS-discovered or manual-repair endpoint currently backing an `UNVERIFIED`
    /// peer awaiting re-verification, kept in memory so SQLite `port` and `host_info_list` stay
    /// intact until re-pairing or rotation authenticates.
    provisional_unverified_targets: Mutex<HashMap<String, CandidateEndpoint>>,
    /// Last `(endpoint, observed_server_spki)` that reported `PeerNotPaired` (`DECRYPT_FAIL`)
    /// while a ratcheted Protocol v4 peer was `UNVERIFIED`, so periodic polls automatically retry
    /// ECDH certificate rotation if the certificate changes while skipping redundant challenges
    /// against an unchanged wiped peer (`ForceResolve` always retries).
    unverified_observed_spki: Mutex<HashMap<String, (HostAndPort, SpkiSha256)>>,
    /// Tracks the local WS session ID that already announced `NOTIFY_EXIT` (`MarkExit`), so an
    /// immediate `CONNECTED -> DISCONNECTED` resolve cannot resurrect a departing peer over its
    /// own dying WebSocket before the socket finishes closing. Cleared once a new WS session
    /// opens, outbound connection succeeds, or the device is removed.
    exited_ws_sessions: Arc<Mutex<ExitedWsSessionTracker>>,
    /// Peers observed advertising Protocol v4 (`max_transport_version >= 4` or responding over
    /// TLS), used to trigger seamless 2-Step TLS certificate bootstrap for already-paired peers.
    v4_capable_peers: Mutex<HashSet<String>>,
    ws_fallback_grace: Duration,
    ws_fallback_seq: AtomicU64,
    pending_ws_fallbacks: PendingWsFallbackMap,
    mdns: Option<Arc<MdnsDiscovery>>,
    pairing_v3: Option<Arc<PairingProtocolV3Service>>,
}

impl SyncResolver {
    pub fn with_mdns(mut self, mdns: Arc<MdnsDiscovery>) -> Self {
        self.mdns = Some(mdns);
        self
    }

    pub fn with_pairing_v3(mut self, service: Arc<PairingProtocolV3Service>) -> Self {
        self.pairing_v3 = Some(service);
        self
    }

    fn is_within_pairing_commit_grace(&self, app_instance_id: &str) -> bool {
        self.pairing_v3.as_ref().is_some_and(|svc| {
            svc.is_within_commit_grace(app_instance_id, POST_PAIRING_COMMIT_GRACE_MILLIS)
        })
    }

    fn has_unconfirmed_pairing_commit(&self, app_instance_id: &str) -> bool {
        self.pairing_v3
            .as_ref()
            .is_some_and(|svc| svc.has_unconfirmed_commit(app_instance_id))
    }

    fn mark_peer_authenticated(&self, app_instance_id: &str) {
        if let Some(svc) = &self.pairing_v3 {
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

    /// Blocking-pool gate shared with `SyncDeviceManager::remove_device` to serialize peer DB
    /// writes against deletion without blocking Tokio async workers on SQLite I/O.
    pub fn peer_write_gate(&self) -> Arc<Mutex<()>> {
        self.sync_device_manager.peer_write_gate()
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

    pub(crate) fn is_self_endpoint(&self, host: &str, port: u16) -> bool {
        let local_port = self.sync_info_factory.current_port();
        if local_port == 0 || port != local_port {
            return false;
        }
        let interfaces = self
            .network_interface_service
            .get_all_network_interface_info();
        candidate::is_self_endpoint(host, port, local_port, &interfaces)
    }

    fn telnet_identity_accepted(&self, result: &TelnetResult, expected_peer_id: &str) -> bool {
        candidate::telnet_identity_accepted(self.local_app_instance_id(), result, expected_peer_id)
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
        let exited_ws_sessions: Arc<Mutex<ExitedWsSessionTracker>> = Arc::default();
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
                    crate::concurrency::lock(&exited).remove(peer);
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
            heartbeat_advertise: Mutex::default(),
            discovery_attempts: Mutex::default(),
            discovered_pin_mismatches: Mutex::default(),
            provisional_unverified_targets: Mutex::default(),
            unverified_observed_spki: Mutex::default(),
            exited_ws_sessions,
            v4_capable_peers: Mutex::default(),
            ws_fallback_grace: WS_FALLBACK_GRACE,
            ws_fallback_seq: AtomicU64::new(1),
            pending_ws_fallbacks,
            mdns: None,
            pairing_v3: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_ws_fallback_grace(mut self, grace: Duration) -> Self {
        self.ws_fallback_grace = grace;
        self
    }

    /// Marks `app_instance_id` as supporting Protocol v4 transport. Returns `true` if this is the
    /// first time v4 capability was observed for the peer.
    pub fn note_peer_v4_capable(&self, app_instance_id: &str) -> bool {
        crate::concurrency::lock(&self.v4_capable_peers).insert(app_instance_id.to_owned())
    }

    fn is_peer_v4_capable(&self, app_instance_id: &str) -> bool {
        crate::concurrency::lock(&self.v4_capable_peers).contains(app_instance_id)
    }

    fn note_telnet_v4_capability(&self, peer: &str, result: &TelnetResult) {
        if candidate::telnet_indicates_v4_capable(result) {
            self.note_peer_v4_capable(peer);
        }
    }

    /// Returns `true` when `app_instance_id` is an already-paired peer observed to support
    /// Protocol v4 whose local transport ratchet is still below v4.
    pub fn needs_v4_bootstrap(&self, app_instance_id: &str) -> bool {
        state_machine::needs_v4_bootstrap(
            self.is_peer_v4_capable(app_instance_id),
            self.secure_store
                .peer_min_transport_version(app_instance_id)
                .ok(),
            self.secure_store
                .exist_crypt_public_key(app_instance_id)
                .unwrap_or(false),
        )
    }

    /// Returns the provisional mDNS-discovered endpoint currently holding an `UNVERIFIED`
    /// Protocol v4 peer for re-verification, if any.
    pub fn provisional_unverified_endpoint(&self, app_instance_id: &str) -> Option<HostAndPort> {
        self.provisional_unverified_target(app_instance_id)
            .map(|ep| ep.host_and_port())
    }

    pub(super) fn provisional_unverified_target(
        &self,
        app_instance_id: &str,
    ) -> Option<CandidateEndpoint> {
        crate::concurrency::lock(&self.provisional_unverified_targets)
            .get(app_instance_id)
            .cloned()
    }

    pub(super) fn set_provisional_unverified_target(
        &self,
        app_instance_id: &str,
        endpoint: CandidateEndpoint,
    ) {
        crate::concurrency::lock(&self.provisional_unverified_targets)
            .insert(app_instance_id.to_owned(), endpoint);
    }

    pub(super) fn clear_provisional_unverified_target(&self, app_instance_id: &str) {
        crate::concurrency::lock(&self.provisional_unverified_targets).remove(app_instance_id);
    }

    pub(super) fn unverified_observed_spki(
        &self,
        app_instance_id: &str,
    ) -> Option<(HostAndPort, SpkiSha256)> {
        crate::concurrency::lock(&self.unverified_observed_spki)
            .get(app_instance_id)
            .cloned()
    }

    pub(super) fn set_unverified_observed_spki(
        &self,
        app_instance_id: &str,
        endpoint: HostAndPort,
        spki: SpkiSha256,
    ) {
        crate::concurrency::lock(&self.unverified_observed_spki)
            .insert(app_instance_id.to_owned(), (endpoint, spki));
    }

    pub(super) fn clear_unverified_observed_spki(&self, app_instance_id: &str) {
        crate::concurrency::lock(&self.unverified_observed_spki).remove(app_instance_id);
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

    async fn process_event(&self, event: &SyncEvent) -> Result<()> {
        // Re-read: the event was queued, and the device may have changed (or gone) since.
        let dao = self.sync_runtime_info_dao.clone();
        let peer_id = event.app_instance_id().to_owned();
        let Some(info) = tokio::task::spawn_blocking(move || dao.get_sync_runtime_info(&peer_id))
            .await
            .map_err(|e| blocking_join_error("sync runtime info lookup failed", e))??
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
                let final_state = self.resolve_with_mode(&info, callback, true).await?;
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
                let mgr = self.sync_device_manager.clone();
                let info_for_update = info.clone();
                let allow_send = *allow_send;
                tokio::task::spawn_blocking(move || {
                    mgr.update_allow_send(&info_for_update, allow_send)
                })
                .await
                .map_err(|e| blocking_join_error("update_allow_send worker failed", e))??;
            }
            SyncEvent::UpdateAllowReceive { allow_receive, .. } => {
                let mgr = self.sync_device_manager.clone();
                let info_for_update = info.clone();
                let allow_receive = *allow_receive;
                tokio::task::spawn_blocking(move || {
                    mgr.update_allow_receive(&info_for_update, allow_receive)
                })
                .await
                .map_err(|e| blocking_join_error("update_allow_receive worker failed", e))??;
            }
            SyncEvent::UpdateNoteName { note_name, .. } => {
                let mgr = self.sync_device_manager.clone();
                let info_for_update = info.clone();
                let note_name = note_name.clone();
                tokio::task::spawn_blocking(move || {
                    mgr.update_note_name(&info_for_update, note_name)
                })
                .await
                .map_err(|e| blocking_join_error("update_note_name worker failed", e))??;
            }
            // `completion` is dropped with the event, after this returns.
            SyncEvent::NotifyExit { .. } => {
                self.cancel_ws_fallback(&info.app_instance_id);
                self.sync_device_manager.notify_exit(&info).await;
            }
            SyncEvent::MarkExit { ws_session_id, .. } => {
                let current_session = self.ws_sessions().current_session_id(&info.app_instance_id);
                match state_machine::decide_mark_exit(current_session, *ws_session_id) {
                    MarkExitDecision::IgnoreStale => {
                        tracing::debug!(
                            peer = %info.app_instance_id,
                            exited_session_id = ws_session_id.unwrap_or_default(),
                            current_session_id = ?current_session,
                            "Ignoring stale MarkExit from replaced WebSocket session"
                        );
                        return Ok(());
                    }
                    MarkExitDecision::Proceed {
                        record_exited_session,
                    } => {
                        // No heartbeat will come to clear this entry, so a graceful exit leaves
                        // nothing behind and a reconnect advertises again.
                        self.cancel_ws_fallback(&info.app_instance_id);
                        if let Some(exited_id) = record_exited_session {
                            crate::concurrency::lock(&self.exited_ws_sessions)
                                .record(info.app_instance_id.clone(), exited_id);
                        }
                        self.forget_advertised(&info.app_instance_id);
                        self.clear_provisional_unverified_target(&info.app_instance_id);
                        self.clear_unverified_observed_spki(&info.app_instance_id);
                        let mgr = self.sync_device_manager.clone();
                        let info_for_exit = info.clone();
                        tokio::task::spawn_blocking(move || mgr.mark_exit(&info_for_exit))
                            .await
                            .map_err(|e| blocking_join_error("mark_exit worker failed", e))??;
                    }
                }
            }
            SyncEvent::RemoveDevice { .. } => {
                self.cancel_ws_fallback(&info.app_instance_id);
                crate::concurrency::lock(&self.exited_ws_sessions).remove(&info.app_instance_id);
                crate::concurrency::lock(&self.v4_capable_peers).remove(&info.app_instance_id);
                self.clear_discovered_pin_mismatches(&info.app_instance_id);
                self.clear_provisional_unverified_target(&info.app_instance_id);
                self.clear_unverified_observed_spki(&info.app_instance_id);
                self.forget_advertised(&info.app_instance_id);
                self.sync_device_manager.remove_device(&info).await?;
            }
        }
        Ok(())
    }

    /// Kotlin `updateConnectState(state)`: the state at the snapshot's own address.
    #[cfg(test)]
    fn update_connect_state(&self, info: &SyncRuntimeInfo, state: i32) -> Result<i32> {
        self.write_connect_state(
            info,
            state,
            info.connect_host_address.clone(),
            info.connect_network_prefix_length,
        )
    }

    /// Async counterpart to `update_connect_state` running the SQLite write on Tokio's blocking pool.
    async fn update_connect_state_async(&self, info: &SyncRuntimeInfo, state: i32) -> Result<i32> {
        self.write_connect_state_async(
            info,
            state,
            info.connect_host_address.clone(),
            info.connect_network_prefix_length,
        )
        .await
    }

    /// Async counterpart to `update_connect_state_at` running the SQLite write on Tokio's blocking pool.
    async fn update_connect_state_at_async(
        &self,
        info: &SyncRuntimeInfo,
        state: i32,
        host: &str,
        prefix: Option<i16>,
    ) -> Result<i32> {
        self.write_connect_state_async(info, state, Some(host.to_owned()), prefix)
            .await
    }

    async fn write_connect_state_async(
        &self,
        info: &SyncRuntimeInfo,
        state: i32,
        host: Option<String>,
        prefix: Option<i16>,
    ) -> Result<i32> {
        if state != sync_state::CONNECTED {
            self.cancel_ws_fallback(&info.app_instance_id);
        }
        let dao = self.sync_runtime_info_dao.clone();
        let updated = SyncRuntimeInfo {
            connect_host_address: host,
            connect_network_prefix_length: prefix,
            connect_state: state,
            ..info.clone()
        };
        tokio::task::spawn_blocking(move || dao.update_connect_info(&updated))
            .await
            .map_err(|e| blocking_join_error("update_connect_info worker failed", e))??;
        Ok(state)
    }

    #[cfg(test)]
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

/// The device's server port. A stored port out of range can only fail to connect.
fn port(info: &SyncRuntimeInfo) -> u16 {
    u16::try_from(info.port).unwrap_or(0)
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
