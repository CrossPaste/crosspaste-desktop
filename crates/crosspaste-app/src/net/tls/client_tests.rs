//! Step 5 end-to-end and unit tests covering:
//! - `PinnedSpkiServerVerifier` and `RecordingSpkiServerVerifier`
//! - `PasteClient` per-peer `(peer_id, spki)` TLS pool isolation & revision-driven eviction
//! - `TelnetHelper` TLS-First probing, millisecond plaintext fallback cache, and ratchet enforcement
//! - `WsClientConnector` `wss://` mTLS + SPKI pinning and automatic `encrypted = false` over TLS
//! - Automatic protocol switching across `SyncClientApi`, `PullClientApi`, `PushClientApi`, and
//!   `PasteSyncService` (v4↔v4 pure mTLS without AES-CBC / `secure: 1`, v4↔v3 smooth fallback,
//!   Ghost IP rejection, and zero plaintext fallback for ratcheted peers).

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::IntoResponse;
use axum::routing::get;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::pull::PullFileRequest;
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_core::net::ws::{WsEnvelopeHeader, message_type};
use crosspaste_core::paste::{PasteData, PasteType, create};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::{SecureKeyPair, SpkiSha256, TlsIdentity};
use crosspaste_storage::Database;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::secure::SqlSecureDao;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::config::{AppConfig, PasteSyncConfig};
use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::net::client_api::push::PushClientApi;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::paste_client::{
    DEFAULT_TIMEOUT, HEADER_APP_INSTANCE_ID, HEADER_SECURE, PasteClient, Target,
};
use crate::net::sync_api::{
    HEADER_MAX_TRANSPORT_VERSION, MAX_TRANSPORT_VERSION, VERSION, VersionRelation,
};
use crate::net::telnet_helper::{FAST_TIMEOUT, TelnetHelper};
use crate::net::tls::{
    TransportContext, build_pinned_client_config, build_unpinned_client_config, tls_server_name,
};
use crate::net::ws::{WsClientConnector, WsSessionManager};
use crate::pairing::test_support::{Options, service};
use crate::routing::paste::PasteRouting;
use crate::routing::pull::PullRouting;
use crate::secure::SecureStore;
use crate::server::{PasteServer, server_module};
use crate::sync::paste_sync_service::PasteSyncService;
use crate::sync::push_session_manager::PushSessionManager;
use crate::sync::test_support::{Device, LOOPBACK, serve, wait_until};

const CLIENT_ID: &str = "client-v4";
const SERVER_A_ID: &str = "server-v4-a";
const SERVER_B_ID: &str = "server-v4-b";
const SERVER_V3_ID: &str = "server-v3-legacy";

#[derive(Debug, Clone)]
struct ObservedRequest {
    path: String,
    is_tls: bool,
    has_secure_header: bool,
}

struct FullPeerServer {
    id: String,
    server: PasteServer,
    secure_store: Arc<SecureStore>,
    sync_manager: Arc<crate::sync::sync_manager::SyncManager>,
    paste_dao: Arc<SqlPasteDao>,
    paste_runtime_dao: Arc<crosspaste_storage::sync::SqlSyncRuntimeInfoDao>,
    ws_sessions: Arc<WsSessionManager>,
    paste_sync: Arc<PasteSyncService>,
    observed: Arc<Mutex<Vec<ObservedRequest>>>,
    port: u16,
    _temp_dir: tempfile::TempDir,
}

impl FullPeerServer {
    async fn start(id: &str, enable_tls: bool, enable_encrypt_sync: bool) -> Self {
        let temp_dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let secure_io = Arc::new(SqlSecureDao::new(db.clone()));
        let key_pair = Arc::new(SecureKeyPair::generate());
        let tls_identity = Arc::new(TlsIdentity::generate());
        let secure_store = Arc::new(SecureStore::with_tls_identity(
            key_pair,
            tls_identity,
            secure_io,
        ));
        let paste_client = Arc::new(PasteClient::new(id.to_owned(), secure_store.clone()));
        let transport = Arc::new(crate::net::client_api::pairing_v3::PairingV3ClientApi::new(
            paste_client.clone(),
        ));
        let (pairing_service, _, _) = service(id, Options::default(), transport);
        let mut sync = crate::routing::sync::test_support::fixture_with_pairing(
            id,
            secure_store.clone(),
            true,
            true,
            pairing_service.acceptance_window().clone(),
        );
        if !enable_tls {
            let mut app_info = sync.routing.app_info.clone();
            app_info.max_transport_version = None;
            sync.routing = Arc::new(crate::routing::sync::SyncRouting {
                app_info,
                network_interface_service: sync.routing.network_interface_service.clone(),
                secure_store: sync.routing.secure_store.clone(),
                sync_info_factory: sync.routing.sync_info_factory.clone(),
                sync_manager: sync.routing.sync_manager.clone(),
                control_challenge_store: Default::default(),
                enable_remote_show_pairing_code: sync.routing.enable_remote_show_pairing_code,
                config_manager: sync.routing.config_manager.clone(),
                acceptance_window: sync.routing.acceptance_window.clone(),
                show_pairing_code_tx: sync.routing.show_pairing_code_tx.clone(),
                qr_token_service: sync.routing.qr_token_service.clone(),
                qr_rate_limiter: sync.routing.qr_rate_limiter.clone(),
                version_coordinator: sync.routing.version_coordinator.clone(),
                pairing_v3_service: sync.routing.pairing_v3_service.clone(),
                nearby_devices: sync.routing.nearby_devices.clone(),
            });
        }
        let paths = Arc::new(UserDataPathProvider::new(temp_dir.path().to_path_buf()));
        let paste_dao = Arc::new(SqlPasteDao::new(
            sync.routing.app_info.clone(),
            db.clone(),
            paths.clone(),
        ));
        let pull = Arc::new(
            PullRouting::new(
                id.to_owned(),
                paste_dao.clone(),
                sync.routing.sync_manager.clone(),
                PasteSyncConfig::default(),
            )
            .with_encrypt_sync(enable_encrypt_sync),
        );
        let mut app_config = AppConfig::default();
        app_config.sync.enable_encrypt_sync = enable_encrypt_sync;
        let paste_runtime_dao = Arc::new(crosspaste_storage::sync::SqlSyncRuntimeInfoDao::new(db));
        let ws_sessions = Arc::new(WsSessionManager::default());
        let (paste_sync, _sync_rx) = PasteSyncService::new(
            id.to_owned(),
            paste_dao.clone(),
            paste_runtime_dao.clone(),
            paste_client,
            ws_sessions.clone(),
            &app_config,
        );
        let paste_sync = Arc::new(paste_sync);
        let paste = Arc::new(
            PasteRouting::new(
                id.to_owned(),
                sync.routing.sync_manager.clone(),
                paste_dao.clone(),
                8,
                Arc::new(PushSessionManager::new(
                    paste_dao.clone(),
                    paths,
                    secure_store.secure_key_pair().clone(),
                    &app_config,
                )),
            )
            .with_paste_sync(paste_sync.clone()),
        );
        let ws_connector = WsClientConnector::new(
            sync.routing.app_info.clone(),
            secure_store.clone(),
            ws_sessions.clone(),
        )
        .with_paste_sync(paste_sync.clone());

        let sync_manager = sync.routing.sync_manager.clone();
        sync_manager.start();

        let observed = Arc::new(Mutex::new(Vec::<ObservedRequest>::new()));
        let observed_layer = observed.clone();
        let router = server_module(
            pairing_service,
            secure_store.clone(),
            sync.routing,
            pull,
            paste,
            ws_connector,
        )
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            let observed = observed_layer.clone();
            async move {
                let is_tls = req
                    .extensions()
                    .get::<TransportContext>()
                    .is_some_and(TransportContext::is_tls);
                let has_secure_header = req.headers().contains_key(HEADER_SECURE);
                let path = req.uri().path().to_owned();
                observed.lock().unwrap().push(ObservedRequest {
                    path,
                    is_tls,
                    has_secure_header,
                });
                next.run(req).await
            }
        }));

        let server = if enable_tls {
            PasteServer::new(0, router, sync.port)
                .with_tls(secure_store.clone())
                .unwrap()
        } else {
            PasteServer::new(0, router, sync.port)
        };
        let port = server.start().await.unwrap();
        Self {
            id: id.to_owned(),
            server,
            secure_store,
            sync_manager,
            paste_dao,
            paste_runtime_dao,
            ws_sessions,
            paste_sync,
            observed,
            port,
            _temp_dir: temp_dir,
        }
    }

    async fn stop(&self) {
        self.ws_sessions.stop().await;
        self.server.stop().await;
        self.sync_manager.stop();
    }

    fn host_and_port(&self) -> HostAndPort {
        HostAndPort::new(LOOPBACK, self.port)
    }

    fn spki(&self) -> SpkiSha256 {
        *self.secure_store.tls_identity().spki_sha256()
    }

    async fn register_and_pair_with(&self, client: &Device, pin_tls: bool) {
        let client_id = client.id();
        let client_info = sample_sync_info(client_id);
        self.sync_manager.trust_sync_info(&client_info, None, None);
        self.paste_runtime_dao
            .insert_or_update_sync_info(&client_info, None)
            .unwrap();
        wait_until(|| self.sync_manager.get_sync_handler(client_id).is_some()).await;

        self.secure_store
            .save_crypt_public_key(
                client_id,
                &client
                    .secure_store
                    .secure_key_pair()
                    .crypt_public_key_bytes(),
            )
            .unwrap();
        client
            .secure_store
            .save_crypt_public_key(
                &self.id,
                &self.secure_store.secure_key_pair().crypt_public_key_bytes(),
            )
            .unwrap();

        if pin_tls {
            self.secure_store
                .save_peer_tls_pin(
                    client_id,
                    client.secure_store.tls_identity().spki_sha256(),
                    MAX_TRANSPORT_VERSION,
                )
                .unwrap();
            client
                .secure_store
                .save_peer_tls_pin(
                    &self.id,
                    self.secure_store.tls_identity().spki_sha256(),
                    MAX_TRANSPORT_VERSION,
                )
                .unwrap();
        }
    }
}

