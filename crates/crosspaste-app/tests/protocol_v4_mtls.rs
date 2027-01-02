//! End-to-end Protocol v4 (TLS 1.3 / mTLS) security integration test matrix.
//!
//! Exercises full real peer stacks (`PasteServer` with/without TLS 1.3 peek multiplexing,
//! `server_module`, `PasteClient`, `SyncClientApi`, `PullClientApi`, `PushClientApi`,
//! `PairingV3ClientApi`, `TelnetHelper`, `WsClientConnector`, `WsSessionManager`,
//! `PasteSyncService`, `FilePushService`, `PastePullService`, `PushSessionManager`,
//! `SyncManager`, `SyncResolver`, `PairingProtocolV3Service`, `PasteReleaseService`,
//! `SqlPasteDao`, `SecureStore`, and on-disk SQLite `Database`) across:
//! 1. v4 <-> v4 full data & control plane (text, image, multi-chunk large file Push & Pull,
//!    source icon Push & Pull, heartbeat/proof/syncInfo/exit/remove control routes, bidirectional `wss://`)
//! 2. v4 <-> legacy v3 plaintext compatibility (AES-CBC + `ws://`) and seamless in-place upgrade
//!    to v4 mTLS + `wss://` when the legacy peer restarts with v4 enabled
//! 3. Anti-downgrade ratchet (`426 Upgrade Required`) across every protected HTTP route, Bootstrap,
//!    and `ws://`, plus zero plaintext fallback on the client side
//! 4. Transparent TLS MITM & wrong-certificate rejection across paired mTLS (HTTP/WSS), forged
//!    client cert, 2-Step Bootstrap, and Pairing v3 channel binding
//! 5. Paired-peer lateral impersonation rejection (`NOT_MATCH_APP_INSTANCE_ID`) across HTTP & WSS
//! 6. Ghost IP / port-reuse connection pool isolation (`(peer_id, spki)` pool isolation)
//! 7. Simultaneous v3 -> v4 upgrade concurrent Bootstrap convergence and half-upgraded disconnect
//!    self-healing without deleting pairing keys

use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use crosspaste_app::config::{AppConfig, PasteSyncConfig};
use crosspaste_app::endpoint_info_factory::EndpointInfoFactory;
use crosspaste_app::net::HostAndPort;
use crosspaste_app::net::client_api::ClientApiError;
use crosspaste_app::net::client_api::pairing_v3::PairingV3ClientApi;
use crosspaste_app::net::client_api::pull::PullClientApi;
use crosspaste_app::net::client_api::push::PushClientApi;
use crosspaste_app::net::client_api::sync::SyncClientApi;
use crosspaste_app::net::network_interface::{
    DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
};
use crosspaste_app::net::paste_client::{
    HEADER_APP_INSTANCE_ID, HEADER_TARGET_APP_INSTANCE_ID, PasteClient,
};
use crosspaste_app::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crosspaste_app::net::sync_info_factory::SyncInfoFactory;
use crosspaste_app::net::telnet_helper::TelnetHelper;
use crosspaste_app::net::tls::client_config::{
    build_pinned_client_config, build_unpinned_client_config, tls_server_name,
};
use crosspaste_app::net::tls::server_config::build_server_config;
use crosspaste_app::net::ws::{
    WsClientConnector, WsInboundPasteChannel, WsSessionManager, spawn_ws_inbound_paste_dispatcher,
};
use crosspaste_app::pairing::acceptance_window::{PairingAcceptanceWindow, WindowOpenSource};
use crosspaste_app::pairing::protocol_service::{
    PairingProtocolV3Service, PairingV3PinResult, PairingV3StartResult, PairingV3Timings,
};
use crosspaste_app::pairing::qr_token_service::QrTokenService;
use crosspaste_app::pairing::rate_limiter::{
    DEFAULT_MAX_GLOBAL, DEFAULT_WINDOW_MILLIS, PairingRateLimiter,
};
use crosspaste_app::pairing::receipt_cache::PairingReceiptCache;
use crosspaste_app::pairing::session_store::PairingSessionStore;
use crosspaste_app::pairing::{MAX_ACCEPTOR_PROOF_FAILURES, system_clock};
use crosspaste_app::paste::paste_release_service::PasteReleaseService;
use crosspaste_app::paste::plugin::process_plugin::process_plugins_with_hooks;
use crosspaste_app::platform_utils::platform;
use crosspaste_app::routing::control_challenge_store::ControlChallengeStore;
use crosspaste_app::routing::paste::PasteRouting;
use crosspaste_app::routing::pull::PullRouting;
use crosspaste_app::routing::sync::SyncRouting;
use crosspaste_app::secure::SecureStore;
use crosspaste_app::server::{PasteServer, server_module};
use crosspaste_app::sync::file_push_service::{FilePushService, FileSendOutcome};
use crosspaste_app::sync::files_index::CHUNK_SIZE;
use crosspaste_app::sync::paste_pull_service::PastePullService;
use crosspaste_app::sync::paste_receive::non_file_limit_bytes;
use crosspaste_app::sync::paste_sync_queue::PasteSyncQueue;
use crosspaste_app::sync::paste_sync_service::PasteSyncService;
use crosspaste_app::sync::progress::PasteSyncProgressManager;
use crosspaste_app::sync::push_session_manager::PushSessionManager;
use crosspaste_app::sync::source_icon_pull::SourceIconPull;
use crosspaste_app::sync::sync_device_manager::SyncDeviceManager;
use crosspaste_app::sync::sync_manager::SyncManager;
use crosspaste_app::sync::sync_resolver::SyncResolver;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::pull::PullFileRequest;
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_core::dto::tls::{TLS_BOOTSTRAP_CHALLENGE_PATH, TLS_BOOTSTRAP_CONFIRM_PATH};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::fail::FailResponse;
use crosspaste_core::paste::{FileInfoTree, PasteData, PasteItem, PasteType, create, paste_state};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::pairing::Spake2PakeProvider;
use crosspaste_crypto::{SecureKeyPair, SpkiSha256, TlsIdentity};
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::paste::{SourceIcon, SqlPasteDao};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use crosspaste_storage::secure::{DEFAULT_MIN_TRANSPORT_VERSION, SqlSecureDao};
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, sync_state};
use crosspaste_storage::{DB_NAME, Database};
use http::StatusCode;
use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use tokio::io::copy_bidirectional;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const LOOPBACK: &str = "127.0.0.1";
const TEST_TIMEOUT: Duration = Duration::from_secs(12);

/// Minimal valid 1x1 transparent PNG used for image and source-icon end-to-end tests.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn deterministic_payload(len: usize, seed: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut state: u32 = u32::from(seed).wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A;
    for _ in 0..len {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        out.push((state >> 24) as u8);
    }
    out
}

