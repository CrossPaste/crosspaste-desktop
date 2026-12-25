//! Axum router implementing `/plugin/v1/*` for authenticated `runtime: "service"` plugins.
//!
//! Authentication uses ephemeral tokens issued by [`PluginSessionRegistry`] via `stdin` bootstrap,
//! strictly separated from `/cli/*` authentication tokens.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use crosspaste_core::app_info::AppInfo;
use crosspaste_plugin::{PluginSession, PluginSessionRegistry, capability};
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};
use tokio::sync::mpsc;

use crate::config::ConfigManager;
use crate::net::network_interface::NetworkInterfaceService;
use crate::platform_utils::platform;
use crate::secure::{MessageProcessorError, SecureStore};
use crate::sync::sync_manager::SyncManager;

use super::api::CliMessageDto;
use super::plugin_api::{
    MAX_PSK_CONTEXT_LEN, PLUGIN_API_VERSION, PLUGIN_AUTH_TOKEN_HEADER,
    PluginClipboardSyncHintRequest, PluginClipboardSyncHintResponse, PluginDerivePskRequest,
    PluginDerivePskResponse, PluginDeviceDto, PluginDeviceWatchEvent, PluginSelfDto,
};

const WATCH_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const DEFAULT_PSK_CONTEXT: &str = "default";

#[derive(Clone)]
pub struct PluginRouterState {
    pub app_info: AppInfo,
    pub config_manager: Arc<ConfigManager>,
    pub server_port_receiver: tokio::sync::watch::Receiver<u16>,
    pub network_interface_service: Arc<NetworkInterfaceService>,
    pub secure_store: Arc<SecureStore>,
    pub sync_manager: Arc<SyncManager>,
    pub sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    pub session_registry: Arc<PluginSessionRegistry>,
}

/// Builds the `/plugin/v1/*` Axum router behind `X-CrossPaste-Plugin-Token` session auth.
pub fn plugin_router(state: PluginRouterState) -> Router {
    Router::new()
        .route("/plugin/v1/self", get(handle_self))
        .route("/plugin/v1/devices", get(handle_devices))
        .route("/plugin/v1/devices/watch", get(handle_devices_watch))
        .route("/plugin/v1/peers/{id}/derive-psk", post(handle_derive_psk))
        .route(
            "/plugin/v1/clipboard/sync-hint",
            post(handle_clipboard_sync_hint),
        )
        .layer(middleware::from_fn_with_state(
            state.session_registry.clone(),
            require_plugin_session,
        ))
        .with_state(state)
}

async fn require_plugin_session(
    State(registry): State<Arc<PluginSessionRegistry>>,
    mut req: Request,
    next: Next,
) -> Response {
    let provided = req
        .headers()
        .get(PLUGIN_AUTH_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok());
    let Some(token) = provided else {
        return msg(StatusCode::UNAUTHORIZED, "Unauthorized plugin request.");
    };
    let Some(session) = registry.authenticate(token) else {
        return msg(StatusCode::UNAUTHORIZED, "Unauthorized plugin request.");
    };
    req.extensions_mut().insert(session);
    next.run(req).await
}

fn msg(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(CliMessageDto {
            message: message.into(),
        }),
    )
        .into_response()
}

fn require_capability(session: &PluginSession, required: &str) -> Result<(), Response> {
    if session.has_capability(required) {
        Ok(())
    } else {
        Err(msg(
            StatusCode::FORBIDDEN,
            format!("Plugin lacks required capability: {required}."),
        ))
    }
}