fn sample_sync_info(peer_id: &str) -> SyncInfo {
    SyncInfo {
        app_info: AppInfo {
            app_instance_id: peer_id.into(),
            app_version: "3.0.0".into(),
            app_revision: "Unknown".into(),
            user_name: "peer".into(),
            pairing_version: Some(3),
            max_transport_version: Some(MAX_TRANSPORT_VERSION),
            tls_cert_spki_sha256: None,
        },
        endpoint_info: EndpointInfo {
            device_id: format!("dev-{peer_id}"),
            device_name: format!("Device {peer_id}"),
            platform: Platform {
                name: Platform::MACOS.into(),
                arch: "aarch64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            host_info_list: vec![HostInfo {
                network_prefix_length: 8,
                host_address: LOOPBACK.into(),
                last_seen: 1,
            }],
            port: 13129,
        },
    }
}

fn sample_text_paste(sender_id: &str, text: &str) -> PasteData {
    let item = create::text(Vec::new(), text.into(), None);
    PasteData {
        id: 42,
        app_instance_id: sender_id.into(),
        hash: item.hash.clone(),
        size: item.size,
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(crosspaste_core::paste::PasteItem::Text(item)),
        ..PasteData::default()
    }
}

#[tokio::test]
async fn pinned_and_recording_verifiers_enforce_spki_and_record_fingerprint() {
    let srv = FullPeerServer::start(SERVER_A_ID, true, true).await;
    let client_identity = TlsIdentity::generate();
    let addr = SocketAddr::from(([127, 0, 0, 1], srv.port));

    // 1. RecordingSpkiServerVerifier connects over TLS 1.3 and captures the exact server SPKI.
    let (unpinned_cfg, recorder) = build_unpinned_client_config(Some(&client_identity)).unwrap();
    assert_eq!(recorder.observed_spki(), None);
    let tcp = TcpStream::connect(addr).await.unwrap();
    let _tls = TlsConnector::from(Arc::new(unpinned_cfg))
        .connect(tls_server_name(LOOPBACK), tcp)
        .await
        .unwrap();
    assert_eq!(recorder.observed_spki(), Some(srv.spki()));

    // 2. PinnedSpkiServerVerifier succeeds with the exact SPKI.
    let pinned_cfg = build_pinned_client_config(srv.spki(), &client_identity).unwrap();
    let tcp = TcpStream::connect(addr).await.unwrap();
    let _tls = TlsConnector::from(Arc::new(pinned_cfg))
        .connect(tls_server_name(LOOPBACK), tcp)
        .await
        .unwrap();

    // 3. PinnedSpkiServerVerifier rejects a mismatched SPKI immediately during TLS handshake.
    let wrong_spki = [0xAA; 32];
    let wrong_cfg = build_pinned_client_config(wrong_spki, &client_identity).unwrap();
    let tcp = TcpStream::connect(addr).await.unwrap();
    let err = TlsConnector::from(Arc::new(wrong_cfg))
        .connect(tls_server_name(LOOPBACK), tcp)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("SPKI")
            || err.kind() == std::io::ErrorKind::InvalidData
            || err.get_ref().is_some(),
        "expected SPKI pin failure, got {err:?}"
    );

    srv.stop().await;
}

#[tokio::test]
async fn v4_client_apis_use_pure_mtls_without_aes_cbc_or_secure_header() {
    let srv = FullPeerServer::start(SERVER_A_ID, true, true).await;
    let client = Device::new(CLIENT_ID);
    srv.register_and_pair_with(&client, true).await;
    client.know_as(
        SERVER_A_ID,
        srv.port,
        Vec::new(),
        crosspaste_storage::sync::sync_state::CONNECTED,
        Some(LOOPBACK),
    );

    let paste_client = Arc::new(PasteClient::new(
        CLIENT_ID.into(),
        client.secure_store.clone(),
    ));
    let sync_api = SyncClientApi::new(paste_client.clone());
    // Enable `encrypt_sync = true` on both pull & push APIs to verify TLS suppresses `secure: 1`.
    let pull_api = PullClientApi::new(paste_client.clone(), true);
    let push_api = PushClientApi::new(paste_client.clone(), true);
    let telnet = TelnetHelper::new(
        client.network_interface_service.clone(),
        paste_client.clone(),
        client.sync_info_factory.clone(),
    );
    let to = srv.host_and_port();

    // 1. TelnetHelper uses pinned mTLS directly.
    let telnet_res = telnet
        .telnet_for_peer(LOOPBACK, srv.port, Some(SERVER_A_ID), FAST_TIMEOUT)
        .await
        .unwrap();
    assert!(telnet_res.used_tls);
    assert_eq!(telnet_res.version_relation, VersionRelation::EqualTo);
    assert_eq!(
        telnet_res.peer_app_instance_id.as_deref(),
        Some(SERVER_A_ID)
    );
    assert!(!telnet.is_plaintext_cached(&to));

    // 2. Public dual-stack routes (`syncInfo`, `showPairingCode`) use TLS-First -> TLS.
    let info = sync_api.sync_info(&to).await.unwrap();
    assert_eq!(info.app_info.app_instance_id, SERVER_A_ID);
    sync_api.show_pairing_code(&to).await.unwrap();

    // 3. Paired control-plane (`heartbeat`, `heartbeat/syncInfo`, `verify_endpoint`, `notifyExit`).
    let hb = sync_api.heartbeat(None, SERVER_A_ID, &to).await.unwrap();
    assert_eq!(hb, Some(VersionRelation::EqualTo));
    let hb_info = sync_api
        .heartbeat(Some(&sample_sync_info(CLIENT_ID)), SERVER_A_ID, &to)
        .await
        .unwrap();
    assert_eq!(hb_info, Some(VersionRelation::EqualTo));
    let key = client
        .secure_store
        .get_message_processor(SERVER_A_ID)
        .unwrap();
    assert!(sync_api.verify_endpoint(SERVER_A_ID, &to, &key).await);

    // 4. Paired data-plane: `pull_paste_batch`, `push_icon`, `pull_icon`, `POST /sync/paste`,
    //    and file push (`prepare_push` -> `push_chunk` -> `complete_push`) + `pull_file_chunk`.
    let pulled = pull_api
        .pull_paste_batch(SERVER_A_ID, &to, None, 10)
        .await
        .unwrap();
    assert!(pulled.is_empty());

    let icon_bytes = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    push_api
        .push_icon("com.example.App", icon_bytes.clone(), SERVER_A_ID, &to)
        .await
        .unwrap();
    // Direct `PasteClient::post` with an `http://` URL + `Target { secure: true }` must still
    // automatically upgrade to pinned `https://` mTLS without `secure: 1`.
    let text_paste = sample_text_paste(CLIENT_ID, "hello over mTLS");
    let direct_resp = paste_client
        .post(
            &text_paste,
            Some(Target {
                app_instance_id: SERVER_A_ID,
                secure: true,
            }),
            &to.url("sync/paste"),
            DEFAULT_TIMEOUT,
        )
        .await
        .unwrap();
    assert_eq!(direct_resp.status, StatusCode::OK);
    assert!(direct_resp.url.starts_with("https://"));
    assert!(direct_resp.headers.get(HEADER_SECURE).is_none());

    // Pull a nonexistent file chunk over TLS (verifies `POST /pull/file` uses TLS without `secure: 1`).
    let _ = pull_api
        .pull_file_chunk(
            &PullFileRequest {
                id: 999_999,
                chunk_index: 0,
            },
            SERVER_A_ID,
            &to,
            4,
        )
        .await;

    // Control exit notice over mTLS.
    sync_api.notify_exit(SERVER_A_ID, &to).await.unwrap();

    // Every single request must have arrived over TLS with ZERO `secure: 1` headers.
    let observed = srv.observed.lock().unwrap().clone();
    assert!(
        observed.len() >= 10,
        "expected >=10 observed requests, got {}",
        observed.len()
    );
    for req in &observed {
        assert!(req.is_tls, "request {} must use TLS", req.path);
        assert!(
            !req.has_secure_header,
            "TLS request {} must not carry legacy `secure: 1` header",
            req.path
        );
    }

    srv.stop().await;
}

