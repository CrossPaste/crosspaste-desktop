//! Local and relayed clipboard delivery over the same HTTP and WebSocket routes used by Kotlin.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};
use reqwest::header::{HeaderMap, HeaderValue};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::concurrency::lock;
use crate::config::PasteSyncConfig;
use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult, request_unit};
use crate::net::paste_client::{PasteClient, Target};
use crate::net::sync_api::VersionRelation;
use crate::net::ws::{
    WsLivePasteHandler, WsReceiveFuture, WsSessionManager, is_ws_payload_too_large,
};
use crate::ports::{LocalPasteSyncSink, OpenGraphSink, RemotePasteSink};
use crate::striped_mutex::StripedMutex;

use super::file_push_service::FilePushService;
use super::paste_pull_service::PastePullService;
use super::paste_receive::{non_file_limit_bytes, store_live};
use super::sync_manager::SyncManager;

pub use crate::protocol::RELAY_SEEN_HEADER;
const MAX_RELAY_IDS: usize = 256;
const MAX_CONCURRENT_SYNCS: usize = 8;
const MAX_SYNC_ATTEMPTS: usize = 3;
const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
const HTTP_SEND_TIMEOUT: Duration = Duration::from_secs(10);
const RECENT_RECEIPT_LIMIT: usize = 4096;
/// Bound on DNS/mDNS lookups during relay subnet filtering so a stalled hostname never hangs
/// a relay batch (Kotlin `#5386`).
const RELAY_HOSTNAME_RESOLVE_TIMEOUT: Duration = Duration::from_millis(250);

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
    /// Remembers the last HTTP endpoint + WS session ID that failed over to an active WebSocket
    /// reverse channel, so subsequent pastes to a packet-dropping firewall endpoint reuse the
    /// live WebSocket immediately instead of blocking for `http_send_timeout` on every copy.
    /// Automatically invalidated whenever `(host, port)` changes, HTTP succeeds, the WS session
    /// drops/changes, or a paste exceeds the WS payload limit.
    reverse_channel_endpoints: Mutex<HashMap<String, (HostAndPort, u64)>>,
    sync_jobs: mpsc::UnboundedSender<SyncJob>,
    receive_locks: Arc<StripedMutex>,
    recent: Arc<Mutex<RecentReceipts>>,
    sync_manager: OnceLock<Weak<SyncManager>>,
    paste_pull: OnceLock<Weak<PastePullService>>,
    file_push: Option<Arc<FilePushService>>,
    open_graph: Option<Arc<dyn OpenGraphSink>>,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    pasteboard: Option<Arc<dyn RemotePasteSink>>,
    auto_sync_enabled: AtomicBool,
}

/// A numbered delivery and a digest of its wire payload. Peers can reuse an ID for new
/// content, so only an identical payload under the same ID counts as a retry. The wire
/// form omits receive-local timestamps and state.
type Receipt = (String, i64, [u8; 32]);

fn receipt(paste: &PasteData) -> Option<Receipt> {
    use sha2::{Digest, Sha256};

    if paste.id <= 0 {
        return None;
    }
    let payload = serde_json::to_vec(paste).ok()?;
    Some((
        paste.app_instance_id.clone(),
        paste.id,
        Sha256::digest(payload).into(),
    ))
}

#[derive(Default)]
struct RecentReceipts {
    order: VecDeque<Receipt>,
    ids: HashSet<Receipt>,
}

impl RecentReceipts {
    fn insert(&mut self, receipt: Receipt) {
        if self.ids.insert(receipt.clone()) {
            self.order.push_back(receipt);
        }
        if self.order.len() > RECENT_RECEIPT_LIMIT
            && let Some(expired) = self.order.pop_front()
        {
            self.ids.remove(&expired);
        }
    }
}

pub enum SyncJob {
    Relay(Relay),
    Local(LocalSync),
}

pub struct Relay {
    local_paste_id: i64,
    source: String,
    seen: BTreeSet<String>,
}

pub struct LocalSync {
    paste_id: i64,
    target_app_instance_ids: Option<HashSet<String>>,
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
        let (sync_jobs, incoming) = mpsc::unbounded_channel();
        (
            Self {
                local_id,
                dao,
                peers,
                client,
                sessions,
                config: config.paste_sync.clone(),
                encrypt: config.enable_encrypt_sync,
                enable_relay: config.enable_clipboard_relay,
                max_non_file_bytes: non_file_limit_bytes(config.max_non_file_paste_size),
                retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
                http_send_timeout: HTTP_SEND_TIMEOUT,
                reverse_channel_endpoints: Mutex::default(),
                sync_jobs,
                receive_locks: Arc::default(),
                recent: Arc::default(),
                sync_manager: OnceLock::new(),
                paste_pull: OnceLock::new(),
                file_push: None,
                open_graph: None,
                config_manager: None,
                pasteboard: None,
                auto_sync_enabled: AtomicBool::new(true),
            },
            incoming,
        )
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
        lock(&self.reverse_channel_endpoints)
            .get(peer)
            .map(|(address, _)| address.clone())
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

    pub fn attach_sync_manager(&self, manager: &Arc<SyncManager>) {
        let _ = self.sync_manager.set(Arc::downgrade(manager));
    }

    pub fn attach_paste_pull(&self, pull: &Arc<PastePullService>) {
        let _ = self.paste_pull.set(Arc::downgrade(pull));
    }

    fn live_paste_sync_config(&self) -> PasteSyncConfig {
        self.config_manager
            .as_ref()
            .map_or_else(|| self.config.clone(), |m| m.current().paste_sync)
    }

