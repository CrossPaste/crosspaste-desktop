//! Port of Kotlin `SyncRouting`: `/sync/telnet`, `/sync/heartbeat`,
//! `/sync/heartbeat/syncInfo`, and `/sync/syncInfo`, which a paired peer polls to stay
//! connected to this device, the authenticated exit and removal notices under
//! `/sync/control`, and `/sync/showPairingCode`, which a pairing v3 initiator calls to open
//! this device's acceptance window.
//!
//! Pure security validation, QR TLS-binding verification, and self-peer filtering rules live in
//! `policy` (Sans-I/O); this module and `control`/`pairing` adapt Axum HTTP requests and
//! responses.

mod control;
mod pairing;
mod policy;

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::SyncInfo;
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::sync_info_header;
use tokio::sync::watch;

use crate::device::is_same_app_instance_id;
use crate::net::network_interface::NetworkInterfaceService;
use crate::net::paste_client::{HEADER_APP_INSTANCE_ID, HEADER_TARGET_APP_INSTANCE_ID};
use crate::net::response::success_json;
use crate::net::sync_api;
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::pairing::acceptance_window::PairingAcceptanceWindow;
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::pairing::qr_token_service::QrTokenService;
use crate::pairing::rate_limiter::PairingRateLimiter;
use crate::pairing::version_coordinator::PairingVersionCoordinator;
use crate::routing::control_challenge_store::ControlChallengeStore;
use crate::secure::SecureStore;
use crate::sync::sync_manager::SyncManager;

use self::policy::{
    PeerKeyLookup, extract_request_host, is_self_pairing_peer as is_self_pairing_peer_policy,
    is_valid_telnet_discovery_header, select_pairing_trust_sync_info, validate_heartbeat_key,
    validate_heartbeat_target,
};

/// What the routes need (Kotlin passes them to `syncRouting` one by one).
pub struct SyncRouting {
    pub app_info: AppInfo,
    pub network_interface_service: Arc<NetworkInterfaceService>,
    pub secure_store: Arc<SecureStore>,
    pub sync_info_factory: Arc<SyncInfoFactory>,
    pub sync_manager: Arc<SyncManager>,
    pub control_challenge_store: ControlChallengeStore,
    /// Kotlin `configManager.getCurrentConfig().enableRemoteShowPairingCode`.
    pub enable_remote_show_pairing_code: bool,
    /// Optional live config manager; when set, `enable_remote_show_pairing_code` is read live.
    pub config_manager: Option<Arc<crate::config::ConfigManager>>,
    /// The pairing v3 service's window. Kotlin passes `openPairingV3AcceptanceWindow`, a
    /// lambda that opens it with `WindowOpenSource.REMOTE`.
    pub acceptance_window: Arc<PairingAcceptanceWindow>,
    /// Incremented whenever a remote `/sync/showPairingCode` request succeeds, signaling
    /// the GUI shell to bring the main window forward (Kotlin `DesktopAppTokenService.preShowPairingCode`).
    pub show_pairing_code_tx: Option<tokio::sync::watch::Sender<u64>>,
    /// Active QR bearer token verifier backing `/sync/trust` while the Pairing Code page is shown.
    pub qr_token_service: Option<Arc<QrTokenService>>,
    /// Independent sliding-window rate limiter for `/sync/trust` (separate from Pairing v3 quota).
    pub qr_rate_limiter: Option<Arc<PairingRateLimiter>>,
    /// Per-peer lock shared with `/sync/pairing/v3/intent` (Kotlin `PairingVersionCoordinator`).
    pub version_coordinator: Option<Arc<PairingVersionCoordinator>>,
    /// Pairing v3 service used to reject `/sync/trust` while a v3 session is active for the peer.
    pub pairing_v3_service: Option<Arc<PairingProtocolV3Service>>,
    /// Live nearby mDNS snapshot used to register a peer's `SyncInfo` immediately after QR trust.
    pub nearby_devices: Option<watch::Receiver<BTreeMap<String, SyncInfo>>>,
}

