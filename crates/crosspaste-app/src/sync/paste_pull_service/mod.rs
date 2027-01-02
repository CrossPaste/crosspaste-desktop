//! Pulls one recent window for a connected peer and commits its receipts to local history.

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::concurrency::lock;
use crate::config::AppConfig;
use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::net::sync_api::VersionRelation;
use crate::net::ws::{WsLiveFilePasteHandler, WsReceiveFuture, WsSessionManager};
use crate::ports::{OpenGraphSink, RemotePasteSink};
use crate::striped_mutex::StripedMutex;
use crate::sync::file_pull_service::{FilePullService, FileSource, whole_files};
use crate::sync::file_receive_destination::FileReceiveDestination;
use crate::sync::paste_receive::non_file_limit_bytes;
use crate::sync::paste_sync_queue::PasteSyncQueue;
use crate::sync::remote_paste_ingest::{
    LiveFileAdmission, PulledFileLandingOptions, RemoteOrigin, RemotePasteIngest,
    sanitize_relay_seen,
};
use crate::sync::source_icon_pull::{IconEndpoint, SourceIconPull};
use crate::sync::sync_manager::SyncManager;

const MAX_PULL_BATCH_LIMIT: usize = 50;
const MAX_LIVE_DOWNLOADS: usize = 16;

pub struct PastePullService {
    paste_dao: Arc<SqlPasteDao>,
    pull_client: Arc<PullClientApi>,
    file_pull: Arc<FilePullService>,
    icon_pull: Arc<SourceIconPull>,
    sync_manager: Arc<SyncManager>,
    pasteboard: Option<Arc<dyn RemotePasteSink>>,
    enable_auto_pull_write_clipboard: bool,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    max_non_file_paste_bytes: i64,
    pull_mutex: StripedMutex,
    live_slots: Arc<Semaphore>,
    /// The sessions extensions' files are pulled over. Without them, extensions' file
    /// pastes are refused.
    ws_sessions: Option<Arc<WsSessionManager>>,
    live_downloads: Mutex<Option<JoinSet<()>>>,
    /// Retry the ID route when a legacy peer changes version or endpoint.
    legacy_peers: Mutex<HashMap<String, (String, HostAndPort)>>,
    open_graph: Option<Arc<dyn OpenGraphSink>>,
    sync_queue: Option<Arc<PasteSyncQueue>>,
    remote_ingest: Option<Arc<RemotePasteIngest>>,
    default_remote_ingest: OnceLock<Arc<RemotePasteIngest>>,
}

impl PastePullService {
    pub fn new(
        paste_dao: Arc<SqlPasteDao>,
        pull_client: impl Into<Arc<PullClientApi>>,
        sync_manager: Arc<SyncManager>,
        config: &AppConfig,
    ) -> Self {
        let pull_client = pull_client.into();
        Self {
            file_pull: Arc::new(FilePullService::new(
                paste_dao.clone(),
                FileReceiveDestination::new(config),
            )),
            icon_pull: Arc::new(SourceIconPull::new(pull_client.clone(), paste_dao.clone())),
            paste_dao,
            pull_client,
            sync_manager,
            pasteboard: None,
            enable_auto_pull_write_clipboard: config.sync.enable_auto_pull_write_clipboard,
            config_manager: None,
            max_non_file_paste_bytes: non_file_limit_bytes(config.sync.max_non_file_paste_size_mib),
            pull_mutex: StripedMutex::default(),
            live_slots: Arc::new(Semaphore::new(MAX_LIVE_DOWNLOADS)),
            ws_sessions: None,
            live_downloads: Mutex::new(Some(JoinSet::new())),
            legacy_peers: Mutex::default(),
            open_graph: None,
            sync_queue: None,
            remote_ingest: None,
            default_remote_ingest: OnceLock::new(),
        }
    }

    pub fn with_icon_pull(mut self, icon_pull: Arc<SourceIconPull>) -> Self {
        self.icon_pull = icon_pull;
        self
    }

    pub fn with_ws_sessions(mut self, sessions: Arc<WsSessionManager>) -> Self {
        self.ws_sessions = Some(sessions);
        self
    }

