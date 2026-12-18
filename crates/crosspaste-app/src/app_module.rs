//! The composition module (Kotlin `DesktopModule` and its Koin modules): wires every
//! long-lived service, grouped like the Kotlin modules, and owns the start and shutdown orders.
//!
//! Construction order: `bootstrap` has already resolved the identity and key pair (Kotlin's
//! pre-Koin startup); everything below only reads them.

use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_crypto::pairing::{PROTOCOL_VERSION, Spake2PakeProvider};

use crate::app_info_factory::{PAIRING_VERSION, create_app_info};
use crate::bootstrap::Bootstrap;
use crate::clean::{CleanScheduler, DelayedDeleteCoordinator};
use crate::cli::{
    CliEndpointFile, CliPairingService, CliRouterState, CliServer, dev_cli_endpoint_pointer_path,
};
use crate::config::{ConfigValue, PasteSyncConfig};
use crate::endpoint_info_factory::EndpointInfoFactory;
use crate::mcp::DesktopMcpServer;
use crate::net::HostAndPort;
use crate::net::client_api::pairing_v3::PairingV3ClientApi;
use crate::net::client_api::pull::PullClientApi;
use crate::net::client_api::push::PushClientApi;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::net::mdns::MdnsDiscovery;
use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceService};
use crate::net::paste_client::PasteClient;
use crate::net::resources_client::DesktopResourcesClient;
use crate::net::sync_info_advertiser::SyncInfoAdvertiser;
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::net::telnet_helper::TelnetHelper;
use crate::net::ws::{
    WsClientConnector, WsInboundPaste, WsInboundPasteChannel, WsSessionManager,
    spawn_ws_inbound_paste_dispatcher,
};
use crate::pairing::acceptance_window::PairingAcceptanceWindow;
use crate::pairing::protocol_service::{PairingProtocolV3Service, PairingV3Timings};
use crate::pairing::qr_token_service::QrTokenService;
use crate::pairing::rate_limiter::PairingRateLimiter;
use crate::pairing::receipt_cache::PairingReceiptCache;
use crate::pairing::session_store::PairingSessionStore;
use crate::pairing::system_clock;
use crate::pairing::version_coordinator::PairingVersionCoordinator;
use crate::paste::image_handler::DesktopImageHandler;
use crate::paste::paste_release_service::PasteReleaseService;
use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
use crate::paste::plugin::process_plugin::process_plugins_with_hooks;
use crate::paste::plugin::type_plugin::{
    FilePluginDependencies, PasteWriteScope, type_plugins_with_config,
};
use crate::paste::source_exclusion::DesktopSourceExclusionService;
use crate::paste::transferable_consumer::TransferableConsumer;
use crate::paste::transferable_producer::TransferableProducer;
use crate::paste::{system_image_writer, system_pasteboard};
use crate::paths;
use crate::pid_file::DesktopPidFileService;
use crate::platform_utils::platform;
use crate::plugin::{BundledPluginInstaller, PluginEnvironment, PluginRepository};
use crate::rendering::{OpenGraphScheduler, OpenGraphService};
use crate::routing::control_challenge_store::ControlChallengeStore;
use crate::routing::paste::PasteRouting;
use crate::routing::pull::PullRouting;
use crate::routing::sync::SyncRouting;
use crate::secure::SecureStore;
use crate::server::{PasteServer, server_module};
use crate::sync::file_push_service::{FilePushService, FileSendOutcome};
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::paste_pull_trigger::PastePullTrigger;
use crate::sync::paste_receive::non_file_limit_bytes;
use crate::sync::paste_sync_queue::PasteSyncQueue;
use crate::sync::paste_sync_service::{PasteSyncService, SyncJob};
use crate::sync::progress::PasteSyncProgressManager;
use crate::sync::push_session_manager::{PushSessionManager, SWEEP_INTERVAL};
use crate::sync::source_icon_pull::SourceIconPull;
use crate::sync::sync_device_manager::SyncDeviceManager;
use crate::sync::sync_manager::SyncManager;
use crate::sync::sync_resolver::SyncResolver;
use crosspaste_storage::paste::{SourceIcon, SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;

const CROSSPASTE_SOURCE_ICON_PNG: &[u8] =
    include_bytes!("../../../assets/icons/app/crosspaste_mac.png");

/// Installs CrossPaste's own bundled macOS-style icon into `icons/<appInstanceId>/CrossPaste.png`
/// (matching Kotlin `installCrossPasteSourceIcon`), so pastes created by CrossPaste itself (OCR,
/// plugins, onboarding guides) load, crop, tint, and sync to peers like any captured app icon.
pub fn install_crosspaste_source_icon(
    app_instance_id: &str,
    paths: &UserDataPathProvider,
) -> io::Result<()> {
    let Some(icon) = SourceIcon::new(paths, app_instance_id, crosspaste_core::app_info::APP_NAME)
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid app_instance_id for CrossPaste source icon",
        ));
    };
    icon.store_if_size_differs(CROSSPASTE_SOURCE_ICON_PNG)
}
use crosspaste_storage::plugin::PluginStateDao;
use crosspaste_storage::secure::SqlSecureDao;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, sync_state};
use crosspaste_storage::task::SqlTaskDao;
use crosspaste_storage::{DB_NAME, Database};

/// How the service host is launched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    /// Interactive GUI session:
    /// - Sync listener bind failure degrades to [`SyncStartupState::Unavailable`] while keeping
    ///   local history and clipboard capture active.
    /// - Applies the OS launch-at-login preference on startup (no-op in debug builds).
    Gui,
    /// Headless daemon (`crosspaste --headless`):
    /// - Sync listener bind failure is fatal and aborts startup.
    /// - Never modifies OS launch-at-login settings.
    Headless,
}

/// Outcome of starting the sync listener and sync background services.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStartupState {
    /// Sync server bound `port` and sync/discovery services are active.
    Running { port: u16 },
    /// Sync server failed to bind in GUI mode; local history and clipboard capture
    /// remain active while sync and discovery are disabled.
    Unavailable { reason: String },
}

/// Opens `AppModule` and logs a contextual error if the database cannot be opened or migrated.
pub fn open_with_logging(bootstrap: Bootstrap) -> Option<AppModule> {
    let data_dir = bootstrap.data_dir.clone();
    AppModule::new(bootstrap)
        .inspect_err(|e| {
            tracing::error!(
                "CrossPaste failed to open the database in {}: {e}",
                data_dir.display()
            )
        })
        .ok()
}

