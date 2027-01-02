//! Networking, mDNS discovery, pairing v3, LAN sync, file transfer, and HTTP/WS server subsystem.

use std::collections::HashSet;
use std::io;
use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_crypto::pairing::{PROTOCOL_VERSION, Spake2PakeProvider, key_fingerprint};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;

use crate::app_info_factory::PAIRING_VERSION;
use crate::config::AppConfig;
use crate::endpoint_info_factory::EndpointInfoFactory;
use crate::net::client_api::pairing_v3::PairingV3ClientApi;
use crate::net::client_api::pull::PullClientApi;
use crate::net::client_api::push::PushClientApi;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::net::mdns::MdnsDiscovery;
use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceService};
use crate::net::paste_client::PasteClient;
use crate::net::sync_info_advertiser::SyncInfoAdvertiser;
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::net::telnet_helper::TelnetHelper;
use crate::net::ws::{
    WsClientConnector, WsInboundPaste, WsInboundPasteChannel, WsSessionManager,
    spawn_ws_inbound_paste_dispatcher,
};
use crate::pairing::acceptance_window::PairingAcceptanceWindow;
use crate::pairing::protocol_service::{PairingProtocolV3Service, PairingV3Timings};
use crate::pairing::qr_token_service::{QrPayloadFormat, QrTokenService};
use crate::pairing::rate_limiter::PairingRateLimiter;
use crate::pairing::receipt_cache::PairingReceiptCache;
use crate::pairing::session_store::PairingSessionStore;
use crate::pairing::version_coordinator::PairingVersionCoordinator;
use crate::pairing::{monotonic_clock, system_clock};
use crate::platform_utils::platform;
use crate::routing::control_challenge_store::ControlChallengeStore;
use crate::routing::paste::PasteRouting;
use crate::routing::pull::PullRouting;
use crate::routing::sync::SyncRouting;
use crate::server::{PasteServer, server_module};
use crate::sync::cloud::{CloudEnqueueOutcome, CloudSyncOutboundBridge};
use crate::sync::file_push_service::{FilePushService, FileSendOutcome};
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::paste_pull_trigger::PastePullTrigger;
use crate::sync::paste_sync_queue::PasteSyncQueue;
use crate::sync::paste_sync_service::{PasteSyncService, SyncJob};
use crate::sync::progress::PasteSyncProgressManager;
use crate::sync::push_session_manager::{PushSessionManager, SWEEP_INTERVAL};
use crate::sync::remote_paste_ingest::{RemoteIngestGuard, RemotePasteIngest};
use crate::sync::source_icon_pull::SourceIconPull;
use crate::sync::sync_device_manager::SyncDeviceManager;
use crate::sync::sync_manager::SyncManager;
use crate::sync::sync_resolver::SyncResolver;
use crate::sync::target_planner::{ManualSendKind, SyncTargetPlanner, TargetSelection};

use super::paste::PasteSubsystem;
use super::storage::StorageContext;
use super::{LaunchMode, SyncStartupState};

/// Stage-1 network and sync foundation needed to construct [`PasteSubsystem`] without cycles.
pub(super) struct SyncNetworkCore {
    server_port: tokio::sync::watch::Sender<u16>,
    server_port_receiver: tokio::sync::watch::Receiver<u16>,
    network_interface_service: Arc<NetworkInterfaceService>,
    sync_info_factory: Arc<SyncInfoFactory>,
    discovery: Option<Arc<MdnsDiscovery>>,
    paste_client: Arc<PasteClient>,
    sync_client_api: Arc<SyncClientApi>,
    pull_client_api: Arc<PullClientApi>,
    file_push_service: Arc<FilePushService>,
    icon_pull: Arc<SourceIconPull>,
    pub(super) paste_sync_queue: Arc<PasteSyncQueue>,
    sync_queue: tokio::sync::mpsc::UnboundedReceiver<SyncJob>,
    ws_sessions: Arc<WsSessionManager>,
    ws_inbound_paste_rx: tokio::sync::mpsc::UnboundedReceiver<WsInboundPaste>,
    ws_connector: WsClientConnector,
    sync_progress: Arc<PasteSyncProgressManager>,
    qr_token_service: Arc<QrTokenService>,
    pairing_protocol_v3_service: Arc<PairingProtocolV3Service>,
    pub(super) sync_manager: Arc<SyncManager>,
}