#[tokio::test]
async fn v4_client_falls_back_smoothly_to_legacy_v3_plaintext_with_aes_cbc() {
    let srv_v3 = FullPeerServer::start(SERVER_V3_ID, false, true).await;
    let client = Device::new(CLIENT_ID);
    srv_v3.register_and_pair_with(&client, false).await;

    let paste_client = Arc::new(PasteClient::new(
        CLIENT_ID.into(),
        client.secure_store.clone(),
    ));
    assert!(!paste_client.peer_uses_tls(SERVER_V3_ID));
    let sync_api = SyncClientApi::new(paste_client.clone());
    let pull_api = PullClientApi::new(paste_client.clone(), true);
    let telnet = TelnetHelper::new(
        client.network_interface_service.clone(),
        paste_client.clone(),
        client.sync_info_factory.clone(),
    );
    let to = srv_v3.host_and_port();

    // 1. First telnet uses TLS-First, fails TLS handshake in ms, falls back to plaintext & caches.
    let first = telnet
        .telnet_for_peer(LOOPBACK, srv_v3.port, Some(SERVER_V3_ID), FAST_TIMEOUT)
        .await
        .unwrap();
    assert!(!first.used_tls);
    assert_eq!(first.version_relation, VersionRelation::EqualTo);
    assert_eq!(first.peer_app_instance_id.as_deref(), Some(SERVER_V3_ID));
    assert!(telnet.is_plaintext_cached(&to));

    // 2. Second telnet reuses the plaintext cache directly.
    let second = telnet
        .telnet_for_peer(LOOPBACK, srv_v3.port, Some(SERVER_V3_ID), FAST_TIMEOUT)
        .await
        .unwrap();
    assert!(!second.used_tls);

    // 3. `syncInfo` TLS-First falls back to plaintext cleanly.
    let info = sync_api.sync_info(&to).await.unwrap();
    assert_eq!(info.app_info.app_instance_id, SERVER_V3_ID);

    // 4. Encrypted heartbeat & pull over legacy v3 plaintext still send `secure: 1`.
    let hb = sync_api
        .heartbeat(Some(&sample_sync_info(CLIENT_ID)), SERVER_V3_ID, &to)
        .await
        .unwrap();
    assert_eq!(hb, Some(VersionRelation::EqualTo));
    let batch = pull_api
        .pull_paste_batch(SERVER_V3_ID, &to, None, 10)
        .await
        .unwrap();
    assert!(batch.is_empty());

    let observed = srv_v3.observed.lock().unwrap().clone();
    assert!(observed.iter().all(|req| !req.is_tls));
    assert!(
        observed
            .iter()
            .any(|req| req.path == "/sync/heartbeat/syncInfo" && req.has_secure_header),
        "legacy v3 encrypted heartbeat must carry `secure: 1`"
    );
    assert!(
        observed
            .iter()
            .any(|req| req.path == "/pull/pasteBatch" && req.has_secure_header),
        "legacy v3 encrypted pull must carry `secure: 1`"
    );

    srv_v3.stop().await;
}

#[tokio::test]
async fn ghost_ip_certificate_mismatch_is_immediately_rejected_across_http_telnet_and_ws() {
    let real_server = FullPeerServer::start(SERVER_A_ID, true, true).await;
    let ghost_server = FullPeerServer::start(SERVER_B_ID, true, true).await;
    let client = Device::new(CLIENT_ID);
    // Client is paired & pinned to `real_server` (SERVER_A_ID).
    real_server.register_and_pair_with(&client, true).await;
    // Even if `ghost_server` somehow also trusts client's key, its TLS certificate SPKI differs!
    ghost_server.register_and_pair_with(&client, false).await;

    let paste_client = Arc::new(PasteClient::new(
        CLIENT_ID.into(),
        client.secure_store.clone(),
    ));
    let sync_api = SyncClientApi::new(paste_client.clone());
    let telnet = TelnetHelper::new(
        client.network_interface_service.clone(),
        paste_client.clone(),
        client.sync_info_factory.clone(),
    );
    let ws = WsClientConnector::new(
        client.app_info.clone(),
        client.secure_store.clone(),
        Arc::default(),
    );

    let ghost_addr = ghost_server.host_and_port();
    let real_addr = real_server.host_and_port();

    // 1. HTTP heartbeat aimed at SERVER_A_ID but hitting ghost_server's IP:port must fail at TLS.
    assert!(
        sync_api
            .heartbeat(None, SERVER_A_ID, &ghost_addr)
            .await
            .is_err()
    );

    // 2. Telnet for pinned SERVER_A_ID hitting ghost_server must fail with zero plaintext fallback.
    assert_eq!(
        telnet
            .telnet_for_peer(LOOPBACK, ghost_server.port, Some(SERVER_A_ID), FAST_TIMEOUT)
            .await,
        None
    );

    // 3. WebSocket verify_endpoint aimed at SERVER_A_ID hitting ghost_server must fail at TLS.
    let processor = client
        .secure_store
        .get_message_processor(SERVER_A_ID)
        .unwrap();
    assert!(
        ws.verify_endpoint(SERVER_A_ID, &ghost_addr, processor.clone())
            .await
            .is_none()
    );

    // Ghost server must never have received an HTTP/WS request past the TLS handshake.
    assert!(
        ghost_server.observed.lock().unwrap().is_empty(),
        "Ghost IP server must be rejected during TLS handshake before reaching any route"
    );

    // Meanwhile, dialing the real SERVER_A_ID endpoint succeeds over pinned mTLS.
    assert_eq!(
        sync_api
            .heartbeat(None, SERVER_A_ID, &real_addr)
            .await
            .unwrap(),
        Some(VersionRelation::EqualTo)
    );

    real_server.stop().await;
    ghost_server.stop().await;
}

