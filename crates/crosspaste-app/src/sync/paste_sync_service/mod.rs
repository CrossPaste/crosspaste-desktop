//! Local and relayed clipboard delivery over the same HTTP and WebSocket routes used by Kotlin.
//!
//! Pure routing, retry scheduling, reverse-channel failover caching, receipt deduplication, and
//! cross-subnet relay target/host resolution live in `policy` (Sans-I/O); `delivery` and
//! `relay` execute the async HTTP, WebSocket, DNS, and SQLite work.

mod delivery;
mod policy;
mod relay;

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::concurrency::lock;
use crate::config::PasteSyncConfig;
#[cfg(test)]
use crate::net::HostAndPort;
use crate::net::paste_client::PasteClient;
use crate::net::ws::{WsLivePasteHandler, WsReceiveFuture, WsSessionManager};
use crate::ports::{LocalPasteSyncSink, OpenGraphSink, RemotePasteSink};
use crate::striped_mutex::StripedMutex;

use self::policy::{
    RecentReceipts, ReverseChannelCache, compute_receipt, evaluate_duplicate_receive_peer,
    sanitize_relay_seen,
};
use super::file_push_service::FilePushService;
use super::paste_receive::{non_file_limit_bytes, store_live_sanitized};
use super::paste_sync_queue::PasteSyncQueue;
pub use super::paste_sync_queue::SyncJob;
use super::source_icon_pull::SourceIconPull;
use super::sync_manager::SyncManager;

pub use crate::protocol::RELAY_SEEN_HEADER;
const MAX_RELAY_IDS: usize = 256;
const MAX_CONCURRENT_SYNCS: usize = 8;
const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
const HTTP_SEND_TIMEOUT: Duration = Duration::from_secs(10);

pub struct PasteSyncService {
    local_id: String,
    dao: Arc<SqlPasteDao>,
    peers: Arc<SqlSyncRuntimeInfoDao>,
    client: Arc<PasteClient>,
    sessions: Arc<WsSessionManager>,
    config: PasteSyncConfig,
    encrypt: bool,
    enable_relay: bool,
    max_non_file_bytes: i64,
    retry_base_delay: Duration,
    http_send_timeout: Duration,
    /// Sans-I/O cache remembering the last HTTP endpoint + WS session ID that failed over to an
    /// active WebSocket reverse channel, so subsequent pastes to a packet-dropping firewall
    /// endpoint reuse the live WebSocket immediately instead of blocking for `http_send_timeout`.
    reverse_channel_endpoints: Mutex<ReverseChannelCache>,
    sync_queue: Arc<PasteSyncQueue>,
    receive_locks: Arc<StripedMutex>,
    recent: Arc<Mutex<RecentReceipts>>,
    sync_manager: Option<Arc<SyncManager>>,
    icon_pull: Option<Arc<SourceIconPull>>,
    file_push: Option<Arc<FilePushService>>,
    open_graph: Option<Arc<dyn OpenGraphSink>>,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    pasteboard: Option<Arc<dyn RemotePasteSink>>,
}

impl PasteSyncService {
    pub fn new(
        local_id: String,
        dao: Arc<SqlPasteDao>,
        peers: Arc<SqlSyncRuntimeInfoDao>,
        client: Arc<PasteClient>,
        sessions: Arc<WsSessionManager>,
        config: &crate::config::AppConfig,
    ) -> (Self, mpsc::UnboundedReceiver<SyncJob>) {
        let (sync_queue, incoming) = PasteSyncQueue::new(config.sync.enable_clipboard_relay, None);
        (
            Self::new_with_queue(local_id, dao, peers, client, sessions, config, sync_queue),
            incoming,
        )
    }

    pub fn new_with_queue(
        local_id: String,
        dao: Arc<SqlPasteDao>,
        peers: Arc<SqlSyncRuntimeInfoDao>,
        client: Arc<PasteClient>,
        sessions: Arc<WsSessionManager>,
        config: &crate::config::AppConfig,
        sync_queue: Arc<PasteSyncQueue>,
    ) -> Self {
        Self {
            local_id,
            dao,
            peers,
            client,
            sessions,
            config: config.sync.paste_sync_policy(),
            encrypt: config.sync.enable_encrypt_sync,
            enable_relay: config.sync.enable_clipboard_relay,
            max_non_file_bytes: non_file_limit_bytes(config.sync.max_non_file_paste_size_mib),
            retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
            http_send_timeout: HTTP_SEND_TIMEOUT,
            reverse_channel_endpoints: Mutex::default(),
            sync_queue,
            receive_locks: Arc::default(),
            recent: Arc::default(),
            sync_manager: None,
            icon_pull: None,
            file_push: None,
            open_graph: None,
            config_manager: None,
            pasteboard: None,
        }
    }

