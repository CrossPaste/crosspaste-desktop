//! End-to-end integration tests for manual `host[:port]` device addition and Pairing v3 through
//! the running daemon's `/cli/*` HTTP API without mDNS (`#4855`).

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use crosspaste_app::cli::api::{
    CliCopyRequest, CliCopyResponse, CliDeviceAddRequest, CliDeviceAddResultDto, CliDeviceDto,
    CliMessageDto, CliPairInitiateRequest, CliPairSessionDto, CliPairSubmitRequest,
    CliPairSubmitResultDto, CliPairTokenDto, CliPasteDetailDto,
};
use crosspaste_app::cli::routing::cli_router;
use crosspaste_app::cli::{CliPairingService, CliRouterState};
use crosspaste_app::config::{AppConfig, ConfigManager, PasteSyncConfig};
use crosspaste_app::endpoint_info_factory::EndpointInfoFactory;
use crosspaste_app::net::client_api::pairing_v3::PairingV3ClientApi;
use crosspaste_app::net::client_api::pull::PullClientApi;
use crosspaste_app::net::client_api::push::PushClientApi;
use crosspaste_app::net::client_api::sync::SyncClientApi;
use crosspaste_app::net::network_interface::{
    DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceKind, NetworkInterfaceService,
};
use crosspaste_app::net::paste_client::PasteClient;
use crosspaste_app::net::resources_client::DesktopResourcesClient;
use crosspaste_app::net::sync_api::MAX_TRANSPORT_VERSION;
use crosspaste_app::net::sync_info_advertiser::SyncInfoAdvertiser;
use crosspaste_app::net::sync_info_factory::SyncInfoFactory;
use crosspaste_app::net::telnet_helper::TelnetHelper;
use crosspaste_app::net::ws::{
    WsClientConnector, WsInboundPasteChannel, WsSessionManager, spawn_ws_inbound_paste_dispatcher,
};
use crosspaste_app::pairing::acceptance_window::PairingAcceptanceWindow;
use crosspaste_app::pairing::protocol_service::{PairingProtocolV3Service, PairingV3Timings};
use crosspaste_app::pairing::rate_limiter::{
    DEFAULT_MAX_GLOBAL, DEFAULT_WINDOW_MILLIS, PairingRateLimiter,
};
use crosspaste_app::pairing::receipt_cache::PairingReceiptCache;
use crosspaste_app::pairing::session_store::PairingSessionStore;
use crosspaste_app::pairing::{MAX_ACCEPTOR_PROOF_FAILURES, system_clock};
use crosspaste_app::paste::image_handler::DesktopImageHandler;
use crosspaste_app::paste::paste_release_service::PasteReleaseService;
use crosspaste_app::paste::plugin::process_plugin::process_plugins_with_hooks;
use crosspaste_app::platform_utils::platform;
use crosspaste_app::plugin::{
    PluginEnvironment, PluginRepository, PluginSessionRegistry, ServicePluginSupervisor,
};
use crosspaste_app::rendering::{OpenGraphScheduler, OpenGraphService};
use crosspaste_app::routing::control_challenge_store::ControlChallengeStore;
use crosspaste_app::routing::paste::PasteRouting;
use crosspaste_app::routing::pull::PullRouting;
use crosspaste_app::routing::sync::SyncRouting;
use crosspaste_app::secure::SecureStore;
use crosspaste_app::server::{PasteServer, server_module};
use crosspaste_app::sync::file_push_service::FilePushService;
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
use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
use crosspaste_platform::image::{ImageWriter, RgbaImage};
use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::secure::SqlSecureDao;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, sync_state};
use crosspaste_storage::{DB_NAME, Database};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;
use tower::ServiceExt;

const TEST_TIMEOUT: Duration = Duration::from_secs(12);

struct NoopImageWriter;

impl ImageWriter for NoopImageWriter {
    fn write_image(&self, _data: &[u8], _format: &str, _path: &std::path::Path) -> bool {
        false
    }