    fn live_encrypt(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.encrypt, |m| m.current().enable_encrypt_sync)
    }

    fn live_enable_relay(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.enable_relay, |m| m.current().enable_clipboard_relay)
    }

    /// Disables local auto-sync enqueueing (used when sync degrades to unavailable in GUI mode).
    pub fn disable_auto_sync(&self) {
        self.auto_sync_enabled.store(false, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn is_auto_sync_enabled(&self) -> bool {
        self.auto_sync_enabled.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn is_sync_queue_closed(&self) -> bool {
        self.sync_jobs.is_closed()
    }

    /// Queues a newly released local paste for automatic delivery to eligible connected peers.
    pub fn enqueue_local_sync(
        &self,
        paste_id: i64,
        target_app_instance_ids: Option<HashSet<String>>,
    ) {
        if !self.auto_sync_enabled.load(Ordering::Relaxed) {
            return;
        }
        if self
            .sync_jobs
            .send(SyncJob::Local(LocalSync {
                paste_id,
                target_app_instance_ids,
            }))
            .is_err()
        {
            tracing::warn!(
                paste_id,
                "Local paste released without auto-sync because the worker has stopped"
            );
        }
    }

    /// Queues a landed remote paste (including file/image pastes after chunk receive or pull
    /// completes) for relay to eligible downstream peers when `enable_clipboard_relay` is enabled.
    pub fn enqueue_relay(&self, local_paste_id: i64, source: String, seen: BTreeSet<String>) {
        if !self.live_enable_relay() {
            return;
        }
        if self
            .sync_jobs
            .send(SyncJob::Relay(Relay {
                local_paste_id,
                source,
                seen,
            }))
            .is_err()
        {
            tracing::warn!(
                local_paste_id,
                "Landed remote paste was not relayed because the worker has stopped"
            );
        }
    }

    pub async fn receive_live<'a>(
        &self,
        paste: PasteData,
        seen: impl Iterator<Item = &'a str>,
    ) -> Result<(), Code> {
        let source = paste.app_instance_id.clone();
        let icon_source = paste.source.clone();
        let has_url_item = paste
            .appear_items()
            .any(|item| matches!(item, crosspaste_core::paste::PasteItem::Url(_)));
        let seen: BTreeSet<_> = seen
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .take(MAX_RELAY_IDS)
            .map(str::to_owned)
            .collect();
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let max_non_file_bytes = self
            .config_manager
            .as_ref()
            .map_or(self.max_non_file_bytes, |m| {
                non_file_limit_bytes(m.current().max_non_file_paste_size)
            });
        let enable_relay = self.live_enable_relay();
        let sync_jobs = self.sync_jobs.clone();
        let recent = self.recent.clone();
        let locks = self.receive_locks.clone();
        let pasteboard = self.pasteboard.clone();
        let paste_pull = self.paste_pull.get().cloned();
        let open_graph = self.open_graph.clone();
        // A dropped HTTP or WebSocket request can leave a blocking SQLite write
        // running. Keep the lock, receipt bookkeeping and relay handoff together.
        tokio::spawn(async move {
            let _guard = locks.lock(&source).await;
            let receipt = receipt(&paste);
            if receipt
                .as_ref()
                .is_some_and(|receipt| lock(&recent).ids.contains(receipt))
            {
                let info =
                    tokio::task::spawn_blocking(move || peers.get_sync_runtime_info(&source))
                        .await
                        .map_err(|_| Code::SYNC_PASTE_ERROR)?
                        .map_err(|_| Code::SYNC_PASTE_ERROR)?;
                return match info {
                    Some(info) if info.allow_receive => Ok(()),
                    Some(_) => Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER),
                    None => Err(Code::NOT_FOUND_APP_INSTANCE_ID),
                };
            }
            let clipboard_paste = pasteboard.as_ref().map(|_| paste.clone());
            let local_id = store_live(dao, paste, max_non_file_bytes).await?;
            if let Some(receipt) = receipt {
                lock(&recent).insert(receipt);
            }
            if let Some(local_paste_id) = local_id {
                if has_url_item && let Some(open_graph) = open_graph {
                    open_graph.enqueue_open_graph(local_paste_id);
                }
                if let Some(icon_source) = icon_source
                    && let Some(pull) = paste_pull.and_then(|weak| weak.upgrade())
                {
                    pull.schedule_live_icon(&source, icon_source);
                }
                if let Some(pasteboard) = pasteboard
                    && let Some(mut stored) = clipboard_paste
                {
                    stored.id = local_paste_id;
                    pasteboard.enqueue_remote_paste(stored);
                }
                if enable_relay
                    && sync_jobs
                        .send(SyncJob::Relay(Relay {
                            local_paste_id,
                            source,
                            seen,
                        }))
                        .is_err()
                {
                    tracing::warn!(
                        local_paste_id,
                        "Live paste stored without relay because the worker has stopped"
                    );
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

    async fn sync_local(&self, job: LocalSync) -> ClientApiResult<()> {
        let Some(manager) = self.sync_manager.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let dao = self.dao.clone();
        let paste_id = job.paste_id;
        let paste = tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(paste_id))
            .await
            .map_err(storage_error)?
            .map_err(storage_error)?;
        let Some(paste) = paste.filter(|paste| !paste.remote) else {
            return Ok(());
        };
        if !self.live_paste_sync_config().allows_paste(&paste) {
            return Ok(());
        }
        let mut pending =
            self.eligible_local_targets(&manager, &paste, job.target_app_instance_ids.as_ref());
        if pending.is_empty() {
            return Ok(());
        }
        // Every candidate of this round counts as seen, including ones reached in an earlier
        // attempt, so a receiver never relays back to them (Kotlin `SyncPasteTaskExecutor`).
        let mut seen = BTreeSet::new();
        seen.insert(self.local_id.clone());
        seen.extend(pending.iter().map(|peer| peer.app_instance_id.clone()));
        if seen.len() > MAX_RELAY_IDS {
            return Ok(());
        }
        let seen: Vec<_> = seen.into_iter().collect();

        for attempt in 0..MAX_SYNC_ATTEMPTS {
            let sends = std::mem::take(&mut pending).into_iter().map(|peer| {
                let paste = &paste;
                let seen = &seen;
                async move {
                    let result = self.send(paste, &peer, seen).await;
                    (peer.app_instance_id, result)
                }
            });
            use futures_util::StreamExt;
            let results: Vec<_> = futures_util::stream::iter(sends)
                .buffer_unordered(4)
                .collect()
                .await;

            let mut retriable_ids = Vec::new();
            for (peer_id, result) in results {
                if let Err(error) = result {
                    if is_non_retriable(&error) {
                        tracing::debug!(
                            paste_id,
                            peer = %peer_id,
                            ?error,
                            "Local paste sync rejected (non-retriable)"
                        );
                    } else {
                        tracing::debug!(
                            paste_id,
                            peer = %peer_id,
                            attempt = attempt + 1,
                            ?error,
                            "Local paste sync failed"
                        );
                        retriable_ids.push(peer_id);
                    }
                }
            }

            if retriable_ids.is_empty() || attempt + 1 >= MAX_SYNC_ATTEMPTS {
                break;
            }
            if !self.retry_base_delay.is_zero() {
                tokio::time::sleep(self.retry_base_delay * (1 << attempt)).await;
            }
            // Stop retrying if the user deleted the row while waiting.
            let dao = self.dao.clone();
            let still_present =
                tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(paste_id))
                    .await
                    .map_err(storage_error)?
                    .map_err(storage_error)?
                    .is_some();
            if !still_present {
                break;
            }
            let failed_set: HashSet<_> = retriable_ids.into_iter().collect();
            pending = self.eligible_local_targets(&manager, &paste, Some(&failed_set));
            if pending.is_empty() {
                break;
            }
        }
        Ok(())
    }

    fn eligible_local_targets(
        &self,
        manager: &SyncManager,
        paste: &PasteData,
        allowed: Option<&HashSet<String>>,
    ) -> Vec<SyncRuntimeInfo> {
        let is_file = paste.is_file_type();
        manager
            .get_sync_handlers()
            .into_values()
            .filter_map(|handler| {
                let info = handler.current_sync_runtime_info();
                is_eligible_local_target(
                    &self.local_id,
                    &info,
                    handler.current_version_relation(),
                    is_file,
                    allowed,
                )
                .then_some(info)
            })
            .collect()
    }

    async fn relay(&self, relay: Relay) -> ClientApiResult<()> {
        let Some(manager) = self.sync_manager.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let (paste, peers) = tokio::task::spawn_blocking(move || {
            Ok::<_, crosspaste_storage::Error>((
                dao.get_no_delete_paste_data(relay.local_paste_id)?,
                peers.get_all_sync_runtime_infos()?,
            ))
        })
        .await
        .map_err(storage_error)?
        .map_err(storage_error)?;
        let Some(paste) = paste else {
            return Ok(());
        };
        if !self.live_paste_sync_config().allows_paste(&paste) {
            return Ok(());
        }
        let Some(source) = peers
            .iter()
            .find(|peer| peer.app_instance_id == relay.source)
        else {
            return Ok(());
        };
        let source_is_extension = source.platform.is_extension();
        let source_observed_ip = observed_outbound_ip_for(&manager, source);
        let source_host_info = if source_is_extension {
            None
        } else {
            resolve_relay_host_info(
                source,
                source_observed_ip.as_deref(),
                RELAY_HOSTNAME_RESOLVE_TIMEOUT,
                |h| async move { crate::net::resolve_hostname_to_ipv4s(&h).await },
            )
            .await
        };
        if !source_is_extension && source_host_info.is_none() {
            return Ok(());
        }
        let candidates: Vec<&SyncRuntimeInfo> = peers
            .iter()
            .filter(|peer| {
                peer.app_instance_id != self.local_id
                    && peer.app_instance_id != source.app_instance_id
                    && !relay.seen.contains(&peer.app_instance_id)
                    && peer.allow_send
                    && peer.connect_state == sync_state::CONNECTED
                    && !(paste.is_file_type() && peer.platform.is_extension())
                    && manager
                        .get_sync_handler(&peer.app_instance_id)
                        .is_some_and(|handler| {
                            handler.current_version_relation() == VersionRelation::EqualTo
                        })
            })
            .collect();
        let resolved_targets = futures_util::future::join_all(candidates.into_iter().map(|peer| {
            let source_host_info = source_host_info.as_ref();
            let target_observed_ip = observed_outbound_ip_for(&manager, peer);
            async move {
                let allowed = if source_is_extension || peer.platform.is_extension() {
                    true
                } else {
                    let target_host_info = resolve_relay_host_info(
                        peer,
                        target_observed_ip.as_deref(),
                        RELAY_HOSTNAME_RESOLVE_TIMEOUT,
                        |h| async move { crate::net::resolve_hostname_to_ipv4s(&h).await },
                    )
                    .await;
                    match (source_host_info, target_host_info) {
                        (Some(src), Some(dst)) => !src.filter(&dst.host_address),
                        _ => false,
                    }
                };
                allowed.then(|| peer.clone())
            }
        }))
        .await;
        let targets: Vec<_> = resolved_targets.into_iter().flatten().collect();
        let mut seen = relay.seen;
        seen.extend([self.local_id.clone(), relay.source]);
        seen.extend(targets.iter().map(|peer| peer.app_instance_id.clone()));
        // Truncating would forget earlier hops and allow the paste to loop.
        if seen.len() > MAX_RELAY_IDS {
            return Ok(());
        }
        let seen: Vec<_> = seen.into_iter().collect();
        let send = targets.into_iter().map(|peer| {
            let paste = &paste;
            let seen = &seen;
            async move {
                if let Err(error) = self.send(paste, &peer, seen).await {
                    tracing::debug!(peer = %peer.app_instance_id, ?error, "Paste relay failed");
                }
            }
        });
        use futures_util::StreamExt;
        futures_util::stream::iter(send)
            .buffer_unordered(4)
            .for_each(|()| async {})
            .await;
        Ok(())
    }

    pub async fn send_local(&self, paste_id: i64, peer: &str) -> ClientApiResult<()> {
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let peer_id = peer.to_owned();
        let (paste, info) = tokio::task::spawn_blocking(move || {
            Ok::<_, crosspaste_storage::Error>((
                dao.get_loaded_paste_data(paste_id)?,
                peers.get_sync_runtime_info(&peer_id)?,
            ))
        })
        .await
        .map_err(storage_error)?
        .map_err(storage_error)?;
        let info = info.ok_or_else(|| fail(Code::NOT_FOUND_APP_INSTANCE_ID))?;
        let paste = paste
            .filter(|paste| !paste.remote)
            .ok_or_else(|| fail(Code::SYNC_PASTE_NOT_FOUND_DATA))?;
        if paste.is_file_type()
            || paste
                .appear_items()
                .any(|item| matches!(item, PasteItem::Files(_) | PasteItem::Images(_)))
        {
            return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
        }
        if !self.live_paste_sync_config().allows_paste(&paste) {
            return Err(fail(Code::SYNC_NOT_ALLOW_SEND_BY_APP));
        }
        self.send(&paste, &info, &[self.local_id.clone(), peer.to_owned()])
            .await
    }

    async fn send(
        &self,
        paste: &PasteData,
        peer: &SyncRuntimeInfo,
        seen: &[String],
    ) -> ClientApiResult<()> {
        if !peer.allow_send {
            return Err(fail(Code::SYNC_NOT_ALLOW_SEND_BY_USER));
        }
        if peer.connect_state != sync_state::CONNECTED {
            return Err(fail(Code::CANT_GET_SYNC_ADDRESS));
        }
        let id = &peer.app_instance_id;
        let is_extension = peer.platform.is_extension();
        if paste.remote && paste.is_file_type() {
            if is_extension {
                return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
            }
            let Some(address) = http_address(peer) else {
                return Err(fail(Code::CANT_GET_SYNC_ADDRESS));
            };
            let Some(file_push) = self.file_push.as_ref() else {
                return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
            };
            file_push
                .push_files_with_seen(paste.clone(), id, &address, seen)
                .await?;
            return Ok(());
        }
        if !is_extension && let Some(address) = http_address(peer) {
            return self
                .send_to_host_with_ws_fallback(paste, id, address, seen)
                .await;
        }
        let seen = if is_extension {
            Vec::new()
        } else {
            seen.to_vec()
        };
        self.sessions
            .send_paste(id, paste, seen, self.live_encrypt(), is_extension)
            .await
    }

    async fn send_to_host_with_ws_fallback(
        &self,
        paste: &PasteData,
        id: &str,
        address: HostAndPort,
        seen: &[String],
    ) -> ClientApiResult<()> {
        let mut skip_ws_fallback = false;
        if self.has_valid_reverse_channel_cache(id, &address) {
            match self
                .sessions
                .send_paste(id, paste, seen.to_vec(), self.live_encrypt(), false)
                .await
            {
                Ok(()) => return Ok(()),
                Err(error) if is_ws_payload_too_large(&error) => {
                    tracing::debug!(
                        peer = id,
                        %address,
                        "Paste exceeds WebSocket payload limit on cached reverse channel; falling back to HTTP"
                    );
                    self.clear_reverse_channel_endpoint(id);
                    skip_ws_fallback = true;
                }
                Err(error) if is_ws_transport_unavailable(&error) => {
                    tracing::debug!(
                        peer = id,
                        %address,
                        ?error,
                        "Cached WebSocket reverse channel unavailable; falling back to HTTP"
                    );
                    self.clear_reverse_channel_endpoint(id);
                }
                Err(error) => {
                    // Explicit peer reply (retriable temporary error or terminal rejection):
                    // surface it directly instead of stalling on a known-unreachable HTTP host.
                    return Err(error);
                }
            }
        }

        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&seen.join(",")) {
            headers.insert(RELAY_SEEN_HEADER, value);
        }
        let use_tls = self.client.peer_uses_tls(id);
        let response = self
            .client
            .post_json(
                paste,
                Some(Target {
                    app_instance_id: id,
                    secure: !use_tls && self.live_encrypt(),
                }),
                &address.url_for_tls("sync/paste", use_tls),
                self.http_send_timeout,
                headers,
                Some(16 * 1024),
            )
            .await;
        if response
            .as_ref()
            .is_ok_and(|response| response.status == reqwest::StatusCode::UNPROCESSABLE_ENTITY)
        {
            self.clear_reverse_channel_endpoint(id);
            return Ok(()); // Kotlin treats a peer's receive policy refusal as settled.
        }
        let http_result = request_unit(response);
        if http_result.is_ok() {
            self.clear_reverse_channel_endpoint(id);
            return Ok(());
        }
        let http_error = http_result.unwrap_err();
        if skip_ws_fallback || !should_fallback_to_websocket(&http_error) {
            return Err(http_error);
        }
        let Some(session_id) = self.sessions.current_session_id(id) else {
            return Err(http_error);
        };
        tracing::info!(
            peer = id,
            %address,
            ?http_error,
            "HTTP send failed, falling back to WebSocket reverse channel"
        );
        match self
            .sessions
            .send_paste(id, paste, seen.to_vec(), self.live_encrypt(), false)
            .await
        {
            Ok(()) => {
                self.record_reverse_channel_endpoint(id, address, session_id);
                Ok(())
            }
            Err(ws_error) if is_ws_transport_unavailable(&ws_error) => Err(http_error),
            Err(ws_error) => Err(ws_error),
        }
    }

    fn has_valid_reverse_channel_cache(&self, peer: &str, address: &HostAndPort) -> bool {
        let current_session = self.sessions.current_session_id(peer);
        let mut cache = lock(&self.reverse_channel_endpoints);
        let matches = cache
            .get(peer)
            .is_some_and(|(cached_address, cached_session)| {
                cached_address == address && current_session == Some(*cached_session)
            });
        if !matches {
            cache.remove(peer);
        }
        matches
    }

    fn record_reverse_channel_endpoint(&self, peer: &str, address: HostAndPort, session_id: u64) {
        let current_session = self.sessions.current_session_id(peer);
        if current_session == Some(session_id) {
            lock(&self.reverse_channel_endpoints).insert(peer.to_owned(), (address, session_id));
        }
    }

    fn clear_reverse_channel_endpoint(&self, peer: &str) {
        lock(&self.reverse_channel_endpoints).remove(peer);
    }
}

fn http_address(peer: &SyncRuntimeInfo) -> Option<HostAndPort> {
    let port = u16::try_from(peer.port).ok().filter(|&port| port > 0)?;
    let host = peer
        .connect_host_address
        .as_deref()
        .filter(|host| !host.is_empty())?;
    Some(HostAndPort::new(host, port))
}

fn observed_outbound_ip_for(manager: &SyncManager, peer: &SyncRuntimeInfo) -> Option<String> {
    let host = peer
        .connect_host_address
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())?;
    let port = u16::try_from(peer.port).ok()?;
    manager.observed_outbound_ip(&peer.app_instance_id, host, port)
}

fn match_advertised_host_or_slash32(info: &SyncRuntimeInfo, ip: String) -> HostInfo {
    if let Some(matched) = info
        .host_info_list
        .iter()
        .find(|entry| entry.host_address == ip)
    {
        matched.clone()
    } else {
        HostInfo {
            network_prefix_length: 32,
            host_address: ip,
            last_seen: 0,
        }
    }
}

/// Resolves the numeric [`HostInfo`] used for same-subnet clipboard relay filtering
/// (Kotlin `SyncPasteTaskExecutor.resolveRelayHostInfo`, `#5386`).
///
/// When a peer is connected via a manually-entered hostname:
/// 1. Prefers the observed routable IPv4 socket address from the active connection, if available.
/// 2. Otherwise resolves the hostname under `timeout` and uses the IPv4 only when DNS yields a
///    single unambiguous routable IPv4 (multiple distinct IPv4 answers are treated as ambiguous
///    so relay is never suppressed on a guessed subnet).
/// 3. Falls back to the single freshest advertised numeric IP only when DNS fails or times out
///    (avoiding a guess on multi-homed ambiguity).
async fn resolve_relay_host_info<F, Fut>(
    info: &SyncRuntimeInfo,
    observed_remote_ip: Option<&str>,
    timeout: Duration,
    resolve_hostname: F,
) -> Option<HostInfo>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Vec<String>>,
{
    let active_host = info
        .connect_host_address
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty());
    let active = active_host.and_then(|host| {
        info.connect_network_prefix_length.map(|prefix| HostInfo {
            network_prefix_length: prefix,
            host_address: host.to_owned(),
            last_seen: 0,
        })
    });
    if let Some(ref host_info) = active
        && !host_info.is_hostname()
    {
        return active;
    }
    if let Some(host) = active_host {
        let candidate = HostInfo {
            network_prefix_length: info.connect_network_prefix_length.unwrap_or(32),
            host_address: host.to_owned(),
            last_seen: 0,
        };
        if !candidate.is_hostname() {
            return Some(candidate);
        }
        if let Some(observed_ip) = crate::net::normalize_routable_ipv4(observed_remote_ip) {
            return Some(match_advertised_host_or_slash32(info, observed_ip));
        }
        if let Ok(resolved_ips) =
            tokio::time::timeout(timeout, resolve_hostname(host.to_owned())).await
        {
            match resolved_ips.as_slice() {
                [single_ip] => {
                    return Some(match_advertised_host_or_slash32(info, single_ip.clone()));
                }
                [_, _, ..] => {
                    // Multiple distinct IPv4 records without an observed socket IP: subnet
                    // membership is ambiguous, so preserve the hostname entry and do not
                    // suppress relay.
                    return active;
                }
                [] => {}
            }
        }
    }
    let numeric_hosts: Vec<&HostInfo> = info
        .host_info_list
        .iter()
        .filter(|entry| !entry.host_address.trim().is_empty() && !entry.is_hostname())
        .collect();
    let freshest_last_seen = numeric_hosts.iter().map(|entry| entry.last_seen).max();
    if let Some(max_seen) = freshest_last_seen {
        let freshest: Vec<&HostInfo> = numeric_hosts
            .into_iter()
            .filter(|entry| entry.last_seen == max_seen)
            .collect();
        if freshest.len() == 1 {
            return Some(freshest[0].clone());
        }
    }
    active
}