async fn wait_until<F, Fut>(timeout: Duration, description: &str, mut predicate: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if predicate().await {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for: {description}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn make_app_config(port: u16, enable_encrypt_sync: bool) -> AppConfig {
    let mut cfg = AppConfig::default();
    cfg.sync.port = port;
    cfg.sync.enable_discovery = false;
    cfg.pasteboard.listening = false;
    cfg.general.enable_auto_start_up = false;
    cfg.general.enable_url_preview = false;
    cfg.sync.enable_encrypt_sync = enable_encrypt_sync;
    cfg.sync.enable_auto_paste_pull = false;
    cfg.sync.max_backup_file_size_mib = 100;
    cfg
}

/// Records every HTTP/WebSocket request that reaches a test server's Axum router (after TCP
/// accept and TLS handshake, before route handlers). Used to prove that client-side protections
/// (SPKI pinning, per-peer pool isolation, anti-downgrade ratchet) block disallowed traffic
/// before any request reaches the peer's router.
#[derive(Clone, Debug)]
#[allow(dead_code)]
struct ObservedRequest {
    method: String,
    path: String,
    app_instance_id: Option<String>,
    target_app_instance_id: Option<String>,
}

#[derive(Clone, Default)]
struct RequestObserver {
    entries: Arc<Mutex<Vec<ObservedRequest>>>,
}

impl RequestObserver {
    fn record(&self, req: &Request) {
        let header_str = |name: &str| {
            req.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let entry = ObservedRequest {
            method: req.method().as_str().to_owned(),
            path: req.uri().path().to_owned(),
            app_instance_id: header_str(HEADER_APP_INSTANCE_ID),
            target_app_instance_id: header_str(HEADER_TARGET_APP_INSTANCE_ID),
        };
        self.entries.lock().unwrap().push(entry);
    }

    fn reset(&self) {
        self.entries.lock().unwrap().clear();
    }

    fn requests(&self) -> Vec<ObservedRequest> {
        self.entries.lock().unwrap().clone()
    }

    fn count(&self) -> usize {
        self.entries.lock().unwrap().len()
    }
}

/// Complete real peer node backed by an on-disk SQLite DB and full production sync/network stack.
///
/// Can run either in Protocol v4 dual-stack TLS 1.3/mTLS mode (`enable_tls = true`) or pure legacy
/// Protocol v3 plaintext mode (`enable_tls = false`), and supports in-place restart/upgrade while
/// preserving SQLite state and cryptographic identities.
struct FullNode {
    id: String,
    device_id: String,
    dir: tempfile::TempDir,
    key_pair: SecureKeyPair,
    tls_identity: TlsIdentity,
    enable_encrypt_sync: bool,
    app_info: AppInfo,
    secure_store: Arc<SecureStore>,
    paste_client: Arc<PasteClient>,
    sync_client_api: Arc<SyncClientApi>,
    pull_client_api: PullClientApi,
    push_client_api: PushClientApi,
    telnet_helper: Arc<TelnetHelper>,
    pairing_service: Arc<PairingProtocolV3Service>,
    acceptance_window: Arc<PairingAcceptanceWindow>,
    sync_runtime_dao: Arc<SqlSyncRuntimeInfoDao>,
    paste_dao: Arc<SqlPasteDao>,
    paths: Arc<UserDataPathProvider>,
    paste_release_service: Arc<PasteReleaseService>,
    file_push_service: Arc<FilePushService>,
    paste_pull_service: Arc<PastePullService>,
    paste_sync: Arc<PasteSyncService>,
    sync_manager: Arc<SyncManager>,
    ws_connector: WsClientConnector,
    ws_sessions: Arc<WsSessionManager>,
    observer: RequestObserver,
    sync_worker: Option<JoinHandle<()>>,
    ws_paste_dispatcher: Option<(tokio::sync::oneshot::Sender<()>, JoinHandle<()>)>,
    server: Option<PasteServer>,
    port: u16,
}

impl FullNode {
    async fn start_v4(id: &str) -> Self {
        Self::start(id, true, 0, true).await
    }

    async fn start_v3(id: &str) -> Self {
        Self::start(id, false, 0, true).await
    }

    async fn start(id: &str, enable_tls: bool, port: u16, enable_encrypt_sync: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let key_pair = SecureKeyPair::generate();
        let tls_identity = TlsIdentity::generate();
        Self::start_with_parts(
            id,
            dir,
            key_pair,
            tls_identity,
            enable_tls,
            port,
            enable_encrypt_sync,
        )
        .await
    }

    async fn start_with_parts(
        id: &str,
        dir: tempfile::TempDir,
        key_pair: SecureKeyPair,
        tls_identity: TlsIdentity,
        enable_tls: bool,
        port: u16,
        enable_encrypt_sync: bool,
    ) -> Self {
        let config = make_app_config(port, enable_encrypt_sync);
        let device_id = format!("dev-{id}");
        let app_info = AppInfo {
            app_instance_id: id.to_owned(),
            app_version: "3.0.0".into(),
            app_revision: if enable_tls { "v4-e2e" } else { "v3-e2e" }.into(),
            user_name: "e2e-tester".into(),
            pairing_version: Some(3),
            max_transport_version: enable_tls.then_some(MAX_TRANSPORT_VERSION),
            tls_cert_spki_sha256: None,
        };

        let db = Arc::new(Database::open(&dir.path().join(DB_NAME)).unwrap());
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let sync_runtime_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db.clone()));
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            db.clone(),
            paths.clone(),
        ));
        let secure_store = Arc::new(SecureStore::with_tls_identity(
            Arc::new(SecureKeyPair::from_bytes(&key_pair.to_bytes()).unwrap()),
            Arc::new(TlsIdentity::from_bytes(&tls_identity.to_bytes()).unwrap()),
            Arc::new(SqlSecureDao::new(db.clone())),
        ));

        let (port_tx, port_rx) = watch::channel(0u16);
        let interfaces = vec![NetworkInterfaceInfo {
            name: "lo-e2e".into(),
            network_prefix_length: 8,
            host_address: LOOPBACK.into(),
            is_likely_virtual: false,
            kind: Default::default(),
        }];
        let network_interface_service = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: false,
                network_interfaces: Vec::new(),
            },
            Box::new(move || interfaces.clone()),
        ));
        let endpoint_info_factory =
            EndpointInfoFactory::new(port_rx, platform().clone()).with_device_id(device_id.clone());
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            app_info.clone(),
            endpoint_info_factory,
        ));

        let paste_client = Arc::new(PasteClient::new(id.to_owned(), secure_store.clone()));
        let sync_client_api = Arc::new(SyncClientApi::new(paste_client.clone()));
        let pull_client_api = PullClientApi::new(paste_client.clone(), enable_encrypt_sync);
        let push_client_api = PushClientApi::new(paste_client.clone(), enable_encrypt_sync);
        let pairing_v3_client_api = Arc::new(PairingV3ClientApi::new(paste_client.clone()));
        let telnet_helper = Arc::new(TelnetHelper::new(
            network_interface_service.clone(),
            paste_client.clone(),
            sync_info_factory.clone(),
        ));

        let ws_sessions = Arc::new(WsSessionManager::default());
        let sync_progress = Arc::new(PasteSyncProgressManager::new());
        let file_push_service = Arc::new(
            FilePushService::new(
                PushClientApi::new(paste_client.clone(), enable_encrypt_sync),
                paths.clone(),
            )
            .with_progress_manager(sync_progress.clone()),
        );
        let (paste_sync_queue, sync_queue) =
            PasteSyncQueue::new(config.sync.enable_clipboard_relay, None);
        let (ws_inbound_paste, ws_inbound_paste_rx) = WsInboundPasteChannel::new();

        let paste_release_service = Arc::new(
            PasteReleaseService::new(
                paste_dao.clone(),
                paths.clone(),
                process_plugins_with_hooks(
                    non_file_limit_bytes(config.sync.max_non_file_paste_size_mib),
                    None,
                    paths.clone(),
                    None,
                ),
            )
            .with_paste_sync(paste_sync_queue.clone()),
        );

        let ws_connector =
            WsClientConnector::new(app_info.clone(), secure_store.clone(), ws_sessions.clone())
                .with_paste_sync(ws_inbound_paste.clone())
                .with_file_pull(ws_inbound_paste);

        let clock = system_clock();
        let acceptance_window = Arc::new(PairingAcceptanceWindow::new(
            MAX_ACCEPTOR_PROOF_FAILURES,
            clock.clone(),
        ));
        let pairing_service = Arc::new(PairingProtocolV3Service::new(
            app_info.clone(),
            pairing_v3_client_api,
            Arc::new(Spake2PakeProvider::new()),
            Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
            Arc::new(PairingRateLimiter::new(
                10,
                DEFAULT_MAX_GLOBAL,
                DEFAULT_WINDOW_MILLIS,
                clock.clone(),
            )),
            secure_store.clone(),
            Arc::new(PairingSessionStore::with_defaults(clock.clone())),
            acceptance_window.clone(),
            Arc::new(|| true),
            PairingV3Timings::default(),
            clock.clone(),
        ));

        // When simulating a legacy Protocol v3 peer (`enable_tls = false`), isolate outbound
        // `SyncResolver` calls from the real `secure_store` so the v4 codebase's own resolver
        // cannot proactively initiate Protocol v4 TLS Bootstrap back toward a v4 peer.
        // Inbound routes (AES-CBC `server_encryption`, `SyncRouting`, `PasteRouting`,
        // `PullRouting`, and `ws_routing`) still use the real `secure_store` and SQLite DB.
        let resolver_secure_store = if enable_tls {
            secure_store.clone()
        } else {
            let dummy_db = Arc::new(Database::open_in_memory().unwrap());
            Arc::new(SecureStore::with_tls_identity(
                Arc::new(SecureKeyPair::generate()),
                Arc::new(TlsIdentity::generate()),
                Arc::new(SqlSecureDao::new(dummy_db)),
            ))
        };
        let resolver_paste_client = if enable_tls {
            paste_client.clone()
        } else {
            Arc::new(PasteClient::new(
                id.to_owned(),
                resolver_secure_store.clone(),
            ))
        };
        let resolver_sync_client_api = if enable_tls {
            sync_client_api.clone()
        } else {
            Arc::new(SyncClientApi::new(resolver_paste_client.clone()))
        };
        let resolver_telnet_helper = if enable_tls {
            telnet_helper.clone()
        } else {
            Arc::new(TelnetHelper::new(
                network_interface_service.clone(),
                resolver_paste_client,
                sync_info_factory.clone(),
            ))
        };
        let sync_device_manager = Arc::new(SyncDeviceManager::new(
            paste_dao.clone(),
            resolver_secure_store.clone(),
            resolver_sync_client_api.clone(),
            sync_runtime_dao.clone(),
            ws_sessions.clone(),
        ));
        let sync_resolver = Arc::new(
            SyncResolver::new(
                network_interface_service.clone(),
                resolver_secure_store,
                resolver_sync_client_api,
                sync_device_manager,
                sync_info_factory.clone(),
                sync_runtime_dao.clone(),
                resolver_telnet_helper,
                ws_connector.clone(),
            )
            .with_pairing_v3(pairing_service.clone()),
        );
        let sync_manager = Arc::new(SyncManager::new(
            sync_resolver.clone(),
            sync_runtime_dao.clone(),
        ));

        let shared_pull_client = Arc::new(PullClientApi::new(
            paste_client.clone(),
            enable_encrypt_sync,
        ));
        let icon_pull = Arc::new(SourceIconPull::new(
            shared_pull_client.clone(),
            paste_dao.clone(),
        ));
        let paste_sync = Arc::new(
            PasteSyncService::new_with_queue(
                id.to_owned(),
                paste_dao.clone(),
                sync_runtime_dao.clone(),
                paste_client.clone(),
                ws_sessions.clone(),
                &config,
                paste_sync_queue.clone(),
            )
            .with_sync_manager(sync_manager.clone())
            .with_icon_pull(icon_pull.clone())
            .with_file_push(file_push_service.clone()),
        );
        let paste_pull_service = Arc::new(
            PastePullService::new(
                paste_dao.clone(),
                shared_pull_client,
                sync_manager.clone(),
                &config,
            )
            .with_icon_pull(icon_pull)
            .with_ws_sessions(ws_sessions.clone())
            .with_progress_manager(&sync_progress)
            .with_sync_queue(paste_sync_queue.clone()),
        );

        let qr_token_service = {
            let svc = QrTokenService::new(
                network_interface_service.clone(),
                sync_info_factory.clone(),
                clock,
            );
            let svc = if enable_tls {
                svc.with_tls_spki_sha256(*secure_store.tls_identity().spki_sha256())
            } else {
                svc
            };
            Arc::new(svc)
        };

        let pull_routing = Arc::new(
            PullRouting::new(
                id.to_owned(),
                paste_dao.clone(),
                sync_manager.clone(),
                PasteSyncConfig::default(),
            )
            .with_secure_store(secure_store.clone()),
        );
        let push_sessions = Arc::new(
            PushSessionManager::new(
                paste_dao.clone(),
                paths.clone(),
                secure_store.secure_key_pair().clone(),
                &config,
            )
            .with_progress_manager(sync_progress)
            .with_sync_queue(paste_sync_queue),
        );
        let paste_routing = Arc::new(
            PasteRouting::new(
                id.to_owned(),
                sync_manager.clone(),
                paste_dao.clone(),
                config.sync.max_non_file_paste_size_mib,
                push_sessions,
            )
            .with_secure_store(secure_store.clone())
            .with_paste_sync(paste_sync.clone())
            .with_file_pull(paste_pull_service.clone()),
        );
        let sync_routing = Arc::new(SyncRouting {
            app_info: app_info.clone(),
            network_interface_service,
            secure_store: secure_store.clone(),
            sync_info_factory,
            sync_manager: sync_manager.clone(),
            control_challenge_store: ControlChallengeStore::default(),
            enable_remote_show_pairing_code: true,
            config_manager: None,
            acceptance_window: acceptance_window.clone(),
            show_pairing_code_tx: None,
            qr_token_service: Some(qr_token_service),
            qr_rate_limiter: None,
            version_coordinator: None,
            pairing_v3_service: Some(pairing_service.clone()),
            nearby_devices: None,
        });

        let observer = RequestObserver::default();
        let observer_layer = observer.clone();
        let router = server_module(
            pairing_service.clone(),
            secure_store.clone(),
            sync_routing,
            pull_routing,
            paste_routing,
            ws_connector.clone(),
        )
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            let observer = observer_layer.clone();
            async move {
                observer.record(&req);
                let resp: Response = next.run(req).await;
                resp
            }
        }));
        let mut server = PasteServer::new(i32::from(port), router, port_tx);
        if enable_tls {
            server = server.with_tls(secure_store.clone()).expect("with_tls");
        }
        let ws_paste_dispatcher = spawn_ws_inbound_paste_dispatcher(
            ws_inbound_paste_rx,
            paste_sync.clone(),
            paste_pull_service.clone(),
        );
        let bound_port = server.start().await.expect("PasteServer::start");
        sync_manager.start();

        let sync_worker = tokio::spawn(paste_sync.clone().run_sync_jobs(sync_queue));

        Self {
            id: id.to_owned(),
            device_id,
            dir,
            key_pair,
            tls_identity,
            enable_encrypt_sync,
            app_info,
            secure_store,
            paste_client,
            sync_client_api,
            pull_client_api,
            push_client_api,
            telnet_helper,
            pairing_service,
            acceptance_window,
            sync_runtime_dao,
            paste_dao,
            paths,
            paste_release_service,
            file_push_service,
            paste_pull_service,
            paste_sync,
            sync_manager,
            ws_connector,
            ws_sessions,
            observer,
            sync_worker: Some(sync_worker),
            ws_paste_dispatcher: Some(ws_paste_dispatcher),
            server: Some(server),
            port: bound_port,
        }
    }

    fn host_port(&self) -> HostAndPort {
        HostAndPort::new(LOOPBACK.to_owned(), self.port)
    }

    fn sync_info(&self) -> SyncInfo {
        SyncInfo {
            app_info: self.app_info.clone(),
            endpoint_info: EndpointInfo {
                device_id: self.device_id.clone(),
                device_name: format!("Node {}", self.id),
                platform: Platform {
                    name: Platform::MACOS.into(),
                    arch: "aarch64".into(),
                    bit_mode: 64,
                    version: "15.0".into(),
                },
                host_info_list: vec![HostInfo {
                    host_address: LOOPBACK.into(),
                    network_prefix_length: 8,
                    last_seen: 0,
                }],
                port: i32::from(self.port),
            },
        }
    }

    fn spki(&self) -> SpkiSha256 {
        *self.tls_identity.spki_sha256()
    }

    fn crypt_pub_bytes(&self) -> Vec<u8> {
        self.key_pair.crypt_public_key_bytes()
    }

    fn min_transport_version(&self, peer: &str) -> i32 {
        self.secure_store
            .peer_min_transport_version(peer)
            .expect("peer_min_transport_version")
    }

    fn pinned_spki(&self, peer: &str) -> Option<SpkiSha256> {
        self.secure_store
            .get_peer_transport_security(peer)
            .expect("get_peer_transport_security")
            .and_then(|e| e.pinned_spki_sha256)
    }

    fn connect_state_of(&self, peer: &str) -> Option<i32> {
        self.sync_runtime_dao
            .get_sync_runtime_info(peer)
            .expect("get_sync_runtime_info")
            .map(|r| r.connect_state)
    }

    /// Inserts a local file or image paste directly into managed storage and `PasteDao` as
    /// `LOADED` without enqueueing background auto-sync, so explicit `push_files` / `pull_file`
    /// tests never race a concurrent background push of the same paste ID.
    fn create_local_binary_paste(&self, file_name: &str, bytes: &[u8], is_image: bool) -> i64 {
        let storage_root = if is_image {
            self.paths.resolve(AppFileType::Image)
        } else {
            self.paths.resolve(AppFileType::File)
        };
        let folder_name = format!("e2e-{}", uuid::Uuid::new_v4());
        let folder = storage_root.join(&folder_name);
        std::fs::create_dir_all(&folder).unwrap();
        let file_path = folder.join(file_name);
        std::fs::write(&file_path, bytes).unwrap();

        let file_hash = sha256_hex(bytes);
        let mut tree = IndexMap::new();
        tree.insert(
            file_name.to_owned(),
            FileInfoTree::File {
                size: bytes.len() as i64,
                hash: file_hash,
            },
        );
        let relative = format!("{folder_name}/{file_name}");
        let files_item = create::files(Vec::new(), None, vec![relative], tree, None);
        let paste_hash = files_item.hash.clone();
        let paste_size = files_item.size;
        let (paste_type, item) = if is_image {
            (PasteType::IMAGE.code, PasteItem::Images(files_item))
        } else {
            (PasteType::FILE.code, PasteItem::Files(files_item))
        };
        let paste = PasteData {
            app_instance_id: self.id.clone(),
            paste_appear_item: Some(item),
            paste_type,
            hash: paste_hash,
            size: paste_size,
            source: Some("E2ETestApp".into()),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        self.paste_dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .expect("create_paste_data")
    }

    /// Reads the stored bytes of the first file/image item in `paste`.
    fn read_stored_paste_bytes(&self, paste: &PasteData) -> Vec<u8> {
        let item = paste
            .paste_appear_item
            .as_ref()
            .or_else(|| paste.paste_collection.paste_items.first())
            .expect("paste has appear item");
        let paths = get_file_paths(item, &self.paths);
        assert!(
            !paths.is_empty(),
            "expected stored file path for paste id={}",
            paste.id
        );
        std::fs::read(&paths[0]).expect("read stored file bytes")
    }

    async fn stop_services(&mut self) {
        self.sync_manager.stop();
        self.ws_sessions.stop().await;
        if let Some(worker) = self.sync_worker.take() {
            worker.abort();
            let _ = worker.await;
        }
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
        if let Some((stop, task)) = self.ws_paste_dispatcher.take() {
            let _ = stop.send(());
            let _ = task.await;
        }
    }

    /// Stops this node and restarts it on `new_port` (possibly upgrading `enable_tls` from false
    /// to true) while keeping its on-disk SQLite database, `SecureKeyPair`, and `TlsIdentity`.
    async fn restart(mut self, enable_tls: bool, new_port: u16) -> Self {
        let id = self.id.clone();
        let enable_encrypt_sync = self.enable_encrypt_sync;
        self.stop_services().await;
        let dir = self.dir;
        let key_pair = self.key_pair;
        let tls_identity = self.tls_identity;
        // Drop remaining DB handles before reopening on the same path.
        drop(self.paste_release_service);
        drop(self.file_push_service);
        drop(self.paste_pull_service);
        drop(self.paste_sync);
        drop(self.sync_manager);
        drop(self.pairing_service);
        drop(self.secure_store);
        drop(self.paste_dao);
        drop(self.sync_runtime_dao);
        Self::start_with_parts(
            &id,
            dir,
            key_pair,
            tls_identity,
            enable_tls,
            new_port,
            enable_encrypt_sync,
        )
        .await
    }

    async fn shutdown(mut self) {
        self.stop_services().await;
    }
}