    fn encode_png(&self, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn decode_rgba(&self, _data: &[u8]) -> Option<RgbaImage> {
        None
    }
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

struct CliTestPeer {
    id: String,
    lan_ip: String,
    dir: tempfile::TempDir,
    key_pair: SecureKeyPair,
    tls_identity: TlsIdentity,
    config_manager: Arc<ConfigManager>,
    sync_manager: Arc<SyncManager>,
    ws_sessions: Arc<WsSessionManager>,
    cli_app: Router,
    server: Option<PasteServer>,
    sync_worker: Option<JoinHandle<()>>,
    ws_paste_dispatcher: Option<(tokio::sync::oneshot::Sender<()>, JoinHandle<()>)>,
    port: u16,
}

impl CliTestPeer {
    async fn start(id: &str, lan_ip: &str, enable_discovery: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let key_pair = SecureKeyPair::generate();
        let tls_identity = TlsIdentity::generate();
        Self::start_with_parts(id, lan_ip, dir, key_pair, tls_identity, enable_discovery).await
    }

    async fn restart_on_new_port(mut self, enable_discovery: bool) -> Self {
        self.stop_tasks().await;
        Self::start_with_parts(
            &self.id,
            &self.lan_ip,
            self.dir,
            self.key_pair,
            self.tls_identity,
            enable_discovery,
        )
        .await
    }

    async fn start_with_parts(
        id: &str,
        lan_ip: &str,
        dir: tempfile::TempDir,
        key_pair: SecureKeyPair,
        tls_identity: TlsIdentity,
        enable_discovery: bool,
    ) -> Self {
        let mut config = AppConfig::default();
        config.sync.port = 0;
        config.sync.enable_discovery = enable_discovery;
        config.pasteboard.listening = false;
        config.general.enable_auto_start_up = false;
        config.general.enable_url_preview = false;
        config.sync.enable_auto_paste_pull = false;

        let config_manager = Arc::new(ConfigManager::for_user_dir(dir.path(), config.clone()));
        let app_info = AppInfo {
            app_instance_id: id.to_owned(),
            app_version: "3.0.0".into(),
            app_revision: "cli-manual-e2e".into(),
            user_name: "e2e-tester".into(),
            pairing_version: Some(3),
            max_transport_version: Some(MAX_TRANSPORT_VERSION),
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
        let paste_tag_dao = Arc::new(SqlPasteTagDao::new(db.clone()));
        let secure_store = Arc::new(SecureStore::with_tls_identity(
            Arc::new(SecureKeyPair::from_bytes(&key_pair.to_bytes()).unwrap()),
            Arc::new(TlsIdentity::from_bytes(&tls_identity.to_bytes()).unwrap()),
            Arc::new(SqlSecureDao::new(db.clone())),
        ));

        let (port_tx, port_rx) = watch::channel(0u16);
        let interfaces = vec![NetworkInterfaceInfo {
            name: "eth0".into(),
            network_prefix_length: 24,
            host_address: lan_ip.to_owned(),
            is_likely_virtual: false,
            kind: NetworkInterfaceKind::Ethernet,
        }];
        let network_interface_service = Arc::new(
            NetworkInterfaceService::with_enumerate(
                DiscoverySelection {
                    enable_discovery,
                    network_interfaces: Vec::new(),
                },
                Box::new(move || interfaces.clone()),
            )
            .with_config_manager(config_manager.clone()),
        );
        let endpoint_info_factory = EndpointInfoFactory::new(port_rx, platform().clone())
            .with_device_id(format!("dev-{id}"));
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            app_info.clone(),
            endpoint_info_factory,
        ));

        let paste_client = Arc::new(PasteClient::new(id.to_owned(), secure_store.clone()));
        let sync_info_advertiser = Arc::new(SyncInfoAdvertiser::new(
            network_interface_service.clone(),
            sync_info_factory.clone(),
        ));
        let sync_client_api = Arc::new(SyncClientApi::new(paste_client.clone()));
        let pairing_v3_client_api = Arc::new(
            PairingV3ClientApi::new(paste_client.clone())
                .with_sync_info_advertiser(sync_info_advertiser),
        );
        let telnet_helper = Arc::new(TelnetHelper::new(
            network_interface_service.clone(),
            paste_client.clone(),
            sync_info_factory.clone(),
        ));

        let ws_sessions = Arc::new(WsSessionManager::default());
        let sync_progress = Arc::new(PasteSyncProgressManager::new());
        let file_push_service = Arc::new(
            FilePushService::new(
                PushClientApi::new(paste_client.clone(), config.sync.enable_encrypt_sync),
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
            Arc::new(crosspaste_crypto::pairing::Spake2PakeProvider::new()),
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

        let sync_device_manager = Arc::new(SyncDeviceManager::new(
            paste_dao.clone(),
            secure_store.clone(),
            sync_client_api.clone(),
            sync_runtime_dao.clone(),
            ws_sessions.clone(),
        ));
        let sync_resolver = Arc::new(
            SyncResolver::new(
                network_interface_service.clone(),
                secure_store.clone(),
                sync_client_api.clone(),
                sync_device_manager,
                sync_info_factory.clone(),
                sync_runtime_dao.clone(),
                telnet_helper,
                ws_connector.clone(),
            )
            .with_pairing_v3(pairing_service.clone()),
        );
        let sync_manager = Arc::new(SyncManager::new(sync_resolver, sync_runtime_dao.clone()));

        let shared_pull_client = Arc::new(PullClientApi::new(
            paste_client.clone(),
            config.sync.enable_encrypt_sync,
        ));
        let icon_pull = Arc::new(SourceIconPull::new(
            shared_pull_client.clone(),
            paste_dao.clone(),
        ));
        let ws_sessions_for_peer = ws_sessions.clone();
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

        let pull_routing = Arc::new(PullRouting::new(
            id.to_owned(),
            paste_dao.clone(),
            sync_manager.clone(),
            PasteSyncConfig::default(),
        ));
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
            config_manager: Some(config_manager.clone()),
            acceptance_window,
            show_pairing_code_tx: None,
            qr_token_service: None,
            qr_rate_limiter: None,
            version_coordinator: None,
            pairing_v3_service: Some(pairing_service.clone()),
            nearby_devices: None,
        });

        let router = server_module(
            pairing_service.clone(),
            secure_store.clone(),
            sync_routing,
            pull_routing,
            paste_routing,
            ws_connector,
        );
        let mut server = PasteServer::new(0, router, port_tx);
        server = server.with_tls(secure_store).expect("with_tls");

        let ws_paste_dispatcher = spawn_ws_inbound_paste_dispatcher(
            ws_inbound_paste_rx,
            paste_sync.clone(),
            paste_pull_service,
        );
        let port = server.start().await.expect("PasteServer::start");
        sync_manager.start();
        let sync_worker = tokio::spawn(paste_sync.run_sync_jobs(sync_queue));

        // Zero mDNS (`discovery = None`): every contact must come from manual `host[:port]`.
        let cli_pairing_service = Arc::new(CliPairingService::new(
            app_info.app_instance_id.clone(),
            config_manager.clone(),
            None,
            pairing_service,
            sync_client_api,
            sync_manager.clone(),
        ));
        let image_writer: Arc<dyn ImageWriter> = Arc::new(NoopImageWriter);
        let open_graph_service = Arc::new(OpenGraphService::new(
            config_manager.clone(),
            paste_dao.clone(),
            paths.clone(),
            Arc::new(DesktopImageHandler::new(image_writer.clone())),
            Arc::new(DesktopResourcesClient::new(config_manager.clone())),
        ));
        let plugin_repository = Arc::new(PluginRepository::new(
            PluginEnvironment::desktop_default(
                crosspaste_core::platform::Platform {
                    name: crosspaste_core::platform::Platform::LINUX.to_owned(),
                    arch: "x86_64".to_owned(),
                    bit_mode: 64,
                    version: "6.0".to_owned(),
                },
                app_info.app_version.clone(),
            ),
            Arc::new(crosspaste_storage::plugin::PluginStateDao::new(db.clone())),
            paths.clone(),
        ));
        let plugin_supervisor = Arc::new(ServicePluginSupervisor::new(
            plugin_repository.clone(),
            Arc::new(PluginSessionRegistry::new()),
            paths.clone(),
        ));
        let cli_app = cli_router(CliRouterState {
            app_info,
            cli_pairing_service,
            config_manager: config_manager.clone(),
            supports_paste_copy: Arc::new(AtomicBool::new(false)),
            apply_launch_at_login: Arc::new(AtomicBool::new(false)),
            pasteboard_service: None,
            paste_dao,
            paste_release_service,
            paste_tag_dao,
            open_graph_scheduler: Arc::new(OpenGraphScheduler::new(open_graph_service)),
            plugin_repository,
            plugin_supervisor,
            sync_manager: sync_manager.clone(),
            sync_runtime_info_dao: sync_runtime_dao,
            user_data_path_provider: paths,
            image_writer,
            image_transcode_semaphore: Arc::new(Semaphore::new(1)),
        });

        Self {
            id: id.to_owned(),
            lan_ip: lan_ip.to_owned(),
            dir,
            key_pair,
            tls_identity,
            config_manager,
            sync_manager,
            ws_sessions: ws_sessions_for_peer,
            cli_app,
            server: Some(server),
            sync_worker: Some(sync_worker),
            ws_paste_dispatcher: Some(ws_paste_dispatcher),
            port,
        }
    }

    async fn cli_get<T: DeserializeOwned>(&self, path: &str) -> (StatusCode, T) {
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let resp = self.cli_app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!(
                "failed to decode GET {path} ({status}) body '{}': {e}",
                String::from_utf8_lossy(&bytes)
            )
        });
        (status, parsed)
    }

    async fn cli_post<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        body: &Req,
    ) -> (StatusCode, Resp) {
        let req = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(body).unwrap()))
            .unwrap();
        let resp = self.cli_app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!(
                "failed to decode POST {path} ({status}) body '{}': {e}",
                String::from_utf8_lossy(&bytes)
            )
        });
        (status, parsed)
    }

    async fn stop_tasks(&mut self) {
        self.sync_manager.stop();
        self.ws_sessions.stop().await;
        if let Some(worker) = self.sync_worker.take() {
            worker.abort();
        }
        if let Some((stop_tx, handle)) = self.ws_paste_dispatcher.take() {
            let _ = stop_tx.send(());
            handle.abort();
        }
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
    }
}