async fn handle_self(
    State(state): State<PluginRouterState>,
    Extension(session): Extension<PluginSession>,
) -> Response {
    let network_service = state.network_interface_service.clone();
    let info = tokio::task::spawn_blocking(move || {
        let local_addresses: Vec<String> = network_service
            .get_current_use_network_interfaces()
            .into_iter()
            .map(|iface| iface.host_address)
            .collect();
        (crate::device::device_name(), local_addresses)
    })
    .await;

    let (device_name, local_addresses) = match info {
        Ok(pair) => pair,
        Err(err) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let mut capabilities: Vec<String> = session.capabilities.into_iter().collect();
    capabilities.sort();

    let bound_port = *state.server_port_receiver.borrow();
    let sync_port = if bound_port > 0 {
        i32::from(bound_port)
    } else {
        i32::from(state.config_manager.current().sync.port)
    };

    Json(PluginSelfDto {
        api_version: PLUGIN_API_VERSION,
        plugin_id: session.plugin_id,
        app_version: state.app_info.app_version.clone(),
        app_instance_id: state.app_info.app_instance_id.clone(),
        device_name,
        platform: platform().name.clone(),
        sync_port,
        local_addresses,
        capabilities,
    })
    .into_response()
}

fn to_paired_device_dto(
    info: SyncRuntimeInfo,
    secure_store: &SecureStore,
) -> Option<PluginDeviceDto> {
    if info.connect_state == sync_state::UNVERIFIED {
        return None;
    }
    if !secure_store
        .exist_crypt_public_key(&info.app_instance_id)
        .unwrap_or(false)
    {
        return None;
    }
    let security = secure_store
        .get_peer_transport_security(&info.app_instance_id)
        .ok()
        .flatten();
    let tls_pinned = security
        .as_ref()
        .is_some_and(|entry| entry.pinned_spki_sha256.is_some());
    let min_transport_version = security.as_ref().map_or(
        crosspaste_storage::secure::DEFAULT_MIN_TRANSPORT_VERSION,
        |entry| entry.min_transport_version,
    );
    let is_online = info.connect_state == sync_state::CONNECTED;

    Some(PluginDeviceDto {
        app_instance_id: info.app_instance_id,
        device_name: info.device_name,
        note_name: info.note_name,
        platform: info.platform.name,
        app_version: info.app_version,
        connect_state: info.connect_state,
        is_online,
        connect_host_address: info.connect_host_address,
        port: info.port,
        allow_send: info.allow_send,
        allow_receive: info.allow_receive,
        tls_pinned,
        min_transport_version,
    })
}

fn load_paired_devices(
    dao: &SqlSyncRuntimeInfoDao,
    secure_store: &SecureStore,
) -> Result<Vec<PluginDeviceDto>, crosspaste_storage::Error> {
    let infos = dao.get_all_sync_runtime_infos()?;
    let mut devices: Vec<PluginDeviceDto> = infos
        .into_iter()
        .filter_map(|info| to_paired_device_dto(info, secure_store))
        .collect();
    devices.sort_by(|a, b| a.app_instance_id.cmp(&b.app_instance_id));
    Ok(devices)
}

async fn handle_devices(
    State(state): State<PluginRouterState>,
    Extension(session): Extension<PluginSession>,
) -> Response {
    if let Err(resp) = require_capability(&session, capability::DEVICES_READ) {
        return resp;
    }

    let dao = state.sync_runtime_info_dao.clone();
    let secure_store = state.secure_store.clone();
    let result =
        tokio::task::spawn_blocking(move || load_paired_devices(&dao, &secure_store)).await;
    match result {
        Ok(Ok(devices)) => Json(devices).into_response(),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_devices_watch(
    State(state): State<PluginRouterState>,
    Extension(session): Extension<PluginSession>,
) -> Response {
    if let Err(resp) = require_capability(&session, capability::DEVICES_READ) {
        return resp;
    }

    let (tx, rx) = mpsc::channel::<Result<String, std::io::Error>>(64);
    let dao = state.sync_runtime_info_dao.clone();
    let secure_store = state.secure_store.clone();
    let session_registry = state.session_registry.clone();
    let session_run_id = session.run_id;
    let mut devices_rx = state.sync_manager.subscribe_real_time_sync_runtime_infos();
    let mut dao_rx = state.sync_runtime_info_dao.subscribe();
    let mut transport_rx = state.secure_store.subscribe_transport_revision();
    let mut revocation_rx = state.session_registry.subscribe_revocations();

    tokio::spawn(async move {
        if !session_registry.is_run_active(&session_run_id) {
            return;
        }
        let initial = {
            let dao = dao.clone();
            let secure_store = secure_store.clone();
            tokio::task::spawn_blocking(move || load_paired_devices(&dao, &secure_store))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default()
        };
        let mut previous: BTreeMap<String, PluginDeviceDto> = initial
            .iter()
            .cloned()
            .map(|d| (d.app_instance_id.clone(), d))
            .collect();

        let snapshot_event = PluginDeviceWatchEvent::Snapshot { devices: initial };
        if let Ok(mut line) = serde_json::to_string(&snapshot_event) {
            line.push('\n');
            if tx.send(Ok(line)).await.is_err() {
                return;
            }
        }

        let mut heartbeat = tokio::time::interval(WATCH_HEARTBEAT_INTERVAL);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat.tick().await;

        loop {
            let changed = tokio::select! {
                biased;
                res = revocation_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let _ = revocation_rx.borrow_and_update();
                    if !session_registry.is_run_active(&session_run_id) {
                        break;
                    }
                    false
                }
                _ = heartbeat.tick() => {
                    if tx.send(Ok("\n".to_owned())).await.is_err() {
                        break;
                    }
                    continue;
                }
                res = devices_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let _ = devices_rx.borrow_and_update();
                    true
                }
                res = dao_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let _ = dao_rx.borrow_and_update();
                    true
                }
                res = transport_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let _ = transport_rx.borrow_and_update();
                    true
                }
            };
            if !changed {
                continue;
            }

            let current_list = {
                let dao = dao.clone();
                let secure_store = secure_store.clone();
                let Ok(Ok(list)) =
                    tokio::task::spawn_blocking(move || load_paired_devices(&dao, &secure_store))
                        .await
                else {
                    continue;
                };
                list
            };
            let current: BTreeMap<String, PluginDeviceDto> = current_list
                .into_iter()
                .map(|d| (d.app_instance_id.clone(), d))
                .collect();

            let mut events = Vec::new();
            for (id, device) in &current {
                if previous.get(id) != Some(device) {
                    events.push(PluginDeviceWatchEvent::Upsert {
                        device: device.clone(),
                    });
                }
            }
            for id in previous.keys() {
                if !current.contains_key(id) {
                    events.push(PluginDeviceWatchEvent::Removed {
                        app_instance_id: id.clone(),
                    });
                }
            }
            previous = current;

            for event in events {
                if let Ok(mut line) = serde_json::to_string(&event) {
                    line.push('\n');
                    if tx.send(Ok(line)).await.is_err() {
                        return;
                    }
                }
            }
        }
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    response
}

fn validate_psk_context(raw: Option<String>) -> Result<String, &'static str> {
    let Some(context) = raw else {
        return Ok(DEFAULT_PSK_CONTEXT.to_owned());
    };
    if context.trim().is_empty() {
        return Err("PSK context must not be blank.");
    }
    if context.len() > MAX_PSK_CONTEXT_LEN {
        return Err("PSK context exceeds maximum length (128 bytes).");
    }
    if !context.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return Err("PSK context must contain printable ASCII characters only.");
    }
    Ok(context)
}