#[tokio::test]
async fn ratcheted_peer_never_falls_back_to_plaintext_on_http_telnet_or_ws() {
    // Plaintext-only server impersonating SERVER_A_ID (active downgrade attack).
    let downgrade_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = downgrade_hits.clone();
    let plaintext_server = serve(Router::new().fallback(move || {
        let hits = hits_clone.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            let mut resp = (StatusCode::OK, VERSION.to_string()).into_response();
            resp.headers_mut().insert(
                HEADER_APP_INSTANCE_ID,
                HeaderValue::from_static(SERVER_A_ID),
            );
            resp
        }
    }))
    .await;

    let client = Device::new(CLIENT_ID);
    let peer_keys = SecureKeyPair::generate();
    let peer_tls = TlsIdentity::generate();
    client
        .secure_store
        .save_crypt_public_key(SERVER_A_ID, &peer_keys.crypt_public_key_bytes())
        .unwrap();
    client
        .secure_store
        .save_peer_tls_pin(SERVER_A_ID, peer_tls.spki_sha256(), MAX_TRANSPORT_VERSION)
        .unwrap();

    let paste_client = Arc::new(PasteClient::new(
        CLIENT_ID.into(),
        client.secure_store.clone(),
    ));
    let sync_api = SyncClientApi::new(paste_client.clone());
    let telnet = TelnetHelper::new(
        client.network_interface_service.clone(),
        paste_client.clone(),
        client.sync_info_factory.clone(),
    );
    let ws = WsClientConnector::new(
        client.app_info.clone(),
        client.secure_store.clone(),
        Arc::default(),
    );
    let downgrade_addr = HostAndPort::new(LOOPBACK, plaintext_server.port);

    // 1. Pinned telnet for SERVER_A_ID must fail and never send plaintext HTTP.
    assert_eq!(
        telnet
            .telnet_for_peer(
                LOOPBACK,
                plaintext_server.port,
                Some(SERVER_A_ID),
                FAST_TIMEOUT
            )
            .await,
        None
    );
    // 2. Heartbeat for SERVER_A_ID must fail and never send plaintext HTTP.
    assert!(
        sync_api
            .heartbeat(None, SERVER_A_ID, &downgrade_addr)
            .await
            .is_err()
    );
    // 3. WS verify_endpoint for SERVER_A_ID must fail and never dial `ws://`.
    let processor = client
        .secure_store
        .get_message_processor(SERVER_A_ID)
        .unwrap();
    assert!(
        ws.verify_endpoint(SERVER_A_ID, &downgrade_addr, processor)
            .await
            .is_none()
    );
    assert_eq!(
        downgrade_hits.load(Ordering::SeqCst),
        0,
        "ratcheted peer must never receive a plaintext HTTP/WS request"
    );

    // 4. Even an unhinted `telnet()` (no expected_app_instance_id) must reject a plaintext
    //    response whose `appInstanceId` belongs to a locally ratcheted peer!
    assert_eq!(
        telnet
            .telnet(LOOPBACK, plaintext_server.port, FAST_TIMEOUT)
            .await,
        None
    );
    assert!(
        !telnet.is_plaintext_cached(&downgrade_addr),
        "rejected ratcheted plaintext endpoint must not be cached"
    );

    // 5. Corrupt state: a peer with `min_transport_version >= 4` and NULL `pinnedSpkiSha256`
    //    must fail closed on both HTTP and WS, never falling back to plaintext.
    let corrupt_db = Arc::new(Database::open_in_memory().unwrap());
    let corrupt_dao = Arc::new(SqlSecureDao::new(corrupt_db.clone()));
    let corrupt_store = Arc::new(SecureStore::new(
        Arc::new(SecureKeyPair::generate()),
        corrupt_dao,
    ));
    corrupt_store
        .save_crypt_public_key(SERVER_A_ID, &peer_keys.crypt_public_key_bytes())
        .unwrap();
    corrupt_db
        .connection()
        .execute(
            "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt) VALUES (?1, NULL, ?2, 1)",
            rusqlite_params(SERVER_A_ID, MAX_TRANSPORT_VERSION),
        )
        .unwrap();
    let corrupt_client = Arc::new(PasteClient::new(CLIENT_ID.into(), corrupt_store.clone()));
    assert!(corrupt_client.peer_uses_tls(SERVER_A_ID));
    let corrupt_sync_api = SyncClientApi::new(corrupt_client);
    let hits_before = downgrade_hits.load(Ordering::SeqCst);
    assert!(
        corrupt_sync_api
            .heartbeat(None, SERVER_A_ID, &downgrade_addr)
            .await
            .is_err()
    );
    let corrupt_ws = WsClientConnector::new(
        client.app_info.clone(),
        corrupt_store.clone(),
        Arc::default(),
    );
    let corrupt_processor = corrupt_store.get_message_processor(SERVER_A_ID).unwrap();
    assert!(
        corrupt_ws
            .verify_endpoint(SERVER_A_ID, &downgrade_addr, corrupt_processor)
            .await
            .is_none()
    );
    assert_eq!(
        downgrade_hits.load(Ordering::SeqCst),
        hits_before,
        "ratcheted peer missing SPKI pin must fail closed without touching plaintext"
    );
}

fn rusqlite_params(peer: &str, min_version: i32) -> [String; 2] {
    [peer.to_owned(), min_version.to_string()]
}

#[tokio::test]
async fn per_peer_tls_pool_isolates_peers_and_evicts_on_repin_and_unpair() {
    let srv_a = FullPeerServer::start(SERVER_A_ID, true, true).await;
    let srv_b = FullPeerServer::start(SERVER_B_ID, true, true).await;
    let client = Device::new(CLIENT_ID);
    srv_a.register_and_pair_with(&client, true).await;
    srv_b.register_and_pair_with(&client, true).await;

    let paste_client = Arc::new(PasteClient::new(
        CLIENT_ID.into(),
        client.secure_store.clone(),
    ));
    let sync_api = SyncClientApi::new(paste_client.clone());
    assert_eq!(paste_client.peer_tls_pool_len(), 0);

    // Calling both peers populates two isolated `(peer_id, spki)` pool entries.
    assert_eq!(
        sync_api
            .heartbeat(None, SERVER_A_ID, &srv_a.host_and_port())
            .await
            .unwrap(),
        Some(VersionRelation::EqualTo)
    );
    assert_eq!(
        sync_api
            .heartbeat(None, SERVER_B_ID, &srv_b.host_and_port())
            .await
            .unwrap(),
        Some(VersionRelation::EqualTo)
    );
    assert_eq!(paste_client.peer_tls_pool_len(), 2);

    // Unpairing SERVER_A bumps `transport_revision`; next TLS call to SERVER_B evicts SERVER_A
    // while retaining SERVER_B's healthy pool entry.
    client
        .secure_store
        .delete_crypt_public_key(SERVER_A_ID)
        .unwrap();
    // A targeted HTTPS request for a now-unpinned peer must fail closed rather than falling back
    // to unpinned TLS.
    let unpinned_https_err = paste_client
        .get(
            Some(Target {
                app_instance_id: SERVER_A_ID,
                secure: false,
            }),
            &srv_a.host_and_port().https_url("sync/heartbeat"),
            DEFAULT_TIMEOUT,
        )
        .await
        .unwrap_err();
    assert_eq!(
        unpinned_https_err.error_code(),
        Some(crosspaste_core::exception::StandardErrorCode::UNTRUSTED_IDENTITY.code())
    );
    assert_eq!(
        sync_api
            .heartbeat(None, SERVER_B_ID, &srv_b.host_and_port())
            .await
            .unwrap(),
        Some(VersionRelation::EqualTo)
    );
    assert_eq!(paste_client.peer_tls_pool_len(), 1);

    // Re-pinning SERVER_B to a different SPKI bumps `transport_revision` and causes handshake
    // rejection against srv_b's old certificate.
    let rotated = TlsIdentity::generate();
    client
        .secure_store
        .save_peer_tls_pin(SERVER_B_ID, rotated.spki_sha256(), MAX_TRANSPORT_VERSION)
        .unwrap();
    assert!(
        sync_api
            .heartbeat(None, SERVER_B_ID, &srv_b.host_and_port())
            .await
            .is_err()
    );
    assert_eq!(paste_client.peer_tls_pool_len(), 1);

    srv_a.stop().await;
    srv_b.stop().await;
}