#[tokio::test]
async fn manual_devices_add_and_pair_without_mdns_completes_v4_pairing_and_sync() {
    // Peer A has discovery off and no mDNS; Peer B is discoverable (different simulated LAN IP
    // reached via loopback, exercising NAT/port-forwarded `advertise_host_info` too).
    let mut peer_a = CliTestPeer::start("daemon-initiator", "10.200.0.10", false).await;
    let mut peer_b = CliTestPeer::start("daemon-acceptor", "10.200.0.20", true).await;
    let peer_b_addr = format!("127.0.0.1:{}", peer_b.port);

    // 1. `POST /cli/devices/add` seeds Peer B without mDNS and resolves it to UNVERIFIED.
    let (status, added): (StatusCode, CliDeviceAddResultDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: peer_b_addr.clone(),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(added.app_instance_id, peer_b.id);
    assert_eq!(added.host, "127.0.0.1");
    assert_eq!(added.port, i32::from(peer_b.port));
    assert_eq!(added.connect_state, sync_state::UNVERIFIED);
    assert!(!added.already_paired);
    assert!(
        peer_a
            .sync_manager
            .current_ignore_verify()
            .contains(&peer_b.id),
        "CLI manual add must suppress unsolicited GUI auto-verify modals"
    );

    let (status, devices): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].app_instance_id, peer_b.id);
    assert_eq!(devices[0].connect_state, sync_state::UNVERIFIED);

    // 2. Acceptor arms v3 acceptance window via `GET /cli/pair/token?arm=start`.
    let (status, empty_snap): (StatusCode, CliPairTokenDto) =
        peer_b.cli_get("/cli/pair/token?arm=start").await;
    assert_eq!(status, StatusCode::OK);
    assert!(empty_snap.requests.is_empty());

    // 3. Initiator starts pairing directly by `--address` (`POST /cli/pair/initiate { address }`).
    let (status, session): (StatusCode, CliPairSessionDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: None,
                address: Some(peer_b_addr.clone()),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(session.app_instance_id, peer_b.id);
    assert_eq!(session.credential_type, "V3_PIN");

    // 4. Acceptor reads the active 6-digit PIN from `GET /cli/pair/token`.
    let (status, token_snap): (StatusCode, CliPairTokenDto) =
        peer_b.cli_get("/cli/pair/token").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(token_snap.requests.len(), 1);
    assert_eq!(token_snap.requests[0].app_instance_id, peer_a.id);
    let pin = token_snap.requests[0].token.clone();
    assert_eq!(pin.len(), 6);

    // 5. Initiator submits the PIN (`POST /cli/pair/submit`).
    let (status, submit): (StatusCode, CliPairSubmitResultDto) = peer_a
        .cli_post(
            "/cli/pair/submit",
            &CliPairSubmitRequest {
                session_id: session.session_id,
                code: pin,
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(submit.paired, "expected pairing success: {submit:?}");

    // 6. Both peers reach CONNECTED without mDNS.
    wait_until(TEST_TIMEOUT, "Peer A sees Peer B CONNECTED", || async {
        let (_, list): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
        list.iter()
            .any(|d| d.app_instance_id == peer_b.id && d.connect_state == sync_state::CONNECTED)
    })
    .await;
    wait_until(TEST_TIMEOUT, "Peer B sees Peer A CONNECTED", || async {
        let (_, list): (StatusCode, Vec<CliDeviceDto>) = peer_b.cli_get("/cli/devices").await;
        list.iter()
            .any(|d| d.app_instance_id == peer_a.id && d.connect_state == sync_state::CONNECTED)
    })
    .await;

    // 7. Re-initiating by address on an already-connected peer returns 409 Conflict.
    let (status, conflict): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: None,
                address: Some(peer_b_addr),
            },
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(conflict.message.contains("already paired"));

    // 8. Copying on Peer A syncs end-to-end to Peer B with zero mDNS.
    let (status, created): (StatusCode, CliCopyResponse) = peer_a
        .cli_post(
            "/cli/copy",
            &CliCopyRequest {
                text: "manual-address-sync-ok".into(),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(created.id > 0);

    wait_until(
        TEST_TIMEOUT,
        "Peer B receives synced paste from Peer A",
        || async {
            let req = Request::builder()
                .method(Method::GET)
                .uri("/cli/paste/latest")
                .body(Body::empty())
                .unwrap();
            let resp = peer_b.cli_app.clone().oneshot(req).await.unwrap();
            if resp.status() != StatusCode::OK {
                return false;
            }
            let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
            serde_json::from_slice::<CliPasteDetailDto>(&bytes)
                .ok()
                .and_then(|d| d.content)
                .is_some_and(|c| c == "manual-address-sync-ok")
        },
    )
    .await;

    peer_a.stop_tasks().await;
    peer_b.stop_tasks().await;
}

#[tokio::test]
async fn manual_add_replaces_unverified_port_and_reconnects_paired_peer_on_port_change() {
    let mut peer_a = CliTestPeer::start("daemon-port-a", "10.200.1.10", false).await;
    let peer_b = CliTestPeer::start("daemon-port-b", "10.200.1.20", true).await;
    let first_port = peer_b.port;

    // 1. Add Peer B at `first_port` -> UNVERIFIED.
    let (status, added): (StatusCode, CliDeviceAddResultDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: format!("127.0.0.1:{first_port}"),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(added.connect_state, sync_state::UNVERIFIED);
    assert_eq!(added.port, i32::from(first_port));

    // 2. Peer B restarts on a brand new port BEFORE pairing completes.
    let peer_b = peer_b.restart_on_new_port(true).await;
    let second_port = peer_b.port;
    assert_ne!(second_port, first_port);

    let (status, _): (StatusCode, CliPairTokenDto) =
        peer_b.cli_get("/cli/pair/token?arm=start").await;
    assert_eq!(status, StatusCode::OK);

    // Initiating by the new address must NOT pick up the stale `first_port` UNVERIFIED snapshot.
    let (status, session): (StatusCode, CliPairSessionDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: None,
                address: Some(format!("127.0.0.1:{second_port}")),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (_, token_snap): (StatusCode, CliPairTokenDto) = peer_b.cli_get("/cli/pair/token").await;
    let pin = token_snap.requests[0].token.clone();
    let (status, submit): (StatusCode, CliPairSubmitResultDto) = peer_a
        .cli_post(
            "/cli/pair/submit",
            &CliPairSubmitRequest {
                session_id: session.session_id,
                code: pin,
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(submit.paired);

    wait_until(TEST_TIMEOUT, "Peer A connected on second_port", || async {
        let (_, list): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
        list.iter().any(|d| {
            d.app_instance_id == peer_b.id
                && d.connect_state == sync_state::CONNECTED
                && d.port == i32::from(second_port)
        })
    })
    .await;

    // 3. Peer B restarts on a third port AFTER pairing; Peer A drops to DISCONNECTED, then
    //    `POST /cli/devices/add` updates the address and reconnects the paired peer cleanly.
    let mut peer_b = peer_b.restart_on_new_port(true).await;
    let third_port = peer_b.port;
    assert_ne!(third_port, second_port);

    peer_a
        .sync_manager
        .refresh(std::slice::from_ref(&peer_b.id))
        .await;
    wait_until(TEST_TIMEOUT, "Peer A observes DISCONNECTED", || async {
        let (_, list): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
        list.iter()
            .any(|d| d.app_instance_id == peer_b.id && d.connect_state == sync_state::DISCONNECTED)
    })
    .await;

    let (status, updated): (StatusCode, CliDeviceAddResultDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: format!("127.0.0.1:{third_port}"),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(updated.already_paired);
    assert_eq!(updated.port, i32::from(third_port));
    assert_eq!(updated.connect_state, sync_state::CONNECTED);

    peer_a.stop_tasks().await;
    peer_b.stop_tasks().await;
}

#[tokio::test]
async fn manual_add_and_pair_enforce_discoverability_self_and_validation_guards() {
    let mut peer_a = CliTestPeer::start("daemon-guard-a", "10.200.2.10", true).await;
    let mut peer_b = CliTestPeer::start("daemon-guard-b", "10.200.2.20", false).await;

    // 1. Peer B has discovery disabled -> 422 Unprocessable Entity with enableDiscovery guidance.
    let peer_b_addr = format!("127.0.0.1:{}", peer_b.port);
    let (status, msg): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: peer_b_addr.clone(),
            },
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        msg.message.contains("sync.enableDiscovery"),
        "{}",
        msg.message
    );

    let (status, msg): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: None,
                address: Some(peer_b_addr.clone()),
            },
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        msg.message.contains("sync.enableDiscovery"),
        "{}",
        msg.message
    );

    // 2. Flipping discovery on at runtime immediately allows manual add.
    peer_b
        .config_manager
        .update(|cfg| cfg.sync.enable_discovery = true)
        .unwrap();
    let (status, added): (StatusCode, CliDeviceAddResultDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: peer_b_addr,
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(added.app_instance_id, peer_b.id);

    // 3. Self address is rejected with 400 Bad Request on both routes.
    let self_addr = format!("127.0.0.1:{}", peer_a.port);
    let (status, msg): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: self_addr.clone(),
            },
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(msg.message.contains("itself"), "{}", msg.message);

    let (status, msg): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: None,
                address: Some(self_addr),
            },
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(msg.message.contains("itself"), "{}", msg.message);

    // 4. Malformed addresses and invalid initiate combinations return 400 Bad Request.
    for bad in ["", "http://127.0.0.1:13129", "127.0.0.1:0", "[::1]:13129"] {
        let (status, _): (StatusCode, CliMessageDto) = peer_a
            .cli_post(
                "/cli/devices/add",
                &CliDeviceAddRequest {
                    address: bad.into(),
                },
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "address: {bad}");
    }

    let (status, _): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: Some("peer-1".into()),
                address: Some("127.0.0.1:13129".into()),
            },
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: None,
                address: None,
            },
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 5. Unreachable closed port returns 502 Bad Gateway.
    let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let unused_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);
    let (status, msg): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: format!("127.0.0.1:{unused_port}"),
            },
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(msg.message.contains("Could not reach"), "{}", msg.message);

    peer_a.stop_tasks().await;
    peer_b.stop_tasks().await;
}