fn is_eligible_local_target(
    local_id: &str,
    info: &SyncRuntimeInfo,
    version_relation: VersionRelation,
    is_file: bool,
    allowed: Option<&HashSet<String>>,
) -> bool {
    if info.app_instance_id == local_id {
        return false;
    }
    if allowed.is_some_and(|targets| !targets.contains(&info.app_instance_id)) {
        return false;
    }
    if !info.allow_send
        || info.connect_state != sync_state::CONNECTED
        || version_relation != VersionRelation::EqualTo
    {
        return false;
    }
    // Desktop-to-extension file sends are post-first-release work.
    if info.platform.is_extension() && is_file {
        tracing::debug!(
            peer = %info.app_instance_id,
            "Skipping file-type paste sync to browser extension"
        );
        return false;
    }
    true
}

/// Whether a failed HTTP paste send should fall back to an active WebSocket reverse channel.
/// Transport failures and stale-IP identity/key mismatches fall back; explicit receive/send
/// policy refusals do not.
fn should_fallback_to_websocket(http_error: &ClientApiError) -> bool {
    match http_error {
        ClientApiError::ConnectionRefused
        | ClientApiError::RequestTimeout
        | ClientApiError::DecryptFail
        | ClientApiError::UnknownError => true,
        ClientApiError::EncryptFail => false,
        ClientApiError::Failure(fail) => {
            fail.error_code != Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_SEND_BY_APP.code()
                && fail.error_code != Code::SYNC_PASTE_REJECTED_BY_PEER.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_SEND_BY_USER.code()
        }
    }
}