#[tokio::test]
async fn v4_wss_mtls_bidirectional_delivery_disables_frame_encryption() {
    let srv = FullPeerServer::start(SERVER_A_ID, true, true).await;
    let client = Device::new(CLIENT_ID);
    srv.register_and_pair_with(&client, true).await;
    client.know_as(
        SERVER_A_ID,
        srv.port,
        Vec::new(),
        crosspaste_storage::sync::sync_state::CONNECTED,
        Some(LOOPBACK),
    );

    let client_temp = tempfile::tempdir().unwrap();
    let client_paths = Arc::new(UserDataPathProvider::new(client_temp.path().to_path_buf()));
    let client_paste_dao = Arc::new(SqlPasteDao::new(
        client.app_info.clone(),
        client.database.clone(),
        client_paths,
    ));
    let client_sessions = Arc::new(WsSessionManager::default());
    let client_http = Arc::new(PasteClient::new(
        CLIENT_ID.into(),
        client.secure_store.clone(),
    ));
    let (client_paste_sync, _rx) = PasteSyncService::new(
        CLIENT_ID.into(),
        client_paste_dao.clone(),
        client.dao.clone(),
        client_http,
        client_sessions.clone(),
        &{
            let mut cfg = AppConfig::default();
            cfg.sync.enable_encrypt_sync = true;
            cfg
        },
    );
    let client_paste_sync = Arc::new(client_paste_sync);
    let client_ws = WsClientConnector::new(
        client.app_info.clone(),
        client.secure_store.clone(),
        client_sessions.clone(),
    )
    .with_paste_sync(client_paste_sync);

    // Outbound `wss://` mTLS connect from Client -> Server.
    client_ws.connect_now(SERVER_A_ID, srv.host_and_port());
    wait_until(|| client_sessions.is_connected(SERVER_A_ID)).await;
    wait_until(|| srv.ws_sessions.is_connected(CLIENT_ID)).await;

    assert_eq!(client_sessions.is_session_tls(SERVER_A_ID), Some(true));
    assert_eq!(srv.ws_sessions.is_session_tls(CLIENT_ID), Some(true));

    // Send pastes in BOTH directions with `encrypt = true`; both must succeed over `wss://`.
    let from_client = sample_text_paste(CLIENT_ID, "from client over wss");
    client_sessions
        .send_paste(SERVER_A_ID, &from_client, Vec::new(), true, false)
        .await
        .unwrap();
    assert_eq!(
        srv.paste_dao
            .get_latest_loaded_paste_data()
            .unwrap()
            .map(|p| p.hash),
        Some(from_client.hash)
    );

    let from_server = sample_text_paste(SERVER_A_ID, "from server over wss");
    srv.ws_sessions
        .send_paste(CLIENT_ID, &from_server, Vec::new(), true, false)
        .await
        .unwrap();
    assert_eq!(
        client_paste_dao
            .get_latest_loaded_paste_data()
            .unwrap()
            .map(|p| p.hash),
        Some(from_server.hash)
    );

    // Directly verify on the wire that an outbound `PASTE_PUSH` over a TLS session sets
    // `header.encrypted == false` even when caller passes `encrypt = true`.
    let _ = srv.paste_sync.is_auto_sync_enabled();
    let probe_server_ws = srv.ws_sessions.clone();
    client_sessions.stop().await;
    wait_until(|| !probe_server_ws.is_connected(CLIENT_ID)).await;

    // Dial raw `wss://` as CLIENT_ID, complete handshake, then have `srv.ws_sessions` send a paste
    // with `encrypt = true` and inspect the received `WsEnvelopeHeader`.
    let tls_cfg =
        build_pinned_client_config(srv.spki(), client.secure_store.tls_identity()).unwrap();
    let tcp = TcpStream::connect((LOOPBACK, srv.port)).await.unwrap();
    let tls_stream = TlsConnector::from(Arc::new(tls_cfg))
        .connect(tls_server_name(LOOPBACK), tcp)
        .await
        .unwrap();
    let ws_url = format!(
        "wss://{LOOPBACK}:{}/ws/sync?appInstanceId={CLIENT_ID}&targetAppInstanceId={SERVER_A_ID}&authVersion=1",
        srv.port
    );
    let (mut raw_ws, _) = tokio_tungstenite::client_async(&ws_url, tls_stream)
        .await
        .unwrap();

    // Perform the standard auth handshake using the helper functions on a raw tungstenite socket.
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as Wire;
    let processor = client
        .secure_store
        .get_message_processor(SERVER_A_ID)
        .unwrap();
    // 1. Read auth_challenge header + payload.
    let Wire::Text(hdr_text) = raw_ws.next().await.unwrap().unwrap() else {
        panic!("expected auth_challenge header");
    };
    let hdr: WsEnvelopeHeader = serde_json::from_str(&hdr_text).unwrap();
    assert_eq!(hdr.kind, message_type::AUTH_CHALLENGE);
    let Wire::Binary(challenge_bytes) = raw_ws.next().await.unwrap().unwrap() else {
        panic!("expected auth_challenge payload");
    };
    let challenge: crosspaste_core::net::ws::WsAuthChallenge =
        serde_json::from_slice(&challenge_bytes).unwrap();
    // 2. Send auth_proof using the canonical handshake payload.
    let input = crosspaste_crypto::pairing::CanonicalWriter::new("crosspaste-ws-handshake-v1")
        .string(1, "client-proof")
        .string(2, CLIENT_ID)
        .string(3, SERVER_A_ID)
        .string(4, &challenge.session_id)
        .bytes(5, &challenge.nonce)
        .build();
    let proof = crosspaste_core::net::ws::WsAuthProof {
        authentication_code: processor.authentication_code(&input).to_vec(),
        pairing_version: Some(3),
        capabilities: vec![
            crosspaste_core::net::ws::capability::HEARTBEAT_ACK.into(),
            crosspaste_core::net::ws::capability::PASTE_PUSH_ACK.into(),
        ],
    };
    let proof_bytes = serde_json::to_vec(&proof).unwrap();
    let mut proof_hdr = WsEnvelopeHeader::new(message_type::AUTH_PROOF);
    proof_hdr.has_payload = true;
    raw_ws
        .send(Wire::Text(
            serde_json::to_string(&proof_hdr).unwrap().into(),
        ))
        .await
        .unwrap();
    raw_ws.send(Wire::Binary(proof_bytes.into())).await.unwrap();
    // 3. Read auth_ack header + payload.
    let _ = raw_ws.next().await.unwrap().unwrap();
    let _ = raw_ws.next().await.unwrap().unwrap();
    wait_until(|| srv.ws_sessions.is_connected(CLIENT_ID)).await;

    // 4. Server pushes a paste with `encrypt = true`; assert wire header has `encrypted == false`
    //    and wire payload is valid plaintext JSON!
    let wire_paste = sample_text_paste(SERVER_A_ID, "wire plaintext check");
    let expected_hash = wire_paste.hash.clone();
    let send_task = tokio::spawn({
        let sessions = srv.ws_sessions.clone();
        async move {
            let _ = sessions
                .send_paste(CLIENT_ID, &wire_paste, Vec::new(), true, false)
                .await;
        }
    });
    let Wire::Text(push_hdr_text) = raw_ws.next().await.unwrap().unwrap() else {
        panic!("expected PASTE_PUSH header");
    };
    let push_hdr: WsEnvelopeHeader = serde_json::from_str(&push_hdr_text).unwrap();
    assert_eq!(push_hdr.kind, message_type::PASTE_PUSH);
    assert!(
        !push_hdr.encrypted,
        "PASTE_PUSH over wss:// must always set header.encrypted = false"
    );
    let Wire::Binary(push_payload) = raw_ws.next().await.unwrap().unwrap() else {
        panic!("expected PASTE_PUSH payload");
    };
    let decoded: PasteData = serde_json::from_slice(&push_payload)
        .expect("PASTE_PUSH payload over wss:// must be unencrypted JSON (no AES-CBC)");
    assert_eq!(decoded.hash, expected_hash);

    send_task.abort();
    drop(raw_ws);
    srv.stop().await;
}

#[tokio::test]
async fn telnet_parses_max_transport_version_and_evicts_plaintext_cache_on_upgrade() {
    let advertise_v4 = Arc::new(AtomicBool::new(false));
    let advertise_flag = advertise_v4.clone();
    let peer = serve(Router::new().route(
        "/sync/telnet",
        get(move || {
            let flag = advertise_flag.clone();
            async move {
                let mut resp = (StatusCode::OK, VERSION.to_string()).into_response();
                resp.headers_mut()
                    .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static("peer-up"));
                if flag.load(Ordering::SeqCst) {
                    resp.headers_mut()
                        .insert(HEADER_MAX_TRANSPORT_VERSION, HeaderValue::from_static("4"));
                }
                resp
            }
        }),
    ))
    .await;

    let desktop = Device::new("desktop");
    let telnet = TelnetHelper::new(
        desktop.network_interface_service.clone(),
        Arc::new(PasteClient::new(
            desktop.id().to_owned(),
            desktop.secure_store.clone(),
        )),
        desktop.sync_info_factory.clone(),
    );
    let ep = HostAndPort::new(LOOPBACK, peer.port);

    // Phase A: peer behaves as pure v3 -> TLS-First falls back to plaintext & caches endpoint.
    let res1 = telnet
        .telnet(LOOPBACK, peer.port, FAST_TIMEOUT)
        .await
        .unwrap();
    assert!(!res1.used_tls);
    assert_eq!(res1.max_transport_version, None);
    assert!(telnet.is_plaintext_cached(&ep));

    // Phase B: peer now advertises `X-CrossPaste-Max-Transport-Version: 4` -> parsed & cache evicted!
    advertise_v4.store(true, Ordering::SeqCst);
    let res2 = telnet
        .telnet(LOOPBACK, peer.port, FAST_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(res2.max_transport_version, Some(MAX_TRANSPORT_VERSION));
    assert!(
        !telnet.is_plaintext_cached(&ep),
        "endpoint advertising v4 capability must be evicted from plaintext cache"
    );
}