/// Runs a real Pairing v3 TLS-channel-bound flow between `initiator` and `acceptor`, registers
/// both peers in each other's `SyncManager`, and waits until both sides report `CONNECTED` over
/// Protocol v4 mTLS with an active `wss://` session.
async fn pair_v4_via_pairing_v3(initiator: &FullNode, acceptor: &FullNode) {
    acceptor
        .acceptance_window
        .open(WindowOpenSource::Local, 60_000);

    let acceptor_addr = acceptor.host_port();
    let start = initiator
        .pairing_service
        .start_pairing(
            &acceptor.id,
            &format!("Node {}", acceptor.id),
            &acceptor_addr,
        )
        .await;
    let session_id = match start {
        PairingV3StartResult::Started { session_id, .. } => session_id,
        other => panic!("unexpected start_pairing outcome: {other:?}"),
    };

    let pin = acceptor
        .pairing_service
        .session_store()
        .subscribe_ui_sessions()
        .borrow()
        .iter()
        .find_map(|s| {
            (s.session_id == session_id)
                .then_some(s.pin.clone())
                .flatten()
        })
        .expect("acceptor must generate 6-digit PIN");

    let pin_result = initiator
        .pairing_service
        .submit_pin(&session_id, &pin, &acceptor_addr)
        .await;
    assert!(
        matches!(pin_result, PairingV3PinResult::Paired { .. }),
        "submit_pin failed: {pin_result:?}"
    );

    assert_eq!(initiator.min_transport_version(&acceptor.id), 4);
    assert_eq!(acceptor.min_transport_version(&initiator.id), 4);
    assert_eq!(initiator.pinned_spki(&acceptor.id), Some(acceptor.spki()));
    assert_eq!(acceptor.pinned_spki(&initiator.id), Some(initiator.spki()));

    // Register runtime info on both peers so SyncManager establishes mTLS + wss://.
    initiator
        .sync_manager
        .trust_sync_info(&acceptor.sync_info(), Some(LOOPBACK), Some(LOOPBACK));
    acceptor
        .sync_manager
        .trust_sync_info(&initiator.sync_info(), Some(LOOPBACK), Some(LOOPBACK));

    wait_until(
        TEST_TIMEOUT,
        "both v4 peers CONNECTED with bidirectional wss:// session",
        || async {
            initiator.connect_state_of(&acceptor.id) == Some(sync_state::CONNECTED)
                && acceptor.connect_state_of(&initiator.id) == Some(sync_state::CONNECTED)
                && initiator.ws_sessions.is_connected(&acceptor.id)
                && acceptor.ws_sessions.is_connected(&initiator.id)
        },
    )
    .await;
}