impl SyncNetworkCore {
    pub(super) fn new(app_info: &AppInfo, storage: &StorageContext, config: &AppConfig) -> Self {
        let clock = system_clock();

        // Kotlin's `EndpointInfoFactory` reads the port from the lazily created paste server;
        // here the server publishes it on this channel once it listens.
        let (server_port, server_port_receiver) = tokio::sync::watch::channel(0);
        let endpoint_info_factory =
            EndpointInfoFactory::new(server_port_receiver.clone(), platform().clone());

        let network_interface_service = Arc::new(
            NetworkInterfaceService::new(DiscoverySelection {
                enable_discovery: config.sync.enable_discovery,
                network_interfaces: config.sync.network_interfaces.clone(),
            })
            .with_config_manager(storage.config_manager.clone()),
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
            .with_config_manager(storage.config_manager.clone()),
        ));

        let paste_client = Arc::new(PasteClient::new(
            app_info.app_instance_id.clone(),
            storage.secure_store.clone(),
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
            PullClientApi::new(paste_client.clone(), config.sync.enable_encrypt_sync)
                .with_config_manager(storage.config_manager.clone()),
        );
        let push_client_api =
            PushClientApi::new(paste_client.clone(), config.sync.enable_encrypt_sync)
                .with_config_manager(storage.config_manager.clone());
        let telnet_helper = Arc::new(TelnetHelper::new(
            network_interface_service.clone(),
            paste_client.clone(),
            sync_info_factory.clone(),
        ));
        let ws_sessions = Arc::new(WsSessionManager::default());
        let sync_progress = Arc::new(PasteSyncProgressManager::new());
        let file_push_service = Arc::new(
            FilePushService::new(push_client_api, storage.user_data_path_provider.clone())
                .with_progress_manager(sync_progress.clone())
                .with_config_manager(storage.config_manager.clone()),
        );
        let icon_pull = Arc::new(SourceIconPull::new(
            pull_client_api.clone(),
            storage.paste_dao.clone(),
        ));
        let (paste_sync_queue, sync_queue) = PasteSyncQueue::new(
            config.sync.enable_clipboard_relay,
            Some(storage.config_manager.clone()),
        );
        let (ws_inbound_paste, ws_inbound_paste_rx) = WsInboundPasteChannel::new();
        let ws_connector = WsClientConnector::new(
            app_info.clone(),
            storage.secure_store.clone(),
            ws_sessions.clone(),
        )
        .with_paste_sync(ws_inbound_paste.clone())
        .with_file_pull(ws_inbound_paste);

        // Kotlin `PairingCapabilityFlag`: one immutable snapshot for the process, derived from the
        // advertised pairing version.
        let pairing_v3_enabled = PAIRING_VERSION >= PROTOCOL_VERSION;
        let mono_clock = monotonic_clock();
        let sign_key_fp = key_fingerprint::sha256(
            &storage
                .secure_store
                .secure_key_pair()
                .sign_public_key_bytes(),
        );
        let qr_token_service = Arc::new(
            QrTokenService::new(
                network_interface_service.clone(),
                sync_info_factory.clone(),
                clock.clone(),
            )
            .with_tls_spki_sha256(*storage.secure_store.tls_identity().spki_sha256())
            .with_sign_key_fingerprint(sign_key_fp)
            .with_payload_format(QrPayloadFormat::from_env()),
        );
        let local_display_name_factory = sync_info_factory.clone();
        let pairing_protocol_v3_service = Arc::new(
            PairingProtocolV3Service::new(
                app_info.clone(),
                pairing_v3_client_api,
                Arc::new(Spake2PakeProvider::new()),
                Arc::new(PairingReceiptCache::with_defaults(mono_clock.clone())),
                Arc::new(PairingRateLimiter::with_defaults(mono_clock.clone())),
                storage.secure_store.clone(),
                Arc::new(
                    PairingSessionStore::with_defaults(clock.clone())
                        .with_monotonic_clock(mono_clock.clone()),
                ),
                Arc::new(
                    PairingAcceptanceWindow::with_defaults(clock.clone())
                        .with_monotonic_clock(mono_clock.clone()),
                ),
                Arc::new(move || pairing_v3_enabled),
                PairingV3Timings::default(),
                clock.clone(),
            )
            .with_monotonic_clock(mono_clock)
            .with_qr_token_service(qr_token_service.clone())
            .with_local_display_name(Arc::new(move || local_display_name_factory.device_name())),
        );

        let sync_device_manager = Arc::new(SyncDeviceManager::new(
            storage.paste_dao.clone(),
            storage.secure_store.clone(),
            sync_client_api.clone(),
            storage.sync_runtime_info_dao.clone(),
            ws_sessions.clone(),
        ));
        let mut sync_resolver = SyncResolver::new(
            network_interface_service.clone(),
            storage.secure_store.clone(),
            sync_client_api.clone(),
            sync_device_manager,
            sync_info_factory.clone(),
            storage.sync_runtime_info_dao.clone(),
            telnet_helper,
            ws_connector.clone(),
        )
        .with_pairing_v3(pairing_protocol_v3_service.clone());
        if let Some(discovery) = &discovery {
            sync_resolver = sync_resolver.with_mdns(discovery.clone());
        }
        let sync_resolver = Arc::new(sync_resolver);
        let sync_manager = Arc::new(SyncManager::new(
            sync_resolver,
            storage.sync_runtime_info_dao.clone(),
        ));

        Self {
            server_port,
            server_port_receiver,
            network_interface_service,
            sync_info_factory,
            discovery,
            paste_client,
            sync_client_api,
            pull_client_api,
            file_push_service,
            icon_pull,
            paste_sync_queue,
            sync_queue,
            ws_sessions,
            ws_inbound_paste_rx,
            ws_connector,
            sync_progress,
            qr_token_service,
            pairing_protocol_v3_service,
            sync_manager,
        }
    }
}