#[tokio::test]
async fn telnet_plaintext_cache_does_not_extend_ttl_on_hit_and_reprobes_tls_after_expiry() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    let server_identity = TlsIdentity::generate();
    let tls_acceptor =
        TlsAcceptor::from(crate::net::tls::build_server_config(&server_identity).unwrap());
    let accept_tls = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accept_flag = accept_tls.clone();
    let server_task = tokio::spawn(async move {
        let ok_response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n{HEADER_APP_INSTANCE_ID}: peer-ttl\r\nConnection: close\r\n\r\n{VERSION}"
        );
        while let Ok((mut stream, _)) = listener.accept().await {
            let acceptor = tls_acceptor.clone();
            let tls_enabled = accept_flag.load(Ordering::SeqCst);
            let resp = ok_response.clone();
            tokio::spawn(async move {
                let mut peek_buf = [0u8; 3];
                let Ok(n) = stream.peek(&mut peek_buf).await else {
                    return;
                };
                let is_tls_client_hello = n >= 2 && peek_buf[0] == 0x16 && peek_buf[1] == 0x03;
                if is_tls_client_hello {
                    if !tls_enabled {
                        let _ = stream
                            .write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    if let Ok(mut tls_stream) = acceptor.accept(stream).await {
                        let mut req_buf = [0u8; 1024];
                        let _ = tls_stream.read(&mut req_buf).await;
                        let _ = tls_stream.write_all(resp.as_bytes()).await;
                        let _ = tls_stream.shutdown().await;
                    }
                } else {
                    let mut req_buf = [0u8; 1024];
                    let _ = stream.read(&mut req_buf).await;
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });
        }
    });

    let desktop = Device::new("desktop");
    let telnet = TelnetHelper::new(
        desktop.network_interface_service.clone(),
        Arc::new(PasteClient::new(
            desktop.id().to_owned(),
            desktop.secure_store.clone(),
        )),
        desktop.sync_info_factory.clone(),
    );
    let ep = HostAndPort::new(LOOPBACK, port);

    // t = 0s: peer only accepts plaintext -> TLS-First falls back to HTTP and caches for 60s.
    let first = telnet.telnet(LOOPBACK, port, FAST_TIMEOUT).await.unwrap();
    assert!(!first.used_tls);
    assert!(telnet.is_plaintext_cached(&ep));

    // t = 35s: peer upgrades in place to dual-stack (no capability header yet). Poll hits cache
    // and succeeds over HTTP, but MUST NOT slide/extend the original 60s TTL.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(35)).await;
    tokio::time::resume();
    accept_tls.store(true, Ordering::SeqCst);
    let second = telnet.telnet(LOOPBACK, port, FAST_TIMEOUT).await.unwrap();
    assert!(!second.used_tls);
    assert!(telnet.is_plaintext_cached(&ep));

    // t = 61s (26s after the cache hit, >60s after initial fallback): cache must have expired
    // so the probe retries TLS-First and discovers TLS immediately.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(26)).await;
    tokio::time::resume();
    let third = telnet.telnet(LOOPBACK, port, FAST_TIMEOUT).await.unwrap();
    assert!(
        third.used_tls,
        "continuous polling must not slide plaintext cache TTL; probe after 60s must re-probe TLS"
    );
    assert!(!telnet.is_plaintext_cached(&ep));

    server_task.abort();
}

#[tokio::test]
async fn tls_first_does_not_fallback_to_http_after_tls_handshake_succeeds() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    let server_identity = TlsIdentity::generate();
    let tls_acceptor =
        TlsAcceptor::from(crate::net::tls::build_server_config(&server_identity).unwrap());
    let tls_requests = Arc::new(AtomicUsize::new(0));
    let plaintext_requests = Arc::new(AtomicUsize::new(0));

    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let tls_hits = tls_requests.clone();
    let plain_hits = plaintext_requests.clone();
    let server_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let acceptor = tls_acceptor.clone();
            let tls_hits = tls_hits.clone();
            let plain_hits = plain_hits.clone();
            tokio::spawn(async move {
                let mut peek_buf = [0u8; 3];
                let Ok(n) = stream.peek(&mut peek_buf).await else {
                    return;
                };
                let is_tls = n >= 2 && peek_buf[0] == 0x16 && peek_buf[1] == 0x03;
                if is_tls {
                    if let Ok(mut tls_stream) = acceptor.accept(stream).await {
                        // Read the decrypted HTTP request, then drop the connection before writing
                        // any response headers to simulate a post-handshake server failure.
                        let mut req_buf = [0u8; 1024];
                        if tls_stream.read(&mut req_buf).await.unwrap_or(0) > 0 {
                            tls_hits.fetch_add(1, Ordering::SeqCst);
                        }
                        drop(tls_stream);
                    }
                } else {
                    plain_hits.fetch_add(1, Ordering::SeqCst);
                    let mut req_buf = [0u8; 1024];
                    let _ = stream.read(&mut req_buf).await;
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n3",
                        )
                        .await;
                }
            });
        }
    });

    let desktop = Device::new("desktop");
    let paste_client = Arc::new(PasteClient::new(
        desktop.id().to_owned(),
        desktop.secure_store.clone(),
    ));
    let sync_api = SyncClientApi::new(paste_client.clone());
    let telnet = TelnetHelper::new(
        desktop.network_interface_service.clone(),
        paste_client,
        desktop.sync_info_factory.clone(),
    );
    let addr = HostAndPort::new(LOOPBACK, port);

    // 1. `showPairingCode` must NOT replay over plaintext HTTP after TLS handshake succeeded and
    //    delivered the HTTPS request.
    assert!(sync_api.show_pairing_code(&addr).await.is_err());
    assert_eq!(tls_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        plaintext_requests.load(Ordering::SeqCst),
        0,
        "post-handshake TLS failure must not fall back to plaintext HTTP"
    );

    // 2. `TelnetHelper::telnet` must also treat post-handshake TLS drop as terminal (no HTTP fallback).
    assert_eq!(telnet.telnet(LOOPBACK, port, FAST_TIMEOUT).await, None);
    assert_eq!(tls_requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        plaintext_requests.load(Ordering::SeqCst),
        0,
        "post-handshake TLS drop on /sync/telnet must not fall back to plaintext HTTP"
    );
    assert!(!telnet.is_plaintext_cached(&addr));

    server_task.abort();
}

