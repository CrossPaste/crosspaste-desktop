//! Local and relayed clipboard delivery over the same HTTP and WebSocket routes used by Kotlin.
//!
//! Pure routing, retry scheduling, reverse-channel failover caching, receipt deduplication, and
//! cross-subnet relay target/host resolution live in `policy` (Sans-I/O); `delivery` and
//! `relay` execute the async HTTP, WebSocket, DNS, and SQLite work.

mod delivery;
pub(in crate::sync) mod policy;
mod relay;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

#[cfg(test)]
use crate::concurrency::lock;
use crate::config::PasteSyncConfig;
#[cfg(test)]
use crate::net::HostAndPort;
use crate::net::paste_client::PasteClient;
use crate::net::ws::{WsLivePasteHandler, WsReceiveFuture, WsSessionManager};
use crate::ports::{LocalPasteSyncSink, OpenGraphSink, RemotePasteSink};

use self::policy::ReverseChannelCache;
use super::cloud::CloudSyncOutboundBridge;
use super::file_push_service::FilePushService;
use super::paste_receive::non_file_limit_bytes;
use super::paste_sync_queue::PasteSyncQueue;
pub use super::paste_sync_queue::SyncJob;
use super::remote_paste_ingest::{RemoteOrigin, RemotePasteIngest, sanitize_relay_seen};
use super::source_icon_pull::SourceIconPull;
use super::sync_manager::SyncManager;
use super::target_planner::TargetSelection;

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
    sync_manager: Option<Arc<SyncManager>>,
    icon_pull: Option<Arc<SourceIconPull>>,
    file_push: Option<Arc<FilePushService>>,
    open_graph: Option<Arc<dyn OpenGraphSink>>,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    pasteboard: Option<Arc<dyn RemotePasteSink>>,
    remote_ingest: Option<Arc<RemotePasteIngest>>,
    cloud_bridge: Option<Arc<dyn CloudSyncOutboundBridge>>,
    default_remote_ingest: OnceLock<Arc<RemotePasteIngest>>,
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
            sync_manager: None,
            icon_pull: None,
            file_push: None,
            open_graph: None,
            config_manager: None,
            pasteboard: None,
            remote_ingest: None,
            cloud_bridge: None,
            default_remote_ingest: OnceLock::new(),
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

    pub fn with_remote_ingest(mut self, remote_ingest: Arc<RemotePasteIngest>) -> Self {
        self.remote_ingest = Some(remote_ingest);
        self
    }

    pub fn with_cloud_bridge(mut self, cloud_bridge: Arc<dyn CloudSyncOutboundBridge>) -> Self {
        self.cloud_bridge = Some(cloud_bridge);
        self
    }

    fn remote_ingest(&self) -> &Arc<RemotePasteIngest> {
        if let Some(ingest) = &self.remote_ingest {
            return ingest;
        }
        self.default_remote_ingest.get_or_init(|| {
            let mut cfg = crate::config::AppConfig::default();
            cfg.sync.enable_clipboard_relay = self.enable_relay;
            let mut ingest = RemotePasteIngest::new(self.dao.clone(), self.peers.clone(), &cfg)
                .with_max_non_file_bytes(self.max_non_file_bytes)
                .with_sync_queue(self.sync_queue.clone());
            if let Some(manager) = &self.config_manager {
                ingest = ingest.with_config_manager(manager.clone());
            }
            if let Some(manager) = &self.sync_manager {
                ingest = ingest.with_sync_manager(manager.clone());
            }
            if let Some(icon_pull) = &self.icon_pull {
                ingest = ingest.with_icon_pull(icon_pull.clone());
            }
            if let Some(open_graph) = &self.open_graph {
                ingest = ingest.with_open_graph_dyn(open_graph.clone());
            }
            if let Some(pasteboard) = &self.pasteboard {
                ingest = ingest.with_pasteboard_dyn(pasteboard.clone());
            }
            Arc::new(ingest)
        })
    }

    pub(crate) fn live_paste_sync_config(&self) -> PasteSyncConfig {
        self.config_manager.as_ref().map_or_else(
            || self.config.clone(),
            |m| m.current().sync.paste_sync_policy(),
        )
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
    pub fn enqueue_local_sync(&self, paste_id: i64, target_selection: TargetSelection) {
        self.sync_queue
            .enqueue_local_sync(paste_id, target_selection);
    }

    /// Queues a landed remote paste (including file/image pastes after chunk receive or pull
    /// completes) for relay to eligible downstream peers when `enable_clipboard_relay` is enabled.
    pub fn enqueue_relay(&self, local_paste_id: i64, source: String, seen: BTreeSet<String>) {
        if !self.live_enable_relay() {
            return;
        }
        let origin =
            RemoteOrigin::from_peer_and_sync_manager(&source, self.sync_manager.as_deref());
        self.sync_queue
            .send_relay_origin_unchecked(local_paste_id, origin, seen);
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
        paste: PasteData,
        seen: impl Iterator<Item = &'a str>,
    ) -> Result<(), Code> {
        let origin = RemoteOrigin::from_peer_and_sync_manager(
            &paste.app_instance_id,
            self.sync_manager.as_deref(),
        );
        self.receive_live_with_origin(paste, origin, sanitize_relay_seen(seen))
            .await
    }

    pub async fn receive_live_with_origin(
        &self,
        paste: PasteData,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
    ) -> Result<(), Code> {
        self.remote_ingest()
            .ingest_live_non_file(paste, origin, seen)
            .await
            .map(drop)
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
    fn enqueue_local_sync(&self, paste_id: i64, target_selection: TargetSelection) {
        self.enqueue_local_sync(paste_id, target_selection);
    }
}

impl WsLivePasteHandler for PasteSyncService {
    fn receive_live_paste<'a>(
        &'a self,
        peer: String,
        paste: PasteData,
        relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a> {
        Box::pin(async move {
            let origin =
                RemoteOrigin::from_peer_and_sync_manager(&peer, self.sync_manager.as_deref());
            let seen = sanitize_relay_seen(relay_seen.iter().map(String::as_str));
            self.receive_live_with_origin(paste, origin, seen).await
        })
    }
}
