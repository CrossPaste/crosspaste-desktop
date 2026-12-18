//! Port of Kotlin `SyncRouting`: `/sync/telnet`, `/sync/heartbeat`,
//! `/sync/heartbeat/syncInfo`, and `/sync/syncInfo`, which a paired peer polls to stay
//! connected to this device, the authenticated exit and removal notices under
//! `/sync/control`, and `/sync/showPairingCode`, which a pairing v3 initiator calls to open
//! this device's acceptance window.
//!
//! Not ported yet: the v1/v2 trust routes and `showToken` (deferred with the v2 fallback).

mod control;
mod pairing;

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

use crate::device::{is_same_app_instance_id, is_self_sync_info};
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
                m.current().enable_remote_show_pairing_code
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
        if is_same_app_instance_id(&self.app_info.app_instance_id, app_instance_id) {
            return true;
        }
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
        if nearby_info.as_ref().is_some_and(|info| {
            is_self_sync_info(&self.app_info.app_instance_id, &local_device_id, info)
        }) {
            return true;
        }
        pre_registered.is_some_and(|info| {
            is_self_sync_info(&self.app_info.app_instance_id, &local_device_id, info)
        })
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
        if is_same_app_instance_id(&self.app_info.app_instance_id, app_instance_id) {
            tracing::warn!("Ignoring trustSyncInfo for self {app_instance_id}");
            return;
        }
        let verified_pre_registered = pre_registered.filter(|info| {
            if info.app_info.app_instance_id != app_instance_id {
                tracing::warn!(
                    "Ignoring mismatched preRegistered SyncInfo from {app_instance_id} (claimed {})",
                    info.app_info.app_instance_id
                );
                false
            } else {
                true
            }
        });
        let nearby_info = self
            .nearby_devices
            .as_ref()
            .and_then(|rx| rx.borrow().get(app_instance_id).cloned());
        if let Some(sync_info) = nearby_info.or(verified_pre_registered) {
            if is_self_sync_info(
                &self.app_info.app_instance_id,
                &self.sync_info_factory.device_id(),
                &sync_info,
            ) {
                tracing::warn!(
                    peer = %app_instance_id,
                    device_id = %sync_info.endpoint_info.device_id,
                    "Ignoring trustSyncInfo for same-machine peer"
                );
                return;
            }
            self.sync_manager
                .trust_sync_info(&sync_info, host, observed_remote_address);
        } else {
            tracing::info!(
                "trustSyncInfo: {app_instance_id} not yet in nearby devices or preRegistered; awaiting first encrypted heartbeat"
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
        if is_same_app_instance_id(&self.app_info.app_instance_id, app_instance_id) {
            tracing::warn!("Rejecting self heartbeat from {app_instance_id}");
            return Err(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
        }
        let target = headers
            .get(HEADER_TARGET_APP_INSTANCE_ID)
            .and_then(|value| value.to_str().ok());
        if target != Some(self.app_info.app_instance_id.as_str()) {
            tracing::error!(
                "heartbeat targetAppInstanceId {target:?} not match {}",
                self.app_info.app_instance_id
            );
            return Err(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
        }
        match self.secure_store.exist_crypt_public_key(app_instance_id) {
            Ok(true) => Ok(()),
            Ok(false) => {
                if self
                    .pairing_v3_service
                    .as_ref()
                    .is_some_and(|svc| svc.has_active_session(app_instance_id))
                {
                    tracing::info!(
                        "heartbeat appInstanceId {app_instance_id} arrived during active pairing v3 session; deferring key mismatch"
                    );
                    return Err(StandardErrorCode::UNKNOWN_ERROR);
                }
                tracing::error!(
                    "heartbeat appInstanceId {app_instance_id} not exist crypt public key"
                );
                Err(StandardErrorCode::DECRYPT_FAIL)
            }
            Err(e) => {
                tracing::error!("heartbeat {app_instance_id}: trusted keys unreadable: {e}");
                Err(StandardErrorCode::UNKNOWN_ERROR)
            }
        }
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
        && request
            .headers()
            .get(HEADER_APP_INSTANCE_ID)
            .and_then(|id| id.to_str().ok())
            == Some(info.app_info.app_instance_id.as_str())
        && !is_self_sync_info(
            &routing.app_info.app_instance_id,
            &routing.sync_info_factory.device_id(),
            &info,
        )
        && routing
            .secure_store
            .exist_crypt_public_key(&info.app_info.app_instance_id)
            .unwrap_or(false)
    {
        routing
            .sync_manager
            .refresh_from_discovery(info, &[source.0.ip()]);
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
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let host = match host.strip_prefix('[') {
        // [IPv6]:port
        Some(bracketed) => bracketed.split(']').next()?,
        None => host.rsplit_once(':').map_or(host, |(host, _port)| host),
    };
    Some(host.to_owned())
}