/// Seeds legacy Protocol v3 pairing (`CryptPublicKey` only, no TLS pin, `min_transport_version = 3`)
/// in both peers' databases and inserts `SyncRuntimeInfo` rows.
fn seed_legacy_v3_pairing(a: &FullNode, b: &FullNode) {
    a.secure_store
        .save_crypt_public_key(&b.id, &b.crypt_pub_bytes())
        .unwrap();
    b.secure_store
        .save_crypt_public_key(&a.id, &a.crypt_pub_bytes())
        .unwrap();
    a.sync_runtime_dao
        .insert_or_update_sync_info(&b.sync_info(), None)
        .unwrap();
    b.sync_runtime_dao
        .insert_or_update_sync_info(&a.sync_info(), None)
        .unwrap();
    assert_eq!(
        a.min_transport_version(&b.id),
        DEFAULT_MIN_TRANSPORT_VERSION
    );
    assert_eq!(
        b.min_transport_version(&a.id),
        DEFAULT_MIN_TRANSPORT_VERSION
    );
    assert_eq!(a.pinned_spki(&b.id), None);
    assert_eq!(b.pinned_spki(&a.id), None);
}

/// Transparent TLS 1.3 MITM proxy: terminates inbound TLS with an attacker's `TlsIdentity` and
/// forwards the decrypted HTTP/WS stream over a separate TLS 1.3 connection to `upstream_port`.
struct TransparentTlsMitmProxy {
    port: u16,
    attacker_spki: SpkiSha256,
    task: JoinHandle<()>,
}

impl TransparentTlsMitmProxy {
    async fn start(upstream_port: u16) -> Self {
        let attacker_identity = TlsIdentity::generate();
        let attacker_spki = *attacker_identity.spki_sha256();
        let server_cfg = build_server_config(&attacker_identity).unwrap();
        let acceptor = TlsAcceptor::from(server_cfg);
        let (upstream_cfg, _) = build_unpinned_client_config(Some(&attacker_identity)).unwrap();
        let connector = TlsConnector::from(Arc::new(upstream_cfg));

        let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            while let Ok((downstream_tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let connector = connector.clone();
                tokio::spawn(async move {
                    let Ok(mut downstream_tls) = acceptor.accept(downstream_tcp).await else {
                        return;
                    };
                    let Ok(upstream_tcp) =
                        tokio::net::TcpStream::connect((LOOPBACK, upstream_port)).await
                    else {
                        return;
                    };
                    let Ok(mut upstream_tls) = connector
                        .connect(tls_server_name(LOOPBACK), upstream_tcp)
                        .await
                    else {
                        return;
                    };
                    let _ = copy_bidirectional(&mut downstream_tls, &mut upstream_tls).await;
                });
            }
        });
        Self {
            port,
            attacker_spki,
            task,
        }
    }

    fn host_port(&self) -> HostAndPort {
        HostAndPort::new(LOOPBACK.to_owned(), self.port)
    }

    fn stop(self) {
        self.task.abort();
    }
}