/// Complete networking, pairing, sync, and inbound HTTP/WS server subsystem.
pub(super) struct SyncSubsystem {
    pub(super) pairing_protocol_v3_service: Arc<PairingProtocolV3Service>,
    pub(super) qr_token_service: Arc<QrTokenService>,
    pub(super) sync_client_api: Arc<SyncClientApi>,
    pub(super) server_port_receiver: tokio::sync::watch::Receiver<u16>,
    pub(super) show_pairing_code_receiver: tokio::sync::watch::Receiver<u64>,
    pub(super) paste_client: Arc<PasteClient>,
    pub(super) sync_manager: Arc<SyncManager>,
    pub(super) file_push_service: Arc<FilePushService>,
    pub(super) network_interface_service: Arc<NetworkInterfaceService>,
    pub(super) discovery: Option<Arc<MdnsDiscovery>>,
    pub(super) paste_pull_trigger: PastePullTrigger,
    pub(super) paste_pull_service: Arc<PastePullService>,
    pub(super) push_sessions: Arc<PushSessionManager>,
    pub(super) sync_progress: Arc<PasteSyncProgressManager>,
    pub(super) ws_sessions: Arc<WsSessionManager>,
    ws_inbound_paste_rx: Option<tokio::sync::mpsc::UnboundedReceiver<WsInboundPaste>>,
    ws_paste_dispatcher: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    )>,
    pub(super) paste_sync: Arc<PasteSyncService>,
    cloud_bridge: Arc<dyn CloudSyncOutboundBridge>,
    pub(super) sync_queue: Option<tokio::sync::mpsc::UnboundedReceiver<SyncJob>>,
    sync_worker: Option<tokio::task::JoinHandle<()>>,
    push_sweep: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    )>,
    paste_server: Option<PasteServer>,
    tls_init_error: Option<String>,
}