impl SyncRouting {
    fn allow_remote_show_pairing_code(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.enable_remote_show_pairing_code, |m| {
                m.current().sync.enable_remote_show_pairing_code
            })
    }

    /// Returns whether `app_instance_id` (combined with any known `SyncInfo` from nearby mDNS
    /// records or a client-supplied header) identifies this device or another non-extension
    /// instance on the same physical machine.
    pub fn is_self_pairing_peer(
        &self,
        app_instance_id: &str,
        pre_registered: Option<&SyncInfo>,
    ) -> bool {
        let local_device_id = self.sync_info_factory.device_id();
        let nearby_info = self.nearby_devices.as_ref().and_then(|rx| {
            let snapshot = rx.borrow();
            snapshot.get(app_instance_id).cloned().or_else(|| {
                snapshot
                    .iter()
                    .find(|(id, _)| is_same_app_instance_id(id, app_instance_id))
                    .map(|(_, info)| info.clone())
            })
        });
        is_self_pairing_peer_policy(
            &self.app_info.app_instance_id,
            &local_device_id,
            app_instance_id,
            nearby_info.as_ref(),
            pre_registered,
        )
    }

    /// Async counterpart to [`Self::trust_peer_from_pairing`] for axum request handlers so
    /// SQLite writes execute on Tokio's blocking pool.
    pub async fn trust_peer_from_pairing_async(
        &self,
        app_instance_id: &str,
        host: Option<&str>,
        pre_registered: Option<SyncInfo>,
        observed_remote_address: Option<&str>,
    ) {
        let nearby_info = self
            .nearby_devices
            .as_ref()
            .and_then(|rx| rx.borrow().get(app_instance_id).cloned());
        let local_device_id = self.sync_info_factory.device_id();
        if let Some(sync_info) = select_pairing_trust_sync_info(
            &self.app_info.app_instance_id,
            &local_device_id,
            app_instance_id,
            nearby_info,
            pre_registered,
        ) {
            self.sync_manager
                .trust_sync_info_async(&sync_info, host, observed_remote_address)
                .await;
        } else {
            tracing::info!(
                "trustSyncInfo: {app_instance_id} skipped or not yet in nearby devices/preRegistered"
            );
        }
    }

    /// Registers a freshly paired peer's `SyncInfo` from nearby mDNS records or a verified
    /// client-supplied header (`crosspaste-sync-info`), forwarding the observed TCP source IP.
    /// Port of Kotlin `DefaultServerModule.trustSyncInfo`.
    pub fn trust_peer_from_pairing(
        &self,
        app_instance_id: &str,
        host: Option<&str>,
        pre_registered: Option<SyncInfo>,
        observed_remote_address: Option<&str>,
    ) {
        let nearby_info = self
            .nearby_devices
            .as_ref()
            .and_then(|rx| rx.borrow().get(app_instance_id).cloned());
        let local_device_id = self.sync_info_factory.device_id();
        if let Some(sync_info) = select_pairing_trust_sync_info(
            &self.app_info.app_instance_id,
            &local_device_id,
            app_instance_id,
            nearby_info,
            pre_registered,
        ) {
            self.sync_manager
                .trust_sync_info(&sync_info, host, observed_remote_address);
        } else {
            tracing::info!(
                "trustSyncInfo: {app_instance_id} skipped or not yet in nearby devices/preRegistered"
            );
        }
    }

    /// Kotlin `validateHeartbeat`. The target is checked first: a heartbeat meant for a
    /// device whose address this one now holds must be told so, not that keys differ.
    fn validate_heartbeat(
        &self,
        app_instance_id: &str,
        headers: &HeaderMap,
    ) -> Result<(), StandardErrorCode> {
        let target = headers
            .get(HEADER_TARGET_APP_INSTANCE_ID)
            .and_then(|value| value.to_str().ok());
        validate_heartbeat_target(&self.app_info.app_instance_id, app_instance_id, target)?;
        let key_lookup = match self.secure_store.exist_crypt_public_key(app_instance_id) {
            Ok(true) => PeerKeyLookup::Present,
            Ok(false) => PeerKeyLookup::Missing,
            Err(e) => {
                tracing::error!("heartbeat {app_instance_id}: trusted keys unreadable: {e}");
                PeerKeyLookup::StoreError
            }
        };
        let has_active_v3_session = matches!(key_lookup, PeerKeyLookup::Missing)
            && self
                .pairing_v3_service
                .as_ref()
                .is_some_and(|svc| svc.has_active_session(app_instance_id));
        let result = validate_heartbeat_key(key_lookup, has_active_v3_session);
        if let Err(code) = result {
            if has_active_v3_session {
                tracing::info!(
                    "heartbeat appInstanceId {app_instance_id} arrived during active pairing v3 session; deferring key mismatch"
                );
            } else if code == StandardErrorCode::DECRYPT_FAIL {
                tracing::error!(
                    "heartbeat appInstanceId {app_instance_id} not exist crypt public key"
                );
            }
        }
        result
    }
}