#[tokio::test]
async fn tls_first_falls_back_when_plaintext_server_buffers_tls_client_hello() {
    use crosspaste_core::dto::pairing_v3::{PairingIntentV3, PairingOfferV3};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::net::client_api::pairing_v3::{PairingV3ClientApi, PairingV3Transport};

    const HARMONY_ID: &str = "harmony-v3-buffering-peer";
    let sample_offer = PairingOfferV3 {
        protocol_version: 3,
        selected_ciphersuite: "SPAKE2-P256-SHA256-HKDF-HMAC".to_owned(),
        session_id: vec![2; 16],
        request_hash: vec![1; 32],
        token_generation: 1,
        pin_expires_at: 1_800_000_000_000,
        initiator_app_instance_id: "desktop".to_owned(),
        acceptor_app_instance_id: HARMONY_ID.to_owned(),
        acceptor_sign_public_key: vec![3; 32],
        acceptor_crypt_public_key: vec![4; 32],
        acceptor_nonce: vec![5; 32],
        acceptor_pake_share: vec![6; 65],
        signature: vec![7; 64],
        acceptor_tls_spki_sha256: None,
    };
    let offer_json = serde_json::to_string(&sample_offer).unwrap();

    // Emulate HarmonyOS 2.3.0's ArkTS plaintext HttpServer: binary TLS ClientHello bytes contain
    // no `\r\n\r\n`, so the server buffers them silently without sending HTTP 400 or closing the
    // socket, while answering plaintext HTTP requests immediately with 200 OK.
    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let stalled_tls_hits = Arc::new(AtomicUsize::new(0));
    let stalled_hits_clone = stalled_tls_hits.clone();
    let offer_json_clone = offer_json.clone();
    let server_task = tokio::spawn(async move {
        let telnet_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n{HEADER_APP_INSTANCE_ID}: {HARMONY_ID}\r\nConnection: close\r\n\r\n{VERSION}"
        );
        let ok_empty = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let intent_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            offer_json_clone.len(),
            offer_json_clone
        );
        while let Ok((mut stream, _)) = listener.accept().await {
            let stalled_hits = stalled_hits_clone.clone();
            let telnet_resp = telnet_resp.clone();
            let intent_resp = intent_resp.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n >= 2 && buf[0] == 0x16 && buf[1] == 0x03 {
                    stalled_hits.fetch_add(1, Ordering::SeqCst);
                    // Buffer silently until the client closes the connection.
                    while matches!(stream.read(&mut buf).await, Ok(k) if k > 0) {}
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.starts_with("GET /sync/telnet ") {
                    telnet_resp.as_str()
                } else if req.starts_with("GET /sync/showPairingCode ") {
                    ok_empty
                } else if req.starts_with("POST /sync/pairing/v3/intent ") {
                    intent_resp.as_str()
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let desktop = Device::new("desktop");
    let paste_client = Arc::new(PasteClient::new(
        desktop.id().to_owned(),
        desktop.secure_store.clone(),
    ));
    let sync_api = SyncClientApi::new(paste_client.clone());
    let pairing_api = PairingV3ClientApi::new(paste_client.clone());
    let telnet = TelnetHelper::new(
        desktop.network_interface_service.clone(),
        paste_client.clone(),
        desktop.sync_info_factory.clone(),
    );
    let addr = HostAndPort::new(LOOPBACK, port);

    // 1. `/sync/telnet` with FAST_TIMEOUT (500ms) must time out the stalled TLS probe quickly
    //    (250ms), fall back to plaintext HTTP within the same 500ms budget, and cache plaintext.
    let res = telnet
        .telnet_for_peer(LOOPBACK, port, Some(HARMONY_ID), FAST_TIMEOUT)
        .await
        .expect("telnet must fall back to plaintext HTTP when peer buffers TLS ClientHello");
    assert!(!res.used_tls);
    assert_eq!(res.peer_app_instance_id.as_deref(), Some(HARMONY_ID));
    assert!(telnet.is_plaintext_cached(&addr));

    // 2. `/sync/showPairingCode` (`get_tls_first`) must also fall back to plaintext HTTP.
    sync_api
        .show_pairing_code(&addr)
        .await
        .expect("show_pairing_code must fall back to plaintext HTTP on stalled TLS ClientHello");

    // 3. `/sync/pairing/v3/intent` (`post_recording_mtls`) must fall back to plaintext HTTP for an
    //    unratcheted v3 peer and return `observed_server_spki = None`.
    let intent = PairingIntentV3 {
        protocol_version: 3,
        request_id: vec![1; 16],
        initiator_app_instance_id: desktop.id().to_owned(),
        target_app_instance_id: HARMONY_ID.to_owned(),
        initiator_display_name: "Desktop".to_owned(),
        initiator_sign_public_key: vec![8; 32],
        initiator_crypt_public_key: vec![9; 32],
        initiator_nonce: vec![10; 32],
        supported_ciphersuites: vec!["SPAKE2-P256-SHA256-HKDF-HMAC".to_owned()],
        signature: vec![11; 64],
        initiator_tls_spki_sha256: None,
    };
    let intent_resp = pairing_api
        .send_intent_with_tls(&intent, &addr, None)
        .await
        .expect("Pairing v3 intent must fall back to plaintext HTTP on stalled TLS ClientHello");
    assert!(intent_resp.observed_server_spki.is_none());
    assert_eq!(intent_resp.offer.acceptor_app_instance_id, HARMONY_ID);
    assert!(
        stalled_tls_hits.load(Ordering::SeqCst) >= 3,
        "all three probes must have attempted TLS-First before falling back"
    );

    // 4. Ratcheted v4 peers MUST still refuse plaintext fallback even when ClientHello stalls.
    let dummy_identity = TlsIdentity::generate();
    desktop
        .secure_store
        .save_peer_tls_pin(
            HARMONY_ID,
            dummy_identity.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    let ratcheted_err = pairing_api.send_intent_with_tls(&intent, &addr, None).await;
    assert!(
        ratcheted_err.is_err(),
        "ratcheted v4 peer must refuse plaintext fallback even on stalled TLS ClientHello"
    );

    server_task.abort();
}

#[tokio::test]
async fn tls_first_does_not_fallback_on_post_handshake_response_timeout() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    let server_identity = TlsIdentity::generate();
    let tls_acceptor =
        TlsAcceptor::from(crate::net::tls::build_server_config(&server_identity).unwrap());
    let tls_requests = Arc::new(AtomicUsize::new(0));
    let plaintext_requests = Arc::new(AtomicUsize::new(0));

    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let tls_hits = tls_requests.clone();
    let plain_hits = plaintext_requests.clone();
    let server_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let acceptor = tls_acceptor.clone();
            let tls_hits = tls_hits.clone();
            let plain_hits = plain_hits.clone();
            tokio::spawn(async move {
                let mut peek_buf = [0u8; 3];
                let Ok(n) = stream.peek(&mut peek_buf).await else {
                    return;
                };
                let is_tls = n >= 2 && peek_buf[0] == 0x16 && peek_buf[1] == 0x03;
                if is_tls {
                    if let Ok(mut tls_stream) = acceptor.accept(stream).await {
                        let mut req_buf = [0u8; 1024];
                        if tls_stream.read(&mut req_buf).await.unwrap_or(0) > 0 {
                            tls_hits.fetch_add(1, Ordering::SeqCst);
                        }
                        // Hold open past the client's request timeout without answering.
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    }
                } else {
                    plain_hits.fetch_add(1, Ordering::SeqCst);
                    let mut req_buf = [0u8; 1024];
                    let _ = stream.read(&mut req_buf).await;
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n3",
                        )
                        .await;
                }
            });
        }
    });

    let desktop = Device::new("desktop");
    let paste_client = Arc::new(PasteClient::new(
        desktop.id().to_owned(),
        desktop.secure_store.clone(),
    ));
    let telnet = TelnetHelper::new(
        desktop.network_interface_service.clone(),
        paste_client,
        desktop.sync_info_factory.clone(),
    );
    let addr = HostAndPort::new(LOOPBACK, port);

    assert_eq!(telnet.telnet(LOOPBACK, port, FAST_TIMEOUT).await, None);
    assert_eq!(tls_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        plaintext_requests.load(Ordering::SeqCst),
        0,
        "post-handshake response timeout must never fall back to plaintext HTTP"
    );
    assert!(!telnet.is_plaintext_cached(&addr));

    server_task.abort();
}