/// The services this run created.
pub struct AppModule {
    pub pairing_protocol_v3_service: Arc<PairingProtocolV3Service>,
    qr_token_service: Arc<QrTokenService>,
    pub sync_client_api: Arc<SyncClientApi>,
    app_info: crosspaste_core::app_info::AppInfo,
    server_port_receiver: tokio::sync::watch::Receiver<u16>,
    show_pairing_code_receiver: tokio::sync::watch::Receiver<u64>,
    database: Arc<Database>,
    secure_store: Arc<SecureStore>,
    paste_client: Arc<PasteClient>,
    sync_manager: Arc<SyncManager>,
    paste_dao: Arc<SqlPasteDao>,
    paste_tag_dao: Arc<SqlPasteTagDao>,
    user_data_path_provider: Arc<UserDataPathProvider>,
    paste_release_service: Arc<PasteReleaseService>,
    plugin_repository: Arc<PluginRepository>,
    bundled_plugin_installer: Arc<BundledPluginInstaller>,
    plugin_init_task: Option<tokio::task::JoinHandle<()>>,
    config_manager: Arc<crate::config::ConfigManager>,
    shortcut_keys_manager: Arc<crate::shortcut_keys::ShortcutKeysManager>,
    effective_storage_root: std::path::PathBuf,
    sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    paste_sync_config: PasteSyncConfig,
    file_push_service: Arc<FilePushService>,
    network_interface_service: Arc<NetworkInterfaceService>,
    discovery: Option<Arc<MdnsDiscovery>>,
    paste_pull_trigger: PastePullTrigger,
    paste_pull_service: Arc<PastePullService>,
    push_sessions: Arc<PushSessionManager>,
    sync_progress: Arc<PasteSyncProgressManager>,
    ws_sessions: Arc<WsSessionManager>,
    ws_inbound_paste_rx: Option<tokio::sync::mpsc::UnboundedReceiver<WsInboundPaste>>,
    ws_paste_dispatcher: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    )>,
    paste_sync: Arc<PasteSyncService>,
    sync_queue: Option<tokio::sync::mpsc::UnboundedReceiver<SyncJob>>,
    sync_worker: Option<tokio::task::JoinHandle<()>>,
    push_sweep: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    )>,
    paste_server: PasteServer,
    cli_server: Arc<CliServer>,
    mcp_server: Arc<DesktopMcpServer>,
    transferable_consumer: Arc<TransferableConsumer>,
    oversized_paste_discarded_tx: tokio::sync::watch::Sender<u64>,
    open_graph_scheduler: Arc<OpenGraphScheduler>,
    /// `None` on platforms without a clipboard reader yet.
    pasteboard_service: Option<Arc<PasteboardService>>,
    clean_scheduler: CleanScheduler,
    delayed_delete: Arc<DelayedDeleteCoordinator>,
    pid_file: DesktopPidFileService,
}

impl AppModule {
    /// Fails only when the database cannot be opened, created, or migrated.
    pub fn new(bootstrap: Bootstrap) -> Result<Self, crosspaste_storage::Error> {
        Self::new_with_pasteboard(bootstrap, system_pasteboard())
    }