fn build_raw_mtls_reqwest_client(
    expected_server_spki: SpkiSha256,
    client_identity: &TlsIdentity,
) -> reqwest::Client {
    let tls_cfg = build_pinned_client_config(expected_server_spki, client_identity).unwrap();
    reqwest::Client::builder()
        .no_proxy()
        .tls_backend_preconfigured(tls_cfg)
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

fn build_plain_reqwest_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

fn read_text_from_paste(paste: &PasteData) -> Option<String> {
    paste
        .paste_appear_item
        .as_ref()
        .or_else(|| paste.paste_collection.paste_items.first())
        .and_then(|item| match item {
            PasteItem::Text(t) => Some(t.text.clone()),
            _ => None,
        })
}

fn text_item(text: &str) -> PasteItem {
    PasteItem::Text(create::text(Vec::new(), text.to_owned(), None))
}

async fn connect_raw_mtls_wss(
    port: u16,
    expected_server_spki: SpkiSha256,
    client_identity: &TlsIdentity,
    claimed_app_instance_id: &str,
    target_app_instance_id: &str,
) -> Result<(), String> {
    let tls_cfg = build_pinned_client_config(expected_server_spki, client_identity)
        .map_err(|e| format!("tls config: {e}"))?;
    let connector = TlsConnector::from(Arc::new(tls_cfg));
    let tcp = tokio::net::TcpStream::connect((LOOPBACK, port))
        .await
        .map_err(|e| format!("tcp connect: {e}"))?;
    let tls = connector
        .connect(tls_server_name(LOOPBACK), tcp)
        .await
        .map_err(|e| format!("tls handshake: {e}"))?;
    let url = format!(
        "wss://{LOOPBACK}:{port}/ws/sync?appInstanceId={claimed_app_instance_id}&targetAppInstanceId={target_app_instance_id}&authVersion=1"
    );
    let req = url.into_client_request().unwrap();
    tokio_tungstenite::client_async(req, tls)
        .await
        .map(|_| ())
        .map_err(|e| match e {
            tokio_tungstenite::tungstenite::Error::Http(resp) => {
                format!("http {}", resp.status().as_u16())
            }
            other => format!("ws error: {other}"),
        })
}

fn assert_file_exists_with_sha256(path: &Path, expected_sha256: &str) {
    let bytes = std::fs::read(path).expect("read file");
    assert_eq!(sha256_hex(&bytes), expected_sha256);
}

// ============================================================================
// 1. v4 <-> v4 Full Data & Control Plane over mTLS + wss://
// ============================================================================

#[tokio::test]
async fn v4_to_v4_full_data_and_control_plane_over_mtls_and_wss() {
    let node_a = FullNode::start_v4("v4-matrix-a").await;
    let node_b = FullNode::start_v4("v4-matrix-b").await;

    pair_v4_via_pairing_v3(&node_a, &node_b).await;

    // 1a. Bidirectional real-time text sync over HTTPS mTLS (`POST /sync/paste`, no AES-CBC).
    let text_a_to_b = "hello-v4-mtls-http-a-to-b";
    let _id_a = node_a
        .paste_release_service
        .create_local_paste_data(&node_a.id, text_item(text_a_to_b), "TextAppA")
        .unwrap()
        .unwrap();

    wait_until(
        TEST_TIMEOUT,
        "node B receives text from A over mTLS",
        || async {
            node_b
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && read_text_from_paste(p).as_deref() == Some(text_a_to_b))
        },
    )
    .await;

    let text_b_to_a = "hello-v4-mtls-http-b-to-a";
    let _id_b = node_b
        .paste_release_service
        .create_local_paste_data(&node_b.id, text_item(text_b_to_a), "TextAppB")
        .unwrap()
        .unwrap();

    wait_until(
        TEST_TIMEOUT,
        "node A receives text from B over mTLS",
        || async {
            node_a
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && read_text_from_paste(p).as_deref() == Some(text_b_to_a))
        },
    )
    .await;

    // 1a-ws. Explicit bidirectional text delivery over `wss://` data frames (`encrypted = false`),
    //        asserting zero HTTP `/sync/paste` requests reach either peer's HTTP router.
    node_a.observer.reset();
    node_b.observer.reset();

    let ws_text_a_to_b = "hello-v4-wss-frame-a-to-b";
    let ws_paste_ab = PasteData {
        id: 900_001,
        app_instance_id: node_a.id.clone(),
        paste_type: PasteType::TEXT.code,
        hash: sha256_hex(ws_text_a_to_b.as_bytes()),
        size: ws_text_a_to_b.len() as i64,
        paste_appear_item: Some(text_item(ws_text_a_to_b)),
        paste_collection: crosspaste_core::paste::PasteCollection {
            paste_items: vec![text_item(ws_text_a_to_b)],
        },
        source: Some("WssAppA".into()),
        ..PasteData::default()
    };
    node_a
        .ws_sessions
        .send_paste(&node_b.id, &ws_paste_ab, Vec::new(), false, false)
        .await
        .expect("A->B paste_push over wss://");

    wait_until(
        TEST_TIMEOUT,
        "node B persists text delivered over wss://",
        || async {
            node_b
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && read_text_from_paste(p).as_deref() == Some(ws_text_a_to_b))
        },
    )
    .await;

    let ws_text_b_to_a = "hello-v4-wss-frame-b-to-a";
    let ws_paste_ba = PasteData {
        id: 900_002,
        app_instance_id: node_b.id.clone(),
        paste_type: PasteType::TEXT.code,
        hash: sha256_hex(ws_text_b_to_a.as_bytes()),
        size: ws_text_b_to_a.len() as i64,
        paste_appear_item: Some(text_item(ws_text_b_to_a)),
        paste_collection: crosspaste_core::paste::PasteCollection {
            paste_items: vec![text_item(ws_text_b_to_a)],
        },
        source: Some("WssAppB".into()),
        ..PasteData::default()
    };
    node_b
        .ws_sessions
        .send_paste(&node_a.id, &ws_paste_ba, Vec::new(), false, false)
        .await
        .expect("B->A paste_push over wss://");

    wait_until(
        TEST_TIMEOUT,
        "node A persists text delivered over wss://",
        || async {
            node_a
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && read_text_from_paste(p).as_deref() == Some(ws_text_b_to_a))
        },
    )
    .await;

    assert!(
        !node_a
            .observer
            .requests()
            .iter()
            .any(|r| r.path == "/sync/paste"),
        "B->A wss:// delivery must not hit HTTP /sync/paste: {:?}",
        node_a.observer.requests()
    );
    assert!(
        !node_b
            .observer
            .requests()
            .iter()
            .any(|r| r.path == "/sync/paste"),
        "A->B wss:// delivery must not hit HTTP /sync/paste: {:?}",
        node_b.observer.requests()
    );

    // 1b. Image paste sync over mTLS.
    let img_paste_id = node_a.create_local_binary_paste("shot.png", TINY_PNG, true);
    let img_paste = node_a
        .paste_dao
        .get_loaded_paste_data(img_paste_id)
        .unwrap()
        .unwrap();
    let img_outcome = node_a
        .file_push_service
        .push_files(img_paste, &node_b.id, &node_b.host_port())
        .await
        .expect("image push over mTLS");
    assert!(matches!(img_outcome, FileSendOutcome::Pushed));

    wait_until(
        TEST_TIMEOUT,
        "node B stores pushed image over mTLS",
        || async {
            node_b
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && p.paste_type == PasteType::IMAGE.code)
        },
    )
    .await;
    let received_img = node_b
        .paste_dao
        .get_paste_data_list(20)
        .unwrap()
        .into_iter()
        .find(|p| p.remote && p.paste_type == PasteType::IMAGE.code)
        .unwrap();
    assert_eq!(node_b.read_stored_paste_bytes(&received_img), TINY_PNG);

    // 1c. Large multi-chunk file Push (> 2 * CHUNK_SIZE) over mTLS.
    let large_len = CHUNK_SIZE * 2 + 131_072; // ~1.125 MiB -> 3 chunks
    let large_bytes = deterministic_payload(large_len, 0x42);
    let large_sha = sha256_hex(&large_bytes);
    let file_paste_id = node_a.create_local_binary_paste("bundle.bin", &large_bytes, false);
    let file_paste = node_a
        .paste_dao
        .get_loaded_paste_data(file_paste_id)
        .unwrap()
        .unwrap();
    let push_outcome = node_a
        .file_push_service
        .push_files(file_paste.clone(), &node_b.id, &node_b.host_port())
        .await
        .expect("large multi-chunk file push over mTLS");
    assert!(matches!(push_outcome, FileSendOutcome::Pushed));

    wait_until(
        TEST_TIMEOUT,
        "node B stores pushed multi-chunk file",
        || async {
            node_b
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| {
                    p.remote && p.paste_type == PasteType::FILE.code && p.size == large_len as i64
                })
        },
    )
    .await;
    let received_file = node_b
        .paste_dao
        .get_paste_data_list(20)
        .unwrap()
        .into_iter()
        .find(|p| p.remote && p.paste_type == PasteType::FILE.code && p.size == large_len as i64)
        .unwrap();
    let received_file_bytes = node_b.read_stored_paste_bytes(&received_file);
    assert_eq!(received_file_bytes.len(), large_len);
    assert_eq!(sha256_hex(&received_file_bytes), large_sha);

    // 1d. Large multi-chunk file Pull (/pull/pasteBatch + /pull/file) over mTLS raw binary stream.
    let pulled_batch = node_b
        .pull_client_api
        .pull_paste_batch(&node_a.id, &node_a.host_port(), None, 20)
        .await
        .expect("pull_paste_batch over mTLS");
    let remote_file_meta = pulled_batch
        .iter()
        .find(|p| p.id == file_paste_id)
        .expect("batch includes large file paste");
    assert_eq!(remote_file_meta.size, large_len as i64);

    let mut reassembled = Vec::with_capacity(large_len);
    let mut offset = 0usize;
    let mut chunk_index = 0i32;
    while offset < large_len {
        let expected = (large_len - offset).min(CHUNK_SIZE);
        let req = PullFileRequest {
            id: file_paste_id,
            chunk_index,
        };
        let chunk = node_b
            .pull_client_api
            .pull_file_chunk(&req, &node_a.id, &node_a.host_port(), expected)
            .await
            .expect("pull_file_chunk over mTLS");
        reassembled.extend_from_slice(&chunk);
        offset += expected;
        chunk_index += 1;
    }
    assert_eq!(
        chunk_index, 3,
        "expected 3 chunks for multi-chunk file pull"
    );
    assert_eq!(sha256_hex(&reassembled), large_sha);

    // 1e. Source icon Push & Pull (/sync/icon/push/{source} & /pull/icon/{source}) over mTLS.
    let source_name = "ShadeStudio";
    node_a
        .push_client_api
        .push_icon(
            source_name,
            TINY_PNG.to_vec(),
            &node_b.id,
            &node_b.host_port(),
        )
        .await
        .expect("push_icon over mTLS");
    let cached_on_b = SourceIcon::new(&node_b.paths, &node_a.id, source_name).unwrap();
    assert_file_exists_with_sha256(cached_on_b.path(), &sha256_hex(TINY_PNG));

    // Seed an icon on B's own device namespace and pull it from A over mTLS.
    let own_icon_on_b = SourceIcon::new(&node_b.paths, &node_b.id, "CustomSourceB").unwrap();
    own_icon_on_b
        .store_if_size_differs(TINY_PNG)
        .expect("seed icon on B");
    let pulled_icon = node_a
        .pull_client_api
        .pull_icon("CustomSourceB", &node_b.id, &node_b.host_port())
        .await
        .expect("pull_icon over mTLS");
    assert_eq!(pulled_icon, TINY_PNG);

    // 1f. Control plane over mTLS (heartbeat, proof, notify_exit, notify_remove).
    let a_sync_info = node_a.sync_info();
    let (ver, _addr, max_transport) = node_a
        .sync_client_api
        .heartbeat_with_details(Some(&a_sync_info), &node_b.id, &node_b.host_port())
        .await
        .expect("heartbeat over mTLS");
    assert_eq!(ver, Some(VersionRelation::EqualTo));
    assert_eq!(max_transport, Some(MAX_TRANSPORT_VERSION));

    let processor_ab = node_a
        .secure_store
        .get_message_processor(&node_b.id)
        .expect("message processor A->B");
    assert!(
        node_a
            .sync_client_api
            .verify_endpoint(&node_b.id, &node_b.host_port(), &processor_ab)
            .await,
        "heartbeat proof over mTLS must succeed"
    );

    node_a
        .sync_client_api
        .notify_exit(&node_b.id, &node_b.host_port())
        .await
        .expect("notify_exit over mTLS");

    node_a
        .sync_client_api
        .notify_remove(&node_b.id, &node_b.host_port())
        .await
        .expect("notify_remove over mTLS");

    node_a.shutdown().await;
    node_b.shutdown().await;
}

// ============================================================================
// 2. v4 <-> Legacy v3 Plaintext Compatibility & In-Place Upgrade to v4 mTLS
// ============================================================================