type Routing = State<Arc<SyncRouting>>;
const MAX_DISCOVERY_HEADER_BYTES: usize = 8192;

pub fn sync_routing(routing: Arc<SyncRouting>) -> Router {
    Router::new()
        .route("/sync/heartbeat", get(control::heartbeat))
        .route(
            &format!("{}{{nonce}}", sync_api::ENDPOINT_PROOF_PREFIX),
            get(control::endpoint_proof),
        )
        .route(
            "/sync/heartbeat/syncInfo",
            post(control::heartbeat_sync_info),
        )
        .route("/sync/showPairingCode", get(pairing::show_pairing_code))
        .route("/sync/syncInfo", get(sync_info))
        .route("/sync/telnet", get(telnet))
        .route("/sync/trust", post(pairing::trust))
        .route("/sync/notifyExit", get(control::legacy_notify_exit))
        .route("/sync/notifyRemove", get(control::legacy_notify_remove))
        .route("/sync/control/challenge", get(control::control_challenge))
        .route("/sync/control/notifyExit", post(control::notify_exit))
        .route("/sync/control/notifyRemove", post(control::notify_remove))
        .with_state(routing)
}

/// Kotlin `successResponse(call, syncApi.VERSION)`: the version as a JSON number.
fn version_for(app_info: &AppInfo) -> Response {
    let mut response = success_json(sync_api::VERSION);
    if let Some(max_version) = app_info.max_transport_version
        && let Ok(header_val) = HeaderValue::from_str(&max_version.to_string())
    {
        response
            .headers_mut()
            .insert(sync_api::HEADER_MAX_TRANSPORT_VERSION, header_val);
    }
    response
}

/// This device's `SyncInfo`, with the address the caller dialed.
async fn sync_info(
    State(routing): Routing,
    extensions: Extensions,
    headers: HeaderMap,
) -> Response {
    let host = request_host(&headers).unwrap_or_default();
    let local_address = extensions
        .get::<crate::routing::LocalAddr>()
        .map(|addr| addr.0.ip().to_string());
    let host_info_list = routing
        .network_interface_service
        .advertise_host_info(&host, local_address.as_deref());
    if host_info_list.is_empty() {
        tracing::debug!("syncInfo request from {host} matched no local network interfaces");
    }
    success_json(
        routing
            .sync_info_factory
            .create_sync_info(host_info_list)
            .await,
    )
}

/// Reachability probe: the version, and this device's identity in a header so the prober
/// can tell a reused address from the device it is looking for.
async fn telnet(State(routing): Routing, request: Request) -> Response {
    if let Some(source) = request.extensions().get::<ConnectInfo<SocketAddr>>()
        && let Some(encoded) = request.headers().get(sync_info_header::HEADER)
        && let Ok(encoded) = encoded.to_str()
        && encoded.len() <= MAX_DISCOVERY_HEADER_BYTES
        && let Ok(info) = sync_info_header::decode(encoded)
    {
        let header_app_id = request
            .headers()
            .get(HEADER_APP_INSTANCE_ID)
            .and_then(|id| id.to_str().ok());
        if is_valid_telnet_discovery_header(
            &routing.app_info.app_instance_id,
            &routing.sync_info_factory.device_id(),
            header_app_id,
            &info,
        ) && routing
            .secure_store
            .exist_crypt_public_key(&info.app_info.app_instance_id)
            .unwrap_or(false)
        {
            routing
                .sync_manager
                .refresh_from_telnet_discovery(info, &[source.0.ip()]);
        }
    }
    let mut response = version_for(&routing.app_info);
    if let Ok(app_instance_id) = HeaderValue::from_str(&routing.app_info.app_instance_id) {
        response
            .headers_mut()
            .insert(HEADER_APP_INSTANCE_ID, app_instance_id);
    }
    response.into_response()
}

/// Ktor `request.host()`: the host the caller dialed (the `Host` header without its port),
/// which is this device's address on the caller's network.
fn request_host(headers: &HeaderMap) -> Option<String> {
    extract_request_host(headers.get(header::HOST).and_then(|v| v.to_str().ok()))
}