impl SyncSubsystem {
    pub(super) fn build_remote_ingest(
        core: &SyncNetworkCore,
        storage: &StorageContext,
        paste: &PasteSubsystem,
        config: &AppConfig,
        guard: Arc<dyn RemoteIngestGuard>,
    ) -> Arc<RemotePasteIngest> {
        let mut remote_ingest = RemotePasteIngest::new(
            storage.paste_dao.clone(),
            storage.sync_runtime_info_dao.clone(),
            config,
        )
        .with_config_manager(storage.config_manager.clone())
        .with_sync_manager(core.sync_manager.clone())
        .with_sync_queue(core.paste_sync_queue.clone())
        .with_icon_pull(core.icon_pull.clone())
        .with_open_graph(paste.open_graph_scheduler.clone())
        .with_guard(guard);
        if let Some(pasteboard) = &paste.pasteboard_service {
            remote_ingest = remote_ingest.with_pasteboard(pasteboard.clone());
        }
        Arc::new(remote_ingest)
    }

    pub(super) fn finalize(
        core: SyncNetworkCore,
        app_info: &AppInfo,
        storage: &StorageContext,
        paste: &PasteSubsystem,
        config: &AppConfig,
        remote_ingest: Arc<RemotePasteIngest>,
        cloud_bridge: Arc<dyn CloudSyncOutboundBridge>,
    ) -> Self {
        let mut paste_sync = PasteSyncService::new_with_queue(
            app_info.app_instance_id.clone(),
            storage.paste_dao.clone(),
            storage.sync_runtime_info_dao.clone(),
            core.paste_client.clone(),
            core.ws_sessions.clone(),
            config,
            core.paste_sync_queue.clone(),
        )
        .with_sync_manager(core.sync_manager.clone())
        .with_icon_pull(core.icon_pull.clone())
        .with_config_manager(storage.config_manager.clone())
        .with_open_graph(paste.open_graph_scheduler.clone())
        .with_file_push(core.file_push_service.clone())
        .with_remote_ingest(remote_ingest.clone())
        .with_cloud_bridge(cloud_bridge.clone());
        if let Some(pasteboard) = &paste.pasteboard_service {
            paste_sync = paste_sync.with_pasteboard(pasteboard.clone());
        }
        let paste_sync = Arc::new(paste_sync);

        let mut paste_pull_service = PastePullService::new(
            storage.paste_dao.clone(),
            core.pull_client_api,
            core.sync_manager.clone(),
            config,
        )
        .with_icon_pull(core.icon_pull)
        .with_ws_sessions(core.ws_sessions.clone())
        .with_config_manager(storage.config_manager.clone())
        .with_open_graph(paste.open_graph_scheduler.clone())
        .with_progress_manager(&core.sync_progress)
        .with_sync_queue(core.paste_sync_queue.clone())
        .with_remote_ingest(remote_ingest.clone());
        if let Some(pasteboard) = &paste.pasteboard_service {
            paste_pull_service = paste_pull_service.with_pasteboard(pasteboard.clone());
        }
        let paste_pull_service = Arc::new(paste_pull_service);

        let paste_pull_trigger = PastePullTrigger::new(
            core.sync_manager.clone(),
            paste_pull_service.clone(),
            config.sync.enable_auto_paste_pull,
        )
        .with_config_manager(storage.config_manager.clone());

        let qr_token_service = core.qr_token_service;
        let qr_rate_limiter = Arc::new(PairingRateLimiter::with_defaults(monotonic_clock()));
        let version_coordinator = Arc::new(PairingVersionCoordinator::new());

        let pull_routing = Arc::new(
            PullRouting::new(
                app_info.app_instance_id.clone(),
                storage.paste_dao.clone(),
                core.sync_manager.clone(),
                config.sync.paste_sync_policy(),
            )
            .with_config_manager(storage.config_manager.clone())
            .with_secure_store(storage.secure_store.clone()),
        );
        let mut push_sessions = PushSessionManager::new(
            storage.paste_dao.clone(),
            storage.user_data_path_provider.clone(),
            storage.secure_store.secure_key_pair().clone(),
            config,
        )
        .with_config_manager(storage.config_manager.clone())
        .with_progress_manager(core.sync_progress.clone())
        .with_sync_queue(core.paste_sync_queue)
        .with_remote_ingest(remote_ingest.clone());
        if let Some(pasteboard) = &paste.pasteboard_service {
            push_sessions = push_sessions.with_pasteboard(pasteboard.clone());
        }
        let push_sessions = Arc::new(push_sessions);

        let paste_routing = Arc::new(
            PasteRouting::new(
                app_info.app_instance_id.clone(),
                core.sync_manager.clone(),
                storage.paste_dao.clone(),
                config.sync.max_non_file_paste_size_mib,
                push_sessions.clone(),
            )
            .with_config_manager(storage.config_manager.clone())
            .with_secure_store(storage.secure_store.clone())
            .with_paste_sync(paste_sync.clone())
            .with_file_pull(paste_pull_service.clone())
            .with_remote_ingest(remote_ingest),
        );
        let (show_pairing_code_tx, show_pairing_code_receiver) = tokio::sync::watch::channel(0u64);
        let sync_routing = Arc::new(SyncRouting {
            app_info: app_info.clone(),
            network_interface_service: core.network_interface_service.clone(),
            secure_store: storage.secure_store.clone(),
            sync_info_factory: core.sync_info_factory,
            sync_manager: core.sync_manager.clone(),
            control_challenge_store: ControlChallengeStore::default(),
            enable_remote_show_pairing_code: config.sync.enable_remote_show_pairing_code,
            config_manager: Some(storage.config_manager.clone()),
            acceptance_window: core.pairing_protocol_v3_service.acceptance_window().clone(),
            show_pairing_code_tx: Some(show_pairing_code_tx),
            qr_token_service: Some(qr_token_service.clone()),
            qr_rate_limiter: Some(qr_rate_limiter),
            version_coordinator: Some(version_coordinator),
            pairing_v3_service: Some(core.pairing_protocol_v3_service.clone()),
            nearby_devices: core.discovery.as_ref().map(|d| d.nearby_devices()),
        });
        let paste_server = PasteServer::new(
            i32::from(config.sync.port),
            server_module(
                core.pairing_protocol_v3_service.clone(),
                storage.secure_store.clone(),
                sync_routing,
                pull_routing,
                paste_routing,
                core.ws_connector,
            ),
            core.server_port,
        );
        let (paste_server, tls_init_error) =
            match paste_server.with_tls(storage.secure_store.clone()) {
                Ok(server) => (Some(server), None),
                Err(error) => {
                    tracing::error!(%error, "Failed to initialize PasteServer TLS config");
                    (None, Some(error.to_string()))
                }
            };

        Self {
            pairing_protocol_v3_service: core.pairing_protocol_v3_service,
            qr_token_service,
            sync_client_api: core.sync_client_api,
            server_port_receiver: core.server_port_receiver,
            show_pairing_code_receiver,
            paste_client: core.paste_client,
            sync_manager: core.sync_manager,
            file_push_service: core.file_push_service,
            network_interface_service: core.network_interface_service,
            discovery: core.discovery,
            paste_pull_trigger,
            paste_pull_service,
            push_sessions,
            sync_progress: core.sync_progress,
            ws_sessions: core.ws_sessions,
            ws_inbound_paste_rx: Some(core.ws_inbound_paste_rx),
            ws_paste_dispatcher: None,
            paste_sync,
            cloud_bridge,
            sync_queue: Some(core.sync_queue),
            sync_worker: None,
            push_sweep: None,
            paste_server,
            tls_init_error,
        }
    }