#[tokio::test]
async fn v4_to_legacy_v3_compat_and_seamless_upgrade_on_restart() {
    let node_a = FullNode::start_v4("v4-upgraded-a").await;
    let node_b_v3 = FullNode::start_v3("legacy-peer-b").await;

    seed_legacy_v3_pairing(&node_a, &node_b_v3);
    wait_until(
        TEST_TIMEOUT,
        "legacy v3 B registers handler for A",
        || async {
            node_b_v3
                .sync_manager
                .get_sync_handler(&node_a.id)
                .is_some()
        },
    )
    .await;
    node_a.sync_manager.refresh_one(&node_b_v3.id).await;

    // A falls back to legacy v3 plaintext (TLS-First fast fallback) and connects cleanly.
    wait_until(
        TEST_TIMEOUT,
        "v4 node A connects to legacy v3 node B",
        || async { node_a.connect_state_of(&node_b_v3.id) == Some(sync_state::CONNECTED) },
    )
    .await;

    // Transport security remains at legacy version 3 (driving UI `is_legacy_transport = true`).
    assert_eq!(node_a.min_transport_version(&node_b_v3.id), 3);
    assert_eq!(node_a.pinned_spki(&node_b_v3.id), None);
    assert!(!node_a.paste_client.peer_uses_tls(&node_b_v3.id));

    // Data plane works over encrypted v3 plaintext: text sync + file push + file pull.
    let v3_text = "sync-over-legacy-v3-aes-cbc";
    let _ = node_a
        .paste_release_service
        .create_local_paste_data(&node_a.id, text_item(v3_text), "LegacyApp")
        .unwrap()
        .unwrap();
    wait_until(
        TEST_TIMEOUT,
        "legacy v3 B receives text from v4 A",
        || async {
            node_b_v3
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && read_text_from_paste(p).as_deref() == Some(v3_text))
        },
    )
    .await;

    let v3_file_bytes = deterministic_payload(CHUNK_SIZE + 4096, 0x19);
    let v3_file_sha = sha256_hex(&v3_file_bytes);
    let v3_file_id = node_a.create_local_binary_paste("legacy.bin", &v3_file_bytes, false);
    let v3_file_paste = node_a
        .paste_dao
        .get_loaded_paste_data(v3_file_id)
        .unwrap()
        .unwrap();
    let push_res = node_a
        .file_push_service
        .push_files(v3_file_paste, &node_b_v3.id, &node_b_v3.host_port())
        .await
        .expect("file push from v4 A to legacy v3 B");
    assert!(matches!(push_res, FileSendOutcome::Pushed));

    wait_until(TEST_TIMEOUT, "legacy v3 B stores pushed file", || async {
        node_b_v3
            .paste_dao
            .get_paste_data_list(20)
            .unwrap()
            .iter()
            .any(|p| p.remote && p.paste_type == PasteType::FILE.code)
    })
    .await;
    let stored_v3 = node_b_v3
        .paste_dao
        .get_paste_data_list(20)
        .unwrap()
        .into_iter()
        .find(|p| p.remote && p.paste_type == PasteType::FILE.code)
        .unwrap();
    assert_eq!(
        sha256_hex(&node_b_v3.read_stored_paste_bytes(&stored_v3)),
        v3_file_sha
    );

    // Also verify Pull from legacy v3 B -> v4 A over plaintext AES-CBC record encryption.
    let v3_pull_bytes = deterministic_payload(300_000, 0x77);
    let v3_pull_sha = sha256_hex(&v3_pull_bytes);
    let v3_pull_id = node_b_v3.create_local_binary_paste("from-v3.bin", &v3_pull_bytes, false);
    let pulled_from_v3 = node_a
        .pull_client_api
        .pull_file_chunk(
            &PullFileRequest {
                id: v3_pull_id,
                chunk_index: 0,
            },
            &node_b_v3.id,
            &node_b_v3.host_port(),
            v3_pull_bytes.len(),
        )
        .await
        .expect("v4 A pulls file chunk from legacy v3 B over encrypted plaintext");
    assert_eq!(sha256_hex(&pulled_from_v3), v3_pull_sha);

    // Now B upgrades in-place to v4 (same DB, same SecureKeyPair, now with TLS 1.3 enabled).
    let b_port = node_b_v3.port;
    let node_b_v4 = node_b_v3.restart(true, b_port).await;
    assert_eq!(node_b_v4.app_info.max_transport_version, Some(4));

    // Trigger authenticated reconnect on A (simulating manual add detecting B's v4 capability).
    let b_sync_info = node_b_v4.sync_info();
    let b_target = node_b_v4.host_port();
    assert_eq!(
        node_a
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &b_sync_info,
                &b_target,
                crosspaste_app::sync::sync_manager::ManualPairedTargetMode::AddOrReconnect,
            )
            .await,
        crosspaste_app::sync::sync_manager::ManualPairedOutcome::AuthenticatedConnected
    );

    // Zero-touch 2-Step Bootstrap automatically upgrades both sides to min_transport_version = 4.
    wait_until(
        TEST_TIMEOUT,
        "A and upgraded B converge to Protocol v4 mTLS with mutual pins",
        || async {
            node_a.min_transport_version(&node_b_v4.id) == 4
                && node_b_v4.min_transport_version(&node_a.id) == 4
                && node_a.pinned_spki(&node_b_v4.id) == Some(node_b_v4.spki())
                && node_b_v4.pinned_spki(&node_a.id) == Some(node_a.spki())
                && node_a.connect_state_of(&node_b_v4.id) == Some(sync_state::CONNECTED)
        },
    )
    .await;
    assert!(node_a.paste_client.peer_uses_tls(&node_b_v4.id));

    // Post-upgrade sync flows cleanly over mTLS + wss://.
    let v4_text = "sync-after-seamless-v4-upgrade";
    let _ = node_a
        .paste_release_service
        .create_local_paste_data(&node_a.id, text_item(v4_text), "UpgradedApp")
        .unwrap()
        .unwrap();
    wait_until(
        TEST_TIMEOUT,
        "upgraded v4 B receives text over mTLS/wss",
        || async {
            node_b_v4
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && read_text_from_paste(p).as_deref() == Some(v4_text))
        },
    )
    .await;

    node_a.shutdown().await;
    node_b_v4.shutdown().await;
}

// ============================================================================
// 3. Anti-Downgrade Ratchet Across All Protected Routes & WebSocket + Client
// ============================================================================

#[tokio::test]
async fn anti_downgrade_ratchet_blocks_plaintext_across_all_protected_routes_and_ws() {
    let node_a = FullNode::start_v4("ratchet-client-a").await;
    let node_b = FullNode::start_v4("ratchet-server-b").await;

    pair_v4_via_pairing_v3(&node_a, &node_b).await;

    let plain = build_plain_reqwest_client();
    let base = format!("http://{LOOPBACK}:{}", node_b.port);

    // Every protected GET route must reject a ratcheted peer on plaintext with 426.
    for path in [
        "/sync/heartbeat",
        "/sync/heartbeat/proof/deadbeef00112233",
        "/sync/control/challenge",
        "/sync/notifyExit",
        "/sync/notifyRemove",
        "/pull/paste",
        "/pull/pasteBatch?limit=5",
        "/pull/pasteBatchById?afterId=0&limit=5",
        "/pull/icon/TestApp",
        TLS_BOOTSTRAP_CHALLENGE_PATH,
    ] {
        let resp = plain
            .get(format!("{base}{path}"))
            .header(HEADER_APP_INSTANCE_ID, &node_a.id)
            .header(HEADER_TARGET_APP_INSTANCE_ID, &node_b.id)
            .send()
            .await
            .unwrap_or_else(|e| panic!("GET {path} transport error: {e}"));
        assert_eq!(
            resp.status(),
            StatusCode::UPGRADE_REQUIRED,
            "plaintext GET {path} must return 426 for ratcheted peer"
        );
    }

    // Every protected POST route must reject a ratcheted peer on plaintext with 426.
    for path in [
        "/sync/heartbeat/syncInfo",
        "/sync/control/notifyExit",
        "/sync/control/notifyRemove",
        "/sync/paste",
        "/sync/file/push",
        "/sync/paste/push/complete",
        "/sync/icon/push/TestApp",
        "/pull/file",
        TLS_BOOTSTRAP_CONFIRM_PATH,
    ] {
        let resp = plain
            .post(format!("{base}{path}"))
            .header(HEADER_APP_INSTANCE_ID, &node_a.id)
            .header(HEADER_TARGET_APP_INSTANCE_ID, &node_b.id)
            .body("{}")
            .send()
            .await
            .unwrap_or_else(|e| panic!("POST {path} transport error: {e}"));
        assert_eq!(
            resp.status(),
            StatusCode::UPGRADE_REQUIRED,
            "plaintext POST {path} must return 426 for ratcheted peer"
        );
    }

    // Plaintext ws:// upgrade must also be rejected with 426 Upgrade Required.
    let ws_url = format!(
        "ws://{LOOPBACK}:{}/ws/sync?appInstanceId={}&targetAppInstanceId={}&authVersion=1",
        node_b.port, node_a.id, node_b.id
    );
    let ws_err = tokio_tungstenite::connect_async(ws_url.into_client_request().unwrap())
        .await
        .expect_err("plaintext ws:// upgrade must be rejected for ratcheted peer");
    match ws_err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);
        }
        other => panic!("expected HTTP 426 rejection on plaintext ws://, got: {other:?}"),
    }

    // Client-side ratchet: if the peer's port is replaced by a plaintext-only server (with its
    // server-side ratchet cleared so a misbehaving plaintext client would actually succeed instead
    // of getting 426), a ratcheted client must NEVER emit any plaintext HTTP or ws:// request.
    let b_port = node_b.port;
    let b_downgraded_v3 = node_b.restart(false, b_port).await;
    b_downgraded_v3
        .secure_store
        .delete_peer_transport_security(&node_a.id)
        .unwrap();
    // Stop node_a's background polling and drain existing WS sessions while keeping
    // `ws_sessions` accepting new dials so `connect_now` actually attempts the WebSocket dial.
    node_a.sync_manager.stop();
    node_a.ws_sessions.pause().await;
    node_a.ws_sessions.resume();
    assert!(
        node_a.ws_sessions.is_accepting_sessions(),
        "ws_sessions must remain accepting so connect_now exercises real dial logic"
    );
    b_downgraded_v3.observer.reset();

    assert!(
        node_a
            .telnet_helper
            .telnet_for_peer(
                LOOPBACK,
                b_downgraded_v3.port,
                Some(&b_downgraded_v3.id),
                Duration::from_secs(3),
            )
            .await
            .is_none(),
        "ratcheted peer telnet must fail closed without falling back to plaintext HTTP"
    );
    assert!(
        node_a
            .sync_client_api
            .heartbeat(None, &b_downgraded_v3.id, &b_downgraded_v3.host_port())
            .await
            .is_err(),
        "ratcheted peer heartbeat must fail closed against plaintext server"
    );
    node_a
        .ws_connector
        .connect_now(&b_downgraded_v3.id, b_downgraded_v3.host_port());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !node_a.ws_sessions.is_connected(&b_downgraded_v3.id),
        "ratcheted peer ws connector must fail closed against plaintext server"
    );
    assert!(
        b_downgraded_v3.observer.requests().is_empty(),
        "ratcheted client must never reach plaintext server routes, observed: {:?}",
        b_downgraded_v3.observer.requests()
    );

    node_a.shutdown().await;
    b_downgraded_v3.shutdown().await;
}

