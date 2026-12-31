//! Pulls one recent window for a connected peer and commits its receipts to local history.

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::paste::PasteData;
use crosspaste_core::paste::native_formats::sanitize_native_formats_in_paste_with_non_file_limit;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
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
use crate::sync::files_index::validate_file_transfer_metadata;
use crate::sync::paste_receive::{PasteDisposition, classify, non_file_limit_bytes};
use crate::sync::paste_sync_queue::PasteSyncQueue;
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

    fn live_max_non_file_paste_bytes(&self) -> i64 {
        self.config_manager
            .as_ref()
            .map_or(self.max_non_file_paste_bytes, |m| {
                non_file_limit_bytes(m.current().sync.max_non_file_paste_size_mib)
            })
    }

    fn live_auto_pull_write_clipboard(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.enable_auto_pull_write_clipboard, |m| {
                m.current().sync.enable_auto_pull_write_clipboard
            })
    }

    pub async fn receive_live_file(&self, paste: PasteData) -> Result<(), StandardErrorCode> {
        self.receive_live_file_with_seen(paste, BTreeSet::new())
            .await
    }

    pub async fn receive_live_file_with_seen(
        &self,
        mut paste: PasteData,
        seen: BTreeSet<String>,
    ) -> Result<(), StandardErrorCode> {
        use StandardErrorCode as Code;
        let peer = paste.app_instance_id.clone();
        let remote_id = paste.id;
        if remote_id <= 0 {
            // Return HTTP 400 so Kotlin reports the failure. Kotlin treats 422 as success.
            tracing::warn!(%peer, remote_id, "Live file pull requires a positive sender paste ID");
            return Err(Code::SYNC_PASTE_ERROR);
        }
        let max_non_file_bytes = self.live_max_non_file_paste_bytes();
        sanitize_native_formats_in_paste_with_non_file_limit(&mut paste, max_non_file_bytes);
        if classify(&paste, max_non_file_bytes) == PasteDisposition::Discard {
            // Invalid content is an intentional discard, as for other live pastes.
            return crate::sync::paste_receive::store_live_discard(self.paste_dao.clone(), paste)
                .await;
        }
        if let Err(error) = validate_file_transfer_metadata(&paste) {
            tracing::debug!(%peer, remote_id, %error, "Discarding invalid live file metadata");
            return crate::sync::paste_receive::store_live_discard(self.paste_dao.clone(), paste)
                .await;
        }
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
        let icons = self.icon_pull.clone();
        let pasteboard = self.pasteboard.clone();
        let sync_queue = self.sync_queue.clone();
        tasks.spawn(async move {
            let _slot = slot;
            match service.download_claimed(&source, claimed).await {
                Ok(Some(paste)) => {
                    let landed_id = paste.id;
                    // An extension serves no icons.
                    if let Some(icon) = paste.source.clone()
                        && let FileSource::Http { address, .. } = source
                    {
                        icons.schedule(&peer, icon, IconEndpoint::Resolved(address));
                    }
                    if let Some(pasteboard) = pasteboard {
                        pasteboard.enqueue_remote_paste(paste);
                    }
                    if let Some(sync_queue) = sync_queue {
                        sync_queue.enqueue_relay(landed_id, peer.clone(), seen);
                    }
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
        let dao = self.paste_dao.clone();
        let peer_id = peer.to_owned();
        let max_bytes = self.live_max_non_file_paste_bytes();
        let batch_guard = guard.clone();
        let received = match tokio::task::spawn_blocking(move || {
            // A blocking SQLite operation can finish after its async worker is cancelled.
            let _guard = batch_guard;
            receive_batch(&dao, &peer_id, pastes, max_bytes)
        })
        .await
        {
            Ok(Ok(received)) => received,
            Ok(Err(error)) => {
                tracing::warn!("Failed to store the pull batch from {peer}: {error}");
                return;
            }
            Err(error) => {
                tracing::warn!("Pull receive worker for {peer} failed: {error}");
                return;
            }
        };
        if let Some(open_graph) = &self.open_graph {
            for paste_id in received.url_paste_ids {
                open_graph.enqueue_open_graph(paste_id);
            }
        }
        for icon_source in received.icon_sources {
            self.icon_pull.schedule(
                peer,
                icon_source,
                IconEndpoint::Resolved(endpoint.1.clone()),
            );
        }
        if self.live_auto_pull_write_clipboard()
            && let Some(paste) = received.clipboard_paste
            && let Some(pasteboard) = &self.pasteboard
        {
            pasteboard.enqueue_remote_paste(paste);
        }
        let source = FileSource::Http {
            client: self.pull_client.clone(),
            address: endpoint.1.clone(),
        };
        for (paste, write_clipboard) in received.downloads {
            let id = paste.id;
            match self.file_pull.download(&source, paste, guard.clone()).await {
                Ok(Some(loaded)) => {
                    if let Some(icon_source) = loaded.source.clone() {
                        self.icon_pull.schedule(
                            peer,
                            icon_source,
                            IconEndpoint::Resolved(endpoint.1.clone()),
                        );
                    }
                    if write_clipboard
                        && self.live_auto_pull_write_clipboard()
                        && let Some(pasteboard) = &self.pasteboard
                    {
                        pasteboard.enqueue_remote_paste(loaded);
                    }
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

struct ReceivedBatch {
    /// File/image pastes to download, paired with whether this item is the newest in the batch
    /// (so it may be written to the clipboard on completion when `enable_auto_pull_write_clipboard`
    /// is enabled).
    downloads: Vec<(PasteData, bool)>,
    /// Source app names of stored non-file pastes whose icons should be pulled if missing.
    icon_sources: Vec<String>,
    /// Local IDs of stored URL pastes whose OpenGraph previews should be fetched in the background.
    url_paste_ids: Vec<i64>,
    /// The newest item when it is a stored non-file paste (candidate for clipboard writeback).
    clipboard_paste: Option<PasteData>,
}

fn receive_batch(
    dao: &SqlPasteDao,
    peer: &str,
    mut pastes: Vec<PasteData>,
    max_non_file_bytes: i64,
) -> Result<ReceivedBatch, crosspaste_storage::Error> {
    // Written in remote-ID order: of two same-hash copies, the later one retires the
    // earlier, so the newest survives.
    pastes.sort_by_key(|paste| paste.id);
    pastes.dedup_by_key(|paste| paste.id);
    let ids: Vec<_> = pastes.iter().map(|paste| paste.id).collect();
    let selected = dao.reserve_pull_receipts(peer, &ids)?;
    pastes.retain(|paste| selected.contains(&paste.id));
    // Keep the order of the remote IDs in local history, independent of the peer's clock.
    let len = pastes.len();
    let first_time = now_epoch_millis() - len as i64 + 1;
    let mut downloads = Vec::new();
    let mut icon_sources = Vec::new();
    let mut url_paste_ids = Vec::new();
    let mut clipboard_paste = None;
    for (index, mut paste) in pastes.into_iter().enumerate() {
        let is_newest = index + 1 == len;
        paste.app_instance_id = peer.to_owned();
        paste.remote = true;
        paste.create_time = first_time + index as i64;
        crate::sync::paste_receive::strip_unsyncable_file_companions(&mut paste);
        sanitize_native_formats_in_paste_with_non_file_limit(&mut paste, max_non_file_bytes);
        let disposition = classify(&paste, max_non_file_bytes);
        if disposition == PasteDisposition::NeedsDownload {
            // HTTP file pull serves only file and image pastes; settle any un-downloadable
            // non-file record defensively so it can never pin `pull_after_id` forever.
            if !paste.is_file_type() {
                tracing::debug!(
                    peer,
                    id = paste.id,
                    "Discarding un-downloadable non-file pull record"
                );
                dao.complete_pull_receipt(&paste, false)?;
                continue;
            }
            match validate_file_transfer_metadata(&paste) {
                Ok(_) => downloads.push((paste, is_newest)),
                Err(error) => {
                    tracing::debug!(peer, id = paste.id, %error, "Discarding invalid file pull metadata");
                    dao.complete_pull_receipt(&paste, false)?;
                }
            }
            continue;
        }
        let local_id = dao.complete_pull_receipt(&paste, disposition == PasteDisposition::Store)?;
        if let Some(local_id) = local_id {
            if paste
                .appear_items()
                .any(|item| matches!(item, crosspaste_core::paste::PasteItem::Url(_)))
            {
                url_paste_ids.push(local_id);
            }
            if let Some(source) = &paste.source {
                icon_sources.push(source.clone());
            }
            if is_newest {
                paste.id = local_id;
                clipboard_paste = Some(paste);
            }
        }
    }
    Ok(ReceivedBatch {
        downloads,
        icon_sources,
        url_paste_ids,
        clipboard_paste,
    })
}

impl WsLiveFilePasteHandler for PastePullService {
    fn receive_live_file_paste<'a>(
        &'a self,
        peer: String,
        mut paste: PasteData,
        relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a> {
        Box::pin(async move {
            crate::sync::paste_receive::bind_peer_identity(&mut paste, &peer);
            self.receive_live_file_with_seen(paste, relay_seen.into_iter().collect())
                .await
        })
    }
}