    #[cfg(test)]
    pub(super) fn set_configured_port_for_test(&mut self, port: i32) {
        if let Some(server) = &mut self.paste_server {
            server.set_configured_port_for_test(port);
        }
    }

    pub(super) fn notify_network_change(&self) {
        self.network_interface_service.notify_network_change();
        self.sync_manager.fast_reconnect_disconnected();
    }

    pub(super) fn notify_system_wake(&self) {
        self.network_interface_service.notify_network_change();
        if let Some(discovery) = &self.discovery {
            discovery.force_rebuild();
        }
        self.sync_manager.recover_after_wake();
    }
}

/// Cloneable handle for sending local pastes to a specific peer without borrowing `&AppModule`
/// across async network I/O.
#[derive(Clone)]
pub struct PasteSender {
    local_id: String,
    paste_sync: Arc<PasteSyncService>,
    paste_dao: Arc<SqlPasteDao>,
    sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    file_push_service: Arc<FilePushService>,
    cloud_bridge: Option<Arc<dyn CloudSyncOutboundBridge>>,
}

impl PasteSender {
    pub async fn send_paste(&self, paste_id: i64, peer: &str) -> ClientApiResult<()> {
        self.send_paste_with_policy(paste_id, peer, true).await
    }

    pub async fn send_paste_with_policy(
        &self,
        paste_id: i64,
        peer: &str,
        override_auto_sync_filters: bool,
    ) -> ClientApiResult<()> {
        self.paste_sync
            .send_local_with_policy(paste_id, peer, override_auto_sync_filters)
            .await
    }