// ============================================================================
// 4. MITM & Wrong-Certificate Rejection (mTLS, Forged Client, Bootstrap, Pairing v3)
// ============================================================================

#[tokio::test]
async fn mitm_wrong_certificate_rejected_on_mtls_bootstrap_and_pairing() {
    let node_a = FullNode::start_v4("mitm-client-a").await;
    let node_b = FullNode::start_v4("mitm-server-b").await;
    let mitm = TransparentTlsMitmProxy::start(node_b.port).await;

    // 4a. Pairing v3 through a transparent TLS MITM proxy must be rejected because the server
    //     certificate SPKI observed on the TLS channel does not match the signed Offer SPKI.
    node_b
        .acceptance_window
        .open(WindowOpenSource::Local, 60_000);
    let pairing_start = node_a
        .pairing_service
        .start_pairing(
            &node_b.id,
            &format!("Node {}", node_b.id),
            &mitm.host_port(),
        )
        .await;
    assert!(
        !matches!(pairing_start, PairingV3StartResult::Started { .. }),
        "Pairing v3 through transparent TLS MITM must fail, got {pairing_start:?}"
    );
    assert_eq!(node_a.pinned_spki(&node_b.id), None);

    // 4b. Legacy v3 -> v4 2-Step Bootstrap through a transparent TLS MITM proxy must fail because
    //     the client MAC binds the observed (attacker) SPKI while the server verifies against its
    //     own real SPKI; neither side may persist the attacker's SPKI pin.
    node_a
        .secure_store
        .save_crypt_public_key(&node_b.id, &node_b.crypt_pub_bytes())
        .unwrap();
    node_b
        .secure_store
        .save_crypt_public_key(&node_a.id, &node_a.crypt_pub_bytes())
        .unwrap();
    let bootstrap_err = node_a
        .sync_client_api
        .bootstrap_tls_pin(&node_b.id, &mitm.host_port())
        .await
        .expect_err("2-Step Bootstrap through transparent TLS MITM must fail");
    assert_ne!(node_a.pinned_spki(&node_b.id), Some(mitm.attacker_spki));
    assert_ne!(node_b.pinned_spki(&node_a.id), Some(mitm.attacker_spki));
    assert_eq!(node_a.pinned_spki(&node_b.id), None);
    assert_eq!(node_b.pinned_spki(&node_a.id), None);
    assert_eq!(node_a.min_transport_version(&node_b.id), 3);
    assert_eq!(node_b.min_transport_version(&node_a.id), 3);
    let _ = bootstrap_err;

    // 4c. Complete legitimate Bootstrap directly, then verify that connecting to the MITM proxy
    //     over paired mTLS (HTTP + WSS) is immediately rejected by PinnedSpkiServerVerifier.
    node_a
        .sync_client_api
        .bootstrap_tls_pin(&node_b.id, &node_b.host_port())
        .await
        .expect("legitimate direct bootstrap");
    assert_eq!(node_a.pinned_spki(&node_b.id), Some(node_b.spki()));
    assert_eq!(node_b.pinned_spki(&node_a.id), Some(node_a.spki()));

    assert!(
        node_a
            .sync_client_api
            .heartbeat(None, &node_b.id, &mitm.host_port())
            .await
            .is_err(),
        "paired mTLS HTTP request through MITM proxy must be rejected"
    );
    assert!(
        connect_raw_mtls_wss(
            mitm.port,
            node_b.spki(),
            &node_a.tls_identity,
            &node_a.id,
            &node_b.id,
        )
        .await
        .is_err(),
        "paired mTLS wss:// through MITM proxy must be rejected"
    );

    // 4d. A forged client certificate claiming paired peer A's `appInstanceId` must be rejected
    //     by server B with 401 UNTRUSTED_IDENTITY (never allowed through).
    let rogue_identity = TlsIdentity::generate();
    let rogue_client = build_raw_mtls_reqwest_client(node_b.spki(), &rogue_identity);
    let resp = rogue_client
        .get(format!("https://{LOOPBACK}:{}/sync/heartbeat", node_b.port))
        .header(HEADER_APP_INSTANCE_ID, &node_a.id)
        .header(HEADER_TARGET_APP_INSTANCE_ID, &node_b.id)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let fail: FailResponse = resp.json().await.unwrap();
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );

    mitm.stop();
    node_a.shutdown().await;
    node_b.shutdown().await;
}

// ============================================================================
// 5. Paired-Peer Lateral Impersonation Rejected Across HTTP & WSS
// ============================================================================

#[tokio::test]
async fn paired_peer_lateral_impersonation_rejected_across_http_and_wss() {
    let server_s = FullNode::start_v4("lateral-server-s").await;
    let peer_a = FullNode::start_v4("lateral-peer-a").await;
    let peer_b = FullNode::start_v4("lateral-peer-b").await;

    pair_v4_via_pairing_v3(&peer_a, &server_s).await;
    pair_v4_via_pairing_v3(&peer_b, &server_s).await;

    // Peer A authenticates over mTLS with its own valid, pinned certificate, but claims Peer B's
    // `appInstanceId` in headers/query across control, data, and WebSocket endpoints.
    let client_a = build_raw_mtls_reqwest_client(server_s.spki(), &peer_a.tls_identity);
    let base = format!("https://{LOOPBACK}:{}", server_s.port);

    for (method, path) in [
        ("GET", "/sync/heartbeat"),
        ("GET", "/sync/control/challenge"),
        ("GET", "/pull/paste"),
        ("GET", "/pull/pasteBatch?limit=5"),
        ("POST", "/sync/paste"),
        ("POST", "/sync/file/push"),
    ] {
        let req = match method {
            "GET" => client_a.get(format!("{base}{path}")),
            "POST" => client_a.post(format!("{base}{path}")).body("{}"),
            _ => unreachable!(),
        };
        let resp = req
            .header(HEADER_APP_INSTANCE_ID, &peer_b.id)
            .header(HEADER_TARGET_APP_INSTANCE_ID, &server_s.id)
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "lateral impersonation on {method} {path} must be rejected"
        );
        let fail: FailResponse = resp.json().await.unwrap();
        assert_eq!(
            fail.error_code,
            StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID.code(),
            "expected NOT_MATCH_APP_INSTANCE_ID on {method} {path}"
        );
    }

    // Verify WSS upgrade also rejects Peer A's cert impersonating Peer B in query `appInstanceId`.
    let wss_err = connect_raw_mtls_wss(
        server_s.port,
        server_s.spki(),
        &peer_a.tls_identity,
        &peer_b.id,
        &server_s.id,
    )
    .await
    .expect_err("lateral impersonation on wss:// must be rejected before upgrade");
    assert_eq!(wss_err, "http 400");

    // Confirm legitimate self-identified requests from Peer A still succeed.
    let legit = server_s.host_port();
    peer_a
        .sync_client_api
        .heartbeat(None, &server_s.id, &legit)
        .await
        .expect("Peer A's own heartbeat remains valid");

    peer_a.shutdown().await;
    peer_b.shutdown().await;
    server_s.shutdown().await;
}

// ============================================================================
// 6. Ghost IP / Port-Reuse Connection Pool Isolation
// ============================================================================