/// Regression test for P1-1 + P1-2 (part 2) via `/cli/devices/add` + `/cli/pair/initiate`:
/// - Spoofing a paired peer's `appInstanceId` via `/cli/devices/add` while the peer is CONNECTED
///   or DISCONNECTED returns `409 Conflict` and never overwrites its stored port or state.
/// - When a paired v4 peer is UNVERIFIED with a stale `provisional_unverified_endpoint`, an
///   explicit `/cli/devices/add` targeting the reinstalled peer replaces the stale provisional
///   target (without overwriting SQLite before Pairing v3), allowing two-step `pair --target` to
///   dial the explicit target and complete re-pairing cleanly.
#[tokio::test]
async fn cli_manual_add_rejects_spoofed_paired_id_and_two_step_repair_clears_stale_provisional_target()
 {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
    use crosspaste_core::platform::Platform;

    let mut peer_a = CliTestPeer::start("daemon-sec-a", "10.200.3.10", false).await;
    let mut peer_b = CliTestPeer::start("daemon-sec-b", "10.200.3.20", true).await;
    let original_b_port = peer_b.port;

    // 1. Pair A <-> B cleanly without mDNS.
    let (status, _): (StatusCode, CliPairTokenDto) =
        peer_b.cli_get("/cli/pair/token?arm=start").await;
    assert_eq!(status, StatusCode::OK);
    let (status, session): (StatusCode, CliPairSessionDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: None,
                address: Some(format!("127.0.0.1:{original_b_port}")),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, token_snap): (StatusCode, CliPairTokenDto) = peer_b.cli_get("/cli/pair/token").await;
    let pin = token_snap.requests[0].token.clone();
    let (status, submit): (StatusCode, CliPairSubmitResultDto) = peer_a
        .cli_post(
            "/cli/pair/submit",
            &CliPairSubmitRequest {
                session_id: session.session_id,
                code: pin,
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(submit.paired);

    wait_until(
        TEST_TIMEOUT,
        "Peer A connected to original Peer B",
        || async {
            let (_, list): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
            list.iter().any(|d| {
                d.app_instance_id == peer_b.id
                    && d.connect_state == sync_state::CONNECTED
                    && d.port == i32::from(original_b_port)
            })
        },
    )
    .await;

    // 2. Spoofed server claiming peer_b.id with fresh keys cannot overwrite CONNECTED peer_b.
    let mut attacker_b = CliTestPeer::start(&peer_b.id, "10.200.3.99", true).await;
    assert_ne!(attacker_b.port, original_b_port);

    let (status, msg): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: format!("127.0.0.1:{}", attacker_b.port),
            },
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "message: {}", msg.message);
    let (_, devices): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].port, i32::from(original_b_port));
    assert_eq!(devices[0].connect_state, sync_state::CONNECTED);

    // 3. Stop real peer_b -> DISCONNECTED; spoofed `/cli/devices/add` still returns 409 Conflict
    //    without overwriting port or flipping to UNVERIFIED.
    peer_b.stop_tasks().await;
    peer_a
        .sync_manager
        .refresh(std::slice::from_ref(&peer_b.id))
        .await;
    wait_until(TEST_TIMEOUT, "Peer A observes DISCONNECTED", || async {
        let (_, list): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
        list.iter()
            .any(|d| d.app_instance_id == peer_b.id && d.connect_state == sync_state::DISCONNECTED)
    })
    .await;

    let (status, msg): (StatusCode, CliMessageDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: format!("127.0.0.1:{}", attacker_b.port),
            },
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "message: {}", msg.message);
    let (_, devices): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
    assert_eq!(devices[0].port, i32::from(original_b_port));
    assert_eq!(devices[0].connect_state, sync_state::DISCONNECTED);
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(&peer_b.id),
        None
    );

    // 4. Simulate stale mDNS provisional target pointing at `attacker_b` (leaving peer_b UNVERIFIED
    //    with `provisional_unverified_endpoint == attacker_b.port`), while the truly reinstalled
    //    `reinstalled_b` listens on a new port.
    let stale_mdns_info = SyncInfo {
        app_info: AppInfo {
            app_instance_id: peer_b.id.clone(),
            app_version: "3.0.0".into(),
            app_revision: "cli-manual-e2e".into(),
            user_name: "e2e-tester".into(),
            pairing_version: Some(3),
            max_transport_version: Some(MAX_TRANSPORT_VERSION),
            tls_cert_spki_sha256: None,
        },
        endpoint_info: EndpointInfo {
            device_id: format!("dev-{}", peer_b.id),
            device_name: "StalePeer".into(),
            platform: Platform {
                name: Platform::LINUX.into(),
                arch: "x86_64".into(),
                bit_mode: 64,
                version: "6.8".into(),
            },
            host_info_list: vec![HostInfo {
                network_prefix_length: 8,
                host_address: "127.0.0.1".into(),
                last_seen: 0,
            }],
            port: i32::from(attacker_b.port),
        },
    };
    peer_a
        .sync_manager
        .refresh_from_discovery(stale_mdns_info, &["127.0.0.1".parse().unwrap()]);
    wait_until(
        TEST_TIMEOUT,
        "Peer A enters UNVERIFIED with stale provisional endpoint",
        || async {
            let (_, list): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
            list.iter().any(|d| {
                d.app_instance_id == peer_b.id && d.connect_state == sync_state::UNVERIFIED
            }) && peer_a
                .sync_manager
                .provisional_unverified_endpoint(&peer_b.id)
                == Some(crosspaste_app::net::HostAndPort::new(
                    "127.0.0.1",
                    attacker_b.port,
                ))
        },
    )
    .await;

    let mut reinstalled_b = CliTestPeer::start(&peer_b.id, "10.200.3.25", true).await;
    assert_ne!(reinstalled_b.port, original_b_port);
    assert_ne!(reinstalled_b.port, attacker_b.port);

    // 5. CLI two-step recovery: `POST /cli/devices/add` with `reinstalled_b.port` replaces the
    //    stale provisional target (keeping SQLite port untouched until Pairing v3 succeeds), then
    //    `POST /cli/pair/initiate { app_instance_id }` dials `reinstalled_b`, NOT `attacker_b`.
    let (status, retargeted): (StatusCode, CliDeviceAddResultDto) = peer_a
        .cli_post(
            "/cli/devices/add",
            &CliDeviceAddRequest {
                address: format!("127.0.0.1:{}", reinstalled_b.port),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!retargeted.already_paired);
    assert_eq!(retargeted.connect_state, sync_state::UNVERIFIED);
    assert_eq!(retargeted.port, i32::from(reinstalled_b.port));
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(&peer_b.id),
        Some(crosspaste_app::net::HostAndPort::new(
            "127.0.0.1",
            reinstalled_b.port
        ))
    );
    // Persisted SQLite port remains original_b_port until Pairing v3 completes.
    let (_, devices): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
    assert_eq!(devices[0].port, i32::from(original_b_port));

    let (status, _): (StatusCode, CliPairTokenDto) =
        reinstalled_b.cli_get("/cli/pair/token?arm=start").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _): (StatusCode, CliPairTokenDto) =
        attacker_b.cli_get("/cli/pair/token?arm=start").await;
    assert_eq!(status, StatusCode::OK);

    let (status, repair_session): (StatusCode, CliPairSessionDto) = peer_a
        .cli_post(
            "/cli/pair/initiate",
            &CliPairInitiateRequest {
                app_instance_id: Some(peer_b.id.clone()),
                address: None,
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (_, attacker_tokens): (StatusCode, CliPairTokenDto) =
        attacker_b.cli_get("/cli/pair/token").await;
    assert!(
        attacker_tokens.requests.is_empty(),
        "stale provisional endpoint must not receive pairing intent after manual re-target"
    );
    let (_, real_tokens): (StatusCode, CliPairTokenDto) =
        reinstalled_b.cli_get("/cli/pair/token").await;
    assert_eq!(real_tokens.requests.len(), 1);
    let repair_pin = real_tokens.requests[0].token.clone();

    let (status, repair_submit): (StatusCode, CliPairSubmitResultDto) = peer_a
        .cli_post(
            "/cli/pair/submit",
            &CliPairSubmitRequest {
                session_id: repair_session.session_id,
                code: repair_pin,
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(repair_submit.paired, "{repair_submit:?}");

    wait_until(
        TEST_TIMEOUT,
        "Peer A re-paired and CONNECTED on reinstalled_b.port",
        || async {
            let (_, list): (StatusCode, Vec<CliDeviceDto>) = peer_a.cli_get("/cli/devices").await;
            list.iter().any(|d| {
                d.app_instance_id == peer_b.id
                    && d.connect_state == sync_state::CONNECTED
                    && d.port == i32::from(reinstalled_b.port)
            }) && peer_a
                .sync_manager
                .provisional_unverified_endpoint(&peer_b.id)
                .is_none()
        },
    )
    .await;

    peer_a.stop_tasks().await;
    attacker_b.stop_tasks().await;
    reinstalled_b.stop_tasks().await;
}