async fn handle_derive_psk(
    State(state): State<PluginRouterState>,
    Extension(session): Extension<PluginSession>,
    Path(peer_app_instance_id): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(resp) = require_capability(&session, capability::PEER_PSK) {
        return resp;
    }

    let request: PluginDerivePskRequest = if body.is_empty() {
        PluginDerivePskRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(req) => req,
            Err(err) => return msg(StatusCode::BAD_REQUEST, format!("Invalid JSON body: {err}")),
        }
    };

    let context = match validate_psk_context(request.context) {
        Ok(ctx) => ctx,
        Err(reason) => return msg(StatusCode::BAD_REQUEST, reason),
    };

    let plugin_id = session.plugin_id;
    let plugin_id_for_response = plugin_id.clone();
    let local_id = state.app_info.app_instance_id.clone();
    let peer_id = peer_app_instance_id.clone();
    let context_for_response = context.clone();
    let secure_store = state.secure_store.clone();
    let dao = state.sync_runtime_info_dao.clone();

    let derived = tokio::task::spawn_blocking(move || {
        let info = dao
            .get_sync_runtime_info(&peer_id)
            .map_err(MessageProcessorError::Storage)?;
        let Some(info) = info else {
            return Err(MessageProcessorError::NotFound);
        };
        if info.connect_state == sync_state::UNVERIFIED {
            return Err(MessageProcessorError::NotFound);
        }
        secure_store.derive_plugin_peer_psk(&plugin_id, &local_id, &peer_id, &context)
    })
    .await;

    match derived {
        Ok(Ok(psk)) => {
            let psk_base64 = BASE64_STANDARD.encode(psk.psk.as_slice());
            let transport_security = if psk.tls_pinned {
                "tlsPinned"
            } else {
                "legacyEncrypted"
            };
            Json(PluginDerivePskResponse {
                plugin_id: plugin_id_for_response,
                local_app_instance_id: state.app_info.app_instance_id.clone(),
                peer_app_instance_id,
                context: context_for_response,
                key_id: psk.key_id,
                psk_base64,
                transport_security: transport_security.to_owned(),
            })
            .into_response()
        }
        Ok(Err(MessageProcessorError::NotFound)) => msg(
            StatusCode::NOT_FOUND,
            format!("Peer {peer_app_instance_id} is not paired."),
        ),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_clipboard_sync_hint(
    State(state): State<PluginRouterState>,
    Extension(session): Extension<PluginSession>,
    Json(request): Json<PluginClipboardSyncHintRequest>,
) -> Response {
    if let Err(resp) = require_capability(&session, capability::CLIPBOARD_SYNC) {
        return resp;
    }

    let peer_id = request.peer_app_instance_id;
    let peer_id_for_reconnect = peer_id.clone();
    let dao = state.sync_runtime_info_dao.clone();
    let secure_store = state.secure_store.clone();
    let peer_lookup = tokio::task::spawn_blocking(move || {
        let Some(info) = dao.get_sync_runtime_info(&peer_id)? else {
            return Ok::<_, crosspaste_storage::Error>(None);
        };
        if info.connect_state == sync_state::UNVERIFIED
            || !secure_store.exist_crypt_public_key(&peer_id)?
        {
            return Ok(None);
        }
        Ok(Some(info.connect_state == sync_state::CONNECTED))
    })
    .await;

    let peer_online = match peer_lookup {
        Ok(Ok(Some(online))) => online,
        Ok(Ok(None)) => return msg(StatusCode::NOT_FOUND, "Peer is not paired."),
        Ok(Err(err)) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    if !peer_online
        && let Some(handler) = state.sync_manager.get_sync_handler(&peer_id_for_reconnect)
        && handler.current_sync_runtime_info().connect_state == sync_state::DISCONNECTED
    {
        handler.fast_reconnect();
    }

    Json(PluginClipboardSyncHintResponse {
        accepted: true,
        peer_online,
    })
    .into_response()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use axum::http::{Method, Request};
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::platform::Platform;
    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_storage::Database;
    use crosspaste_storage::secure::SqlSecureDao;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;
    use crate::config::{AppConfig, ConfigManager};
    use crate::net::client_api::sync::SyncClientApi;
    use crate::net::network_interface::DiscoverySelection;
    use crate::net::paste_client::PasteClient;
    use crate::net::sync_info_factory::SyncInfoFactory;
    use crate::net::telnet_helper::TelnetHelper;
    use crate::net::ws::{WsClientConnector, WsSessionManager};
    use crate::sync::sync_device_manager::SyncDeviceManager;
    use crate::sync::sync_resolver::SyncResolver;

    struct Fixture {
        state: PluginRouterState,
        dir: tempfile::TempDir,
        peer_a_keys: SecureKeyPair,
    }

    fn insert_runtime_info(dao: &SqlSyncRuntimeInfoDao, id: &str, name: &str, state: i32) {
        let sync_info = crosspaste_core::dto::sync::SyncInfo {
            app_info: AppInfo {
                app_instance_id: id.to_owned(),
                app_version: "3.0.0".to_owned(),
                app_revision: "rev".to_owned(),
                user_name: "user".to_owned(),
                pairing_version: Some(3),
                max_transport_version: Some(4),
                tls_cert_spki_sha256: None,
            },
            endpoint_info: crosspaste_core::dto::sync::EndpointInfo {
                device_id: format!("dev-{id}"),
                device_name: name.to_owned(),
                platform: Platform {
                    name: Platform::LINUX.to_owned(),
                    arch: "x86_64".to_owned(),
                    bit_mode: 64,
                    version: "6.0".to_owned(),
                },
                host_info_list: Vec::new(),
                port: 59395,
            },
        };
        let connect = crosspaste_storage::sync::ConnectInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.20".to_owned(),
        };
        dao.insert_or_update_sync_info(&sync_info, Some(&connect))
            .unwrap();
        let mut row = dao.get_sync_runtime_info(id).unwrap().unwrap();
        row.connect_state = state;
        dao.update_connect_info(&row).unwrap();
    }

    fn setup_fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let secure_io = Arc::new(SqlSecureDao::new(db.clone()));
        let secure_store = Arc::new(SecureStore::new(
            Arc::new(SecureKeyPair::generate()),
            secure_io,
        ));
        let sync_runtime_info_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db.clone()));
        let paste_dao = Arc::new(crosspaste_storage::paste::SqlPasteDao::new(
            AppInfo {
                app_instance_id: "local-app".to_owned(),
                app_version: "3.0.0".to_owned(),
                app_revision: "rev".to_owned(),
                user_name: "user".to_owned(),
                pairing_version: Some(3),
                max_transport_version: Some(4),
                tls_cert_spki_sha256: None,
            },
            db,
            Arc::new(crosspaste_storage::path::UserDataPathProvider::new(
                dir.path().to_path_buf(),
            )),
        ));
        let app_info = AppInfo {
            app_instance_id: "local-app".to_owned(),
            app_version: "3.0.0".to_owned(),
            app_revision: "rev".to_owned(),
            user_name: "user".to_owned(),
            pairing_version: Some(3),
            max_transport_version: Some(4),
            tls_cert_spki_sha256: None,
        };
        let config_manager = Arc::new(ConfigManager::for_user_dir(
            dir.path(),
            AppConfig::default(),
        ));
        let network_interface_service =
            Arc::new(NetworkInterfaceService::new(DiscoverySelection {
                enable_discovery: false,
                network_interfaces: Vec::new(),
            }));
        let (_port_tx, port_rx) = tokio::sync::watch::channel(0u16);
        let endpoint_info_factory = crate::endpoint_info_factory::EndpointInfoFactory::new(
            port_rx.clone(),
            platform().clone(),
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            app_info.clone(),
            endpoint_info_factory,
        ));
        let paste_client = Arc::new(PasteClient::new(
            app_info.app_instance_id.clone(),
            secure_store.clone(),
        ));
        let sync_client_api = Arc::new(SyncClientApi::new(paste_client.clone()));
        let ws_sessions = Arc::new(WsSessionManager::default());
        let ws_connector =
            WsClientConnector::new(app_info.clone(), secure_store.clone(), ws_sessions.clone());
        let device_manager = Arc::new(SyncDeviceManager::new(
            paste_dao,
            secure_store.clone(),
            sync_client_api.clone(),
            sync_runtime_info_dao.clone(),
            ws_sessions,
        ));
        let telnet = Arc::new(TelnetHelper::new(
            network_interface_service.clone(),
            paste_client,
            sync_info_factory.clone(),
        ));
        let resolver = Arc::new(SyncResolver::new(
            network_interface_service.clone(),
            secure_store.clone(),
            sync_client_api,
            device_manager,
            sync_info_factory,
            sync_runtime_info_dao.clone(),
            telnet,
            ws_connector,
        ));
        let sync_manager = Arc::new(SyncManager::new(resolver, sync_runtime_info_dao.clone()));

        let peer_a_keys = SecureKeyPair::generate();
        // Paired peer with TLS pin.
        insert_runtime_info(
            &sync_runtime_info_dao,
            "peer-paired",
            "Workstation",
            sync_state::CONNECTED,
        );
        secure_store
            .save_crypt_public_key_with_tls_pin(
                "peer-paired",
                &peer_a_keys.crypt_public_key_bytes(),
                &[0x42; 32],
                4,
            )
            .unwrap();
        // Unverified nearby device (must NEVER appear in /plugin/v1/devices or derive-psk).
        insert_runtime_info(
            &sync_runtime_info_dao,
            "peer-unverified",
            "Stranger",
            sync_state::UNVERIFIED,
        );
        // Row without crypt public key (must be excluded too).
        insert_runtime_info(
            &sync_runtime_info_dao,
            "peer-no-key",
            "NoKey",
            sync_state::DISCONNECTED,
        );

        let state = PluginRouterState {
            app_info,
            config_manager,
            server_port_receiver: port_rx,
            network_interface_service,
            secure_store,
            sync_manager,
            sync_runtime_info_dao,
            session_registry: Arc::new(PluginSessionRegistry::new()),
        };
        Fixture {
            state,
            dir,
            peer_a_keys,
        }
    }

    fn issue(fixture: &Fixture, plugin_id: &str, caps: &[&str]) -> String {
        fixture.state.session_registry.issue_session(PluginSession {
            plugin_id: plugin_id.to_owned(),
            plugin_version: "1.0.0".to_owned(),
            run_id: "run-1".to_owned(),
            capabilities: caps.iter().map(|c| (*c).to_owned()).collect::<HashSet<_>>(),
            data_dir: PathBuf::from(fixture.dir.path()),
        })
    }

    async fn send_request(
        app: &Router,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: &str,
    ) -> (StatusCode, Vec<u8>) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            builder = builder.header(PLUGIN_AUTH_TOKEN_HEADER, token);
        }
        if !body.is_empty() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        let req = builder.body(Body::from(body.to_owned())).unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, bytes)
    }

    #[tokio::test]
    async fn enforces_plugin_auth_and_capability_boundaries() {
        let f = setup_fixture();
        let app = plugin_router(f.state.clone());

        // Missing or wrong token -> 401.
        let (status, _) = send_request(&app, Method::GET, "/plugin/v1/self", None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = send_request(&app, Method::GET, "/plugin/v1/self", Some("bad"), "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Plugin with only devices.read cannot derive PSKs or send clipboard sync hints.
        let read_only = issue(&f, "com.example.reader", &[capability::DEVICES_READ]);
        let (status, body) =
            send_request(&app, Method::GET, "/plugin/v1/self", Some(&read_only), "").await;
        assert_eq!(status, StatusCode::OK);
        let self_dto: PluginSelfDto = serde_json::from_slice(&body).unwrap();
        assert_eq!(self_dto.plugin_id, "com.example.reader");
        assert_eq!(self_dto.capabilities, vec![capability::DEVICES_READ]);

        let (status, _) = send_request(
            &app,
            Method::POST,
            "/plugin/v1/peers/peer-paired/derive-psk",
            Some(&read_only),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, _) = send_request(
            &app,
            Method::POST,
            "/plugin/v1/clipboard/sync-hint",
            Some(&read_only),
            r#"{"peerAppInstanceId":"peer-paired"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Revoked token -> 401 immediately.
        f.state.session_registry.revoke_token(&read_only);
        let (status, _) =
            send_request(&app, Method::GET, "/plugin/v1/self", Some(&read_only), "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn devices_filters_unpaired_and_psk_derivation_validates_and_matches_peer() {
        let f = setup_fixture();
        let app = plugin_router(f.state.clone());
        let token = issue(
            &f,
            "com.crosspaste.mouse",
            &[
                capability::DEVICES_READ,
                capability::PEER_PSK,
                capability::CLIPBOARD_SYNC,
            ],
        );

        let (status, body) =
            send_request(&app, Method::GET, "/plugin/v1/devices", Some(&token), "").await;
        assert_eq!(status, StatusCode::OK);
        let devices: Vec<PluginDeviceDto> = serde_json::from_slice(&body).unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].app_instance_id, "peer-paired");
        assert!(devices[0].is_online);
        assert!(devices[0].tls_pinned);

        // Unverified / unpaired peers -> 404.
        let (status, _) = send_request(
            &app,
            Method::POST,
            "/plugin/v1/peers/peer-unverified/derive-psk",
            Some(&token),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Invalid contexts -> 400.
        for bad_body in [
            r#"{"context":"   "}"#.to_owned(),
            r#"{"context":"bad\nline"}"#.to_owned(),
            serde_json::json!({"context": "x".repeat(MAX_PSK_CONTEXT_LEN + 1)}).to_string(),
        ] {
            let (status, _) = send_request(
                &app,
                Method::POST,
                "/plugin/v1/peers/peer-paired/derive-psk",
                Some(&token),
                &bad_body,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "body={bad_body}");
        }

        // Valid derivation matches peer side independently.
        let (status, body) = send_request(
            &app,
            Method::POST,
            "/plugin/v1/peers/peer-paired/derive-psk",
            Some(&token),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let resp: PluginDerivePskResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(resp.plugin_id, "com.crosspaste.mouse");
        assert_eq!(resp.context, "default");
        assert_eq!(resp.transport_security, "tlsPinned");

        let local_pub = crosspaste_crypto::key_pair::decode_public_key(
            &f.state
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
        let peer_material = crosspaste_crypto::derive_plugin_peer_psk(
            &f.peer_a_keys.crypt.secret,
            &local_pub,
            "com.crosspaste.mouse",
            "peer-paired",
            "local-app",
            "default",
        );
        assert_eq!(resp.key_id, peer_material.key_id);
        assert_eq!(
            BASE64_STANDARD.decode(&resp.psk_base64).unwrap(),
            peer_material.psk.as_slice()
        );

        // Clipboard sync hint returns peer status and rejects unpaired peers.
        let (status, body) = send_request(
            &app,
            Method::POST,
            "/plugin/v1/clipboard/sync-hint",
            Some(&token),
            r#"{"peerAppInstanceId":"peer-paired"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let hint: PluginClipboardSyncHintResponse = serde_json::from_slice(&body).unwrap();
        assert!(hint.accepted);
        assert!(hint.peer_online);

        let (status, _) = send_request(
            &app,
            Method::POST,
            "/plugin/v1/clipboard/sync-hint",
            Some(&token),
            r#"{"peerAppInstanceId":"peer-unverified"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn devices_watch_streams_snapshot_upsert_and_unpair_removal() {
        let f = setup_fixture();
        let app = plugin_router(f.state.clone());
        let token = issue(&f, "com.crosspaste.mouse", &[capability::DEVICES_READ]);

        let req = Request::builder()
            .method(Method::GET)
            .uri("/plugin/v1/devices/watch")
            .header(PLUGIN_AUTH_TOKEN_HEADER, &token)
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let mut body = resp.into_body();

        // 1. Initial snapshot contains only paired peer.
        let first_frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        let snapshot: PluginDeviceWatchEvent =
            serde_json::from_slice(first_frame.trim_ascii()).unwrap();
        assert!(matches!(
            snapshot,
            PluginDeviceWatchEvent::Snapshot { devices }
                if devices.len() == 1 && devices[0].app_instance_id == "peer-paired"
        ));

        // 2. Updating a paired peer's TLS pin bumps transport_revision and triggers Upsert.
        f.state
            .secure_store
            .save_peer_tls_pin("peer-paired", &[0x99; 32], 4)
            .unwrap();
        // Also change device state so DTO differs.
        insert_runtime_info(
            &f.state.sync_runtime_info_dao,
            "peer-paired",
            "Workstation-Renamed",
            sync_state::CONNECTED,
        );
        f.state
            .secure_store
            .save_peer_tls_pin("peer-paired", &[0x98; 32], 4)
            .unwrap();

        let second_frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        let upsert: PluginDeviceWatchEvent =
            serde_json::from_slice(second_frame.trim_ascii()).unwrap();
        assert!(matches!(
            upsert,
            PluginDeviceWatchEvent::Upsert { device }
                if device.device_name == "Workstation-Renamed"
        ));

        // 3. Unpairing clears the crypt key and triggers Removed immediately.
        f.state
            .secure_store
            .delete_crypt_public_key("peer-paired")
            .unwrap();
        let third_frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        let removed: PluginDeviceWatchEvent =
            serde_json::from_slice(third_frame.trim_ascii()).unwrap();
        assert!(matches!(
            removed,
            PluginDeviceWatchEvent::Removed { app_instance_id }
                if app_instance_id == "peer-paired"
        ));

        // 4. Revoking the plugin session token terminates the open watch stream immediately.
        f.state.session_registry.revoke_token(&token);
        let closed = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("watch stream must close promptly after token revocation");
        assert!(
            closed.is_none(),
            "expected EOF after revocation, got {closed:?}"
        );
    }

    #[tokio::test]
    async fn cli_and_plugin_auth_domains_remain_isolated_when_merged() {
        let f = setup_fixture();
        let cli_secret = "cli-secret-token".to_owned();
        let plugin_token = issue(&f, "com.crosspaste.mouse", &[capability::DEVICES_READ]);

        let cli_sub = Router::new()
            .route("/cli/ping", get(|| async { "pong" }))
            .layer(middleware::from_fn(
                move |req: axum::extract::Request, next: Next| {
                    let expected = cli_secret.clone();
                    async move {
                        let got = req
                            .headers()
                            .get(crate::cli::api::CLI_AUTH_TOKEN_HEADER)
                            .and_then(|v| v.to_str().ok());
                        if got == Some(expected.as_str()) {
                            next.run(req).await
                        } else {
                            StatusCode::UNAUTHORIZED.into_response()
                        }
                    }
                },
            ));
        let merged = cli_sub.merge(plugin_router(f.state.clone()));

        // CLI token cannot access /plugin/v1/*.
        let (status, _) = send_request(
            &merged,
            Method::GET,
            "/plugin/v1/self",
            Some("cli-secret-token"),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Plugin token cannot access /cli/*.
        let req = Request::builder()
            .method(Method::GET)
            .uri("/cli/ping")
            .header(PLUGIN_AUTH_TOKEN_HEADER, &plugin_token)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            merged.clone().oneshot(req).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );

        // Each token succeeds strictly on its own surface.
        let (status, _) = send_request(
            &merged,
            Method::GET,
            "/plugin/v1/self",
            Some(&plugin_token),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
}