    pub async fn send_file_paste(
        &self,
        paste_id: i64,
        peer: &str,
    ) -> ClientApiResult<FileSendOutcome> {
        self.send_file_paste_with_policy(paste_id, peer, true).await
    }

    pub async fn send_file_paste_with_policy(
        &self,
        paste_id: i64,
        peer: &str,
        override_auto_sync_filters: bool,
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
        // Explicit human manual sync ("Sync to" / CLI send-file) overrides auto-sync content-type
        // and file-size settings (`#5472`) while preserving per-device `allow_send` and
        // `CONNECTED` checks via `SyncTargetPlanner`, falling back to CrossPaste Cloud when the
        // peer is cloud-only, offline on LAN, or LAN push fails with a non-policy error;
        // unauthenticated MCP callers pass `override_auto_sync_filters = false` to enforce live
        // sync policy across both LAN and cloud paths (`#5505`).
        let selection = TargetSelection::explicit_or_none([peer.to_owned()]);
        let sync_policy =
            (!override_auto_sync_filters).then(|| self.paste_sync.live_paste_sync_config());
        let mut disallowed = HashSet::new();
        if info.as_ref().is_some_and(|peer_info| !peer_info.allow_send) {
            disallowed.insert(peer.to_owned());
        }
        match SyncTargetPlanner::plan_manual_send_with_policy(
            &self.local_id,
            paste.as_ref(),
            info.as_ref(),
            &selection,
            ManualSendKind::File,
            sync_policy.as_ref(),
        ) {
            Ok(planned) => {
                if let Some(address) = planned.http_address {
                    match self
                        .file_push_service
                        .push_files_with_policy(
                            planned.paste.clone(),
                            peer,
                            &address,
                            override_auto_sync_filters,
                        )
                        .await
                    {
                        Ok(outcome) => Ok(outcome),
                        Err(lan_error) => {
                            if !is_file_policy_rejection_for_cloud_fallback(&lan_error)
                                && let Some(cloud_bridge) = self.cloud_bridge.as_ref()
                            {
                                let failed = HashSet::from([peer.to_owned()]);
                                match cloud_bridge
                                    .on_lan_delivery_failed(
                                        planned.paste,
                                        &selection,
                                        &failed,
                                        override_auto_sync_filters,
                                        &disallowed,
                                    )
                                    .await
                                {
                                    CloudEnqueueOutcome::Enqueued => {
                                        return Ok(FileSendOutcome::Pushed);
                                    }
                                    CloudEnqueueOutcome::PayloadTooLarge => {
                                        return Err(cloud_file_payload_too_large_error(
                                            planned.paste,
                                        ));
                                    }
                                    CloudEnqueueOutcome::NotApplicable => {}
                                }
                            }
                            Err(lan_error)
                        }
                    }
                } else {
                    if let Some(cloud_bridge) = self.cloud_bridge.as_ref() {
                        match cloud_bridge
                            .on_local_sync_planned(
                                planned.paste,
                                &selection,
                                &HashSet::new(),
                                override_auto_sync_filters,
                                &disallowed,
                            )
                            .await
                        {
                            CloudEnqueueOutcome::Enqueued => return Ok(FileSendOutcome::Pushed),
                            CloudEnqueueOutcome::PayloadTooLarge => {
                                return Err(cloud_file_payload_too_large_error(planned.paste));
                            }
                            CloudEnqueueOutcome::NotApplicable => {}
                        }
                    }
                    Err(ClientApiError::with_code(
                        Code::CANT_GET_SYNC_ADDRESS,
                        "Device has no connected address",
                    ))
                }
            }
            Err(code)
                if (code == Code::NOT_FOUND_APP_INSTANCE_ID
                    || code == Code::CANT_GET_SYNC_ADDRESS)
                    && !disallowed.contains(peer) =>
            {
                if let (Some(paste), Some(cloud_bridge)) =
                    (paste.as_ref(), self.cloud_bridge.as_ref())
                    && !paste.remote
                    && paste.app_instance_id == self.local_id
                    && paste.is_file_type()
                {
                    if let Some(policy) = sync_policy.as_ref()
                        && !policy.allows_paste(paste)
                    {
                        return Err(ClientApiError::with_code(
                            Code::SYNC_NOT_ALLOW_SEND_BY_APP,
                            Code::SYNC_NOT_ALLOW_SEND_BY_APP.name(),
                        ));
                    }
                    match cloud_bridge
                        .on_local_sync_planned(
                            paste,
                            &selection,
                            &HashSet::new(),
                            override_auto_sync_filters,
                            &disallowed,
                        )
                        .await
                    {
                        CloudEnqueueOutcome::Enqueued => return Ok(FileSendOutcome::Pushed),
                        CloudEnqueueOutcome::PayloadTooLarge => {
                            return Err(cloud_file_payload_too_large_error(paste));
                        }
                        CloudEnqueueOutcome::NotApplicable => {}
                    }
                }
                Err(ClientApiError::with_code(code, code.name()))
            }
            Err(code) => Err(ClientApiError::with_code(code, code.name())),
        }
    }
}