fn is_ws_transport_unavailable(error: &ClientApiError) -> bool {
    matches!(
        error,
        ClientApiError::ConnectionRefused | ClientApiError::RequestTimeout
    )
}

/// Kotlin `SyncPasteTaskExecutor.isNonRetriable`: permanent policy, auth, or peer-identity
/// rejections that must not be retried.
fn is_non_retriable(error: &ClientApiError) -> bool {
    error.error_code().is_some_and(|code| {
        code == Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP.code()
            || code == Code::SYNC_NOT_ALLOW_SEND_BY_APP.code()
            || code == Code::DECRYPT_FAIL.code()
            || code == Code::SYNC_PASTE_REJECTED_BY_PEER.code()
            || code == Code::NOT_MATCH_APP_INSTANCE_ID.code()
    })
}

fn fail(code: Code) -> ClientApiError {
    ClientApiError::with_code(code, code.name())
}

fn storage_error(error: impl std::fmt::Display) -> ClientApiError {
    ClientApiError::with_code(Code::SYNC_PASTE_ERROR, error.to_string())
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
            crate::sync::paste_receive::bind_peer(&mut paste, &peer);
            self.receive_live(paste, relay_seen.iter().map(String::as_str))
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crosspaste_core::paste::{PasteItem, PasteType, create, paste_state};
    use crosspaste_platform::pasteboard::{PasteboardContents, Representation};
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::sync_state;

    use super::*;
    use crate::config::AppConfig;
    use crate::paste::macos_pasteboard_service::recording_pasteboard_service;
    use crate::sync::test_support::Device;

    fn text_paste(peer: &str, id: i64, text: &str) -> PasteData {
        let item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            text.into(),
            None,
        ));
        PasteData {
            id,
            app_instance_id: peer.into(),
            paste_type: PasteType::TEXT.code,
            size: item.size(),
            hash: item.hash().into(),
            paste_appear_item: Some(item),
            paste_state: paste_state::LOADED,
            remote: true,
            ..PasteData::default()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn receive_live_enqueues_valid_text_to_pasteboard_and_skips_duplicates_and_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        desktop.know_as("phone", 13129, Vec::new(), sync_state::CONNECTED, None);
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));

        let (pasteboard, writes) = recording_pasteboard_service(storage);
        pasteboard.start();

        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let (service, _relay) = PasteSyncService::new(
            desktop.id().into(),
            dao,
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &AppConfig::default(),
        );
        let service = service.with_pasteboard(pasteboard.clone());

        // Valid live paste writes to the clipboard with local_only = true.
        let valid = text_paste("phone", 10, "synced text");
        service
            .receive_live(valid.clone(), std::iter::empty())
            .await
            .unwrap();
        for _ in 0..30 {
            if !writes.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            *writes.lock().unwrap(),
            vec![(
                PasteboardContents {
                    representations: vec![Representation::Text("synced text".into())],
                },
                true,
            )]
        );

        // Exact duplicate receipt does not trigger another clipboard write.
        service
            .receive_live(valid, std::iter::empty())
            .await
            .unwrap();
        // Invalid (empty) content is discarded and does not write to the clipboard.
        let invalid = PasteData {
            id: 11,
            app_instance_id: "phone".into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: None,
            remote: true,
            ..PasteData::default()
        };
        service
            .receive_live(invalid, std::iter::empty())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        pasteboard.stop();
        assert_eq!(writes.lock().unwrap().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn local_release_auto_syncs_to_eligible_peers_and_honors_targets_and_retries() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use axum::Router;
        use axum::body::to_bytes;
        use axum::extract::Request;
        use axum::routing::post;

        use crate::net::response::{fail_response, success_response};
        use crate::paste::paste_release_service::PasteReleaseService;
        use crate::paste::plugin::process_plugin::process_plugins;
        use crate::sync::test_support::{LOOPBACK, serve, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let dev_a = Device::new("peer-a");
        let dev_b = Device::new("peer-b");
        desktop.pair(&dev_a);
        desktop.pair(&dev_b);

        // Peer A: fails once with a retriable error, then succeeds and records headers + body.
        let a_attempts = Arc::new(AtomicUsize::new(0));
        let a_received: Arc<Mutex<Vec<(PasteData, String)>>> = Arc::default();
        let peer_a = {
            let attempts = a_attempts.clone();
            let received = a_received.clone();
            dev_a
                .serve_routes(
                    dev_a.sync_manager(),
                    Router::new().route(
                        "/sync/paste",
                        post(move |request: Request| {
                            let attempts = attempts.clone();
                            let received = received.clone();
                            async move {
                                let attempt = attempts.fetch_add(1, Ordering::Relaxed);
                                if attempt == 0 {
                                    return fail_response(Code::SYNC_PASTE_ERROR);
                                }
                                let seen = request
                                    .headers()
                                    .get(RELAY_SEEN_HEADER)
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("")
                                    .to_owned();
                                let body = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                                let paste: PasteData = serde_json::from_slice(&body).unwrap();
                                received.lock().unwrap().push((paste, seen));
                                success_response()
                            }
                        }),
                    ),
                )
                .await
        };

        // Peer B: rejects with a non-retriable code; must be called only once.
        let b_attempts = Arc::new(AtomicUsize::new(0));
        let peer_b = {
            let attempts = b_attempts.clone();
            dev_b
                .serve_routes(
                    dev_b.sync_manager(),
                    Router::new().route(
                        "/sync/paste",
                        post(move || {
                            let attempts = attempts.clone();
                            async move {
                                attempts.fetch_add(1, Ordering::Relaxed);
                                fail_response(Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP)
                            }
                        }),
                    ),
                )
                .await
        };

        // Peer C: disconnected; must never be called.
        let c_attempts = Arc::new(AtomicUsize::new(0));
        let peer_c = {
            let attempts = c_attempts.clone();
            serve(Router::new().route(
                "/sync/paste",
                post(move || {
                    let attempts = attempts.clone();
                    async move {
                        attempts.fetch_add(1, Ordering::Relaxed);
                        success_response()
                    }
                }),
            ))
            .await
        };

        desktop.know(
            &dev_a,
            peer_a.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        desktop.know(
            &dev_b,
            peer_b.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        desktop.know_as(
            "peer-c",
            peer_c.port,
            Vec::new(),
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| {
            manager.get_sync_handler("peer-a").is_some()
                && manager.get_sync_handler("peer-b").is_some()
                && manager.get_sync_handler("peer-c").is_some()
        })
        .await;

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let (service, queue) = PasteSyncService::new(
            desktop.id().into(),
            dao.clone(),
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &AppConfig::default(),
        );
        let service = Arc::new(service.with_retry_base_delay(Duration::from_millis(10)));
        service.attach_sync_manager(&manager);
        let worker = tokio::spawn(service.clone().run_sync_jobs(queue));

        let release = PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage),
        );
        release.attach_paste_sync(&service);

        let loading = PasteData {
            app_instance_id: desktop.id().into(),
            paste_type: PasteType::INVALID.code,
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };
        let id = dao.create_paste_data(&loading, None).unwrap();
        let item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "auto synced".into(),
            None,
        ));
        release
            .release_local_paste_data(id, vec![item], None)
            .unwrap();

        wait_until(|| !a_received.lock().unwrap().is_empty()).await;
        assert_eq!(a_attempts.load(Ordering::Relaxed), 2);
        assert_eq!(b_attempts.load(Ordering::Relaxed), 1);
        assert_eq!(c_attempts.load(Ordering::Relaxed), 0);
        {
            let received = a_received.lock().unwrap();
            assert_eq!(received.len(), 1);
            assert_eq!(received[0].0.id, id);
            assert_eq!(received[0].1, "desktop,peer-a,peer-b");
        }

        // Empty target set (e.g. Universal Clipboard with only Apple peers) skips sync.
        let id_skipped = dao.create_paste_data(&loading, None).unwrap();
        let item_skipped = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "universal only".into(),
            None,
        ));
        release
            .release_local_paste_data(id_skipped, vec![item_skipped], Some(HashSet::new()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(a_received.lock().unwrap().len(), 1);

        worker.abort();
        let _ = worker.await;
        manager.stop();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn receive_live_schedules_source_icon_pull_for_non_file_pastes() {
        use axum::Router;
        use axum::http::header;
        use axum::routing::get;
        use crosspaste_storage::paste::SourceIcon;

        use crate::net::client_api::pull::PullClientApi;
        use crate::sync::test_support::{LOOPBACK, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);

        let phone_manager = phone.sync_manager();
        let peer_server = phone
            .serve_routes(
                phone_manager.clone(),
                Router::new().route(
                    "/pull/icon/Notes",
                    get(|| async {
                        (
                            [(header::CONTENT_TYPE, "application/octet-stream")],
                            "notes-icon-bytes",
                        )
                    }),
                ),
            )
            .await;
        desktop.know(
            &phone,
            peer_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler("phone").is_some()).await;

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let pull_service = Arc::new(PastePullService::new(
            dao.clone(),
            PullClientApi::new(client.clone(), false),
            manager.clone(),
            &AppConfig::default(),
        ));
        let (service, _queue) = PasteSyncService::new(
            desktop.id().into(),
            dao,
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &AppConfig::default(),
        );
        service.attach_paste_pull(&pull_service);

        let mut paste = text_paste("phone", 42, "hello from Notes");
        paste.source = Some("Notes".into());
        service
            .receive_live(paste, std::iter::empty())
            .await
            .unwrap();

        let icon = SourceIcon::new(&storage, "phone", "Notes").unwrap();
        wait_until(|| icon.is_cached().unwrap_or(false)).await;
        assert_eq!(icon.read().unwrap(), b"notes-icon-bytes");

        pull_service.stop_downloads().await;
        manager.stop();
        phone_manager.stop();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn local_release_honors_sync_policy_delivers_file_metadata_and_skips_extension_files() {
        use axum::Router;
        use axum::body::to_bytes;
        use axum::extract::Request;
        use axum::routing::post;
        use crosspaste_core::dto::sync::{EndpointInfo, SyncInfo};
        use crosspaste_core::paste::FileInfoTree;
        use crosspaste_core::platform::Platform;
        use indexmap::IndexMap;

        use crate::net::response::success_response;
        use crate::paste::paste_release_service::PasteReleaseService;
        use crate::paste::plugin::process_plugin::process_plugins;
        use crate::sync::test_support::{LOOPBACK, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let peer = Device::new("peer");
        desktop.pair(&peer);

        let received: Arc<Mutex<Vec<PasteData>>> = Arc::default();
        let peer_manager = peer.sync_manager();
        let peer_server = {
            let received = received.clone();
            peer.serve_routes(
                peer_manager.clone(),
                Router::new().route(
                    "/sync/paste",
                    post(move |request: Request| {
                        let received = received.clone();
                        async move {
                            let body = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                            let paste: PasteData = serde_json::from_slice(&body).unwrap();
                            received.lock().unwrap().push(paste);
                            success_response()
                        }
                    }),
                ),
            )
            .await
        };
        desktop.know(
            &peer,
            peer_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );

        // Pure target-eligibility checks with an explicitly CONNECTED extension peer so the
        // `platform.is_extension() && is_file` rule is exercised directly rather than masked by
        // connection state.
        let mut ext_platform = crate::platform_utils::platform().clone();
        ext_platform.name = Platform::CHROME_EXTENSION.into();
        let mut ext_runtime = SyncRuntimeInfo::from_sync_info(&SyncInfo {
            app_info: crate::app_info_factory::create_app_info("ext".into()),
            endpoint_info: EndpointInfo {
                device_id: "ext-device".into(),
                device_name: "Chrome".into(),
                platform: ext_platform,
                host_info_list: Vec::new(),
                port: 0,
            },
        });
        ext_runtime.connect_state = sync_state::CONNECTED;
        ext_runtime.allow_send = true;
        assert!(is_eligible_local_target(
            desktop.id(),
            &ext_runtime,
            VersionRelation::EqualTo,
            false,
            None,
        ));
        assert!(!is_eligible_local_target(
            desktop.id(),
            &ext_runtime,
            VersionRelation::EqualTo,
            true,
            None,
        ));

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler("peer").is_some()).await;

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let mut config = AppConfig::default();
        config.paste_sync.enable_sync_text = false;
        let (service, queue) = PasteSyncService::new(
            desktop.id().into(),
            dao.clone(),
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &config,
        );
        let service = Arc::new(service.with_retry_base_delay(Duration::from_millis(10)));
        service.attach_sync_manager(&manager);
        let worker = tokio::spawn(service.clone().run_sync_jobs(queue));

        let release = PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage.clone()),
        );
        release.attach_paste_sync(&service);

        let loading = PasteData {
            app_instance_id: desktop.id().into(),
            paste_type: PasteType::INVALID.code,
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };

        // 1. Text sync is disabled in config -> release must not deliver to peer.
        let text_id = dao.create_paste_data(&loading, None).unwrap();
        let text_item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "policy blocked".into(),
            None,
        ));
        release
            .release_local_paste_data(text_id, vec![text_item], None)
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(received.lock().unwrap().is_empty());

        // 2. File paste release delivers file metadata to the regular connected peer.
        let file_dir = dir.path().join("files");
        std::fs::create_dir_all(&file_dir).unwrap();
        std::fs::write(file_dir.join("note.txt"), b"hello").unwrap();
        let file_id = dao.create_paste_data(&loading, None).unwrap();
        let file_item = PasteItem::Files(create::files(
            vec!["application/x-java-file-list".into()],
            Some(file_dir.to_string_lossy().into_owned()),
            vec!["note.txt".into()],
            IndexMap::from([(
                "note.txt".into(),
                FileInfoTree::File {
                    size: 5,
                    hash: "file-hash".into(),
                },
            )]),
            None,
        ));
        release
            .release_local_paste_data(file_id, vec![file_item], None)
            .unwrap();
        wait_until(|| !received.lock().unwrap().is_empty()).await;
        {
            let got = received.lock().unwrap();
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].id, file_id);
            assert_eq!(got[0].paste_type(), PasteType::FILE);
        }

        worker.abort();
        let _ = worker.await;
        manager.stop();
        peer_manager.stop();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn http_to_ws_fallback_caches_endpoint_invalidates_and_skips_policy_refusals() {
        use std::sync::atomic::AtomicUsize;

        use axum::Router;
        use axum::body::to_bytes;
        use axum::extract::Request;
        use axum::routing::post;
        use crosspaste_core::net::ws::{WsEnvelopeHeader, message_type};

        use crate::net::response::{fail_response, success_response};
        use crate::net::ws::{WsClientConnector, ws_routing};
        use crate::sync::test_support::{LOOPBACK, closed_port, serve, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let responder = Device::new("responder");
        let initiator = Device::new("initiator");
        responder.pair(&initiator);

        let responder_dao = Arc::new(SqlPasteDao::new(
            responder.app_info.clone(),
            responder.database.clone(),
            storage.clone(),
        ));
        let responder_ws = WsClientConnector::new(
            responder.app_info.clone(),
            responder.secure_store.clone(),
            Arc::default(),
        );
        let responder_client = Arc::new(PasteClient::new(
            responder.id().into(),
            responder.secure_store.clone(),
        ));
        let cfg = AppConfig {
            enable_encrypt_sync: false,
            ..AppConfig::default()
        };
        let (responder_sync, _queue) = PasteSyncService::new(
            responder.id().into(),
            responder_dao.clone(),
            responder.dao.clone(),
            responder_client,
            responder_ws.sessions().clone(),
            &cfg,
        );
        let responder_sync =
            Arc::new(responder_sync.with_http_send_timeout(Duration::from_millis(250)));

        // Start initiator's real PasteSyncService + WS client connected inbound to responder.
        let init_dir = tempfile::tempdir().unwrap();
        let init_storage = Arc::new(UserDataPathProvider::new(init_dir.path().to_path_buf()));
        let initiator_dao = Arc::new(SqlPasteDao::new(
            initiator.app_info.clone(),
            initiator.database.clone(),
            init_storage,
        ));
        let initiator_ws_sessions = Arc::new(WsSessionManager::default());
        let (initiator_sync, _init_queue) = PasteSyncService::new(
            initiator.id().into(),
            initiator_dao.clone(),
            initiator.dao.clone(),
            Arc::new(PasteClient::new(
                initiator.id().into(),
                initiator.secure_store.clone(),
            )),
            initiator_ws_sessions.clone(),
            &cfg,
        );
        let initiator_ws = WsClientConnector::new(
            initiator.app_info.clone(),
            initiator.secure_store.clone(),
            initiator_ws_sessions.clone(),
        )
        .with_paste_sync(Arc::new(initiator_sync));
        initiator.know(&responder, 0, Vec::new(), sync_state::CONNECTED, None);

        let responder_ws_server = serve(ws_routing(responder_ws.clone())).await;
        initiator_ws.connect_now(
            responder.id(),
            HostAndPort::new(LOOPBACK, responder_ws_server.port),
        );
        wait_until(|| {
            responder_ws.sessions().is_connected(initiator.id())
                && initiator_ws.sessions().is_connected(responder.id())
        })
        .await;

        let create_local = |text: &str| {
            let item = PasteItem::Text(create::text(
                vec!["Unicode String".into()],
                text.into(),
                None,
            ));
            let paste = PasteData {
                app_instance_id: responder.id().into(),
                paste_type: PasteType::TEXT.code,
                size: item.size(),
                hash: item.hash().into(),
                paste_appear_item: Some(item),
                paste_state: paste_state::LOADED,
                remote: false,
                ..PasteData::default()
            };
            responder_dao.create_paste_data(&paste, None).unwrap()
        };

        // 1. HTTP fails with ConnectionRefused -> falls back to WS and caches endpoint.
        let dead_port = closed_port().await;
        responder.know(
            &initiator,
            dead_port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let id1 = create_local("via-reverse-ws-1");
        responder_sync
            .send_local(id1, initiator.id())
            .await
            .unwrap();
        assert_eq!(
            responder_sync.cached_reverse_channel_endpoint(initiator.id()),
            Some(HostAndPort::new(LOOPBACK, dead_port))
        );
        assert_eq!(initiator_dao.get_paste_data_list(10).unwrap().len(), 1);

        // 2. HTTP black-hole / timeout server: first call fails over to WS and caches it;
        //    second call hits cache immediately without touching HTTP again.
        let blackhole_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = blackhole_hits.clone();
        let blackhole_server = serve(Router::new().route(
            "/sync/paste",
            post(move || {
                let hits = hits_clone.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    success_response()
                }
            }),
        ))
        .await;
        responder.know(
            &initiator,
            blackhole_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let id2 = create_local("via-reverse-ws-2");
        responder_sync
            .send_local(id2, initiator.id())
            .await
            .unwrap();
        assert_eq!(blackhole_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            responder_sync.cached_reverse_channel_endpoint(initiator.id()),
            Some(HostAndPort::new(LOOPBACK, blackhole_server.port))
        );

        let id3 = create_local("via-cached-ws-3");
        let start = tokio::time::Instant::now();
        responder_sync
            .send_local(id3, initiator.id())
            .await
            .unwrap();
        assert!(start.elapsed() < Duration::from_millis(200));
        assert_eq!(blackhole_hits.load(Ordering::SeqCst), 1);
        assert_eq!(initiator_dao.get_paste_data_list(10).unwrap().len(), 3);

        // 3. Endpoint changes to a working HTTP server -> bypasses stale cache, succeeds over
        //    HTTP, and clears the cache.
        let http_hits = Arc::new(AtomicUsize::new(0));
        let http_hits_clone = http_hits.clone();
        let ok_http_server = serve(Router::new().route(
            "/sync/paste",
            post(move |request: Request| {
                let hits = http_hits_clone.clone();
                async move {
                    let _ = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                    hits.fetch_add(1, Ordering::SeqCst);
                    success_response()
                }
            }),
        ))
        .await;
        responder.know(
            &initiator,
            ok_http_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let id4 = create_local("via-new-http-4");
        responder_sync
            .send_local(id4, initiator.id())
            .await
            .unwrap();
        assert_eq!(http_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            responder_sync.cached_reverse_channel_endpoint(initiator.id()),
            None
        );

        // 4. Stale-IP identity/key mismatch (NOT_MATCH_APP_INSTANCE_ID & DECRYPT_FAIL) falls back to WS.
        for code in [Code::NOT_MATCH_APP_INSTANCE_ID, Code::DECRYPT_FAIL] {
            let mismatch_server = serve(Router::new().route(
                "/sync/paste",
                post(move || async move { fail_response(code) }),
            ))
            .await;
            responder.know(
                &initiator,
                mismatch_server.port,
                Vec::new(),
                sync_state::CONNECTED,
                Some(LOOPBACK),
            );
            let before = initiator_dao.get_paste_data_list(20).unwrap().len();
            let id = create_local(&format!("stale-ip-fallback-{}", code.name()));
            responder_sync.send_local(id, initiator.id()).await.unwrap();
            assert_eq!(
                initiator_dao.get_paste_data_list(20).unwrap().len(),
                before + 1
            );
        }

        // 5. Explicit policy refusals must NOT fall back to WS.
        for policy_code in [
            Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP,
            Code::SYNC_NOT_ALLOW_SEND_BY_APP,
            Code::SYNC_PASTE_REJECTED_BY_PEER,
        ] {
            let policy_server = serve(Router::new().route(
                "/sync/paste",
                post(move || async move { fail_response(policy_code) }),
            ))
            .await;
            responder.know(
                &initiator,
                policy_server.port,
                Vec::new(),
                sync_state::CONNECTED,
                Some(LOOPBACK),
            );
            let before = initiator_dao.get_paste_data_list(20).unwrap().len();
            let id = create_local(&format!("policy-refused-{}", policy_code.name()));
            let err = responder_sync
                .send_local(id, initiator.id())
                .await
                .unwrap_err();
            assert_eq!(err.error_code(), Some(policy_code.code()));
            assert_eq!(initiator_dao.get_paste_data_list(20).unwrap().len(), before);
        }

        // 6. Temporary WS errors ("Paste ingestion failed" & "No sync handler") remain retriable
        //    on both the HTTP->WS fallback path and the cached reverse-channel path.
        initiator_ws.sessions().stop().await;
        wait_until(|| !responder_ws.sessions().is_connected(initiator.id())).await;
        // Cache must invalidate once WS drops.
        assert!(!responder_sync.has_valid_reverse_channel_cache(
            initiator.id(),
            &HostAndPort::new(LOOPBACK, dead_port),
        ));

        // Connect a scripted authenticated WS client that answers with temporary errors then ACK.
        let raw_client = WsClientConnector::new(
            initiator.app_info.clone(),
            initiator.secure_store.clone(),
            Arc::default(),
        );
        let (mut ws_socket, _) = tokio_tungstenite::connect_async(format!(
            "ws://{LOOPBACK}:{}/ws/sync?appInstanceId={}&targetAppInstanceId={}&authVersion=1",
            responder_ws_server.port,
            initiator.id(),
            responder.id(),
        ))
        .await
        .unwrap();
        let processor = initiator
            .secure_store
            .get_message_processor(responder.id())
            .unwrap();
        let (session_id, _caps) = {
            use crosspaste_core::net::ws::{WsAuthChallenge, WsAuthProof, capability};
            use crosspaste_crypto::pairing::CanonicalWriter;
            use futures_util::{SinkExt, StreamExt};
            use tokio_tungstenite::tungstenite::Message as TMsg;

            let Some(Ok(TMsg::Text(hdr_json))) = ws_socket.next().await else {
                panic!("expected challenge header");
            };
            let _hdr: WsEnvelopeHeader = serde_json::from_str(&hdr_json).unwrap();
            let Some(Ok(TMsg::Binary(body))) = ws_socket.next().await else {
                panic!("expected challenge body");
            };
            let challenge: WsAuthChallenge = serde_json::from_slice(&body).unwrap();
            let client_input = CanonicalWriter::new("crosspaste-ws-handshake-v1")
                .string(1, "client-proof")
                .string(2, initiator.id())
                .string(3, responder.id())
                .string(4, &challenge.session_id)
                .bytes(5, &challenge.nonce)
                .build();
            let proof = WsAuthProof {
                authentication_code: processor.authentication_code(&client_input).to_vec(),
                pairing_version: Some(3),
                capabilities: vec![
                    capability::PASTE_PUSH_ACK.into(),
                    capability::HEARTBEAT_ACK.into(),
                ],
            };
            let mut proof_hdr = WsEnvelopeHeader::new(message_type::AUTH_PROOF);
            proof_hdr.has_payload = true;
            ws_socket
                .send(TMsg::Text(
                    serde_json::to_string(&proof_hdr).unwrap().into(),
                ))
                .await
                .unwrap();
            ws_socket
                .send(TMsg::Binary(serde_json::to_vec(&proof).unwrap().into()))
                .await
                .unwrap();
            // Read AUTH_ACK (2 frames)
            let _ = ws_socket.next().await.unwrap().unwrap();
            let _ = ws_socket.next().await.unwrap().unwrap();
            (challenge.session_id, challenge.capabilities)
        };
        wait_until(|| responder_ws.sessions().is_connected(initiator.id())).await;

        let script_initiator_id = initiator.id().to_owned();
        let script_responder_id = responder.id().to_owned();
        let script = tokio::spawn(async move {
            use crosspaste_crypto::pairing::CanonicalWriter;
            use futures_util::{SinkExt, StreamExt};
            use tokio_tungstenite::tungstenite::Message as TMsg;

            let replies: &[(&str, &[u8])] = &[
                // Fallback path: temporary ingestion error -> retriable
                (message_type::ERROR, b"Paste ingestion failed"),
                // Fallback path: fresh pairing -> retriable
                (message_type::ERROR, b"No sync handler"),
                // Fallback path: succeeds and caches reverse-channel endpoint
                (message_type::PASTE_PUSH_ACK, b""),
                // Cached path: temporary ingestion error -> retriable (must NOT stall on HTTP)
                (message_type::ERROR, b"Paste ingestion failed"),
                // Cached path: terminal policy rejection -> non-retriable
                (message_type::ERROR, b"Paste rejected"),
            ];
            for (idx, (kind, body)) in replies.iter().enumerate() {
                let send_seq = idx as i64;
                let Some(Ok(TMsg::Text(hdr_json))) = ws_socket.next().await else {
                    panic!("expected paste push header");
                };
                let hdr: WsEnvelopeHeader = serde_json::from_str(&hdr_json).unwrap();
                let Some(Ok(TMsg::Binary(_))) = ws_socket.next().await else {
                    panic!("expected paste push body");
                };
                let mut reply = WsEnvelopeHeader::new(*kind);
                reply.has_payload = !body.is_empty();
                reply.request_id = hdr.request_id;
                reply.auth_session_id = Some(session_id.clone());
                reply.auth_sequence = Some(send_seq);
                let sig_data = CanonicalWriter::new("crosspaste-ws-envelope-v1")
                    .string(1, &session_id)
                    .long(2, send_seq)
                    .string(3, &script_initiator_id)
                    .string(4, &script_responder_id)
                    .string(5, &reply.kind)
                    .int(6, 0)
                    .string(7, reply.request_id.as_deref().unwrap_or_default())
                    .bytes(8, body)
                    .build();
                reply.authentication_code = Some(processor.authentication_code(&sig_data).to_vec());
                ws_socket
                    .send(TMsg::Text(serde_json::to_string(&reply).unwrap().into()))
                    .await
                    .unwrap();
                if reply.has_payload {
                    ws_socket
                        .send(TMsg::Binary((*body).to_vec().into()))
                        .await
                        .unwrap();
                }
            }
            drop(raw_client);
        });

        responder.know(
            &initiator,
            dead_port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let id_retry = create_local("temporary-ws-errors");
        // 1st attempt: "Paste ingestion failed" -> SYNC_PASTE_ERROR (retriable!)
        let err1 = responder_sync
            .send_local(id_retry, initiator.id())
            .await
            .unwrap_err();
        assert_eq!(err1.error_code(), Some(Code::SYNC_PASTE_ERROR.code()));
        assert!(!is_non_retriable(&err1));

        // 2nd attempt: "No sync handler" -> SYNC_PASTE_ERROR (retriable!)
        let err2 = responder_sync
            .send_local(id_retry, initiator.id())
            .await
            .unwrap_err();
        assert_eq!(err2.error_code(), Some(Code::SYNC_PASTE_ERROR.code()));
        assert!(!is_non_retriable(&err2));

        // 3rd attempt: ACK -> succeeds & populates reverse-channel cache.
        responder_sync
            .send_local(id_retry, initiator.id())
            .await
            .unwrap();
        assert_eq!(
            responder_sync.cached_reverse_channel_endpoint(initiator.id()),
            Some(HostAndPort::new(LOOPBACK, dead_port))
        );

        // 4th attempt (on cached path): "Paste ingestion failed" -> still retriable!
        let err4 = responder_sync
            .send_local(id_retry, initiator.id())
            .await
            .unwrap_err();
        assert_eq!(err4.error_code(), Some(Code::SYNC_PASTE_ERROR.code()));
        assert!(!is_non_retriable(&err4));

        // 5th attempt (on cached path): explicit rejection -> non-retriable!
        let err5 = responder_sync
            .send_local(id_retry, initiator.id())
            .await
            .unwrap_err();
        assert_eq!(
            err5.error_code(),
            Some(Code::SYNC_PASTE_REJECTED_BY_PEER.code())
        );
        assert!(is_non_retriable(&err5));

        script.await.unwrap();

        // 7. When a paste exceeds the peer's WS payload limit on a cached reverse-channel
        //    endpoint (e.g. non-chunked peer), the cache is invalidated and delivery falls back
        //    to HTTP cleanly.
        let non_chunked_ws_hits = Arc::new(AtomicUsize::new(0));
        let non_chunked_http_hits = non_chunked_ws_hits.clone();
        let big_http_server = serve(Router::new().route(
            "/sync/paste",
            post(move |request: Request| {
                let hits = non_chunked_http_hits.clone();
                async move {
                    let _ = to_bytes(request.into_body(), 4 * 1024 * 1024)
                        .await
                        .unwrap();
                    hits.fetch_add(1, Ordering::SeqCst);
                    success_response()
                }
            }),
        ))
        .await;
        let (mut legacy_ws, _) = tokio_tungstenite::connect_async(format!(
            "ws://{LOOPBACK}:{}/ws/sync?appInstanceId={}&targetAppInstanceId={}&authVersion=1",
            responder_ws_server.port,
            initiator.id(),
            responder.id(),
        ))
        .await
        .unwrap();
        let processor = initiator
            .secure_store
            .get_message_processor(responder.id())
            .unwrap();
        {
            use crosspaste_core::net::ws::{WsAuthChallenge, WsAuthProof};
            use crosspaste_crypto::pairing::CanonicalWriter;
            use futures_util::{SinkExt, StreamExt};
            use tokio_tungstenite::tungstenite::Message as TMsg;

            let _ = legacy_ws.next().await.unwrap().unwrap();
            let Some(Ok(TMsg::Binary(body))) = legacy_ws.next().await else {
                panic!("expected challenge body");
            };
            let challenge: WsAuthChallenge = serde_json::from_slice(&body).unwrap();
            let client_input = CanonicalWriter::new("crosspaste-ws-handshake-v1")
                .string(1, "client-proof")
                .string(2, initiator.id())
                .string(3, responder.id())
                .string(4, &challenge.session_id)
                .bytes(5, &challenge.nonce)
                .build();
            // pairing_version: None -> non-chunked SingleFrame mode (limit ~1 MiB).
            let proof = WsAuthProof {
                authentication_code: processor.authentication_code(&client_input).to_vec(),
                pairing_version: None,
                capabilities: Vec::new(),
            };
            let mut legacy_hdr = WsEnvelopeHeader::new(message_type::AUTH_PROOF);
            legacy_hdr.has_payload = true;
            legacy_ws
                .send(TMsg::Text(
                    serde_json::to_string(&legacy_hdr).unwrap().into(),
                ))
                .await
                .unwrap();
            legacy_ws
                .send(TMsg::Binary(serde_json::to_vec(&proof).unwrap().into()))
                .await
                .unwrap();
            let _ = legacy_ws.next().await.unwrap().unwrap();
            let _ = legacy_ws.next().await.unwrap().unwrap();
        }
        wait_until(|| responder_ws.sessions().is_connected(initiator.id())).await;
        let session_id_now = responder_ws
            .sessions()
            .current_session_id(initiator.id())
            .unwrap();
        let big_http_addr = HostAndPort::new(LOOPBACK, big_http_server.port);
        responder.know(
            &initiator,
            big_http_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        responder_sync.record_reverse_channel_endpoint(
            initiator.id(),
            big_http_addr.clone(),
            session_id_now,
        );
        assert_eq!(
            responder_sync.cached_reverse_channel_endpoint(initiator.id()),
            Some(big_http_addr)
        );
        // Oversized paste (> 1 MiB SingleFrame WS limit) must invalidate cache and succeed via HTTP.
        let big_id = create_local(&"x".repeat(1_200_000));
        responder_sync
            .send_local(big_id, initiator.id())
            .await
            .unwrap();
        assert_eq!(non_chunked_ws_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            responder_sync.cached_reverse_channel_endpoint(initiator.id()),
            None
        );

        drop(legacy_ws);
        responder_ws.sessions().stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reverse_channel_loopback_integration_delivers_and_acks_against_closed_http_port() {
        use crate::net::ws::{WsClientConnector, ws_routing};
        use crate::sync::test_support::{Callback, LOOPBACK, closed_port, host, serve, wait_until};

        // End-to-end loopback test with real PasteClient against a closed HTTP port + real
        // authenticated WebSocket pair + SyncResolver + PasteSyncService on both sides.
        let responder = Device::new("responder");
        let initiator = Device::new("initiator");
        responder.pair(&initiator);

        let cfg = AppConfig {
            enable_encrypt_sync: true,
            ..AppConfig::default()
        };

        let responder_dir = tempfile::tempdir().unwrap();
        let responder_dao = Arc::new(SqlPasteDao::new(
            responder.app_info.clone(),
            responder.database.clone(),
            Arc::new(UserDataPathProvider::new(
                responder_dir.path().to_path_buf(),
            )),
        ));
        let responder_ws = WsClientConnector::new(
            responder.app_info.clone(),
            responder.secure_store.clone(),
            Arc::default(),
        );
        let (responder_sync, _r_queue) = PasteSyncService::new(
            responder.id().into(),
            responder_dao.clone(),
            responder.dao.clone(),
            Arc::new(PasteClient::new(
                responder.id().into(),
                responder.secure_store.clone(),
            )),
            responder_ws.sessions().clone(),
            &cfg,
        );
        let responder_sync = Arc::new(responder_sync);

        let initiator_dir = tempfile::tempdir().unwrap();
        let initiator_dao = Arc::new(SqlPasteDao::new(
            initiator.app_info.clone(),
            initiator.database.clone(),
            Arc::new(UserDataPathProvider::new(
                initiator_dir.path().to_path_buf(),
            )),
        ));
        let initiator_ws_sessions = Arc::new(WsSessionManager::default());
        let (initiator_sync, _i_queue) = PasteSyncService::new(
            initiator.id().into(),
            initiator_dao.clone(),
            initiator.dao.clone(),
            Arc::new(PasteClient::new(
                initiator.id().into(),
                initiator.secure_store.clone(),
            )),
            initiator_ws_sessions.clone(),
            &cfg,
        );
        let initiator_ws = WsClientConnector::new(
            initiator.app_info.clone(),
            initiator.secure_store.clone(),
            initiator_ws_sessions,
        )
        .with_paste_sync(Arc::new(initiator_sync));
        initiator.know(&responder, 0, Vec::new(), sync_state::CONNECTED, None);

        // Responder serves real WS routing; initiator has NO HTTP server (closed port).
        let responder_server = serve(ws_routing(responder_ws.clone())).await;
        let closed_http_port = closed_port().await;

        initiator_ws.connect_now(
            responder.id(),
            HostAndPort::new(LOOPBACK, responder_server.port),
        );
        wait_until(|| {
            responder_ws.sessions().is_connected(initiator.id())
                && initiator_ws.sessions().is_connected(responder.id())
        })
        .await;

        // 1. SyncResolver on responder tries outbound discovery against closed port, then falls
        //    back to the live authenticated inbound WS and marks initiator CONNECTED.
        responder.know(
            &initiator,
            closed_http_port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );
        let resolver = responder.resolver_with_websocket(responder_ws.clone());
        let cb = Callback::new();
        resolver
            .emit_event(crate::sync::sync_event::SyncEvent::Resolve {
                sync_runtime_info: responder.stored(initiator.id()),
                callback: cb.manual(),
            })
            .await;
        assert_eq!(
            responder.stored(initiator.id()).connect_state,
            sync_state::CONNECTED
        );
        assert_eq!(cb.version_relation(), VersionRelation::EqualTo);

        // 2. Responder pushes a local encrypted paste via PasteSyncService -> HTTP to closed
        //    port fails -> falls back to authenticated WS reverse channel -> initiator receives,
        //    decrypts, stores in SQLite, and returns PASTE_PUSH_ACK.
        let item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "reverse-channel-loopback-payload".into(),
            None,
        ));
        let paste = PasteData {
            app_instance_id: responder.id().into(),
            paste_type: PasteType::TEXT.code,
            size: item.size(),
            hash: item.hash().into(),
            paste_appear_item: Some(item),
            paste_state: paste_state::LOADED,
            remote: false,
            ..PasteData::default()
        };
        let local_id = responder_dao.create_paste_data(&paste, None).unwrap();
        responder_sync
            .send_local(local_id, initiator.id())
            .await
            .unwrap();

        let stored = initiator_dao.get_paste_data_list(10).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].hash, paste.hash);
        assert_eq!(
            responder_sync.cached_reverse_channel_endpoint(initiator.id()),
            Some(HostAndPort::new(LOOPBACK, closed_http_port))
        );

        initiator_ws.sessions().stop().await;
        responder_ws.sessions().stop().await;
    }

    #[tokio::test]
    async fn resolve_relay_host_info_handles_hostnames_prefixes_and_timeouts() {
        let mut peer = SyncRuntimeInfo {
            app_instance_id: "peer-1".into(),
            device_id: "dev-1".into(),
            device_name: "Peer".into(),
            platform: crate::platform_utils::platform().clone(),
            port: 13129,
            connect_host_address: Some("nas.local".into()),
            connect_network_prefix_length: Some(32),
            host_info_list: vec![
                HostInfo {
                    network_prefix_length: 32,
                    host_address: "nas.local".into(),
                    last_seen: 100,
                },
                HostInfo {
                    network_prefix_length: 24,
                    host_address: "192.168.1.20".into(),
                    last_seen: 90,
                },
                HostInfo {
                    network_prefix_length: 16,
                    host_address: "10.0.1.20".into(),
                    last_seen: 90,
                },
            ],
            connect_state: sync_state::CONNECTED,
            allow_send: true,
            allow_receive: true,
            note_name: None,
            app_version: "3.0.0".into(),
            user_name: "peer".into(),
            create_time: 0,
            modify_time: 0,
        };

        // 1. Observed connection IP wins over DNS and adopts the matching advertised prefix.
        let observed = resolve_relay_host_info(
            &peer,
            Some("10.0.1.20"),
            Duration::from_millis(250),
            |_| async { panic!("DNS must not run when observed connection IP is available") },
        )
        .await
        .unwrap();
        assert_eq!(observed.host_address, "10.0.1.20");
        assert_eq!(observed.network_prefix_length, 16);
        assert!(observed.filter("10.0.2.99"));
        assert!(!observed.filter("192.168.1.99"));

        // 2. Single unambiguous resolved IPv4 matches an advertised interface entry and adopts its /24 prefix.
        let resolved =
            resolve_relay_host_info(&peer, None, Duration::from_millis(250), |_| async {
                vec!["192.168.1.20".into()]
            })
            .await
            .unwrap();
        assert_eq!(resolved.host_address, "192.168.1.20");
        assert_eq!(resolved.network_prefix_length, 24);
        assert!(resolved.filter("192.168.1.99"));
        assert!(!resolved.filter("10.0.1.99"));

        // 3. Multiple distinct DNS IPv4 records without an observed IP are treated as ambiguous
        //    so relay to the first record's subnet is not suppressed (even if one advertised entry
        //    has a fresher last_seen).
        let mut fresher_peer = peer.clone();
        fresher_peer.host_info_list[1].last_seen = 95;
        let ambiguous_dns =
            resolve_relay_host_info(&fresher_peer, None, Duration::from_millis(250), |_| async {
                vec!["192.168.1.20".into(), "10.0.1.20".into()]
            })
            .await
            .unwrap();
        assert_eq!(ambiguous_dns.host_address, "nas.local");
        assert!(!ambiguous_dns.filter("192.168.1.99"));
        assert!(!ambiguous_dns.filter("10.0.1.99"));

        // 4. DNS timeout on a multi-homed peer (two freshest numeric IPs tied at last_seen=90)
        //    must NOT guess one interface; falls back to the hostname entry so relay isn't wrongly suppressed.
        let timed_out =
            resolve_relay_host_info(&peer, None, Duration::from_millis(20), |_| async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                vec!["192.168.1.20".into()]
            })
            .await
            .unwrap();
        assert_eq!(timed_out.host_address, "nas.local");
        assert!(!timed_out.filter("192.168.1.99"));

        // 5. DNS failure with a single unambiguous freshest numeric IP falls back to it.
        peer.host_info_list[1].last_seen = 95;
        let single_fallback =
            resolve_relay_host_info(&peer, None, Duration::from_millis(250), |_| async {
                Vec::new()
            })
            .await
            .unwrap();
        assert_eq!(single_fallback.host_address, "192.168.1.20");
        assert_eq!(single_fallback.network_prefix_length, 24);
    }
}