#[tokio::test]
async fn slow_dns_resolution_does_not_skip_tls_or_trigger_plaintext_fallback() {
    use std::net::SocketAddr;

    use crosspaste_core::dto::pairing_v3::{PairingIntentV3, PairingOfferV3};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use crate::net::client_api::pairing_v3::{PairingV3ClientApi, PairingV3Transport};
    use crate::net::telnet_helper::SLOW_TIMEOUT;

    const PEER_ID: &str = "slow-dns-v4-peer";
    let server_identity = TlsIdentity::generate();
    let expected_spki = *server_identity.spki_sha256();
    let tls_acceptor =
        TlsAcceptor::from(crate::net::tls::build_server_config(&server_identity).unwrap());
    let sample_offer = PairingOfferV3 {
        protocol_version: 3,
        selected_ciphersuite: "SPAKE2-P256-SHA256-HKDF-HMAC".to_owned(),
        session_id: vec![2; 16],
        request_hash: vec![1; 32],
        token_generation: 1,
        pin_expires_at: 1_800_000_000_000,
        initiator_app_instance_id: "desktop".to_owned(),
        acceptor_app_instance_id: PEER_ID.to_owned(),
        acceptor_sign_public_key: vec![3; 32],
        acceptor_crypt_public_key: vec![4; 32],
        acceptor_nonce: vec![5; 32],
        acceptor_pake_share: vec![6; 65],
        signature: vec![7; 64],
        acceptor_tls_spki_sha256: Some(expected_spki.as_slice().to_vec()),
    };
    let offer_json = serde_json::to_string(&sample_offer).unwrap();

    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let tls_hits = Arc::new(AtomicUsize::new(0));
    let plain_hits = Arc::new(AtomicUsize::new(0));
    let tls_hits_clone = tls_hits.clone();
    let plain_hits_clone = plain_hits.clone();
    let server_task = tokio::spawn(async move {
        let telnet_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n{HEADER_APP_INSTANCE_ID}: {PEER_ID}\r\n{HEADER_MAX_TRANSPORT_VERSION}: {MAX_TRANSPORT_VERSION}\r\nConnection: close\r\n\r\n{VERSION}"
        );
        let ok_empty = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let intent_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            offer_json.len(),
            offer_json
        );
        while let Ok((mut stream, _)) = listener.accept().await {
            let acceptor = tls_acceptor.clone();
            let tls_hits = tls_hits_clone.clone();
            let plain_hits = plain_hits_clone.clone();
            let telnet_resp = telnet_resp.clone();
            let intent_resp = intent_resp.clone();
            tokio::spawn(async move {
                let mut peek_buf = [0u8; 3];
                let Ok(n) = stream.peek(&mut peek_buf).await else {
                    return;
                };
                if n >= 2 && peek_buf[0] == 0x16 && peek_buf[1] == 0x03 {
                    if let Ok(mut tls_stream) = acceptor.accept(stream).await {
                        let mut req_buf = [0u8; 4096];
                        let n = tls_stream.read(&mut req_buf).await.unwrap_or(0);
                        if n > 0 {
                            tls_hits.fetch_add(1, Ordering::SeqCst);
                            let req = String::from_utf8_lossy(&req_buf[..n]);
                            let resp = if req.starts_with("GET /sync/telnet ") {
                                telnet_resp.as_str()
                            } else if req.starts_with("GET /sync/showPairingCode ") {
                                ok_empty
                            } else {
                                intent_resp.as_str()
                            };
                            let _ = tls_stream.write_all(resp.as_bytes()).await;
                            let _ = tls_stream.shutdown().await;
                        }
                    }
                } else {
                    plain_hits.fetch_add(1, Ordering::SeqCst);
                    let mut req_buf = [0u8; 4096];
                    let _ = stream.read(&mut req_buf).await;
                    let _ = stream.write_all(telnet_resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });
        }
    });

    let dns_delay = std::time::Duration::from_millis(650);
    let dns_calls = Arc::new(AtomicUsize::new(0));
    let dns_calls_clone = dns_calls.clone();
    let desktop = Device::new("desktop");
    let paste_client = Arc::new(
        PasteClient::new(desktop.id().to_owned(), desktop.secure_store.clone()).with_dns_resolver(
            move |_host, p| {
                let dns_calls = dns_calls_clone.clone();
                async move {
                    dns_calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(dns_delay).await;
                    Ok(vec![SocketAddr::from(([127, 0, 0, 1], p))])
                }
            },
        ),
    );
    let sync_api = SyncClientApi::new(paste_client.clone());
    let pairing_api = PairingV3ClientApi::new(paste_client.clone());
    let telnet = TelnetHelper::new(
        desktop.network_interface_service.clone(),
        paste_client,
        desktop.sync_info_factory.clone(),
    );
    let hostname = "slow-peer.local";
    let addr = HostAndPort::new(hostname, port);

    // 1. DNS exceeding FAST_TIMEOUT (650ms > 500ms) must fail cleanly without any plaintext probe.
    assert_eq!(
        telnet
            .telnet_for_peer(hostname, port, Some(PEER_ID), FAST_TIMEOUT)
            .await,
        None
    );
    assert_eq!(tls_hits.load(Ordering::SeqCst), 0);
    assert_eq!(plain_hits.load(Ordering::SeqCst), 0);

    // 2. Slow DNS (650ms > 500ms TLS connect timeout) within SLOW_TIMEOUT (2000ms) must resolve
    //    first and then succeed over TLS without falling back to plaintext HTTP.
    let res = telnet
        .telnet_for_peer(hostname, port, Some(PEER_ID), SLOW_TIMEOUT)
        .await
        .expect("telnet with 650ms DNS must succeed over TLS within SLOW_TIMEOUT");
    assert!(res.used_tls);
    assert_eq!(plain_hits.load(Ordering::SeqCst), 0);

    // 3. `show_pairing_code` (`get_tls_first`) with 650ms DNS must also complete over TLS.
    sync_api
        .show_pairing_code(&addr)
        .await
        .expect("show_pairing_code with 650ms DNS must succeed over TLS");
    assert_eq!(plain_hits.load(Ordering::SeqCst), 0);

    // 4. `send_intent_with_tls` (`post_recording_mtls`) with 650ms DNS must complete over mTLS and
    //    observe the server's SPKI instead of prematurely falling back to plaintext HTTP.
    let intent = PairingIntentV3 {
        protocol_version: 3,
        request_id: vec![1; 16],
        initiator_app_instance_id: desktop.id().to_owned(),
        target_app_instance_id: PEER_ID.to_owned(),
        initiator_display_name: "Desktop".to_owned(),
        initiator_sign_public_key: vec![8; 32],
        initiator_crypt_public_key: vec![9; 32],
        initiator_nonce: vec![10; 32],
        supported_ciphersuites: vec!["SPAKE2-P256-SHA256-HKDF-HMAC".to_owned()],
        signature: vec![11; 64],
        initiator_tls_spki_sha256: Some(
            desktop
                .secure_store
                .tls_identity()
                .spki_sha256()
                .as_slice()
                .to_vec(),
        ),
    };
    let intent_resp = pairing_api
        .send_intent_with_tls(&intent, &addr, None)
        .await
        .expect("Pairing v3 intent with 650ms DNS must succeed over mTLS");
    assert_eq!(intent_resp.observed_server_spki, Some(expected_spki));
    assert_eq!(tls_hits.load(Ordering::SeqCst), 3);
    assert_eq!(
        plain_hits.load(Ordering::SeqCst),
        0,
        "slow DNS resolution must never cause premature plaintext HTTP fallback"
    );
    assert_eq!(dns_calls.load(Ordering::SeqCst), 4);

    server_task.abort();
}

#[tokio::test]
async fn fast_ip_telnet_probes_reuse_prebuilt_tls_client_connection() {
    use crate::net::telnet_helper::FAST_TIMEOUT;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const PEER_ID: &str = "tls-keepalive-peer";
    let peer = Device::new(PEER_ID);
    let tls_acceptor = tokio_rustls::TlsAcceptor::from(
        crate::net::tls::build_server_config(peer.secure_store.tls_identity()).unwrap(),
    );

    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let tls_handshakes = Arc::new(AtomicUsize::new(0));
    let requests_served = Arc::new(AtomicUsize::new(0));
    let tls_handshakes_clone = tls_handshakes.clone();
    let requests_served_clone = requests_served.clone();
    let server_task = tokio::spawn(async move {
        let telnet_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n{HEADER_APP_INSTANCE_ID}: {PEER_ID}\r\n{HEADER_MAX_TRANSPORT_VERSION}: {MAX_TRANSPORT_VERSION}\r\nConnection: keep-alive\r\n\r\n{VERSION}"
        );
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = tls_acceptor.clone();
            let tls_handshakes = tls_handshakes_clone.clone();
            let requests_served = requests_served_clone.clone();
            let telnet_resp = telnet_resp.clone();
            tokio::spawn(async move {
                let Ok(mut tls_stream) = acceptor.accept(stream).await else {
                    return;
                };
                tls_handshakes.fetch_add(1, Ordering::SeqCst);
                let mut req_buf = [0u8; 4096];
                while let Ok(n) = tls_stream.read(&mut req_buf).await {
                    if n == 0 {
                        break;
                    }
                    requests_served.fetch_add(1, Ordering::SeqCst);
                    if tls_stream.write_all(telnet_resp.as_bytes()).await.is_err() {
                        break;
                    }
                    if tls_stream.flush().await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let desktop = Device::new("desktop");
    let paste_client = Arc::new(PasteClient::new(
        desktop.id().to_owned(),
        desktop.secure_store.clone(),
    ));
    let telnet = TelnetHelper::new(
        desktop.network_interface_service.clone(),
        paste_client,
        desktop.sync_info_factory.clone(),
    );

    let first = telnet
        .telnet(LOOPBACK, port, FAST_TIMEOUT)
        .await
        .expect("first FAST_TIMEOUT IP probe must succeed over TLS");
    let second = telnet
        .telnet(LOOPBACK, port, FAST_TIMEOUT)
        .await
        .expect("second FAST_TIMEOUT IP probe must succeed over TLS");
    assert!(first.used_tls);
    assert!(second.used_tls);
    assert_eq!(requests_served.load(Ordering::SeqCst), 2);
    assert_eq!(
        tls_handshakes.load(Ordering::SeqCst),
        1,
        "sequential FAST_TIMEOUT IP probes must reuse the prebuilt unpinned_tls_fast_client pool"
    );

    server_task.abort();
}