fn is_file_policy_rejection_for_cloud_fallback(error: &ClientApiError) -> bool {
    error.error_code().is_some_and(|code| {
        code == Code::SYNC_NOT_ALLOW_SEND_BY_USER.code()
            || code == Code::SYNC_NOT_ALLOW_SEND_BY_APP.code()
            || code == Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER.code()
            || code == Code::SYNC_PASTE_REJECTED_BY_PEER.code()
    })
}

fn cloud_file_payload_too_large_error(paste: &crosspaste_core::paste::PasteData) -> ClientApiError {
    let message = match paste.paste_type() {
        crosspaste_core::paste::PasteType::IMAGE => "Image exceeds the 25 MiB cloud sync limit",
        _ => "File exceeds the 100 MiB cloud sync limit",
    };
    ClientApiError::with_code(Code::SYNC_PASTE_ERROR, message)
}

impl SyncSubsystem {
    pub(super) fn paste_sender(&self, storage: &StorageContext) -> PasteSender {
        PasteSender {
            local_id: self.sync_manager.local_app_instance_id().to_owned(),
            paste_sync: self.paste_sync.clone(),
            paste_dao: storage.paste_dao.clone(),
            sync_runtime_info_dao: storage.sync_runtime_info_dao.clone(),
            file_push_service: self.file_push_service.clone(),
            cloud_bridge: Some(self.cloud_bridge.clone()),
        }
    }