#[tokio::test]
async fn ghost_ip_connection_pool_isolation_on_port_reuse() {
    let client = FullNode::start_v4("ghost-client").await;
    let peer_1 = FullNode::start_v4("ghost-peer-1").await;
    let peer_2 = FullNode::start_v4("ghost-peer-2").await;

    pair_v4_via_pairing_v3(&client, &peer_1).await;
    pair_v4_via_pairing_v3(&client, &peer_2).await;

    // Warm up `(peer_1, spki_1)` pooled keep-alive connection on `shared_port`.
    let shared_port = peer_1.port;
    let shared_addr = HostAndPort::new(LOOPBACK.to_owned(), shared_port);
    client
        .sync_client_api
        .heartbeat(None, &peer_1.id, &shared_addr)
        .await
        .expect("initial mTLS heartbeat to peer_1");

    // Peer 1 goes offline and releases `shared_port`; Peer 2 rebinds to the exact same IP:port
    // (simulating LAN DHCP IP reuse / Ghost IP).
    peer_1.shutdown().await;
    let peer_2 = peer_2.restart(true, shared_port).await;
    assert_eq!(peer_2.port, shared_port);

    // Stop client's background polling so the router observer sees only our explicit probes, then
    // warm up `(peer_2, spki_2)` on the reused `shared_port` BEFORE probing `peer_1`. This
    // guarantees an active keep-alive TLS connection to `127.0.0.1:shared_port` already exists in
    // `peer_2`'s pool when `peer_1` is contacted.
    client.sync_manager.stop();
    client
        .sync_client_api
        .heartbeat(None, &peer_2.id, &shared_addr)
        .await
        .expect("warm up peer_2's isolated mTLS pool on reused IP:port");
    peer_2.observer.reset();

    // Calling `shared_addr` as `peer_1` MUST be rejected at TLS handshake by
    // `PinnedSpkiServerVerifier` — it must NEVER reuse `peer_2`'s pooled connection and ZERO
    // HTTP requests may reach `peer_2`'s router.
    let ghost_err = client
        .sync_client_api
        .heartbeat(None, "ghost-peer-1", &shared_addr)
        .await
        .expect_err("Ghost IP certificate mismatch for peer_1 must be rejected");
    assert!(
        !matches!(
            ghost_err,
            ClientApiError::Failure(_) | ClientApiError::DecryptFail
        ),
        "Ghost IP must fail at client TLS handshake, not via server application error: {ghost_err:?}"
    );
    assert!(
        peer_2.observer.requests().is_empty(),
        "Ghost IP request for peer_1 must never reach peer_2's HTTP router, observed: {:?}",
        peer_2.observer.requests()
    );

    // Confirm `peer_2`'s own isolated `(peer_2, spki_2)` pool still delivers requests cleanly.
    client
        .sync_client_api
        .heartbeat(None, &peer_2.id, &shared_addr)
        .await
        .expect("peer_2's own isolated mTLS pool succeeds on the reused IP:port");
    assert_eq!(
        peer_2.observer.count(),
        1,
        "peer_2 should observe exactly the legitimate peer_2 heartbeat"
    );

    client.shutdown().await;
    peer_2.shutdown().await;
}

// ============================================================================
// 7. Simultaneous Upgrade Concurrent Bootstrap & Half-Upgraded Disconnect Self-Healing
// ============================================================================

#[tokio::test]
async fn simultaneous_upgrade_concurrent_bootstrap_and_disconnect_self_healing() {
    // 7a-race. Direct concurrent A->B and B->A `bootstrap_tls_pin` calls (no background polling)
    //          must both succeed and deterministically converge to matching mutual SPKI pins.
    let race_a = FullNode::start_v4("simul-race-a").await;
    let race_b = FullNode::start_v4("simul-race-b").await;
    race_a
        .secure_store
        .save_crypt_public_key(&race_b.id, &race_b.crypt_pub_bytes())
        .unwrap();
    race_b
        .secure_store
        .save_crypt_public_key(&race_a.id, &race_a.crypt_pub_bytes())
        .unwrap();
    let race_a_addr = race_a.host_port();
    let race_b_addr = race_b.host_port();
    let (res_ab, res_ba) = tokio::join!(
        race_a
            .sync_client_api
            .bootstrap_tls_pin(&race_b.id, &race_b_addr),
        race_b
            .sync_client_api
            .bootstrap_tls_pin(&race_a.id, &race_a_addr),
    );
    assert_eq!(
        res_ab.expect("concurrent A->B bootstrap must succeed"),
        race_b.spki()
    );
    assert_eq!(
        res_ba.expect("concurrent B->A bootstrap must succeed"),
        race_a.spki()
    );
    assert_eq!(race_a.min_transport_version(&race_b.id), 4);
    assert_eq!(race_b.min_transport_version(&race_a.id), 4);
    assert_eq!(race_a.pinned_spki(&race_b.id), Some(race_b.spki()));
    assert_eq!(race_b.pinned_spki(&race_a.id), Some(race_a.spki()));
    race_a.shutdown().await;
    race_b.shutdown().await;

    // 7a. Full `SyncManager` simultaneous upgrade: wait until both sides have materialized their
    //     `SyncHandler`s, then concurrently invoke `refresh_one` and assert both succeed.
    let node_a = FullNode::start_v4("simul-a").await;
    let node_b = FullNode::start_v4("simul-b").await;
    seed_legacy_v3_pairing(&node_a, &node_b);
    wait_until(
        TEST_TIMEOUT,
        "both nodes materialize SyncHandler before concurrent refresh",
        || async {
            node_a.sync_manager.get_sync_handler(&node_b.id).is_some()
                && node_b.sync_manager.get_sync_handler(&node_a.id).is_some()
        },
    )
    .await;

    let (ok_a, ok_b) = tokio::join!(
        node_a.sync_manager.refresh_one(&node_b.id),
        node_b.sync_manager.refresh_one(&node_a.id),
    );
    assert!(ok_a, "node_a refresh_one must succeed after handler exists");
    assert!(ok_b, "node_b refresh_one must succeed after handler exists");

    wait_until(
        TEST_TIMEOUT,
        "simultaneous upgrade converges both peers to v4 mTLS + CONNECTED",
        || async {
            node_a.min_transport_version(&node_b.id) == 4
                && node_b.min_transport_version(&node_a.id) == 4
                && node_a.pinned_spki(&node_b.id) == Some(node_b.spki())
                && node_b.pinned_spki(&node_a.id) == Some(node_a.spki())
                && node_a.connect_state_of(&node_b.id) == Some(sync_state::CONNECTED)
                && node_b.connect_state_of(&node_a.id) == Some(sync_state::CONNECTED)
        },
    )
    .await;

    let simul_text = "simultaneous-upgrade-sync-ok";
    let _ = node_a
        .paste_release_service
        .create_local_paste_data(&node_a.id, text_item(simul_text), "SimulApp")
        .unwrap()
        .unwrap();
    wait_until(
        TEST_TIMEOUT,
        "node B receives text after concurrent bootstrap",
        || async {
            node_b
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && read_text_from_paste(p).as_deref() == Some(simul_text))
        },
    )
    .await;

    node_a.shutdown().await;
    node_b.shutdown().await;

    // 7b. Half-upgraded confirm packet loss + disconnect/reconnect self-healing:
    //     Server S already persisted C's SPKI and ratcheted `min_transport_version = 4`, whereas
    //     Client C lost the confirm response and stayed at `min_transport_version = 3` with no pin.
    //     S then goes offline briefly and comes back on a new port; C reconnects, recovers via
    //     idempotent same-cert Bootstrap replay without deleting pairing keys, and resumes sync.
    let client_c = FullNode::start_v4("heal-client-c").await;
    let server_s = FullNode::start_v4("heal-server-s").await;
    seed_legacy_v3_pairing(&client_c, &server_s);

    // Simulate confirm response loss: only server S persisted C's pin at v4.
    server_s
        .secure_store
        .save_peer_tls_pin(&client_c.id, &client_c.spki(), MAX_TRANSPORT_VERSION)
        .unwrap();
    assert_eq!(server_s.min_transport_version(&client_c.id), 4);
    assert_eq!(client_c.min_transport_version(&server_s.id), 3);
    assert_eq!(client_c.pinned_spki(&server_s.id), None);

    // Simulate network outage / server restart on a new ephemeral port.
    let server_s = server_s.restart(true, 0).await;
    assert_eq!(server_s.min_transport_version(&client_c.id), 4);

    // Client C discovers S's new endpoint after network recovery and reconciles with auth.
    let s_sync_info = server_s.sync_info();
    let s_target = server_s.host_port();
    assert_eq!(
        client_c
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &s_sync_info,
                &s_target,
                crosspaste_app::sync::sync_manager::ManualPairedTargetMode::AddOrReconnect,
            )
            .await,
        crosspaste_app::sync::sync_manager::ManualPairedOutcome::AuthenticatedConnected
    );

    wait_until(
        TEST_TIMEOUT,
        "half-upgraded client C self-heals to v4 mTLS without losing pairing keys",
        || async {
            client_c.min_transport_version(&server_s.id) == 4
                && client_c.pinned_spki(&server_s.id) == Some(server_s.spki())
                && server_s.pinned_spki(&client_c.id) == Some(client_c.spki())
                && client_c.connect_state_of(&server_s.id) == Some(sync_state::CONNECTED)
                && client_c
                    .secure_store
                    .exist_crypt_public_key(&server_s.id)
                    .unwrap()
        },
    )
    .await;

    // Verify end-to-end clipboard delivery immediately works after self-healing.
    let healed_text = "self-healed-after-disconnect";
    let _ = client_c
        .paste_release_service
        .create_local_paste_data(&client_c.id, text_item(healed_text), "HealApp")
        .unwrap()
        .unwrap();
    wait_until(
        TEST_TIMEOUT,
        "server S receives text after self-healing",
        || async {
            server_s
                .paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .any(|p| p.remote && read_text_from_paste(p).as_deref() == Some(healed_text))
        },
    )
    .await;

    client_c.shutdown().await;
    server_s.shutdown().await;
}