    pub fn with_pasteboard<S: RemotePasteSink + 'static>(mut self, pasteboard: Arc<S>) -> Self {
        self.pasteboard = Some(pasteboard);
        self
    }

    pub fn with_config_manager(mut self, manager: Arc<crate::config::ConfigManager>) -> Self {
        self.file_pull.attach_config_manager(&manager);
        self.config_manager = Some(manager);
        self
    }

    pub fn with_open_graph<S: OpenGraphSink + 'static>(mut self, open_graph: Arc<S>) -> Self {
        self.open_graph = Some(open_graph);
        self
    }

    pub fn with_sync_queue(mut self, sync_queue: Arc<PasteSyncQueue>) -> Self {
        self.sync_queue = Some(sync_queue);
        self
    }

    pub fn with_progress_manager(
        self,
        manager: &Arc<crate::sync::progress::PasteSyncProgressManager>,
    ) -> Self {
        self.file_pull.attach_progress_manager(manager);
        self
    }

    pub fn with_remote_ingest(mut self, remote_ingest: Arc<RemotePasteIngest>) -> Self {
        self.remote_ingest = Some(remote_ingest);
        self
    }

    fn remote_ingest(&self) -> &Arc<RemotePasteIngest> {
        if let Some(ingest) = &self.remote_ingest {
            return ingest;
        }
        self.default_remote_ingest.get_or_init(|| {
            let mut cfg = AppConfig::default();
            cfg.sync.enable_auto_pull_write_clipboard = self.enable_auto_pull_write_clipboard;
            cfg.sync.enable_clipboard_relay = self
                .sync_queue
                .as_ref()
                .is_some_and(|queue| queue.live_enable_relay());
            let peers = Arc::new(SqlSyncRuntimeInfoDao::new(
                self.paste_dao.database().clone(),
            ));
            let mut ingest = RemotePasteIngest::new(self.paste_dao.clone(), peers, &cfg)
                .with_max_non_file_bytes(self.max_non_file_paste_bytes)
                .with_sync_manager(self.sync_manager.clone())
                .with_icon_pull(self.icon_pull.clone());
            if let Some(manager) = &self.config_manager {
                ingest = ingest.with_config_manager(manager.clone());
            }
            if let Some(open_graph) = &self.open_graph {
                ingest = ingest.with_open_graph_dyn(open_graph.clone());
            }
            if let Some(pasteboard) = &self.pasteboard {
                ingest = ingest.with_pasteboard_dyn(pasteboard.clone());
            }
            if let Some(sync_queue) = &self.sync_queue {
                ingest = ingest.with_sync_queue(sync_queue.clone());
            }
            Arc::new(ingest)
        })
    }

    pub async fn receive_live_file(&self, paste: PasteData) -> Result<(), StandardErrorCode> {
        self.receive_live_file_with_seen(paste, BTreeSet::new())
            .await
    }

    pub async fn receive_live_file_with_seen(
        &self,
        paste: PasteData,
        seen: BTreeSet<String>,
    ) -> Result<(), StandardErrorCode> {
        let origin = RemoteOrigin::from_peer_and_sync_manager(
            &paste.app_instance_id,
            Some(&self.sync_manager),
        );
        self.receive_live_file_with_origin(paste, origin, seen)
            .await
    }

    pub async fn receive_live_file_with_origin(
        &self,
        mut paste: PasteData,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
    ) -> Result<(), StandardErrorCode> {
        use StandardErrorCode as Code;
        let ingest = self.remote_ingest().clone();
        if ingest
            .admit_live_file_notification(&mut paste, &origin)
            .await?
            == LiveFileAdmission::Settled
        {
            return Ok(());
        }
        let peer = origin.app_instance_id().to_owned();
        let remote_id = paste.id;
        let handler = self
            .sync_manager
            .get_sync_handler(&peer)
            .ok_or(Code::NOT_FOUND_APP_INSTANCE_ID)?;
        let slot = self
            .live_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Code::SYNC_PASTE_ERROR)?;
        let info = handler.current_sync_runtime_info();
        if !info.allow_receive {
            return Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER);
        }
        // Kotlin `FilePullService.pullFiles`: an extension has no HTTP server, so its files
        // come whole over its WebSocket session. When the extension's authenticated WS session is
        // already open, accept live pulls even while `SyncManager`'s async `SyncRuntimeInfoEntity`
        // watcher is still transitioning `DISCONNECTED`/`CONNECTING` -> `CONNECTED`.
        let source = if info.platform.is_extension() {
            let Some(sessions) = self
                .ws_sessions
                .clone()
                .filter(|sessions| sessions.is_connected(&peer))
            else {
                tracing::warn!(%peer, remote_id, "Live file pull has no WebSocket session");
                return Err(Code::SYNC_PASTE_NOT_FOUND_RESOURCE);
            };
            if !matches!(
                info.connect_state,
                sync_state::CONNECTED | sync_state::CONNECTING | sync_state::DISCONNECTED
            ) {
                tracing::warn!(
                    %peer,
                    remote_id,
                    connect_state = info.connect_state,
                    "Live file pull extension peer is not in a connectable state"
                );
                return Err(Code::SYNC_PASTE_ERROR);
            }
            let files = whole_files(&paste).map_err(|error| {
                tracing::warn!(%peer, remote_id, error, "Extension files cannot be pulled whole");
                Code::SYNC_PASTE_NOT_FOUND_RESOURCE
            })?;
            FileSource::WebSocket { sessions, files }
        } else {
            if info.connect_state != sync_state::CONNECTED {
                tracing::warn!(%peer, remote_id, "Live file pull peer is disconnected");
                return Err(Code::SYNC_PASTE_ERROR);
            }
            let (Some(host), Some(port)) = (
                info.connect_host_address.filter(|host| !host.is_empty()),
                u16::try_from(info.port).ok().filter(|&port| port != 0),
            ) else {
                tracing::warn!(%peer, remote_id, "Live file pull has no usable peer endpoint");
                return Err(Code::SYNC_PASTE_ERROR);
            };
            FileSource::Http {
                client: self.pull_client.clone(),
                address: HostAndPort::new(host, port),
            }
        };
        let Some(claimed) = self.file_pull.claim_live(paste).await? else {
            return Ok(());
        };
        let mut tasks = lock(&self.live_downloads);
        let tasks = tasks.as_mut().ok_or(Code::SYNC_PASTE_ERROR)?;
        while let Some(result) = tasks.try_join_next() {
            if let Err(error) = result {
                tracing::warn!(%error, "Live file pull task failed");
            }
        }
        let service = self.file_pull.clone();
        tasks.spawn(async move {
            let _slot = slot;
            match service
                .download_claimed_with_ingest(&source, claimed, &origin, Some(&ingest))
                .await
            {
                Ok(Some(paste)) => {
                    // An extension serves no icons.
                    let icon_endpoint = match source {
                        FileSource::Http { address, .. } => Some(IconEndpoint::Resolved(address)),
                        FileSource::WebSocket { .. } => None,
                    };
                    ingest.on_pulled_file_landed(
                        paste,
                        origin,
                        PulledFileLandingOptions {
                            icon_endpoint,
                            write_to_pasteboard: true,
                            relay_seen: Some(seen),
                        },
                    );
                }
                Ok(None) => {}
                Err(error) => tracing::warn!(%peer, remote_id, %error, "Live file pull failed"),
            }
        });
        Ok(())
    }

    /// Give the sender's optional icon upload a head start, then pull on a cache miss.
    pub fn schedule_pushed_icon(&self, peer: &str, source: String) {
        if let Some(handler) = self.sync_manager.get_sync_handler(peer) {
            self.icon_pull.schedule_after_push(peer, source, handler);
        }
    }

    /// Schedule a best-effort icon pull for a live non-file paste when not already cached.
    pub fn schedule_live_icon(&self, peer: &str, source: String) {
        if let Some(handler) = self.sync_manager.get_sync_handler(peer) {
            self.icon_pull.schedule_live(peer, source, handler);
        }
    }

    pub async fn stop_downloads(&self) {
        let tasks = lock(&self.live_downloads).take();
        if let Some(mut tasks) = tasks {
            tasks.shutdown().await;
        }
        self.icon_pull.stop().await;
    }

    pub async fn pull_device(&self, peer: &str) {
        let guard = Arc::new(self.pull_mutex.lock_owned(peer).await);
        let Some(handler) = self.sync_manager.get_sync_handler(peer) else {
            return;
        };
        if !can_pull_from(&handler.current_sync_runtime_info())
            || handler.current_version_relation() != VersionRelation::EqualTo
        {
            return;
        }
        if handler.get_connect_host_address().await.is_none() {
            return;
        }
        let info = handler.current_sync_runtime_info();
        if !can_pull_from(&info) || handler.current_version_relation() != VersionRelation::EqualTo {
            return;
        }
        let origin = RemoteOrigin::from_runtime_info(&info);
        let (Some(host), Ok(port)) = (info.connect_host_address, u16::try_from(info.port)) else {
            return;
        };
        let dao = self.paste_dao.clone();
        let peer_id = peer.to_owned();
        let file_pull = self.file_pull.clone();
        let cleanup_guard = guard.clone();
        let after_id = match tokio::task::spawn_blocking(move || {
            let _guard = cleanup_guard;
            file_pull.retry_cleanup(&peer_id);
            dao.pull_after_id(&peer_id)
        })
        .await
        {
            Ok(Ok(Some(after_id))) => after_id,
            Ok(Ok(None)) => return,
            Ok(Err(error)) => {
                tracing::warn!("Failed to read the pull cursor for {peer}: {error}");
                return;
            }
            Err(error) => {
                tracing::warn!("Pull cursor worker for {peer} failed: {error}");
                return;
            }
        };

        let address = HostAndPort::new(host, port);
        let endpoint = (info.app_version, address);
        let legacy = {
            let mut peers = self
                .legacy_peers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if peers.get(peer) == Some(&endpoint) {
                true
            } else {
                peers.remove(peer);
                false
            }
        };
        let mut result = self
            .pull_client
            .pull_paste_batch(
                peer,
                &endpoint.1,
                (!legacy).then_some(after_id),
                MAX_PULL_BATCH_LIMIT,
            )
            .await;
        if !legacy
            && result.as_ref().err().and_then(|error| error.error_code())
                == Some(StandardErrorCode::NOT_FOUND_API.code())
        {
            result = self
                .pull_client
                .pull_paste_batch(peer, &endpoint.1, None, MAX_PULL_BATCH_LIMIT)
                .await;
            self.legacy_peers
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(peer.to_owned(), endpoint.clone());
        }
        let mut pastes = match result {
            Ok(pastes) => pastes,
            Err(error) => {
                tracing::warn!("Failed to pull pastes from {peer}: {error:?}");
                return;
            }
        };
        pastes.truncate(MAX_PULL_BATCH_LIMIT);
        if pastes.is_empty() {
            return;
        }
        let ingest = self.remote_ingest();
        let icon_endpoint = IconEndpoint::Resolved(endpoint.1.clone());
        let downloads = match ingest
            .ingest_pull_batch(
                pastes,
                origin.clone(),
                Some(icon_endpoint.clone()),
                guard.clone(),
            )
            .await
        {
            Ok(downloads) => downloads,
            Err(error) => {
                tracing::warn!("{error} (peer={peer})");
                return;
            }
        };
        let source = FileSource::Http {
            client: self.pull_client.clone(),
            address: endpoint.1.clone(),
        };
        for (paste, write_clipboard) in downloads {
            let id = paste.id;
            match self
                .file_pull
                .download_with_ingest(&source, paste, guard.clone(), &origin, Some(ingest))
                .await
            {
                Ok(Some(loaded)) => {
                    ingest.on_pulled_file_landed(
                        loaded,
                        origin.clone(),
                        PulledFileLandingOptions {
                            icon_endpoint: Some(icon_endpoint.clone()),
                            write_to_pasteboard: write_clipboard
                                && ingest.live_auto_pull_write_clipboard(),
                            relay_seen: None,
                        },
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(peer, id, %error, "Failed to download file paste from history")
                }
            }
        }
    }
}

pub(super) fn can_pull_from(info: &SyncRuntimeInfo) -> bool {
    info.connect_state == sync_state::CONNECTED && info.allow_receive
}

#[cfg(test)]
fn receive_batch(
    dao: &SqlPasteDao,
    peer: &str,
    pastes: Vec<PasteData>,
    max_non_file_bytes: i64,
) -> Result<crate::sync::remote_paste_ingest::ReceivedBatch, crosspaste_storage::Error> {
    let origin = RemoteOrigin::lan(peer.to_owned(), None);
    crate::sync::remote_paste_ingest::receive_pull_batch_blocking(
        dao,
        &origin,
        pastes,
        max_non_file_bytes,
        &crate::sync::remote_paste_ingest::NoOpRemoteIngestGuard,
    )
}

impl WsLiveFilePasteHandler for PastePullService {
    fn receive_live_file_paste<'a>(
        &'a self,
        peer: String,
        paste: PasteData,
        relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a> {
        Box::pin(async move {
            let origin = RemoteOrigin::from_peer_and_sync_manager(&peer, Some(&self.sync_manager));
            let seen = sanitize_relay_seen(relay_seen.iter().map(String::as_str));
            self.receive_live_file_with_origin(paste, origin, seen)
                .await
        })
    }
}