    pub fn sync_queue(&self) -> &Arc<PasteSyncQueue> {
        &self.sync_queue
    }

    #[cfg(test)]
    pub(crate) fn with_retry_base_delay(mut self, delay: Duration) -> Self {
        self.retry_base_delay = delay;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_http_send_timeout(mut self, timeout: Duration) -> Self {
        self.http_send_timeout = timeout;
        self
    }

    #[cfg(test)]
    pub(crate) fn cached_reverse_channel_endpoint(&self, peer: &str) -> Option<HostAndPort> {
        lock(&self.reverse_channel_endpoints).cached_endpoint(peer)
    }

    pub fn with_pasteboard<S: RemotePasteSink + 'static>(mut self, pasteboard: Arc<S>) -> Self {
        self.pasteboard = Some(pasteboard);
        self
    }

    pub fn with_file_push(mut self, file_push: Arc<FilePushService>) -> Self {
        self.file_push = Some(file_push);
        self
    }

    pub fn with_open_graph<S: OpenGraphSink + 'static>(mut self, open_graph: Arc<S>) -> Self {
        self.open_graph = Some(open_graph);
        self
    }

    pub fn with_config_manager(mut self, manager: Arc<crate::config::ConfigManager>) -> Self {
        self.config_manager = Some(manager);
        self
    }

    pub fn with_sync_manager(mut self, manager: Arc<SyncManager>) -> Self {
        self.sync_manager = Some(manager);
        self
    }

    pub fn with_icon_pull(mut self, icon_pull: Arc<SourceIconPull>) -> Self {
        self.icon_pull = Some(icon_pull);
        self
    }

    fn live_paste_sync_config(&self) -> PasteSyncConfig {
        self.config_manager.as_ref().map_or_else(
            || self.config.clone(),
            |m| m.current().sync.paste_sync_policy(),
        )
    }

    pub(crate) fn allows_paste(&self, paste: &PasteData) -> bool {
        self.live_paste_sync_config().allows_paste(paste)
    }

    fn live_encrypt(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.encrypt, |m| m.current().sync.enable_encrypt_sync)
    }

    fn live_enable_relay(&self) -> bool {
        self.config_manager.as_ref().map_or(self.enable_relay, |m| {
            m.current().sync.enable_clipboard_relay
        })
    }

    /// Disables local auto-sync enqueueing (used when sync degrades to unavailable in GUI mode).
    pub fn disable_auto_sync(&self) {
        self.sync_queue.disable_auto_sync();
    }

    #[cfg(test)]
    pub(crate) fn is_auto_sync_enabled(&self) -> bool {
        self.sync_queue.is_auto_sync_enabled()
    }

    #[cfg(test)]
    pub(crate) fn is_sync_queue_closed(&self) -> bool {
        self.sync_queue.is_closed()
    }

    /// Queues a newly released local paste for automatic delivery to eligible connected peers.
    pub fn enqueue_local_sync(
        &self,
        paste_id: i64,
        target_app_instance_ids: Option<HashSet<String>>,
    ) {
        self.sync_queue
            .enqueue_local_sync(paste_id, target_app_instance_ids);
    }

    /// Queues a landed remote paste (including file/image pastes after chunk receive or pull
    /// completes) for relay to eligible downstream peers when `enable_clipboard_relay` is enabled.
    pub fn enqueue_relay(&self, local_paste_id: i64, source: String, seen: BTreeSet<String>) {
        if !self.live_enable_relay() {
            return;
        }
        self.sync_queue
            .send_relay_unchecked(local_paste_id, source, seen);
    }

    pub fn live_max_non_file_bytes(&self) -> i64 {
        self.config_manager
            .as_ref()
            .map_or(self.max_non_file_bytes, |m| {
                non_file_limit_bytes(m.current().sync.max_non_file_paste_size_mib)
            })
    }

    pub async fn receive_live<'a>(
        &self,
        mut paste: PasteData,
        seen: impl Iterator<Item = &'a str>,
    ) -> Result<(), Code> {
        let max_non_file_bytes = self.live_max_non_file_bytes();
        crate::sync::paste_receive::strip_unsyncable_file_companions(&mut paste);
        crosspaste_core::paste::native_formats::sanitize_native_formats_in_paste_with_non_file_limit(
            &mut paste,
            max_non_file_bytes,
        );
        let source = paste.app_instance_id.clone();
        let icon_source = paste.source.clone();
        let has_url_item = paste
            .appear_items()
            .any(|item| matches!(item, crosspaste_core::paste::PasteItem::Url(_)));
        let seen = sanitize_relay_seen(seen, MAX_RELAY_IDS);
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let enable_relay = self.live_enable_relay();
        let sync_queue = self.sync_queue.clone();
        let recent = self.recent.clone();
        let locks = self.receive_locks.clone();
        let pasteboard = self.pasteboard.clone();
        let sync_manager = self.sync_manager.clone();
        let icon_pull = self.icon_pull.clone();
        let open_graph = self.open_graph.clone();
        // A dropped HTTP or WebSocket request can leave a blocking SQLite write
        // running. Keep the lock, receipt bookkeeping and relay handoff together.
        tokio::spawn(async move {
            let _guard = locks.lock(&source).await;
            let receipt = compute_receipt(&paste);
            if receipt
                .as_ref()
                .is_some_and(|receipt| lock(&recent).contains(receipt))
            {
                let info =
                    tokio::task::spawn_blocking(move || peers.get_sync_runtime_info(&source))
                        .await
                        .map_err(|_| Code::SYNC_PASTE_ERROR)?
                        .map_err(|_| Code::SYNC_PASTE_ERROR)?;
                return evaluate_duplicate_receive_peer(info.as_ref());
            }
            let clipboard_paste = pasteboard.as_ref().map(|_| paste.clone());
            let local_id = store_live_sanitized(dao, paste, max_non_file_bytes).await?;
            if let Some(receipt) = receipt {
                lock(&recent).insert(receipt);
            }
            if let Some(local_paste_id) = local_id {
                if has_url_item && let Some(open_graph) = open_graph {
                    open_graph.enqueue_open_graph(local_paste_id);
                }
                if let Some(icon_source) = icon_source
                    && let Some(icon_pull) = icon_pull
                    && let Some(manager) = sync_manager
                    && let Some(handler) = manager.get_sync_handler(&source)
                {
                    icon_pull.schedule_live(&source, icon_source, handler);
                }
                if let Some(pasteboard) = pasteboard
                    && let Some(mut stored) = clipboard_paste
                {
                    stored.id = local_paste_id;
                    pasteboard.enqueue_remote_paste(stored);
                }
                if enable_relay {
                    sync_queue.send_relay_unchecked(local_paste_id, source, seen);
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| Code::SYNC_PASTE_ERROR)?
    }

    pub async fn run_sync_jobs(self: Arc<Self>, mut incoming: mpsc::UnboundedReceiver<SyncJob>) {
        let mut active = JoinSet::new();
        loop {
            tokio::select! {
                Some(result) = active.join_next(), if !active.is_empty() => {
                    if let Err(error) = result {
                        tracing::warn!(%error, "Sync worker task panicked");
                    }
                }
                Some(job) = incoming.recv(), if active.len() < MAX_CONCURRENT_SYNCS => {
                    match job {
                        SyncJob::Relay(relay) => {
                            let service = self.clone();
                            active.spawn(async move {
                                if let Err(error) = service.relay(relay).await {
                                    tracing::warn!(?error, "Unable to relay live paste");
                                }
                            });
                        }
                        SyncJob::Local(local) => {
                            let service = self.clone();
                            active.spawn(async move {
                                if let Err(error) = service.sync_local(local).await {
                                    tracing::warn!(?error, "Unable to sync local paste");
                                }
                            });
                        }
                    }
                }
            }
        }
    }
}

impl LocalPasteSyncSink for PasteSyncService {
    fn enqueue_local_sync(&self, paste_id: i64, target_app_instance_ids: Option<HashSet<String>>) {
        self.enqueue_local_sync(paste_id, target_app_instance_ids);
    }
}

impl WsLivePasteHandler for PasteSyncService {
    fn receive_live_paste<'a>(
        &'a self,
        peer: String,
        mut paste: PasteData,
        relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a> {
        Box::pin(async move {
            crate::sync::paste_receive::bind_peer_identity(&mut paste, &peer);
            self.receive_live(paste, relay_seen.iter().map(String::as_str))
                .await
        })
    }
}