    pub(super) async fn send_paste(&self, paste_id: i64, peer: &str) -> ClientApiResult<()> {
        self.paste_sync.send_local(paste_id, peer).await
    }

    pub(super) async fn send_file_paste(
        &self,
        storage: &StorageContext,
        paste_id: i64,
        peer: &str,
    ) -> ClientApiResult<FileSendOutcome> {
        self.paste_sender(storage)
            .send_file_paste(paste_id, peer)
            .await
    }

    pub(super) async fn start_with_mode(
        &mut self,
        mode: LaunchMode,
        storage: &StorageContext,
    ) -> io::Result<SyncStartupState> {
        if self.tls_init_error.is_some() || self.paste_server.is_none() {
            let detail = self
                .tls_init_error
                .as_deref()
                .unwrap_or("paste server unavailable");
            let reason = format!("failed to initialize PasteServer TLS config: {detail}");
            self.ws_inbound_paste_rx.take();
            self.sync_queue.take();
            return match mode {
                LaunchMode::Gui => {
                    tracing::warn!(
                        %reason,
                        "Sync server TLS initialization failed in GUI mode; continuing with local history only"
                    );
                    self.paste_sync.disable_auto_sync();
                    Ok(SyncStartupState::Unavailable { reason })
                }
                LaunchMode::Headless => Err(io::Error::other(reason)),
            };
        }
        let Some(paste_server) = self.paste_server.as_ref() else {
            return Err(io::Error::other("paste server unavailable"));
        };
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
        match paste_server.start().await {
            Ok(port) => {
                // Mirror Kotlin `DesktopPasteServer.start`: when a positive configured port
                // collides and falls back to a random port, persist the resolved port so future
                // launches reuse it without another collision. Leave synthetic `port == 0`
                // ephemeral bindings untouched so test/in-memory configs are not overwritten.
                let configured_port = storage.config_manager.current().sync.port;
                if configured_port > 0
                    && port != configured_port
                    && let Err(error) = storage.config_manager.update(|cfg| cfg.sync.port = port)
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
                Ok(SyncStartupState::Running { port })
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
                Ok(SyncStartupState::Unavailable {
                    reason: error.to_string(),
                })
            }
            Err(error) => {
                if let Some((stop, task)) = self.ws_paste_dispatcher.take() {
                    let _ = stop.send(());
                    let _ = task.await;
                }
                self.ws_inbound_paste_rx.take();
                Err(error)
            }
        }
    }

    pub(super) fn stop_qr_tokens(&self) {
        self.qr_token_service.stop();
    }

    #[cfg(test)]
    pub(super) fn set_tls_init_error_for_test(&mut self, error: String) {
        self.paste_server = None;
        self.tls_init_error = Some(error);
    }

    pub(super) async fn notify_exit_and_stop_sessions(&mut self) {
        self.sync_manager.notify_exit().await;
        if let Some(worker) = self.sync_worker.take() {
            worker.abort();
            let _ = worker.await;
        }
        // Upgraded sockets run outside the HTTP server's graceful shutdown.
        self.ws_sessions.stop().await;
    }

    pub(super) async fn stop_discovery_and_server(&mut self) {
        if let Some(discovery) = &mut self.discovery {
            discovery.stop().await;
        }
        if let Some(paste_server) = &self.paste_server {
            paste_server.stop().await;
        }
        if let Some((stop, task)) = self.ws_paste_dispatcher.take() {
            let _ = stop.send(());
            let _ = task.await;
        }
        self.ws_inbound_paste_rx.take();
    }

    pub(super) async fn stop_transfers_and_manager(&mut self) {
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
