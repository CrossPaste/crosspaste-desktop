//! The composition module (Kotlin `DesktopModule` and its Koin modules): wires every
//! long-lived service into four cohesive subsystems (`StorageContext`, `PasteSubsystem`,
//! `SyncSubsystem`, `ControlSubsystem`) and owns the start and shutdown orders.
//!
//! Construction order: `bootstrap` has already resolved the identity and key pair (Kotlin's
//! pre-Koin startup); everything below only reads them.

mod control;
mod paste;
mod storage;
mod sync;
pub use self::sync::PasteSender;
#[cfg(test)]
mod tests;

use std::io;
use std::path::Path;
use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_mcp::DesktopMcpServer;
use crosspaste_plugin::{PluginRepository, ProcessPluginRunner};
use crosspaste_storage::Database;
use crosspaste_storage::cloud::SqlCloudSyncStore;
use crosspaste_storage::paste::{SourceIcon, SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;

use crate::account::{
    AccountDeviceRegistry, CloudAccountClient, CloudBlobTransferClient, CloudContentKeyManager,
    CloudContentKeyStore, CloudDeviceKey, CloudLink, CloudLinkConfig, CloudSession, CloudSyncApi,
    FileCloudContentKeyStore, FileProvisionalCloudDeleteStore, HttpCloudAccountClient,
    HttpCloudBlobTransferClient, HttpCloudSyncApi, InMemoryCloudContentKeyStore,
    ProvisionalCloudDeleteStore, StateCloudSessionStore,
};
use crate::app_info_factory::create_app_info;
use crate::bootstrap::Bootstrap;
use crate::clean::DelayedDeleteCoordinator;
use crate::cli::CliServer;
use crate::config::ConfigManager;
use crate::native_messaging::{
    ExtensionConflictEvent, NativeMessagingHostService, dev_native_host_pointer_dir,
};
use crate::net::client_api::ClientApiResult;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::mdns::MdnsDiscovery;
use crate::net::network_interface::NetworkInterfaceService;
use crate::net::paste_client::PasteClient;
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::pairing::qr_token_service::QrTokenService;
use crate::paste::DroppedPastePayload;
use crate::paste::paste_release_service::PasteReleaseService;
use crate::paste::paste_service::{PasteService, PasteServiceError};
use crate::paste::pasteboard_service::PasteboardService;
use crate::paste::transferable_consumer::TransferableConsumer;
use crate::paste::{system_image_writer, system_pasteboard};
use crate::platform_utils::platform;
use crate::rendering::OpenGraphScheduler;
use crate::secure::SecureStore;
use crate::shortcut_keys::ShortcutKeysManager;
use crate::state::StateManager;
use crate::sync::cloud::{
    CloudBlobDownloadConfig, CloudBlobDownloadManager, CloudImageThumbnailEncoder, CloudListener,
    CloudListenerConfig, CloudOutbox, CloudOutboxConfig, CloudOutboxMediaDeps,
    CloudRemoteIngestGuard, CloudSyncCoordinator, CloudTransferStateTracker,
    DesktopCloudImageThumbnailEncoder,
};
use crate::sync::file_push_service::FileSendOutcome;
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::progress::PasteSyncProgressManager;
use crate::sync::push_session_manager::PushSessionManager;
use crate::sync::sync_manager::SyncManager;

use self::control::ControlSubsystem;
use self::paste::PasteSubsystem;
use self::storage::StorageContext;
use self::sync::{SyncNetworkCore, SyncSubsystem};

const CROSSPASTE_SOURCE_ICON_PNG: &[u8] =
    include_bytes!("../../../../assets/icons/app/crosspaste_mac.png");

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

/// The application composition root, structured into four explicit subsystems.
pub struct AppModule {
    app_info: AppInfo,
    storage: StorageContext,
    paste: PasteSubsystem,
    sync: SyncSubsystem,
    control: ControlSubsystem,
    cloud_session: Arc<CloudSession>,
    account_device_registry: Arc<AccountDeviceRegistry>,
    cloud_sync_coordinator: Arc<CloudSyncCoordinator>,
    native_messaging_host: Arc<NativeMessagingHostService>,
    register_native_messaging_host: bool,
    cloud_startup_task: Option<tokio::task::JoinHandle<()>>,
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
        Self::new_with_options(bootstrap, pasteboard, None, None, None, None)
    }

    /// Like [`Self::new_with_pasteboard`], with an explicit [`CloudAccountClient`] (used by
    /// integration tests to point account and sync calls at a local mock cloud server without
    /// touching host OS Keychain/DPAPI storage).
    pub fn new_with_cloud_client(
        bootstrap: Bootstrap,
        pasteboard: Option<Arc<dyn crosspaste_platform::pasteboard::Pasteboard>>,
        cloud_client: Arc<dyn CloudAccountClient>,
    ) -> Result<Self, crosspaste_storage::Error> {
        Self::new_with_options(
            bootstrap,
            pasteboard,
            Some(cloud_client),
            None,
            None,
            Some(Arc::new(InMemoryCloudContentKeyStore::default())),
        )
    }

    /// Like [`Self::new_with_cloud_client`], with an explicit [`CloudSyncApi`] override.
    pub fn new_with_cloud_clients(
        bootstrap: Bootstrap,
        pasteboard: Option<Arc<dyn crosspaste_platform::pasteboard::Pasteboard>>,
        cloud_client: Arc<dyn CloudAccountClient>,
        cloud_sync_api: Arc<dyn CloudSyncApi>,
    ) -> Result<Self, crosspaste_storage::Error> {
        Self::new_with_options(
            bootstrap,
            pasteboard,
            Some(cloud_client),
            Some(cloud_sync_api),
            None,
            Some(Arc::new(InMemoryCloudContentKeyStore::default())),
        )
    }

    /// Like [`Self::new_with_cloud_clients`], with an explicit [`CloudBlobTransferClient`] override
    /// (used by integration tests to inject fault-injecting or instrumented R2 transfer clients).
    pub fn new_with_cloud_media_clients(
        bootstrap: Bootstrap,
        pasteboard: Option<Arc<dyn crosspaste_platform::pasteboard::Pasteboard>>,
        cloud_client: Arc<dyn CloudAccountClient>,
        cloud_sync_api: Arc<dyn CloudSyncApi>,
        blob_transfer_client: Arc<dyn CloudBlobTransferClient>,
    ) -> Result<Self, crosspaste_storage::Error> {
        Self::new_with_options(
            bootstrap,
            pasteboard,
            Some(cloud_client),
            Some(cloud_sync_api),
            Some(blob_transfer_client),
            Some(Arc::new(InMemoryCloudContentKeyStore::default())),
        )
    }

    fn new_with_options(
        bootstrap: Bootstrap,
        pasteboard: Option<Arc<dyn crosspaste_platform::pasteboard::Pasteboard>>,
        cloud_client: Option<Arc<dyn CloudAccountClient>>,
        cloud_sync_api: Option<Arc<dyn CloudSyncApi>>,
        blob_transfer_client: Option<Arc<dyn CloudBlobTransferClient>>,
        content_key_store: Option<Arc<dyn CloudContentKeyStore>>,
    ) -> Result<Self, crosspaste_storage::Error> {
        let app_info = create_app_info(bootstrap.app_instance_id.clone());
        let storage = StorageContext::open(&bootstrap, &app_info)?;
        let sync_core = SyncNetworkCore::new(&app_info, &storage, &bootstrap.config);
        let image_writer = system_image_writer();
        let cloud_client: Arc<dyn CloudAccountClient> = cloud_client.unwrap_or_else(|| {
            Arc::new(HttpCloudAccountClient::new(storage.config_manager.clone()))
        });
        let cloud_device_key = CloudDeviceKey::new(storage.secure_store.secure_key_pair().clone());
        let cloud_session_store =
            Arc::new(StateCloudSessionStore::new(storage.state_manager.clone()));
        let cloud_content_key_store: Arc<dyn CloudContentKeyStore> = content_key_store
            .unwrap_or_else(|| {
                Arc::new(FileCloudContentKeyStore::for_user_dir(
                    &bootstrap.user_dir,
                    &bootstrap.app_instance_id,
                ))
            });
        let cloud_session = CloudSession::new(
            app_info.clone(),
            cloud_client,
            cloud_device_key,
            cloud_session_store,
            cloud_content_key_store,
        );
        let cloud_sync_api: Arc<dyn CloudSyncApi> = cloud_sync_api.unwrap_or_else(|| {
            Arc::new(HttpCloudSyncApi::new(
                cloud_session.clone(),
                storage.config_manager.clone(),
            ))
        });
        let content_key_manager = Arc::new(CloudContentKeyManager::new(
            cloud_sync_api.clone(),
            cloud_session.content_key_store().clone(),
            Some(storage.cloud_sync_store.clone()),
        ));
        let provisional_delete_store: Arc<dyn ProvisionalCloudDeleteStore> = Arc::new(
            FileProvisionalCloudDeleteStore::for_user_dir(&bootstrap.user_dir),
        );
        let cloud_link = CloudLink::new(
            cloud_session.clone(),
            cloud_sync_api.clone(),
            CloudLinkConfig::default(),
        );
        let account_device_registry = AccountDeviceRegistry::new(
            cloud_session.clone(),
            cloud_link.clone(),
            storage.cloud_sync_store.clone(),
            app_info.app_instance_id.clone(),
        );
        let transfer_state_tracker = Arc::new(CloudTransferStateTracker::new());
        let blob_transfer_client: Arc<dyn CloudBlobTransferClient> = blob_transfer_client
            .unwrap_or_else(|| {
                Arc::new(HttpCloudBlobTransferClient::new(
                    storage.config_manager.clone(),
                ))
            });
        let thumbnail_encoder: Arc<dyn CloudImageThumbnailEncoder> =
            Arc::new(DesktopCloudImageThumbnailEncoder::new(image_writer.clone()));
        let cloud_outbox = CloudOutbox::new_with_media(
            cloud_session.clone(),
            cloud_sync_api.clone(),
            content_key_manager.clone(),
            storage.cloud_sync_store.clone(),
            storage.paste_dao.clone(),
            CloudOutboxMediaDeps {
                blob_transfer_client: blob_transfer_client.clone(),
                user_data_path_provider: storage.user_data_path_provider.clone(),
                thumbnail_encoder,
                transfer_state_tracker: transfer_state_tracker.clone(),
            },
            CloudOutboxConfig::default(),
        );
        let cloud_ingest_guard = CloudRemoteIngestGuard::new(
            cloud_session.clone(),
            storage.paste_dao.clone(),
            storage.cloud_sync_store.clone(),
            Some(provisional_delete_store.clone()),
        );
        let paste = PasteSubsystem::new(
            &app_info,
            &storage,
            &bootstrap,
            sync_core.paste_sync_queue.clone(),
            image_writer.clone(),
            pasteboard,
        );
        let remote_ingest = SyncSubsystem::build_remote_ingest(
            &sync_core,
            &storage,
            &paste,
            &bootstrap.config,
            cloud_ingest_guard.clone(),
        );
        let cloud_blob_download_manager = CloudBlobDownloadManager::new(
            storage.config_manager.clone(),
            cloud_session.clone(),
            cloud_sync_api.clone(),
            blob_transfer_client,
            content_key_manager.clone(),
            storage.cloud_sync_store.clone(),
            storage.paste_dao.clone(),
            remote_ingest.clone(),
            storage.user_data_path_provider.clone(),
            transfer_state_tracker.clone(),
            Some(provisional_delete_store.clone()),
            CloudBlobDownloadConfig::default(),
        );
        cloud_ingest_guard.attach_blob_download_manager(cloud_blob_download_manager.clone());
        let cloud_listener = CloudListener::new(
            app_info.clone(),
            platform().clone(),
            cloud_session.clone(),
            cloud_sync_api,
            cloud_link.clone(),
            content_key_manager.clone(),
            storage.cloud_sync_store.clone(),
            storage.paste_dao.clone(),
            remote_ingest.clone(),
            Some(provisional_delete_store.clone()),
            Some(paste.clean_scheduler.drain_notifier()),
            CloudListenerConfig::default(),
        );
        cloud_listener.attach_blob_support(
            cloud_blob_download_manager.clone(),
            storage.user_data_path_provider.clone(),
            storage.config_manager.clone(),
        );
        let cloud_sync_coordinator = CloudSyncCoordinator::new(
            app_info.clone(),
            storage.config_manager.clone(),
            cloud_session.clone(),
            account_device_registry.clone(),
            cloud_link,
            cloud_outbox,
            cloud_listener,
            Some(cloud_blob_download_manager),
            transfer_state_tracker,
            content_key_manager,
            provisional_delete_store,
        );
        paste
            .paste_service
            .attach_cloud_bridge(cloud_sync_coordinator.clone());
        paste
            .delayed_delete
            .attach_cloud_bridge(cloud_sync_coordinator.clone());
        let sync = SyncSubsystem::finalize(
            sync_core,
            &app_info,
            &storage,
            &paste,
            &bootstrap.config,
            remote_ingest,
            cloud_sync_coordinator.clone(),
        );
        let control =
            ControlSubsystem::new(&bootstrap, &app_info, &storage, &paste, &sync, image_writer);
        let native_messaging_host = NativeMessagingHostService::new(
            bootstrap.user_dir.clone(),
            dev_native_host_pointer_dir(&bootstrap.user_dir),
            cloud_session.clone(),
            storage.config_manager.clone(),
        );

        Ok(Self {
            app_info,
            storage,
            paste,
            sync,
            control,
            cloud_session,
            account_device_registry,
            cloud_sync_coordinator,
            native_messaging_host,
            register_native_messaging_host: false,
            cloud_startup_task: None,
        })
    }

    pub fn pairing_protocol_v3_service(&self) -> &Arc<PairingProtocolV3Service> {
        &self.sync.pairing_protocol_v3_service
    }

    pub fn cloud_session(&self) -> &Arc<CloudSession> {
        &self.cloud_session
    }

    pub fn account_device_registry(&self) -> &Arc<AccountDeviceRegistry> {
        &self.account_device_registry
    }

    pub fn cloud_sync_coordinator(&self) -> &Arc<CloudSyncCoordinator> {
        &self.cloud_sync_coordinator
    }

    pub fn native_messaging_host(&self) -> &Arc<NativeMessagingHostService> {
        &self.native_messaging_host
    }

    pub fn set_register_native_messaging_host(&mut self, register: bool) {
        self.register_native_messaging_host = register;
    }

    pub fn current_extension_conflict(&self) -> Option<ExtensionConflictEvent> {
        self.native_messaging_host.current_extension_conflict()
    }

    pub fn subscribe_extension_conflict(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<ExtensionConflictEvent>> {
        self.native_messaging_host.subscribe_extension_conflict()
    }

    pub fn cloud_blob_download_manager(&self) -> Option<&Arc<CloudBlobDownloadManager>> {
        self.cloud_sync_coordinator.blob_download_manager()
    }

    pub fn cloud_transfer_state(&self) -> &Arc<CloudTransferStateTracker> {
        self.cloud_sync_coordinator.transfer_state()
    }

    pub async fn ensure_cloud_original_image_loaded(
        &self,
        paste_id: i64,
    ) -> Result<Option<crosspaste_core::paste::PasteData>, PasteServiceError> {
        self.paste
            .paste_service
            .ensure_cloud_original_image_loaded(paste_id)
            .await
    }

    pub fn push_sessions(&self) -> &Arc<PushSessionManager> {
        &self.sync.push_sessions
    }

    pub fn cloud_content_key_store(&self) -> &Arc<dyn CloudContentKeyStore> {
        self.cloud_session.content_key_store()
    }

    pub fn cloud_sync_store(&self) -> &Arc<SqlCloudSyncStore> {
        &self.storage.cloud_sync_store
    }

    pub fn sync_client_api(&self) -> &Arc<SyncClientApi> {
        &self.sync.sync_client_api
    }

    pub fn database(&self) -> &Arc<Database> {
        &self.storage.database
    }

    pub fn secure_store(&self) -> &Arc<SecureStore> {
        &self.storage.secure_store
    }

    pub fn paste_client(&self) -> &Arc<PasteClient> {
        &self.sync.paste_client
    }

    pub fn paste_pull_service(&self) -> &Arc<PastePullService> {
        &self.sync.paste_pull_service
    }

    pub fn paste_dao(&self) -> &Arc<SqlPasteDao> {
        &self.storage.paste_dao
    }

    pub fn paste_tag_dao(&self) -> &Arc<SqlPasteTagDao> {
        &self.storage.paste_tag_dao
    }

    pub fn user_data_path_provider(&self) -> &Arc<UserDataPathProvider> {
        &self.storage.user_data_path_provider
    }

    pub fn paste_release_service(&self) -> &Arc<PasteReleaseService> {
        &self.paste.paste_release_service
    }

    pub fn paste_service(&self) -> &Arc<PasteService> {
        &self.paste.paste_service
    }

    pub fn sync_progress(&self) -> &Arc<PasteSyncProgressManager> {
        &self.sync.sync_progress
    }

    pub fn plugin_repository(&self) -> &Arc<PluginRepository> {
        &self.control.plugin_repository
    }

    pub fn plugin_runner(&self) -> &Arc<ProcessPluginRunner> {
        &self.control.plugin_runner
    }

    pub fn config_manager(&self) -> &Arc<ConfigManager> {
        &self.storage.config_manager
    }

    pub fn state_manager(&self) -> &Arc<StateManager> {
        &self.storage.state_manager
    }

    pub fn shortcut_keys_manager(&self) -> &Arc<ShortcutKeysManager> {
        &self.storage.shortcut_keys_manager
    }

    pub fn effective_storage_root(&self) -> &Path {
        self.storage.effective_storage_root()
    }

    pub fn search_window_height(&self) -> i32 {
        self.storage
            .config_manager
            .current()
            .desktop
            .search_window_height
    }

    pub fn initial_language(&self) -> Option<String> {
        self.storage.config_manager.current().general.language
    }

    pub fn save_language(&self, legacy_code: &str) -> io::Result<()> {
        let lang = legacy_code.to_owned();
        self.storage
            .config_manager
            .update(|cfg| cfg.general.language = Some(lang))
            .map(|_| ())
    }

    pub fn app_info(&self) -> &AppInfo {
        &self.app_info
    }

    pub fn server_port_receiver(&self) -> tokio::sync::watch::Receiver<u16> {
        self.sync.server_port_receiver.clone()
    }

    pub fn show_pairing_code_receiver(&self) -> tokio::sync::watch::Receiver<u64> {
        self.sync.show_pairing_code_receiver.clone()
    }

    pub fn qr_token_service(&self) -> &Arc<QrTokenService> {
        &self.sync.qr_token_service
    }

    pub fn network_interface_service(&self) -> &Arc<NetworkInterfaceService> {
        &self.sync.network_interface_service
    }

    pub fn discovery(&self) -> Option<&Arc<MdnsDiscovery>> {
        self.sync.discovery.as_ref()
    }

    /// Signals an OS-reported network change (e.g. macOS `NWPathMonitor` update): notifies
    /// `NetworkInterfaceService` subscribers (`MdnsDiscovery` and live Network Settings UI) and
    /// clears backoff on disconnected paired peers so they reconnect immediately on the new link.
    pub fn notify_network_change(&self) {
        self.sync.notify_network_change();
        self.cloud_sync_coordinator.on_network_or_wake();
    }

    /// Recovers discovery, peer connections, and wall-clock expiration timers after the host
    /// machine wakes from sleep: refreshes live interfaces, forces a full mDNS daemon rebuild
    /// (replacing stale multicast sockets even when the IP address is unchanged), triggers
    /// immediate peer liveness/reconnect, and re-evaluates scheduled text expiration deadlines.
    pub fn notify_system_wake(&self) {
        self.sync.notify_system_wake();
        self.paste.notify_system_wake();
        self.cloud_sync_coordinator.on_network_or_wake();
    }

    pub fn sync_manager(&self) -> &Arc<SyncManager> {
        &self.sync.sync_manager
    }

    pub fn sync_runtime_info_dao(&self) -> &Arc<SqlSyncRuntimeInfoDao> {
        &self.storage.sync_runtime_info_dao
    }

    pub fn pasteboard_service(&self) -> Option<&Arc<PasteboardService>> {
        self.paste.pasteboard_service.as_ref()
    }

    pub fn transferable_consumer(&self) -> &Arc<TransferableConsumer> {
        &self.paste.transferable_consumer
    }

    /// Consumes content dropped onto a native window (Kotlin `DragTargetContentView`), recording
    /// it into history, scheduling OpenGraph preview fetching for URLs, and queueing auto-sync.
    pub fn consume_dropped_content(
        &self,
        payload: DroppedPastePayload,
    ) -> Result<Option<i64>, PasteServiceError> {
        Ok(self.paste.consume_dropped_content(payload)?)
    }

    pub fn subscribe_oversized_paste_discarded(&self) -> tokio::sync::watch::Receiver<u64> {
        self.paste.oversized_paste_discarded_tx.subscribe()
    }

    pub fn open_graph_scheduler(&self) -> &Arc<OpenGraphScheduler> {
        &self.paste.open_graph_scheduler
    }

    pub fn mcp_server(&self) -> &Arc<DesktopMcpServer> {
        &self.control.mcp_server
    }

    pub fn cli_server(&self) -> &Arc<CliServer> {
        &self.control.cli_server
    }

    pub fn clean_delete_drain_notifier(&self) -> Arc<tokio::sync::Notify> {
        self.paste.clean_scheduler.drain_notifier()
    }

    pub fn clear_untagged_pastes(&self) -> Result<u64, PasteServiceError> {
        Ok(self.paste.clean_scheduler.clear_untagged_pastes()?)
    }

    pub fn delayed_delete(&self) -> &Arc<DelayedDeleteCoordinator> {
        &self.paste.delayed_delete
    }

    #[cfg(test)]
    pub(crate) fn set_server_port_for_test(&mut self, port: i32) {
        self.sync.set_configured_port_for_test(port);
    }

    #[cfg(test)]
    pub(crate) fn paste_sync(&self) -> &Arc<crate::sync::paste_sync_service::PasteSyncService> {
        &self.sync.paste_sync
    }

    #[cfg(test)]
    pub(crate) fn ws_sessions(&self) -> &Arc<crate::net::ws::WsSessionManager> {
        &self.sync.ws_sessions
    }

    #[cfg(test)]
    pub(crate) fn has_sync_queue(&self) -> bool {
        self.sync.sync_queue.is_some()
    }

    /// Explicitly send a loaded local non-file paste to one peer through this running
    /// application's peer sessions.
    #[allow(dead_code)] // Used for explicit per-peer sends once the UI exposes them.
    /// Returns a cloned handle that can send local pastes to a specific peer without holding a
    /// borrow on `AppModule` across async network I/O.
    pub fn paste_sender(&self) -> PasteSender {
        self.sync.paste_sender(&self.storage)
    }

    pub async fn send_paste(&self, paste_id: i64, peer: &str) -> ClientApiResult<()> {
        self.sync.send_paste(paste_id, peer).await
    }

    /// Explicitly send an existing local file or image paste to one connected peer.
    pub async fn send_file_paste(
        &self,
        paste_id: i64,
        peer: &str,
    ) -> ClientApiResult<FileSendOutcome> {
        self.sync
            .send_file_paste(&self.storage, paste_id, peer)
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
            let paths = self.storage.user_data_path_provider.clone();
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
        self.paste.start_pasteboard();
        let sync_state = self.sync.start_with_mode(mode, &self.storage).await?;
        self.control
            .start_cli_server(mode, self.paste.pasteboard_service.is_some())
            .await?;
        self.paste.start_background_tasks();
        self.control.spawn_plugin_init();
        self.control.start_mcp_if_enabled(&self.storage).await;
        self.control.start_pid_file()?;
        self.native_messaging_host
            .start(self.register_native_messaging_host);
        self.cloud_sync_coordinator.start();
        if mode == LaunchMode::Gui || self.cloud_session.current_account_id().is_some() {
            let cloud_session = self.cloud_session.clone();
            self.cloud_startup_task = Some(tokio::spawn(async move {
                cloud_session.check_if_due().await;
            }));
        }
        Ok(sync_state)
    }

    /// Kotlin `shutdownAllServices()`. Its order: task executor, renderer, pasteboard, mDNS,
    /// paste server, CLI server, MCP server, pull trigger, sync manager. Kotlin's sync manager
    /// tells peers this device is leaving just before it closes the WebSocket sessions. Rust
    /// closes the sessions near the start of shutdown, so the exit notices are sent before
    /// anything else, while the sessions and the server are still up.
    pub async fn shutdown(&mut self) {
        if let Some(handle) = self.cloud_startup_task.take() {
            handle.abort();
            let _ = handle.await;
        }
        self.cloud_sync_coordinator.stop().await;
        self.native_messaging_host.stop().await;
        self.control.abort_plugin_init().await;
        self.paste.stop_background_tasks().await;
        self.sync.stop_qr_tokens();
        self.control.stop_pid_file();
        self.sync.notify_exit_and_stop_sessions().await;
        self.paste.stop_pasteboard();
        self.sync.stop_discovery_and_server().await;
        self.control.stop_servers().await;
        self.sync.stop_transfers_and_manager().await;
    }
}