    /// Like [`Self::new`], with an explicit clipboard backend (used by tests to inject an
    /// isolated pasteboard instead of mutating the host OS clipboard).
    pub fn new_with_pasteboard(
        bootstrap: Bootstrap,
        pasteboard: Option<Arc<dyn crosspaste_platform::pasteboard::Pasteboard>>,
    ) -> Result<Self, crosspaste_storage::Error> {
        let clock = system_clock();
        let app_info = create_app_info(bootstrap.app_instance_id);

        // SQL module
        let database = Arc::new(Database::open(&bootstrap.data_dir.join(DB_NAME))?);
        let sync_runtime_info_dao = Arc::new(SqlSyncRuntimeInfoDao::new(database.clone()));
        let user_data_path_provider = Arc::new(UserDataPathProvider::new(paths::storage_root(
            &bootstrap.user_dir,
            &bootstrap.config,
        )));
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            database.clone(),
            user_data_path_provider.clone(),
        ));
        let paste_tag_dao = Arc::new(SqlPasteTagDao::new(database.clone()));
        let plugin_state_dao = Arc::new(PluginStateDao::new(database.clone()));
        let plugin_environment =
            PluginEnvironment::desktop_default(platform().clone(), app_info.app_version.clone());
        let plugin_repository = Arc::new(PluginRepository::new(
            plugin_environment,
            plugin_state_dao,
            user_data_path_provider.clone(),
        ));
        let bundled_plugin_installer = Arc::new(BundledPluginInstaller::new(
            plugin_repository.plugins_directory(),
        ));
        let effective_storage_root = paths::storage_root(&bootstrap.user_dir, &bootstrap.config);
        let config_manager = Arc::new(crate::config::ConfigManager::for_user_dir(
            &bootstrap.user_dir,
            bootstrap.config.clone(),
        ));
        let shortcut_keys_manager = Arc::new(
            crate::shortcut_keys::ShortcutKeysManager::for_user_dir(&bootstrap.user_dir),
        );

        // App module. Kotlin's `EndpointInfoFactory` reads the port from the lazily created
        // paste server; here the server publishes it on this channel once it listens.
        let (server_port, server_port_receiver) = tokio::sync::watch::channel(0);
        let endpoint_info_factory =
            EndpointInfoFactory::new(server_port_receiver.clone(), platform().clone());

        // Security module
        let secure_store = Arc::new(SecureStore::with_tls_identity(
            Arc::new(bootstrap.secure_key_pair),
            Arc::new(bootstrap.tls_identity),
            Arc::new(SqlSecureDao::new(database.clone())),
        ));

        // Network module: discovery and self-description
        let network_interface_service = Arc::new(
            NetworkInterfaceService::new(DiscoverySelection {
                enable_discovery: bootstrap.config.enable_discovery,
                use_network_interfaces: bootstrap.config.use_network_interfaces.clone(),
            })
            .with_config_manager(config_manager.clone()),
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            app_info.clone(),
            endpoint_info_factory,
        ));
        // Always construct MdnsDiscovery so toggling `enableDiscovery` at runtime starts or stops
        // Bonjour advertising/browsing immediately without restarting (no daemon runs while off).
        let discovery = Some(Arc::new(
            MdnsDiscovery::new(
                app_info.app_instance_id.clone(),
                network_interface_service.clone(),
                sync_info_factory.clone(),
            )
            .with_config_manager(config_manager.clone()),
        ));

        // Network module: client & shared sync queues
        let paste_client = Arc::new(PasteClient::new(
            app_info.app_instance_id.clone(),
            secure_store.clone(),
        ));
        let sync_info_advertiser = Arc::new(SyncInfoAdvertiser::new(
            network_interface_service.clone(),
            sync_info_factory.clone(),
        ));
        let pairing_v3_client_api = Arc::new(
            PairingV3ClientApi::new(paste_client.clone())
                .with_sync_info_advertiser(sync_info_advertiser),
        );
        let sync_client_api = Arc::new(SyncClientApi::new(paste_client.clone()));
        let pull_client_api = Arc::new(
            PullClientApi::new(paste_client.clone(), bootstrap.config.enable_encrypt_sync)
                .with_config_manager(config_manager.clone()),
        );
        let push_client_api =
            PushClientApi::new(paste_client.clone(), bootstrap.config.enable_encrypt_sync)
                .with_config_manager(config_manager.clone());
        let telnet_helper = Arc::new(TelnetHelper::new(
            network_interface_service.clone(),
            paste_client.clone(),
            sync_info_factory.clone(),
        ));
        let ws_sessions = Arc::new(WsSessionManager::default());
        let sync_progress = Arc::new(PasteSyncProgressManager::new());
        let file_push_service = Arc::new(
            FilePushService::new(push_client_api, user_data_path_provider.clone())
                .with_progress_manager(sync_progress.clone()),
        );
        let icon_pull = Arc::new(SourceIconPull::new(
            pull_client_api.clone(),
            paste_dao.clone(),
        ));
        let (paste_sync_queue, sync_queue) = PasteSyncQueue::new(
            bootstrap.config.enable_clipboard_relay,
            Some(config_manager.clone()),
        );
        let (ws_inbound_paste, ws_inbound_paste_rx) = WsInboundPasteChannel::new();
        let ws_connector =
            WsClientConnector::new(app_info.clone(), secure_store.clone(), ws_sessions.clone())
                .with_paste_sync(ws_inbound_paste.clone())
                .with_file_pull(ws_inbound_paste);

        // Network module: pairing v3. Kotlin `PairingCapabilityFlag`: one immutable
        // snapshot for the process, derived from the advertised pairing version.
        let pairing_v3_enabled = PAIRING_VERSION >= PROTOCOL_VERSION;
        let pairing_protocol_v3_service = Arc::new(PairingProtocolV3Service::new(
            app_info.clone(),
            pairing_v3_client_api,
            Arc::new(Spake2PakeProvider::new()),
            Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
            Arc::new(PairingRateLimiter::with_defaults(clock.clone())),
            secure_store.clone(),
            Arc::new(PairingSessionStore::with_defaults(clock.clone())),
            Arc::new(PairingAcceptanceWindow::with_defaults(clock.clone())),
            Arc::new(move || pairing_v3_enabled),
            PairingV3Timings::default(),
            clock.clone(),
        ));

        // Sync module: device state & connection resolver
        let sync_device_manager = Arc::new(SyncDeviceManager::new(
            paste_dao.clone(),
            secure_store.clone(),
            sync_client_api.clone(),
            sync_runtime_info_dao.clone(),
            ws_sessions.clone(),
        ));
        let mut sync_resolver = SyncResolver::new(
            network_interface_service.clone(),
            secure_store.clone(),
            sync_client_api.clone(),
            sync_device_manager,
            sync_info_factory.clone(),
            sync_runtime_info_dao.clone(),
            telnet_helper,
            ws_connector.clone(),
        )
        .with_pairing_v3(pairing_protocol_v3_service.clone());
        if let Some(discovery) = &discovery {
            sync_resolver = sync_resolver.with_mdns(discovery.clone());
        }
        let sync_resolver = Arc::new(sync_resolver);
        let sync_manager = Arc::new(SyncManager::new(
            sync_resolver.clone(),
            sync_runtime_info_dao.clone(),
        ));

        // Paste component module: local clipboard capture
        let config = &bootstrap.config;
        let (oversized_paste_discarded_tx, _) = tokio::sync::watch::channel(0u64);
        let image_writer = system_image_writer();
        let open_graph_service = Arc::new(OpenGraphService::new(
            config_manager.clone(),
            paste_dao.clone(),
            user_data_path_provider.clone(),
            Arc::new(DesktopImageHandler::new(image_writer.clone())),
            Arc::new(DesktopResourcesClient::new(config_manager.clone())),
        ));
        let open_graph_scheduler = Arc::new(OpenGraphScheduler::new(open_graph_service));
        let paste_release_service = Arc::new(
            PasteReleaseService::new(
                paste_dao.clone(),
                user_data_path_provider.clone(),
                process_plugins_with_hooks(
                    non_file_limit_bytes(config.max_non_file_paste_size),
                    Some(config_manager.clone()),
                    user_data_path_provider.clone(),
                    Some(oversized_paste_discarded_tx.clone()),
                ),
            )
            .with_open_graph(open_graph_scheduler.clone())
            .with_paste_sync(paste_sync_queue.clone()),
        );
        let plugins = type_plugins_with_config(
            FilePluginDependencies {
                app_instance_id: app_info.app_instance_id.clone(),
                max_backup_file_size: config.max_backup_file_size,
                user_data_path_provider: user_data_path_provider.clone(),
                image_writer,
            },
            Some(config_manager.clone()),
        );
        let transferable_consumer = Arc::new(TransferableConsumer::new(
            app_info.app_instance_id.clone(),
            paste_dao.clone(),
            paste_release_service.clone(),
            plugins.clone(),
        ));
        let transferable_producer = Arc::new(TransferableProducer::new(plugins));
        let pasteboard_service = pasteboard.map(|pasteboard| {
            Arc::new(
                PasteboardService::new(
                    pasteboard,
                    transferable_consumer.clone(),
                    transferable_producer,
                    DesktopSourceExclusionService::new(
                        &config.source_exclusions,
                        &config.source_exclusion_patterns,
                    ),
                    PasteboardConfig {
                        enable_pasteboard_listening: config.enable_pasteboard_listening,
                        last_pasteboard_change_count: config.last_pasteboard_change_count,
                        paste_write_scope: PasteWriteScope::from_paste_primary_type_only(
                            config.paste_primary_type_only,
                        ),
                    },
                )
                .with_sync_manager(sync_manager.clone())
                .with_local_icon_cache(
                    app_info.app_instance_id.clone(),
                    user_data_path_provider.clone(),
                )
                .with_config_manager(config_manager.clone()),
            )
        });

        // Sync module: live paste delivery & history pull
        let mut paste_sync = PasteSyncService::new_with_queue(
            app_info.app_instance_id.clone(),
            paste_dao.clone(),
            sync_runtime_info_dao.clone(),
            paste_client.clone(),
            ws_sessions.clone(),
            &bootstrap.config,
            paste_sync_queue.clone(),
        )
        .with_sync_manager(sync_manager.clone())
        .with_icon_pull(icon_pull.clone())
        .with_config_manager(config_manager.clone())
        .with_open_graph(open_graph_scheduler.clone())
        .with_file_push(file_push_service.clone());
        if let Some(pasteboard) = &pasteboard_service {
            paste_sync = paste_sync.with_pasteboard(pasteboard.clone());
        }
        let paste_sync = Arc::new(paste_sync);
        let mut paste_pull_service = PastePullService::new(
            paste_dao.clone(),
            pull_client_api,
            sync_manager.clone(),
            &bootstrap.config,
        )
        .with_icon_pull(icon_pull)
        .with_ws_sessions(ws_sessions.clone())
        .with_config_manager(config_manager.clone())
        .with_open_graph(open_graph_scheduler.clone())
        .with_progress_manager(&sync_progress)
        .with_sync_queue(paste_sync_queue.clone());
        if let Some(pasteboard) = &pasteboard_service {
            paste_pull_service = paste_pull_service.with_pasteboard(pasteboard.clone());
        }
        let paste_pull_service = Arc::new(paste_pull_service);
        let paste_pull_trigger = PastePullTrigger::new(
            sync_manager.clone(),
            paste_pull_service.clone(),
            bootstrap.config.enable_auto_paste_pull,
        )
        .with_config_manager(config_manager.clone());

        let qr_token_service = Arc::new(
            QrTokenService::new(
                network_interface_service.clone(),
                sync_info_factory.clone(),
                clock.clone(),
            )
            .with_tls_spki_sha256(*secure_store.tls_identity().spki_sha256()),
        );
        let qr_rate_limiter = Arc::new(PairingRateLimiter::with_defaults(clock));
        let version_coordinator = Arc::new(PairingVersionCoordinator::new());

        // Network module: server
        let pull_routing = Arc::new(
            PullRouting::new(
                app_info.app_instance_id.clone(),
                paste_dao.clone(),
                sync_manager.clone(),
                bootstrap.config.paste_sync.clone(),
            )
            .with_config_manager(config_manager.clone()),
        );
        let mut push_sessions = PushSessionManager::new(
            paste_dao.clone(),
            user_data_path_provider.clone(),
            secure_store.secure_key_pair().clone(),
            &bootstrap.config,
        )
        .with_config_manager(config_manager.clone())
        .with_progress_manager(sync_progress.clone())
        .with_sync_queue(paste_sync_queue);
        if let Some(pasteboard) = &pasteboard_service {
            push_sessions = push_sessions.with_pasteboard(pasteboard.clone());
        }
        let push_sessions = Arc::new(push_sessions);
        let paste_routing = Arc::new(
            PasteRouting::new(
                app_info.app_instance_id.clone(),
                sync_manager.clone(),
                paste_dao.clone(),
                bootstrap.config.max_non_file_paste_size,
                push_sessions.clone(),
            )
            .with_config_manager(config_manager.clone())
            .with_paste_sync(paste_sync.clone())
            .with_file_pull(paste_pull_service.clone()),
        );
        let (show_pairing_code_tx, show_pairing_code_receiver) = tokio::sync::watch::channel(0u64);
        let sync_routing = Arc::new(SyncRouting {
            app_info: app_info.clone(),
            network_interface_service: network_interface_service.clone(),
            secure_store: secure_store.clone(),
            sync_info_factory,
            sync_manager: sync_manager.clone(),
            control_challenge_store: ControlChallengeStore::default(),
            enable_remote_show_pairing_code: bootstrap.config.enable_remote_show_pairing_code,
            config_manager: Some(config_manager.clone()),
            acceptance_window: pairing_protocol_v3_service.acceptance_window().clone(),
            show_pairing_code_tx: Some(show_pairing_code_tx),
            qr_token_service: Some(qr_token_service.clone()),
            qr_rate_limiter: Some(qr_rate_limiter),
            version_coordinator: Some(version_coordinator),
            pairing_v3_service: Some(pairing_protocol_v3_service.clone()),
            nearby_devices: discovery.as_ref().map(|d| d.nearby_devices()),
        });
        let paste_server = PasteServer::new(
            bootstrap.config.port,
            server_module(
                pairing_protocol_v3_service.clone(),
                secure_store.clone(),
                sync_routing,
                pull_routing,
                paste_routing,
                ws_connector,
            ),
            server_port,
        );
        let paste_server = match paste_server.with_tls(secure_store.clone()) {
            Ok(server) => server,
            Err(e) => {
                tracing::error!("failed to initialize PasteServer TLS config: {e}");
                panic!(
                    "failed to initialize PasteServer TLS config from verified local identity: {e}"
                );
            }
        };

        let task_dao = Arc::new(SqlTaskDao::new(database.clone()));
        let delayed_delete = Arc::new(DelayedDeleteCoordinator::new(
            paste_dao.clone(),
            task_dao.clone(),
        ));
        let clean_scheduler =
            CleanScheduler::new(paste_dao.clone(), task_dao, config_manager.clone());
        let mcp_image_writer = system_image_writer();
        let mcp_server = Arc::new(DesktopMcpServer::new(
            bootstrap.config.mcp_server_port,
            app_info.clone(),
            paste_dao.clone(),
            paste_tag_dao.clone(),
            user_data_path_provider.clone(),
            mcp_image_writer.clone(),
        ));
        let cli_pairing_service = Arc::new(CliPairingService::new(
            app_info.app_instance_id.clone(),
            config_manager.clone(),
            discovery.clone(),
            pairing_protocol_v3_service.clone(),
            sync_client_api.clone(),
            sync_manager.clone(),
        ));
        let cli_router_state = CliRouterState {
            app_info: app_info.clone(),
            cli_pairing_service,
            config_manager: config_manager.clone(),
            supports_paste_copy: Arc::new(AtomicBool::new(false)),
            apply_launch_at_login: Arc::new(AtomicBool::new(false)),
            pasteboard_service: pasteboard_service.clone(),
            paste_dao: paste_dao.clone(),
            paste_release_service: paste_release_service.clone(),
            paste_tag_dao: paste_tag_dao.clone(),
            open_graph_scheduler: open_graph_scheduler.clone(),
            sync_manager: sync_manager.clone(),
            sync_runtime_info_dao: sync_runtime_info_dao.clone(),
            user_data_path_provider: user_data_path_provider.clone(),
            image_writer: mcp_image_writer,
            image_transcode_semaphore: Arc::new(tokio::sync::Semaphore::new(1)),
        };
        // Always publish `cli-endpoint.json` inside `bootstrap.user_dir` (alongside `app.lock` and
        // `appConfig.json`), decoupling endpoint discovery from custom/migrated `storagePath` and
        // avoiding any debug/release mismatch or exposure on shared/non-NTFS storage volumes.
        let cli_endpoint_file = CliEndpointFile::new(
            &bootstrap.user_dir,
            dev_cli_endpoint_pointer_path(&bootstrap.user_dir),
        );
        let cli_server = Arc::new(CliServer::new(cli_router_state, cli_endpoint_file, None));

        Ok(Self {
            pairing_protocol_v3_service,
            qr_token_service,
            sync_client_api,
            app_info,
            server_port_receiver,
            show_pairing_code_receiver,
            database,
            secure_store,
            paste_client,
            sync_manager,
            paste_dao,
            paste_tag_dao,
            user_data_path_provider,
            paste_release_service,
            plugin_repository,
            bundled_plugin_installer,
            plugin_init_task: None,
            config_manager,
            shortcut_keys_manager,
            effective_storage_root,
            sync_runtime_info_dao,
            paste_sync_config: bootstrap.config.paste_sync,
            file_push_service,
            network_interface_service,
            discovery,
            paste_pull_trigger,
            paste_pull_service,
            push_sessions,
            sync_progress,
            ws_sessions,
            ws_inbound_paste_rx: Some(ws_inbound_paste_rx),
            ws_paste_dispatcher: None,
            paste_sync,
            sync_queue: Some(sync_queue),
            sync_worker: None,
            push_sweep: None,
            paste_server,
            cli_server,
            mcp_server,
            transferable_consumer,
            oversized_paste_discarded_tx,
            open_graph_scheduler,
            pasteboard_service,
            clean_scheduler,
            delayed_delete,
            pid_file: DesktopPidFileService::new(&bootstrap.user_dir),
        })
    }

    pub fn database(&self) -> &Arc<Database> {
        &self.database
    }

    pub fn secure_store(&self) -> &Arc<SecureStore> {
        &self.secure_store
    }

    pub fn paste_client(&self) -> &Arc<PasteClient> {
        &self.paste_client
    }

    pub fn paste_pull_service(&self) -> &Arc<PastePullService> {
        &self.paste_pull_service
    }

    pub fn paste_dao(&self) -> &Arc<SqlPasteDao> {
        &self.paste_dao
    }

    pub fn paste_tag_dao(&self) -> &Arc<SqlPasteTagDao> {
        &self.paste_tag_dao
    }

    pub fn user_data_path_provider(&self) -> &Arc<UserDataPathProvider> {
        &self.user_data_path_provider
    }

    pub fn paste_release_service(&self) -> &Arc<PasteReleaseService> {
        &self.paste_release_service
    }

    pub fn sync_progress(&self) -> &Arc<PasteSyncProgressManager> {
        &self.sync_progress
    }

    pub fn plugin_repository(&self) -> &Arc<PluginRepository> {
        &self.plugin_repository
    }

    pub fn config_manager(&self) -> &Arc<crate::config::ConfigManager> {
        &self.config_manager
    }

    pub fn shortcut_keys_manager(&self) -> &Arc<crate::shortcut_keys::ShortcutKeysManager> {
        &self.shortcut_keys_manager
    }

    pub fn effective_storage_root(&self) -> &std::path::Path {
        &self.effective_storage_root
    }

    pub fn search_window_height(&self) -> i32 {
        self.config_manager.current().search_window_height
    }

    pub fn initial_language(&self) -> Option<String> {
        self.config_manager.current().language
    }

    pub fn save_language(&self, legacy_code: &str) -> std::io::Result<()> {
        self.config_manager
            .update_fields(&[(
                "language",
                crate::config::ConfigValue::String(legacy_code.to_owned()),
            )])
            .map(|_| ())
    }

    pub fn app_info(&self) -> &crosspaste_core::app_info::AppInfo {
        &self.app_info
    }

    pub fn server_port_receiver(&self) -> tokio::sync::watch::Receiver<u16> {
        self.server_port_receiver.clone()
    }

    pub fn show_pairing_code_receiver(&self) -> tokio::sync::watch::Receiver<u64> {
        self.show_pairing_code_receiver.clone()
    }

    pub fn qr_token_service(&self) -> &Arc<QrTokenService> {
        &self.qr_token_service
    }

    pub fn network_interface_service(&self) -> &Arc<NetworkInterfaceService> {
        &self.network_interface_service
    }

    pub fn discovery(&self) -> Option<&Arc<MdnsDiscovery>> {
        self.discovery.as_ref()
    }

    /// Signals an OS-reported network change (e.g. macOS `NWPathMonitor` update): notifies
    /// `NetworkInterfaceService` subscribers (`MdnsDiscovery` and live Network Settings UI) and
    /// clears backoff on disconnected paired peers so they reconnect immediately on the new link.
    pub fn notify_network_change(&self) {
        self.network_interface_service.notify_network_change();
        self.sync_manager.fast_reconnect_disconnected();
    }

    /// Recovers discovery and peer connections after the host machine wakes from sleep:
    /// refreshes live interfaces, forces a full mDNS daemon rebuild (replacing stale multicast
    /// sockets even when the IP address is unchanged), and triggers immediate peer liveness/reconnect.
    pub fn notify_system_wake(&self) {
        self.network_interface_service.notify_network_change();
        if let Some(discovery) = &self.discovery {
            discovery.force_rebuild();
        }
        self.sync_manager.recover_after_wake();
    }

    pub fn sync_manager(&self) -> &Arc<SyncManager> {
        &self.sync_manager
    }

    pub fn sync_runtime_info_dao(&self) -> &Arc<SqlSyncRuntimeInfoDao> {
        &self.sync_runtime_info_dao
    }

    pub fn pasteboard_service(&self) -> Option<&Arc<PasteboardService>> {
        self.pasteboard_service.as_ref()
    }

    pub fn transferable_consumer(&self) -> &Arc<TransferableConsumer> {
        &self.transferable_consumer
    }

    /// Consumes content dropped onto a native window (Kotlin `DragTargetContentView`), recording
    /// it into history, scheduling OpenGraph preview fetching for URLs, and queueing auto-sync.
    pub fn consume_dropped_content(
        &self,
        payload: crate::paste::DroppedPastePayload,
    ) -> Result<Option<i64>, crosspaste_storage::Error> {
        let source = payload.source.clone();
        let contents = payload.into_pasteboard_contents();
        if contents.representations.is_empty() {
            return Ok(None);
        }
        self.transferable_consumer.consume(
            &contents,
            crate::paste::PasteSourceContext {
                source,
                remote: false,
                target_app_instance_ids: None,
                drag_and_drop: true,
            },
        )
    }

    pub fn subscribe_oversized_paste_discarded(&self) -> tokio::sync::watch::Receiver<u64> {
        self.oversized_paste_discarded_tx.subscribe()
    }

    pub fn open_graph_scheduler(&self) -> &Arc<OpenGraphScheduler> {
        &self.open_graph_scheduler
    }

    pub fn mcp_server(&self) -> &Arc<DesktopMcpServer> {
        &self.mcp_server
    }

    pub fn cli_server(&self) -> &Arc<CliServer> {
        &self.cli_server
    }

    pub fn clean_delete_drain_notifier(&self) -> Arc<tokio::sync::Notify> {
        self.clean_scheduler.drain_notifier()
    }

    pub fn clear_untagged_pastes(&self) -> Result<u64, crosspaste_storage::Error> {
        self.clean_scheduler.clear_untagged_pastes()
    }

    pub fn delayed_delete(&self) -> &Arc<DelayedDeleteCoordinator> {
        &self.delayed_delete
    }

    #[cfg(test)]
    pub(crate) fn paste_sync(&self) -> &Arc<PasteSyncService> {
        &self.paste_sync
    }

    #[cfg(test)]
    pub(crate) fn ws_sessions(&self) -> &Arc<WsSessionManager> {
        &self.ws_sessions
    }

    #[cfg(test)]
    pub(crate) fn has_sync_queue(&self) -> bool {
        self.sync_queue.is_some()
    }

    /// Explicitly send a loaded local non-file paste to one peer through this running
    /// application's peer sessions.
    #[allow(dead_code)] // Used for explicit per-peer sends once the UI exposes them.
    pub async fn send_paste(&self, paste_id: i64, peer: &str) -> ClientApiResult<()> {
        self.paste_sync.send_local(paste_id, peer).await
    }

    /// Explicitly send an existing local file or image paste to one connected peer.
    pub async fn send_file_paste(
        &self,
        paste_id: i64,
        peer: &str,
    ) -> ClientApiResult<FileSendOutcome> {
        let dao = self.paste_dao.clone();
        let peer_dao = self.sync_runtime_info_dao.clone();
        let peer_id = peer.to_owned();
        let (paste, info) = tokio::task::spawn_blocking(move || {
            let info = peer_dao.get_sync_runtime_info(&peer_id)?;
            let paste = dao.get_loaded_paste_data(paste_id)?;
            Ok::<_, crosspaste_storage::Error>((paste, info))
        })
        .await
        .map_err(|error| ClientApiError::with_code(Code::UNKNOWN_ERROR, error.to_string()))?
        .map_err(|error| ClientApiError::with_code(Code::UNKNOWN_ERROR, error.to_string()))?;
        let info = info.ok_or_else(|| {
            ClientApiError::with_code(Code::NOT_FOUND_APP_INSTANCE_ID, "Unknown device")
        })?;
        if !info.allow_send {
            return Err(ClientApiError::with_code(
                Code::SYNC_NOT_ALLOW_SEND_BY_USER,
                "Sending to this device is disabled",
            ));
        }
        let (Some(host), Ok(port)) = (info.connect_host_address, u16::try_from(info.port)) else {
            return Err(ClientApiError::with_code(
                Code::CANT_GET_SYNC_ADDRESS,
                "Device has no connected address",
            ));
        };
        if info.connect_state != sync_state::CONNECTED || host.is_empty() || port == 0 {
            return Err(ClientApiError::with_code(
                Code::CANT_GET_SYNC_ADDRESS,
                "Device is not connected",
            ));
        }
        let paste = paste.filter(|paste| !paste.remote).ok_or_else(|| {
            ClientApiError::with_code(
                Code::SYNC_PASTE_NOT_FOUND_DATA,
                "Local paste is unavailable",
            )
        })?;
        if !paste.is_file_type() {
            return Err(ClientApiError::with_code(
                Code::PUSH_NOT_FILE_TYPE,
                "Expected a file or image paste",
            ));
        }
        // Product design: explicit manual sync ("Sync to" / CLI send-file) has highest priority
        // and keeps its existing startup-configured check rather than blocking on runtime auto-sync
        // type toggle changes.
        if !self.paste_sync_config.allows_paste(&paste) {
            return Err(ClientApiError::with_code(
                Code::SYNC_NOT_ALLOW_SEND_BY_APP,
                "Paste is excluded by sync settings",
            ));
        }
        self.file_push_service
            .push_files(paste, peer, &HostAndPort::new(host, port))
            .await
    }

    /// Kotlin `startApplication()`. Its order: pasteboard service, sync manager, pull trigger,
    /// paste server, CLI server, mDNS, clean scheduler. The sync manager's first heartbeats
    /// that advertise this device's address wait for the server's port.
    ///
    /// Headless semantics: a sync listener bind failure aborts startup with an error.
    /// GUI callers should use [`Self::start_with_mode`] with [`LaunchMode::Gui`] (or
    /// [`crate::ServiceHost::start`]) so bind failures degrade gracefully.
    /// Returns the port the paste server bound, which differs from the configured one after a
    /// fallback.
    pub async fn start(&mut self) -> io::Result<u16> {
        match self.start_with_mode(LaunchMode::Headless).await? {
            SyncStartupState::Running { port } => Ok(port),
            SyncStartupState::Unavailable { reason } => Err(io::Error::other(reason)),
        }
    }

    /// Starts all services for the requested [`LaunchMode`].
    ///
    /// In [`LaunchMode::Gui`], if the sync listener fails to bind, sync and discovery are torn
    /// down and reported as [`SyncStartupState::Unavailable`], while local history, clipboard
    /// capture, and the PID file remain active. In [`LaunchMode::Headless`], a bind failure
    /// aborts startup with an error.
    pub async fn start_with_mode(&mut self, mode: LaunchMode) -> io::Result<SyncStartupState> {
        // Install CrossPaste's own source icon on launch (matching Kotlin `installCrossPasteSourceIcon`).
        {
            let app_instance_id = self.app_info.app_instance_id.clone();
            let paths = self.user_data_path_provider.clone();
            match tokio::task::spawn_blocking(move || {
                install_crosspaste_source_icon(&app_instance_id, &paths)
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!(%error, "Failed to install the CrossPaste source icon");
                }
                Err(error) => {
                    tracing::warn!(%error, "CrossPaste source icon installer worker failed");
                }
            }
        }
        // Always start the pasteboard service loop so toggling `enablePasteboardListening` at
        // runtime takes effect immediately without restarting; when disabled, polling tracks the
        // change count without capturing or writing remote pastes.
        if let Some(pasteboard_service) = &self.pasteboard_service {
            pasteboard_service.start();
        }
        if self.push_sweep.is_none() {
            let push_sessions = self.push_sessions.clone();
            match tokio::task::spawn_blocking(move || push_sessions.recover_interrupted()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(%error, "Failed to recover interrupted receives"),
                Err(error) => tracing::warn!(%error, "Push recovery worker failed"),
            }
        }
        if let Some(rx) = self.ws_inbound_paste_rx.take() {
            self.ws_paste_dispatcher = Some(spawn_ws_inbound_paste_dispatcher(
                rx,
                self.paste_sync.clone(),
                self.paste_pull_service.clone(),
            ));
        }
        self.sync_manager.start();
        self.paste_pull_trigger.start();
        let sync_state = match self.paste_server.start().await {
            Ok(port) => {
                // Mirror Kotlin `DesktopPasteServer.start`: when a positive configured port
                // collides and falls back to a random port, persist the resolved port so future
                // launches reuse it without another collision. Leave synthetic `port == 0`
                // ephemeral bindings untouched so test/in-memory configs are not overwritten.
                let configured_port = self.config_manager.current().port;
                if configured_port > 0
                    && i32::from(port) != configured_port
                    && let Err(error) = self
                        .config_manager
                        .update_fields(&[("port", ConfigValue::Int(i64::from(port)))])
                {
                    tracing::warn!(port, %error, "Failed to persist resolved sync port");
                }
                if let Some(queue) = self.sync_queue.take() {
                    let paste_sync = self.paste_sync.clone();
                    self.sync_worker = Some(tokio::spawn(async move {
                        paste_sync.run_sync_jobs(queue).await;
                    }));
                }
                if self.push_sweep.is_none() {
                    if let Some(discovery) = &mut self.discovery {
                        discovery.start(self.sync_manager.clone());
                    }
                    let (stop, mut stopped) = tokio::sync::oneshot::channel();
                    let push_sessions = self.push_sessions.clone();
                    let task = tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                _ = &mut stopped => break,
                                _ = tokio::time::sleep(SWEEP_INTERVAL) => {
                                    let push_sessions = push_sessions.clone();
                                    if let Err(error) = tokio::task::spawn_blocking(move || push_sessions.sweep_expired()).await {
                                        tracing::warn!(%error, "Push sweep worker failed");
                                    }
                                }
                            }
                        }
                    });
                    self.push_sweep = Some((stop, task));
                }
                SyncStartupState::Running { port }
            }
            Err(error) if mode == LaunchMode::Gui => {
                tracing::warn!(
                    %error,
                    "Sync server failed to bind in GUI mode; continuing with local history only"
                );
                self.paste_pull_trigger.stop().await;
                self.sync_manager.stop();
                self.ws_sessions.stop().await;
                if let Some((stop, task)) = self.ws_paste_dispatcher.take() {
                    let _ = stop.send(());
                    let _ = task.await;
                }
                self.ws_inbound_paste_rx.take();
                self.paste_pull_service.stop_downloads().await;
                self.paste_sync.disable_auto_sync();
                self.sync_queue.take();
                SyncStartupState::Unavailable {
                    reason: error.to_string(),
                }
            }
            Err(error) => {
                if let Some((stop, task)) = self.ws_paste_dispatcher.take() {
                    let _ = stop.send(());
                    let _ = task.await;
                }
                self.ws_inbound_paste_rx.take();
                return Err(error);
            }
        };
        self.cli_server
            .set_supports_paste_copy(mode == LaunchMode::Gui && self.pasteboard_service.is_some());
        if let Err(error) = self.cli_server.start().await {
            if mode == LaunchMode::Headless {
                return Err(error);
            }
            tracing::warn!(%error, "CLI server failed to start in GUI mode; continuing without local CLI socket");
        }
        self.open_graph_scheduler.start();
        self.clean_scheduler.start();
        self.delayed_delete
            .resume_pending(&tokio::runtime::Handle::current());
        let bundled_installer = self.bundled_plugin_installer.clone();
        let plugin_repository = self.plugin_repository.clone();
        self.plugin_init_task = Some(tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || bundled_installer.install()).await;
            plugin_repository.reload().await;
        }));
        if self.config_manager.current().enable_mcp_server
            && let Err(error) = self.mcp_server.start().await
        {
            tracing::warn!(%error, "MCP server failed to start on launch");
        }
        self.pid_file.start()?;
        Ok(sync_state)
    }

    /// Kotlin `shutdownAllServices()`. Its order: task executor, renderer, pasteboard, mDNS,
    /// paste server, CLI server, MCP server, pull trigger, sync manager. Kotlin's sync manager
    /// tells peers this device is leaving just before it closes the WebSocket sessions. Rust
    /// closes the sessions near the start of shutdown, so the exit notices are sent before
    /// anything else, while the sessions and the server are still up.
    pub async fn shutdown(&mut self) {
        if let Some(task) = self.plugin_init_task.take() {
            task.abort();
            let _ = task.await;
        }
        self.open_graph_scheduler.stop().await;
        self.delayed_delete.abort_all();
        self.clean_scheduler.stop().await;
        self.qr_token_service.stop();
        self.pid_file.stop();
        self.sync_manager.notify_exit().await;
        if let Some(worker) = self.sync_worker.take() {
            worker.abort();
            let _ = worker.await;
        }
        // Upgraded sockets run outside the HTTP server's graceful shutdown.
        self.ws_sessions.stop().await;
        if let Some(pasteboard_service) = &self.pasteboard_service {
            pasteboard_service.stop();
        }
        if let Some(discovery) = &mut self.discovery {
            discovery.stop().await;
        }
        self.paste_server.stop().await;
        if let Some((stop, task)) = self.ws_paste_dispatcher.take() {
            let _ = stop.send(());
            let _ = task.await;
        }
        self.ws_inbound_paste_rx.take();
        self.cli_server.stop().await;
        self.mcp_server.stop().await;
        self.paste_pull_service.stop_downloads().await;
        if let Some((stop, task)) = self.push_sweep.take() {
            let _ = stop.send(());
            let _ = task.await;
        }
        let push_sessions = self.push_sessions.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || push_sessions.stop()).await {
            tracing::warn!(%error, "Push shutdown worker failed");
        }
        self.paste_pull_trigger.stop().await;
        self.sync_manager.stop();
        self.sync_progress.clear();
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::exception::StandardErrorCode;
    use crosspaste_core::net::fail::FailResponse;
    use crosspaste_crypto::{SecureKeyPair, TlsIdentity};

    use crate::config::AppConfig;

    use super::*;

    /// A started module serves the pairing routes on the port it reports, and stops serving on
    /// shutdown. No platform key store is touched: the key pair is generated here.
    #[tokio::test]
    async fn starts_serves_and_shuts_down() {
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = AppModule::new(Bootstrap {
            user_dir: data_dir.path().to_path_buf(),
            data_dir: data_dir.path().to_path_buf(),
            app_instance_id: "module-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port: 0,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                ..AppConfig::default()
            },
        })
        .unwrap();
        let pid_path = data_dir.path().join(crate::pid_file::PID_FILE_NAME);
        assert!(!pid_path.exists());
        let port = app.start().await.unwrap();
        assert_ne!(port, 0);
        assert!(app.discovery.as_ref().is_some_and(|d| !d.is_active()));
        assert_eq!(
            std::fs::read_to_string(&pid_path).unwrap(),
            std::process::id().to_string()
        );

        // A new client per request: a pooled connection would outlive the shutdown and fail
        // as a closed connection, not a refused one.
        let cancel = || {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(format!("http://127.0.0.1:{port}/sync/pairing/v3/cancel"))
                .header("appInstanceId", "peer")
                .json(&serde_json::json!({"sessionId": "AAAAAAAAAAAAAAAAAAAAAA=="}))
                .send()
        };
        assert_eq!(cancel().await.unwrap().status(), 200);

        let pull = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!(
                "http://127.0.0.1:{port}/pull/pasteBatchById?afterId=0"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(pull.status(), 400);
        assert_eq!(
            pull.json::<FailResponse>().await.unwrap().error_code,
            StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID.code(),
        );

        // The production router exposes the upgrade endpoint and closes unknown peers.
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};
        let (mut socket, _) = tokio_tungstenite::connect_async(format!(
            "ws://127.0.0.1:{port}/ws/sync?appInstanceId=peer&targetAppInstanceId=module-test&authVersion=1"
        )).await.unwrap();
        let response = tokio::time::timeout(std::time::Duration::from_secs(3), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(response, Message::Close(Some(frame)) if frame.code == CloseCode::Policy));

        app.shutdown().await;
        assert!(!pid_path.exists());
        let error = cancel().await.unwrap_err();
        assert!(error.is_connect(), "{error}");
    }

    /// Shutdown tells a connected peer this device is leaving, over the WebSocket session,
    /// before it closes the sessions and the server.
    #[tokio::test]
    async fn shutdown_tells_peers_over_their_session_before_closing_it() {
        use crate::net::ws::{PeerNotice, WsClientConnector, ws_routing};
        use crate::sync::test_support::{Device, LOOPBACK, host, wait_until};
        use crosspaste_storage::secure::SqlSecureDao;

        let data_dir = tempfile::tempdir().unwrap();
        let key_pair = SecureKeyPair::generate();
        // "module-test" sorts first, so this device dials the peer's WebSocket.
        let peer = Device::new("zz-peer");
        peer.secure_store
            .save_crypt_public_key("module-test", &key_pair.crypt_public_key_bytes())
            .unwrap();
        SqlSecureDao::new(Arc::new(
            Database::open(&data_dir.path().join(DB_NAME)).unwrap(),
        ))
        .save_crypt_public_key(
            peer.id(),
            &peer.secure_store.secure_key_pair().crypt_public_key_bytes(),
        )
        .unwrap();
        // The peer's manager is not started, so only a WebSocket notice reaches the queue
        // checked below: an HTTP notice finds no handler and is dropped.
        let peer_ws = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let mut notices = peer_ws.sessions().take_notices().unwrap();
        let peer_server = peer
            .serve_routes(peer.sync_manager(), ws_routing(peer_ws.clone()))
            .await;

        let mut app = AppModule::new(Bootstrap {
            user_dir: data_dir.path().into(),
            data_dir: data_dir.path().into(),
            app_instance_id: "module-test".into(),
            secure_key_pair: key_pair,
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port: 0,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                ..AppConfig::default()
            },
        })
        .unwrap();
        app.start().await.unwrap();
        let info = peer
            .sync_info_factory
            .create_sync_info(vec![host(LOOPBACK, 1)])
            .await;
        app.sync_runtime_info_dao
            .insert_or_update_sync_info(
                &info,
                Some(&crosspaste_storage::sync::ConnectInfo {
                    network_prefix_length: 8,
                    host_address: LOOPBACK.into(),
                }),
            )
            .unwrap();
        assert_eq!(
            app.sync_runtime_info_dao
                .get_sync_runtime_info(peer.id())
                .unwrap()
                .unwrap()
                .port,
            i32::from(peer_server.port)
        );
        // Both ends: the dialing side registers its session after the acceptor does, and
        // until then the notice would take the HTTP fallback.
        wait_until(|| {
            peer_ws.sessions().is_connected("module-test")
                && app.ws_sessions.is_connected(peer.id())
        })
        .await;

        app.shutdown().await;

        let notice = tokio::time::timeout(std::time::Duration::from_secs(5), notices.recv())
            .await
            .unwrap();
        assert!(matches!(
            notice,
            Some(PeerNotice::Exit { ref peer, .. }) if peer == "module-test"
        ));
        peer_ws.sessions().stop().await;
    }

    /// An extension's file paste arrives over the session it opened, and the files are pulled
    /// back over it.
    #[tokio::test]
    async fn files_from_an_extension_are_pulled_over_its_session() {
        use crate::net::ws::test_support::{ExtensionSession, extension_file_paste};
        use crate::sync::test_support::{Device, wait_until};
        use crosspaste_core::net::ws::message_type;
        use crosspaste_core::paste::paste_state;
        use crosspaste_core::platform::Platform;
        use crosspaste_storage::secure::SqlSecureDao;

        let data_dir = tempfile::tempdir().unwrap();
        let key_pair = SecureKeyPair::generate();
        let extension = Device::new("extension");
        extension
            .secure_store
            .save_crypt_public_key("module-test", &key_pair.crypt_public_key_bytes())
            .unwrap();
        SqlSecureDao::new(Arc::new(
            Database::open(&data_dir.path().join(DB_NAME)).unwrap(),
        ))
        .save_crypt_public_key(
            extension.id(),
            &extension
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
        let mut app = AppModule::new(Bootstrap {
            user_dir: data_dir.path().into(),
            data_dir: data_dir.path().into(),
            app_instance_id: "module-test".into(),
            secure_key_pair: key_pair,
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port: 0,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                ..AppConfig::default()
            },
        })
        .unwrap();
        let port = app.start().await.unwrap();
        let mut info = extension
            .sync_info_factory
            .create_sync_info(Vec::new())
            .await;
        info.endpoint_info.platform.name = Platform::CHROME_EXTENSION.into();
        app.sync_runtime_info_dao
            .insert_or_update_sync_info(&info, None)
            .unwrap();
        wait_until(|| app.sync_manager.get_sync_handler(extension.id()).is_some()).await;

        let mut session = ExtensionSession::connect(port, &extension, "module-test").await;
        wait_until(|| {
            app.sync_runtime_info_dao
                .get_sync_runtime_info(extension.id())
                .unwrap()
                .is_some_and(|info| info.connect_state == sync_state::CONNECTED)
        })
        .await;
        session
            .push(&extension_file_paste(
                extension.id(),
                &[("notes.txt", b"hello")],
            ))
            .await;
        session
            .answer(|_| (message_type::FILE_PULL_RESPONSE, b"hello".to_vec()))
            .await;
        wait_until(|| {
            app.paste_dao
                .get_paste_data_list(10)
                .unwrap()
                .first()
                .is_some_and(|row| row.paste_state == paste_state::LOADED)
        })
        .await;
        app.shutdown().await;
    }

    #[tokio::test]
    async fn starts_when_interrupted_receive_cleanup_fails() {
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = AppModule::new(Bootstrap {
            user_dir: data_dir.path().to_path_buf(),
            data_dir: data_dir.path().to_path_buf(),
            app_instance_id: "module-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port: 0,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                ..AppConfig::default()
            },
        })
        .unwrap();
        let database = Arc::new(Database::open(&data_dir.path().join(DB_NAME)).unwrap());
        let dao = SqlPasteDao::new(
            create_app_info("module-test".into()),
            database.clone(),
            Arc::new(UserDataPathProvider::new(data_dir.path().to_path_buf())),
        );
        let id = dao
            .create_paste_data(
                &crosspaste_core::paste::PasteData {
                    app_instance_id: "phone".into(),
                    remote: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        database
            .connection()
            .execute_batch(
                "CREATE TRIGGER fail_startup_cleanup BEFORE UPDATE OF pasteState ON PasteDataEntity
BEGIN SELECT RAISE(ABORT, 'injected startup cleanup failure'); END;",
            )
            .unwrap();

        assert_ne!(app.start().await.unwrap(), 0);
        assert!(dao.get_loading_paste_data(id).unwrap().is_some());
        app.shutdown().await;
    }

    #[tokio::test]
    async fn sends_a_loaded_local_file_only_to_a_connected_peer_with_permission() {
        use std::fs;

        use crate::sync::test_support::{Device, LOOPBACK, wait_until};
        use crosspaste_core::paste::{
            FileInfoTree, PasteData, PasteItem, PasteType, create, paste_state,
        };

        let sender_root = tempfile::tempdir().unwrap();
        let receiver_root = tempfile::tempdir().unwrap();
        let receiver = Device::new("receiver");
        receiver.know_as("sender", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let manager = receiver.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler("sender").is_some()).await;
        let paths = Arc::new(UserDataPathProvider::new(receiver_root.path().into()));
        let received = Arc::new(SqlPasteDao::new(
            receiver.app_info.clone(),
            receiver.database.clone(),
            paths.clone(),
        ));
        let sessions = Arc::new(PushSessionManager::new(
            received.clone(),
            paths.clone(),
            receiver.secure_store.secure_key_pair().clone(),
            &crate::config::AppConfig::default(),
        ));
        let server = receiver
            .serve_routes(
                manager.clone(),
                crate::routing::paste::paste_routing(Arc::new(PasteRouting::new(
                    receiver.id().into(),
                    manager.clone(),
                    received.clone(),
                    8,
                    sessions,
                ))),
            )
            .await;
        let mut app = AppModule::new(Bootstrap {
            user_dir: sender_root.path().into(),
            data_dir: sender_root.path().into(),
            app_instance_id: "sender".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: AppConfig::default(),
        })
        .unwrap();
        let info = receiver
            .sync_info_factory
            .create_sync_info(Vec::new())
            .await;
        app.sync_runtime_info_dao
            .insert_or_update_sync_info(&info, None)
            .unwrap();
        let mut peer = app
            .sync_runtime_info_dao
            .get_sync_runtime_info(receiver.id())
            .unwrap()
            .unwrap();
        peer.connect_host_address = Some(LOOPBACK.into());
        peer.connect_network_prefix_length = Some(8);
        peer.port = i32::from(server.port);
        peer.connect_state = sync_state::DISCONNECTED;
        app.sync_runtime_info_dao
            .update_connect_info(&peer)
            .unwrap();
        let payload = b"file from existing history";
        fs::write(sender_root.path().join("report.bin"), payload).unwrap();
        let files = create::files(
            Vec::new(),
            Some(sender_root.path().to_str().unwrap().into()),
            vec!["report.bin".into()],
            [(
                "report.bin".into(),
                FileInfoTree::File {
                    size: payload.len() as i64,
                    hash: "fixture".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        let paste = PasteData {
            app_instance_id: "sender".into(),
            paste_type: PasteType::FILE.code,
            hash: files.hash.clone(),
            size: files.size,
            paste_appear_item: Some(PasteItem::Files(files)),
            ..Default::default()
        };
        let id = app
            .paste_dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap();
        assert_eq!(
            app.send_file_paste(id, receiver.id())
                .await
                .unwrap_err()
                .error_code(),
            Some(Code::CANT_GET_SYNC_ADDRESS.code())
        );
        peer.connect_state = sync_state::CONNECTED;
        app.sync_runtime_info_dao
            .update_connect_info(&peer)
            .unwrap();
        peer.allow_send = false;
        app.sync_runtime_info_dao.update_allow_send(&peer).unwrap();
        assert_eq!(
            app.send_file_paste(id, receiver.id())
                .await
                .unwrap_err()
                .error_code(),
            Some(Code::SYNC_NOT_ALLOW_SEND_BY_USER.code())
        );
        peer.allow_send = true;
        app.sync_runtime_info_dao.update_allow_send(&peer).unwrap();
        let remote_id = app
            .paste_dao
            .create_paste_data(
                &PasteData {
                    remote: true,
                    ..paste
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        assert_eq!(
            app.send_file_paste(remote_id, receiver.id())
                .await
                .unwrap_err()
                .error_code(),
            Some(Code::SYNC_PASTE_NOT_FOUND_DATA.code())
        );

        let text_id = app
            .paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "sender".into(),
                    paste_type: PasteType::TEXT.code,
                    paste_appear_item: Some(PasteItem::Text(create::text(
                        Vec::new(),
                        "text".into(),
                        None,
                    ))),
                    ..Default::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        assert_eq!(
            app.send_file_paste(text_id, receiver.id())
                .await
                .unwrap_err()
                .error_code(),
            Some(Code::PUSH_NOT_FILE_TYPE.code())
        );
        app.paste_sync_config.enable_sync_file = false;
        assert_eq!(
            app.send_file_paste(id, receiver.id())
                .await
                .unwrap_err()
                .error_code(),
            Some(Code::SYNC_NOT_ALLOW_SEND_BY_APP.code())
        );
        app.paste_sync_config.enable_sync_file = true;
        assert!(received.get_paste_data_list(10).unwrap().is_empty());

        app.send_file_paste(id, receiver.id()).await.unwrap();
        let row = received.get_latest_loaded_paste_data().unwrap().unwrap();
        let files = crosspaste_storage::paste::files::get_file_paths(
            row.paste_appear_item.as_ref().unwrap(),
            &paths,
        );
        assert_eq!(fs::read(&files[0]).unwrap(), payload);
        assert_eq!(received.pull_after_id("sender").unwrap(), Some(id));
        manager.stop();
    }
}
