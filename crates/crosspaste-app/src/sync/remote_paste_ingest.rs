//! Consolidated remote paste ingestion pipeline ([`RemotePasteIngest`]) and authenticated
//! transport origin ([`RemoteOrigin`]).
//!
//! Unifies all five remote ingress paths through one boundary:
//! 1. HTTP `POST /sync/paste` (live non-file, pull-mode live file notification, push-mode prepare)
//! 2. WebSocket `PASTE_PUSH` (live non-file & live file notification)
//! 3. Catch-up batch pull (`PastePullTrigger` -> `PastePullService::pull_device`)
//! 4. Pulled-file finalization (`FilePullService` / `PastePullService`)
//! 5. Pushed-file finalization (`PushSessionManager`)
//!
//! Enforces canonical authenticated identity binding, persisted `allowReceive` filtering,
//! durable ACK commit ordering (`#4936`), OpenGraph / source-icon scheduling, conflated
//! remote clipboard writeback, and `enableClipboardRelay` relay triggering in one place.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::push::PushPrepareResponse;
use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::native_formats::sanitize_native_formats_in_paste_with_non_file_limit;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::{CloudPasteReceipt, InTransactionGuardReject, SqlPasteDao};
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo};
use tokio::sync::OwnedMutexGuard;

use crate::concurrency::lock;
use crate::config::{AppConfig, ConfigManager};
use crate::ports::{OpenGraphSink, RemotePasteSink};
use crate::striped_mutex::StripedMutex;

use super::files_index::validate_file_transfer_metadata;
use super::paste_receive::{
    PasteDisposition, bind_peer_identity, classify, non_file_limit_bytes, store_live_discard,
    store_live_with_account, strip_unsyncable_file_companions,
};
use super::paste_sync_queue::{PasteSyncQueue, RelayPasteGuard};
use super::paste_sync_service::policy::{
    RecentReceipts, compute_receipt, evaluate_duplicate_receive_peer,
    sanitize_relay_seen as sanitize_seen_with_limit,
};
use super::push_session_manager::PushSessionManager;
use super::source_icon_pull::{IconEndpoint, SourceIconPull};
use super::sync_manager::SyncManager;

/// Maximum peer IDs preserved in an incoming `X-CrossPaste-Relay-Seen` list.
pub const MAX_RELAY_SEEN_IDS: usize = 256;

/// Identifies the authenticated remote transport origin of an incoming clipboard item.
///
/// Unifies LAN deliveries (`Self::Lan`) and CrossPaste Cloud deliveries (`Self::Cloud`) so
/// [`RemotePasteIngest`] enforces transport-specific receive policy, local delete-tombstone
/// interception, cross-channel deduplication, and relay rules through one centralized boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteOrigin {
    Lan {
        /// Transport-authenticated peer `appInstanceId` (never trusting wire `PasteData.app_instance_id`).
        app_instance_id: String,
        /// Optional peer [`HostInfo`] carried into cross-subnet relay filtering (`None` falls back
        /// to runtime peer host resolution; Chrome extensions bypass subnet filtering regardless).
        connect_host_info: Option<HostInfo>,
    },
    Cloud {
        /// Origin device's `appInstanceId` (falling back to cloud `originDeviceId` when absent).
        app_instance_id: String,
        /// Signed-in cloud account ID from which the item was pulled.
        account_id: String,
        /// Canonical cloud item ID (`pasteUuid`).
        cloud_item_id: String,
        /// Monotonic account-scoped sequence number.
        seq: i64,
        /// `true` for reconnect/history catch-up batches; `false` for live single-item pushes.
        history_pull: bool,
    },
}

impl RemoteOrigin {
    pub fn lan(app_instance_id: impl Into<String>, connect_host_info: Option<HostInfo>) -> Self {
        Self::Lan {
            app_instance_id: app_instance_id.into(),
            connect_host_info,
        }
    }

    /// Constructs a [`Self::Lan`] origin from a live or stored [`SyncRuntimeInfo`], capturing
    /// its active `connect_host_address` and prefix length when present.
    pub fn from_runtime_info(info: &SyncRuntimeInfo) -> Self {
        let connect_host_info = info
            .connect_host_address
            .as_deref()
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .map(|host| HostInfo {
                network_prefix_length: info.connect_network_prefix_length.unwrap_or(32),
                host_address: host.to_owned(),
                last_seen: 0,
            });
        Self::Lan {
            app_instance_id: info.app_instance_id.clone(),
            connect_host_info,
        }
    }

    /// Resolves a [`Self::Lan`] origin for authenticated `peer`, attaching `connect_host_info`
    /// from its live [`SyncManager`] handler when available.
    pub fn from_peer_and_sync_manager(peer: &str, sync_manager: Option<&SyncManager>) -> Self {
        if let Some(handler) = sync_manager.and_then(|manager| manager.get_sync_handler(peer)) {
            let info = handler.current_sync_runtime_info();
            if info.app_instance_id == peer {
                return Self::from_runtime_info(&info);
            }
        }
        Self::lan(peer.to_owned(), None)
    }

    pub fn app_instance_id(&self) -> &str {
        match self {
            Self::Lan {
                app_instance_id, ..
            }
            | Self::Cloud {
                app_instance_id, ..
            } => app_instance_id,
        }
    }

    pub fn connect_host_info(&self) -> Option<&HostInfo> {
        match self {
            Self::Lan {
                connect_host_info, ..
            } => connect_host_info.as_ref(),
            Self::Cloud { .. } => None,
        }
    }
}

/// Outcome of ingesting a cloud-delivered non-file clipboard item via
/// [`RemotePasteIngest::ingest_cloud_non_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudIngestOutcome {
    Ingested { local_id: Option<i64> },
    DiscardedByPolicy,
    Suppressed(RemoteSuppressReason),
    Failed(String),
}

/// Reason why [`RemoteIngestGuard`] suppressed an incoming remote item as an acknowledged no-op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteSuppressReason {
    /// Matched a local delete tombstone, preventing resurrection.
    Tombstoned,
    /// Matched an already-`LOADED` local item with the same cross-channel identity.
    DuplicatePasteUuid,
}

/// Pre-ingest / pre-finalize decision produced by [`RemoteIngestGuard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteIngestDecision {
    /// Proceed with normal persistence or file finalization.
    Allow,
    /// Suppress persistence and system-clipboard writes as an acknowledged no-op while settling
    /// the peer receipt cursor so reconnect catch-up does not re-pull the suppressed item.
    Suppress(RemoteSuppressReason),
}

/// Extension seam evaluated by [`RemotePasteIngest`] before persisting a remote paste or
/// finalizing a `LOADING` file paste to `LOADED`.
///
/// Phase 0 ships [`NoOpRemoteIngestGuard`]; Phase 2 plugs in local delete-tombstone
/// interception and cross-channel deduplication without changing transport callers.
pub trait RemoteIngestGuard: Send + Sync {
    /// Returns the currently signed-in cloud account ID when active, allowing SQLite write
    /// transactions to atomically check `CloudTombstoneEntity` and `LOADED` `pasteUuid`
    /// deduplication without a TOCTOU window.
    fn active_account_id(&self) -> Option<String> {
        None
    }

    fn check_before_ingest(
        &self,
        _paste: &PasteData,
        _origin: &RemoteOrigin,
    ) -> RemoteIngestDecision {
        RemoteIngestDecision::Allow
    }

    fn check_before_file_finalize(
        &self,
        _local_paste_id: i64,
        _origin: &RemoteOrigin,
    ) -> RemoteIngestDecision {
        RemoteIngestDecision::Allow
    }
    /// Invoked after an unfinished LAN `LOADING` file receive fails, expires, or is discarded
    /// on startup recovery so any staged `CloudPendingFallbackEntity` can seamlessly take over
    /// via R2 cloud blob download. MUST NOT be called when a receive was suppressed by tombstone
    /// or duplicate `LOADED` `pasteUuid`.
    fn on_lan_file_receive_failed(&self, _local_paste_id: i64, _paste_uuid: Option<&str>) {}

    /// Invoked right before an accepted cloud non-file item is written to the system clipboard
    /// so slower in-flight R2 blob downloads from older `seq` values cannot overwrite it.
    fn on_cloud_clipboard_write(&self, _origin: &RemoteOrigin) {}
}

/// Default Phase 0 guard that allows every incoming remote item.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoOpRemoteIngestGuard;

impl RemoteIngestGuard for NoOpRemoteIngestGuard {}

/// Binds an incoming [`PasteData`] to its transport-authenticated [`RemoteOrigin`] identity and
/// marks `remote = true` without touching native clipboard formats (each ingress path sanitizes
/// native formats once with its own budget on the appropriate thread).
pub fn bind_authenticated_remote_identity(paste: &mut PasteData, origin: &RemoteOrigin) {
    bind_peer_identity(paste, origin.app_instance_id());
}

/// Normalizes and bounds incoming relay-seen peer IDs.
pub fn sanitize_relay_seen<'a>(seen: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    sanitize_seen_with_limit(seen, MAX_RELAY_SEEN_IDS)
}

/// Result of pre-admitting a live pull-mode file notification before claiming download slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveFileAdmission {
    /// Metadata is valid and admitted; caller should claim the pending receive and start download.
    Ready,
    /// Content was intentionally discarded or suppressed and its receipt was durably settled.
    Settled,
}

/// Result of preparing a chunked HTTP file push session through [`RemotePasteIngest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteFilePushPrepare {
    Prepared(PushPrepareResponse),
    Suppressed(RemoteSuppressReason),
}

/// Options controlling post-commit side effects once a pulled file paste has durably committed
/// as `LOADED`.
#[derive(Clone)]
pub struct PulledFileLandingOptions {
    /// Optional resolved HTTP endpoint for pulling a missing source application icon.
    pub icon_endpoint: Option<IconEndpoint>,
    /// Whether the landed file paste should be written to the local OS clipboard.
    pub write_to_pasteboard: bool,
    /// `Some(seen)` for live pull-mode deliveries that may trigger `enableClipboardRelay`;
    /// `None` for catch-up history pull batches (which never relay).
    pub relay_seen: Option<BTreeSet<String>>,
}

/// Consolidated remote paste ingestion coordinator shared across HTTP `/sync/paste`, WS
/// `PASTE_PUSH`, catch-up batch pulls, pulled-file finalization, and pushed-file finalization.
pub struct RemotePasteIngest {
    dao: Arc<SqlPasteDao>,
    peers: Arc<SqlSyncRuntimeInfoDao>,
    max_non_file_bytes: i64,
    enable_relay: bool,
    enable_auto_pull_write_clipboard: bool,
    config_manager: Option<Arc<ConfigManager>>,
    sync_manager: Option<Arc<SyncManager>>,
    sync_queue: Option<Arc<PasteSyncQueue>>,
    pasteboard: Option<Arc<dyn RemotePasteSink>>,
    icon_pull: Option<Arc<SourceIconPull>>,
    open_graph: Option<Arc<dyn OpenGraphSink>>,
    receive_locks: Arc<StripedMutex>,
    recent: Arc<Mutex<RecentReceipts>>,
    guard: Arc<dyn RemoteIngestGuard>,
}

impl RemotePasteIngest {
    pub fn new(
        dao: Arc<SqlPasteDao>,
        peers: Arc<SqlSyncRuntimeInfoDao>,
        config: &AppConfig,
    ) -> Self {
        Self {
            dao,
            peers,
            max_non_file_bytes: non_file_limit_bytes(config.sync.max_non_file_paste_size_mib),
            enable_relay: config.sync.enable_clipboard_relay,
            enable_auto_pull_write_clipboard: config.sync.enable_auto_pull_write_clipboard,
            config_manager: None,
            sync_manager: None,
            sync_queue: None,
            pasteboard: None,
            icon_pull: None,
            open_graph: None,
            receive_locks: Arc::default(),
            recent: Arc::default(),
            guard: Arc::new(NoOpRemoteIngestGuard),
        }
    }

    /// Lightweight constructor for isolated tests or storage-only routing setups without full
    /// sync configuration.
    pub fn minimal(
        dao: Arc<SqlPasteDao>,
        peers: Arc<SqlSyncRuntimeInfoDao>,
        max_non_file_bytes: i64,
    ) -> Self {
        Self {
            dao,
            peers,
            max_non_file_bytes,
            enable_relay: false,
            enable_auto_pull_write_clipboard: false,
            config_manager: None,
            sync_manager: None,
            sync_queue: None,
            pasteboard: None,
            icon_pull: None,
            open_graph: None,
            receive_locks: Arc::default(),
            recent: Arc::default(),
            guard: Arc::new(NoOpRemoteIngestGuard),
        }
    }

    pub fn with_max_non_file_bytes(mut self, max_non_file_bytes: i64) -> Self {
        self.max_non_file_bytes = max_non_file_bytes;
        self
    }

    pub fn with_config_manager(mut self, manager: Arc<ConfigManager>) -> Self {
        self.config_manager = Some(manager);
        self
    }

    pub fn with_sync_manager(mut self, manager: Arc<SyncManager>) -> Self {
        self.sync_manager = Some(manager);
        self
    }

    pub fn with_sync_queue(mut self, sync_queue: Arc<PasteSyncQueue>) -> Self {
        self.sync_queue = Some(sync_queue);
        self
    }

    pub fn with_pasteboard<S: RemotePasteSink + 'static>(mut self, pasteboard: Arc<S>) -> Self {
        self.pasteboard = Some(pasteboard);
        self
    }

    pub fn with_pasteboard_dyn(mut self, pasteboard: Arc<dyn RemotePasteSink>) -> Self {
        self.pasteboard = Some(pasteboard);
        self
    }

    pub fn with_icon_pull(mut self, icon_pull: Arc<SourceIconPull>) -> Self {
        self.icon_pull = Some(icon_pull);
        self
    }

    pub fn with_open_graph<S: OpenGraphSink + 'static>(mut self, open_graph: Arc<S>) -> Self {
        self.open_graph = Some(open_graph);
        self
    }

    pub fn with_open_graph_dyn(mut self, open_graph: Arc<dyn OpenGraphSink>) -> Self {
        self.open_graph = Some(open_graph);
        self
    }

    pub fn with_guard(mut self, guard: Arc<dyn RemoteIngestGuard>) -> Self {
        self.guard = guard;
        self
    }

    pub fn live_max_non_file_bytes(&self) -> i64 {
        self.config_manager
            .as_ref()
            .map_or(self.max_non_file_bytes, |m| {
                non_file_limit_bytes(m.current().sync.max_non_file_paste_size_mib)
            })
    }

    pub fn live_enable_relay(&self) -> bool {
        self.config_manager.as_ref().map_or(self.enable_relay, |m| {
            m.current().sync.enable_clipboard_relay
        })
    }

    pub fn live_auto_pull_write_clipboard(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.enable_auto_pull_write_clipboard, |m| {
                m.current().sync.enable_auto_pull_write_clipboard
            })
    }

    /// Returns the active signed-in cloud account ID reported by the attached guard, if any.
    pub fn active_account_id(&self) -> Option<String> {
        self.guard.active_account_id()
    }

    /// Evaluates the pre-finalize guard for a `LOADING` remote file paste before committing it
    /// to `LOADED`.
    pub fn check_before_file_finalize(
        &self,
        local_paste_id: i64,
        origin: &RemoteOrigin,
    ) -> RemoteIngestDecision {
        self.guard
            .check_before_file_finalize(local_paste_id, origin)
    }

    /// Notifies [`RemoteIngestGuard`] that an unfinished LAN `LOADING` file receive failed or was
    /// cleaned up on startup, allowing any staged `CloudPendingFallbackEntity` to take over.
    pub fn notify_lan_file_receive_failed(&self, local_paste_id: i64, paste_uuid: Option<&str>) {
        self.guard
            .on_lan_file_receive_failed(local_paste_id, paste_uuid);
    }

    /// Entry point 6 (Cloud non-file): ingests an inline cloud clipboard item (Text, URL, HTML,
    /// RTF, Color) inside one atomic SQLite transaction enforcing unified `allowReceive`,
    /// `CloudTombstoneEntity`, and `LOADED` `pasteUuid` deduplication, then schedules OpenGraph,
    /// system clipboard writeback, and desktop cloud-to-LAN relay for non-account LAN peers.
    pub async fn ingest_cloud_non_file(
        &self,
        mut paste: PasteData,
        origin: RemoteOrigin,
        write_to_pasteboard: bool,
        allow_relay: bool,
    ) -> CloudIngestOutcome {
        let account_id = match &origin {
            RemoteOrigin::Cloud { account_id, .. } => account_id.clone(),
            RemoteOrigin::Lan { .. } => {
                return CloudIngestOutcome::Failed(
                    "ingest_cloud_non_file requires RemoteOrigin::Cloud".to_owned(),
                );
            }
        };
        let max_non_file_bytes = self.live_max_non_file_bytes();
        bind_authenticated_remote_identity(&mut paste, &origin);
        strip_unsyncable_file_companions(&mut paste);
        sanitize_native_formats_in_paste_with_non_file_limit(&mut paste, max_non_file_bytes);
        if let RemoteIngestDecision::Suppress(reason) =
            self.guard.check_before_ingest(&paste, &origin)
        {
            return CloudIngestOutcome::Suppressed(reason);
        }
        if classify(&paste, max_non_file_bytes) != PasteDisposition::Store {
            return CloudIngestOutcome::DiscardedByPolicy;
        }
        let has_url_item = paste
            .appear_items()
            .any(|item| matches!(item, PasteItem::Url(_)));
        let relay_guard = RelayPasteGuard::from_paste(&paste, true);
        let clipboard_paste =
            (write_to_pasteboard && self.pasteboard.is_some()).then(|| paste.clone());
        let dao = self.dao.clone();
        let receipt =
            tokio::task::spawn_blocking(move || dao.receive_cloud_paste(&account_id, &paste, true))
                .await;
        let local_id = match receipt {
            Ok(Ok(CloudPasteReceipt::Accepted { local_id })) => local_id,
            Ok(Ok(CloudPasteReceipt::RevisionAdvanced)) => {
                return CloudIngestOutcome::Suppressed(RemoteSuppressReason::DuplicatePasteUuid);
            }
            Ok(Ok(CloudPasteReceipt::ReceiveDisabled)) => {
                return CloudIngestOutcome::DiscardedByPolicy;
            }
            Ok(Ok(CloudPasteReceipt::Suppressed(InTransactionGuardReject::Tombstoned))) => {
                return CloudIngestOutcome::Suppressed(RemoteSuppressReason::Tombstoned);
            }
            Ok(Ok(CloudPasteReceipt::Suppressed(InTransactionGuardReject::DuplicatePasteUuid))) => {
                return CloudIngestOutcome::Suppressed(RemoteSuppressReason::DuplicatePasteUuid);
            }
            Ok(Err(error)) => {
                return CloudIngestOutcome::Failed(error.to_string());
            }
            Err(error) => {
                return CloudIngestOutcome::Failed(error.to_string());
            }
        };
        if let Some(local_paste_id) = local_id {
            if has_url_item && let Some(open_graph) = &self.open_graph {
                open_graph.enqueue_open_graph(local_paste_id);
            }
            if write_to_pasteboard {
                self.guard.on_cloud_clipboard_write(&origin);
            }
            if let Some(pasteboard) = &self.pasteboard
                && let Some(mut stored) = clipboard_paste
            {
                stored.id = local_paste_id;
                pasteboard.enqueue_remote_paste(stored);
            }
            if allow_relay
                && self.live_enable_relay()
                && let Some(sync_queue) = &self.sync_queue
            {
                sync_queue.send_relay_origin_guarded_unchecked(
                    local_paste_id,
                    origin,
                    BTreeSet::new(),
                    Some(relay_guard),
                );
            }
        }
        CloudIngestOutcome::Ingested { local_id }
    }

    /// Entry point 1 & 2 (non-file): ingests a live non-file paste from HTTP `POST /sync/paste`
    /// or WebSocket `PASTE_PUSH`.
    ///
    /// Preserves durable ACK semantics (`#4936`): SQLite persistence, same-hash retirement,
    /// persisted `allowReceive` verification, and receipt cursor settlement commit before this
    /// future resolves. Runs inside a detached task so a dropped HTTP/WS request cannot split
    /// the per-peer lock, receipt ring, and relay handoff.
    pub async fn ingest_live_non_file(
        &self,
        mut paste: PasteData,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
    ) -> Result<Option<i64>, Code> {
        let max_non_file_bytes = self.live_max_non_file_bytes();
        bind_authenticated_remote_identity(&mut paste, &origin);
        strip_unsyncable_file_companions(&mut paste);
        sanitize_native_formats_in_paste_with_non_file_limit(&mut paste, max_non_file_bytes);
        let source = origin.app_instance_id().to_owned();
        let icon_source = paste.source.clone();
        let has_url_item = paste
            .appear_items()
            .any(|item| matches!(item, PasteItem::Url(_)));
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
        let guard = self.guard.clone();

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
                evaluate_duplicate_receive_peer(info.as_ref())?;
                return Ok(None);
            }

            if matches!(
                guard.check_before_ingest(&paste, &origin),
                RemoteIngestDecision::Suppress(_)
            ) {
                store_live_discard(dao, paste).await?;
                if let Some(receipt) = receipt {
                    lock(&recent).insert(receipt);
                }
                return Ok(None);
            }

            let clipboard_paste = pasteboard.as_ref().map(|_| paste.clone());
            let active_account = guard.active_account_id();
            let relay_guard = RelayPasteGuard::from_paste(
                &paste,
                active_account.is_some()
                    && !PasteData::is_legacy_synthesized_paste_uuid(&paste.paste_uuid),
            );
            let local_id =
                store_live_with_account(dao, paste, max_non_file_bytes, active_account).await?;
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
                if enable_relay && let Some(sync_queue) = sync_queue {
                    sync_queue.send_relay_origin_guarded_unchecked(
                        local_paste_id,
                        origin,
                        seen,
                        Some(relay_guard),
                    );
                }
            }
            Ok(local_id)
        })
        .await
        .map_err(|_| Code::SYNC_PASTE_ERROR)?
    }

    /// Entry point 1 & 2 (live pull-mode file notification): binds authenticated identity,
    /// validates positive sender ID, evaluates [`RemoteIngestGuard`], and discards invalid or
    /// oversized file notifications while enforcing persisted `allowReceive` and settling the
    /// pull receipt.
    pub async fn admit_live_file_notification(
        &self,
        paste: &mut PasteData,
        origin: &RemoteOrigin,
    ) -> Result<LiveFileAdmission, Code> {
        bind_authenticated_remote_identity(paste, origin);
        let peer = origin.app_instance_id();
        let remote_id = paste.id;
        if remote_id <= 0 {
            // Return HTTP 400 so Kotlin reports the failure. Kotlin treats 422 as success.
            tracing::warn!(
                %peer,
                remote_id,
                "Live file pull requires a positive sender paste ID"
            );
            return Err(Code::SYNC_PASTE_ERROR);
        }
        let max_non_file_bytes = self.live_max_non_file_bytes();
        sanitize_native_formats_in_paste_with_non_file_limit(paste, max_non_file_bytes);
        if matches!(
            self.guard.check_before_ingest(paste, origin),
            RemoteIngestDecision::Suppress(_)
        ) {
            store_live_discard(self.dao.clone(), paste.clone()).await?;
            return Ok(LiveFileAdmission::Settled);
        }
        if classify(paste, max_non_file_bytes) == PasteDisposition::Discard {
            store_live_discard(self.dao.clone(), paste.clone()).await?;
            return Ok(LiveFileAdmission::Settled);
        }
        if let Err(error) = validate_file_transfer_metadata(paste) {
            tracing::debug!(%peer, remote_id, %error, "Discarding invalid live file metadata");
            store_live_discard(self.dao.clone(), paste.clone()).await?;
            return Ok(LiveFileAdmission::Settled);
        }
        Ok(LiveFileAdmission::Ready)
    }

    /// Entry point 1 (push-mode prepare): binds authenticated identity, evaluates
    /// [`RemoteIngestGuard`], and prepares a chunked HTTP file push session carrying `origin`
    /// and `relay_seen` into finalization.
    pub async fn prepare_file_push(
        &self,
        mut paste: PasteData,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
        push_sessions: Arc<PushSessionManager>,
    ) -> Result<RemoteFilePushPrepare, Code> {
        bind_authenticated_remote_identity(&mut paste, &origin);
        if let RemoteIngestDecision::Suppress(reason) =
            self.guard.check_before_ingest(&paste, &origin)
        {
            store_live_discard(self.dao.clone(), paste).await?;
            return Ok(RemoteFilePushPrepare::Suppressed(reason));
        }
        let response = tokio::task::spawn_blocking(move || {
            push_sessions.prepare_with_origin(paste, origin, seen)
        })
        .await
        .map_err(|error| {
            tracing::warn!(%error, "Push prepare worker failed");
            Code::PUSH_SESSION_REJECTED
        })??;
        Ok(RemoteFilePushPrepare::Prepared(response))
    }

    /// Entry point 3: ingests a catch-up history pull batch (`PastePullTrigger` ->
    /// `PastePullService::pull_device`).
    ///
    /// Reserves receipts atomically (enforcing persisted `allowReceive`), binds authenticated
    /// identity, settles non-file items in remote-ID order, schedules OpenGraph / source icons /
    /// newest-only clipboard writeback (when `enableAutoPullWriteClipboard` is enabled), never
    /// triggers clipboard relay, and returns the queued file downloads paired with their
    /// `is_newest` flag.
    pub async fn ingest_pull_batch(
        &self,
        pastes: Vec<PasteData>,
        origin: RemoteOrigin,
        icon_endpoint: Option<IconEndpoint>,
        batch_guard: Arc<OwnedMutexGuard<()>>,
    ) -> Result<Vec<(PasteData, bool)>, String> {
        let dao = self.dao.clone();
        let max_bytes = self.live_max_non_file_bytes();
        let ingest_guard = self.guard.clone();
        let origin_for_blocking = origin.clone();
        let received = tokio::task::spawn_blocking(move || {
            // A blocking SQLite operation can finish after its async worker is cancelled.
            let _guard = batch_guard;
            receive_pull_batch_blocking(
                &dao,
                &origin_for_blocking,
                pastes,
                max_bytes,
                ingest_guard.as_ref(),
            )
        })
        .await
        .map_err(|error| format!("Pull receive worker failed: {error}"))?
        .map_err(|error| format!("Failed to store the pull batch: {error}"))?;

        if let Some(open_graph) = &self.open_graph {
            for paste_id in received.url_paste_ids {
                open_graph.enqueue_open_graph(paste_id);
            }
        }
        if let (Some(icon_pull), Some(endpoint)) = (&self.icon_pull, &icon_endpoint) {
            for icon_source in received.icon_sources {
                icon_pull.schedule(origin.app_instance_id(), icon_source, endpoint.clone());
            }
        }
        if self.live_auto_pull_write_clipboard()
            && let Some(paste) = received.clipboard_paste
            && let Some(pasteboard) = &self.pasteboard
        {
            pasteboard.enqueue_remote_paste(paste);
        }
        Ok(received.downloads)
    }

    /// Entry point 4: runs post-commit side effects after a pulled file paste (live pull-mode or
    /// catch-up batch pull) has been fsynced and durably committed to `LOADED` with its receipt
    /// settled.
    pub fn on_pulled_file_landed(
        &self,
        paste: PasteData,
        origin: RemoteOrigin,
        options: PulledFileLandingOptions,
    ) {
        let landed_id = paste.id;
        // File/image rows are never edited in place, and `prepare_file_receive` /
        // `complete_file_receive` can assign a fresh DB UUID when a tagged or >24h copy still
        // holds the sender's original UUID; keep content/type/revision checking without forcing
        // an exact in-memory UUID match.
        let relay_guard = RelayPasteGuard::from_paste(&paste, false);
        if let (Some(icon_source), Some(icon_pull), Some(endpoint)) =
            (paste.source.clone(), &self.icon_pull, options.icon_endpoint)
        {
            icon_pull.schedule(origin.app_instance_id(), icon_source, endpoint);
        }
        if options.write_to_pasteboard
            && let Some(pasteboard) = &self.pasteboard
        {
            pasteboard.enqueue_remote_paste(paste);
        }
        if let Some(seen) = options.relay_seen {
            self.maybe_enqueue_relay_guarded(landed_id, origin, seen, Some(relay_guard));
        }
    }

    /// Entry point 5: runs post-commit side effects after a pushed file paste has been fsynced
    /// and durably committed to `LOADED` (`PushSessionManager::finalize`).
    pub fn on_pushed_file_landed(
        &self,
        paste: &PasteData,
        origin: RemoteOrigin,
        relay_seen: BTreeSet<String>,
    ) {
        // File/image rows are never edited in place, and `prepare_file_receive` /
        // `complete_file_receive` can assign a fresh DB UUID when a tagged or >24h copy still
        // holds the sender's original UUID; keep content/type/revision checking without forcing
        // an exact in-memory UUID match.
        let relay_guard = RelayPasteGuard::from_paste(paste, false);
        if let Some(pasteboard) = &self.pasteboard {
            pasteboard.enqueue_remote_paste(paste.clone());
        }
        self.maybe_enqueue_relay_guarded(paste.id, origin, relay_seen, Some(relay_guard));
    }

    /// Entry point 7 (Cloud file/image/archive): runs post-commit side effects after a cloud R2
    /// file/image/archive paste has been verified, atomically moved into storage, and durably
    /// committed to `LOADED`.
    pub fn on_cloud_file_landed(
        &self,
        paste: PasteData,
        origin: RemoteOrigin,
        write_to_pasteboard: bool,
        allow_relay: bool,
    ) {
        let landed_id = paste.id;
        let relay_guard = RelayPasteGuard::from_paste(&paste, false);
        if write_to_pasteboard && let Some(pasteboard) = &self.pasteboard {
            pasteboard.enqueue_remote_paste(paste);
        }
        if allow_relay {
            self.maybe_enqueue_relay_guarded(landed_id, origin, BTreeSet::new(), Some(relay_guard));
        }
    }

    /// Triggers clipboard relay when `enable_clipboard_relay` is enabled.
    pub fn maybe_enqueue_relay(
        &self,
        local_paste_id: i64,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
    ) {
        self.maybe_enqueue_relay_guarded(local_paste_id, origin, seen, None);
    }

    fn maybe_enqueue_relay_guarded(
        &self,
        local_paste_id: i64,
        origin: RemoteOrigin,
        seen: BTreeSet<String>,
        expected: Option<RelayPasteGuard>,
    ) {
        if !self.live_enable_relay() {
            return;
        }
        if let Some(sync_queue) = &self.sync_queue {
            sync_queue.send_relay_origin_guarded_unchecked(local_paste_id, origin, seen, expected);
        }
    }
}

pub(super) struct ReceivedBatch {
    pub(super) downloads: Vec<(PasteData, bool)>,
    pub(super) icon_sources: Vec<String>,
    pub(super) url_paste_ids: Vec<i64>,
    pub(super) clipboard_paste: Option<PasteData>,
}

pub(super) fn receive_pull_batch_blocking(
    dao: &SqlPasteDao,
    origin: &RemoteOrigin,
    mut pastes: Vec<PasteData>,
    max_non_file_bytes: i64,
    guard: &dyn RemoteIngestGuard,
) -> Result<ReceivedBatch, crosspaste_storage::Error> {
    let peer = origin.app_instance_id();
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
        bind_authenticated_remote_identity(&mut paste, origin);
        paste.create_time = first_time + index as i64;
        strip_unsyncable_file_companions(&mut paste);
        sanitize_native_formats_in_paste_with_non_file_limit(&mut paste, max_non_file_bytes);
        if matches!(
            guard.check_before_ingest(&paste, origin),
            RemoteIngestDecision::Suppress(_)
        ) {
            dao.complete_pull_receipt(&paste, false)?;
            continue;
        }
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
                    tracing::debug!(
                        peer,
                        id = paste.id,
                        %error,
                        "Discarding invalid file pull metadata"
                    );
                    dao.complete_pull_receipt(&paste, false)?;
                }
            }
            continue;
        }
        let active_account = guard.active_account_id();
        let local_id = dao.complete_pull_receipt_with_account(
            &paste,
            disposition == PasteDisposition::Store,
            active_account.as_deref(),
        )?;
        if let Some(local_id) = local_id {
            if paste
                .appear_items()
                .any(|item| matches!(item, PasteItem::Url(_)))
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crosspaste_core::paste::{PasteType, create, paste_state};
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::sync_state;
    use tokio::sync::Mutex as TokioMutex;

    use super::*;
    use crate::sync::paste_sync_queue::SyncJob;
    use crate::sync::test_support::Device;

    struct RecordingSink {
        pastes: Mutex<Vec<PasteData>>,
    }

    impl RecordingSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                pastes: Mutex::default(),
            })
        }

        fn items(&self) -> Vec<PasteData> {
            self.pastes.lock().unwrap().clone()
        }
    }

    impl RemotePasteSink for RecordingSink {
        fn enqueue_remote_paste(&self, paste: PasteData) {
            self.pastes.lock().unwrap().push(paste);
        }
    }

    struct SuppressingGuard {
        reason: RemoteSuppressReason,
        ingest_calls: AtomicUsize,
        finalize_calls: AtomicUsize,
    }

    impl SuppressingGuard {
        fn new(reason: RemoteSuppressReason) -> Arc<Self> {
            Arc::new(Self {
                reason,
                ingest_calls: AtomicUsize::new(0),
                finalize_calls: AtomicUsize::new(0),
            })
        }
    }

    impl RemoteIngestGuard for SuppressingGuard {
        fn check_before_ingest(
            &self,
            _paste: &PasteData,
            _origin: &RemoteOrigin,
        ) -> RemoteIngestDecision {
            self.ingest_calls.fetch_add(1, Ordering::Relaxed);
            RemoteIngestDecision::Suppress(self.reason)
        }

        fn check_before_file_finalize(
            &self,
            _local_paste_id: i64,
            _origin: &RemoteOrigin,
        ) -> RemoteIngestDecision {
            self.finalize_calls.fetch_add(1, Ordering::Relaxed);
            RemoteIngestDecision::Suppress(self.reason)
        }
    }

    fn text_paste(sender_id: &str, remote_id: i64, body: &str) -> PasteData {
        let item = PasteItem::Text(create::text(vec!["text".into()], body.into(), None));
        PasteData {
            id: remote_id,
            app_instance_id: sender_id.into(),
            remote: false,
            paste_type: PasteType::TEXT.code,
            hash: item.hash().to_owned(),
            size: item.size(),
            paste_appear_item: Some(item),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    #[tokio::test]
    async fn live_ingest_binds_authenticated_identity_enforces_allow_receive_and_triggers_relay() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let mut peer_info = desktop.know_as(
            "peer-a",
            13129,
            Vec::new(),
            sync_state::CONNECTED,
            Some("192.168.10.2"),
        );
        peer_info.connect_network_prefix_length = Some(24);
        desktop.dao.update_connect_info(&peer_info).unwrap();

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage,
        ));
        let sink = RecordingSink::new();
        let mut cfg = AppConfig::default();
        cfg.sync.enable_clipboard_relay = true;
        let (sync_queue, mut sync_rx) = PasteSyncQueue::new(true, None);
        let ingest = RemotePasteIngest::new(dao.clone(), desktop.dao.clone(), &cfg)
            .with_pasteboard(sink.clone())
            .with_sync_queue(sync_queue);

        let origin = RemoteOrigin::from_runtime_info(&peer_info);
        assert_eq!(origin.app_instance_id(), "peer-a");
        assert_eq!(
            origin.connect_host_info().map(|h| h.host_address.as_str()),
            Some("192.168.10.2")
        );

        // Wire paste spoofs a different appInstanceId and remote=false; ingest must bind to origin.
        let spoofed = text_paste("spoofed-peer", 42, "hello relay");
        let local_id = ingest
            .ingest_live_non_file(
                spoofed.clone(),
                origin.clone(),
                BTreeSet::from(["hop-0".to_owned()]),
            )
            .await
            .unwrap()
            .expect("live paste must persist");

        let stored = dao.get_loaded_paste_data(local_id).unwrap().unwrap();
        assert_eq!(stored.app_instance_id, "peer-a");
        assert!(stored.remote);
        // Durable ACK: receipt cursor is already settled before returning Ok.
        assert_eq!(dao.pull_after_id("peer-a").unwrap(), Some(42));
        // Clipboard writeback received the bound local ID.
        assert_eq!(sink.items().len(), 1);
        assert_eq!(sink.items()[0].id, local_id);
        assert_eq!(sink.items()[0].app_instance_id, "peer-a");
        // Relay job carries the RemoteOrigin (including connect_host_info) and seen set.
        match sync_rx.try_recv().unwrap() {
            SyncJob::Relay(relay) => {
                assert_eq!(relay.local_paste_id, local_id);
                assert_eq!(relay.origin, origin);
                assert_eq!(relay.seen, BTreeSet::from(["hop-0".to_owned()]));
            }
            SyncJob::Local(_) => panic!("expected Relay job"),
        }

        // Disable `allow_receive`: both duplicate retries AND new deliveries must be rejected.
        peer_info.allow_receive = false;
        desktop.dao.update_allow_receive(&peer_info).unwrap();
        assert_eq!(
            ingest
                .ingest_live_non_file(spoofed, origin.clone(), BTreeSet::new())
                .await,
            Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER)
        );
        assert_eq!(
            ingest
                .ingest_live_non_file(text_paste("peer-a", 43, "blocked"), origin, BTreeSet::new())
                .await,
            Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER)
        );
        assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 1);
        assert!(sync_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn pull_batch_ingest_respects_allow_receive_writes_newest_only_and_never_relays() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let mut peer_info = desktop.know_as(
            "peer-b",
            13129,
            Vec::new(),
            sync_state::CONNECTED,
            Some("10.0.0.2"),
        );

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage,
        ));
        let sink = RecordingSink::new();
        let mut cfg = AppConfig::default();
        cfg.sync.enable_clipboard_relay = true;
        cfg.sync.enable_auto_pull_write_clipboard = true;
        let (sync_queue, mut sync_rx) = PasteSyncQueue::new(true, None);
        let ingest = RemotePasteIngest::new(dao.clone(), desktop.dao.clone(), &cfg)
            .with_pasteboard(sink.clone())
            .with_sync_queue(sync_queue);

        let origin = RemoteOrigin::from_runtime_info(&peer_info);
        let mutex = Arc::new(TokioMutex::new(()));
        let guard = Arc::new(mutex.clone().lock_owned().await);

        let downloads = ingest
            .ingest_pull_batch(
                vec![
                    text_paste("wrong-id", 10, "older"),
                    text_paste("wrong-id", 11, "newest"),
                ],
                origin.clone(),
                None,
                guard,
            )
            .await
            .unwrap();
        assert!(downloads.is_empty());
        assert_eq!(dao.pull_after_id("peer-b").unwrap(), Some(11));
        // Only the newest item is written to the system clipboard, and NO relay is enqueued.
        let written = sink.items();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].app_instance_id, "peer-b");
        assert!(written[0].remote);
        assert!(sync_rx.try_recv().is_err());

        // With allow_receive=false, batch ingest reserves nothing and writes nothing.
        peer_info.allow_receive = false;
        desktop.dao.update_allow_receive(&peer_info).unwrap();
        let guard2 = Arc::new(mutex.lock_owned().await);
        let blocked = ingest
            .ingest_pull_batch(
                vec![text_paste("peer-b", 12, "denied")],
                origin,
                None,
                guard2,
            )
            .await
            .unwrap();
        assert!(blocked.is_empty());
        assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 2);
        assert_eq!(sink.items().len(), 1);
    }

    #[tokio::test]
    async fn suppressed_guard_settles_receipt_without_persisting_or_relaying() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let peer_info = desktop.know_as(
            "peer-c",
            13129,
            Vec::new(),
            sync_state::CONNECTED,
            Some("10.0.0.5"),
        );
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage,
        ));
        let sink = RecordingSink::new();
        let guard = SuppressingGuard::new(RemoteSuppressReason::Tombstoned);
        let mut cfg = AppConfig::default();
        cfg.sync.enable_clipboard_relay = true;
        let (sync_queue, mut sync_rx) = PasteSyncQueue::new(true, None);
        let ingest = RemotePasteIngest::new(dao.clone(), desktop.dao.clone(), &cfg)
            .with_pasteboard(sink.clone())
            .with_sync_queue(sync_queue)
            .with_guard(guard.clone());

        let origin = RemoteOrigin::from_runtime_info(&peer_info);
        let res = ingest
            .ingest_live_non_file(
                text_paste("peer-c", 77, "deleted item"),
                origin,
                BTreeSet::new(),
            )
            .await
            .unwrap();
        assert_eq!(res, None);
        assert_eq!(guard.ingest_calls.load(Ordering::Relaxed), 1);
        assert!(dao.get_paste_data_list(10).unwrap().is_empty());
        assert_eq!(dao.pull_after_id("peer-c").unwrap(), Some(77));
        assert!(sink.items().is_empty());
        assert!(sync_rx.try_recv().is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pull_mode_live_file_ingest_preserves_durable_ack_and_commits_loaded_before_pasteboard_and_relay()
     {
        use axum::Router;
        use axum::http::header;
        use axum::response::IntoResponse;
        use axum::routing::post;
        use crosspaste_core::dto::pull::FILE_PULL_PATH;
        use crosspaste_core::paste::FileInfoTree;
        use crosspaste_storage::paste::files::get_file_paths;
        use indexmap::IndexMap;
        use tokio::sync::Notify;

        use crate::net::client_api::pull::PullClientApi;
        use crate::net::paste_client::PasteClient;
        use crate::sync::paste_pull_service::PastePullService;
        use crate::sync::test_support::{LOOPBACK, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let sender = Device::new("phone");
        desktop.pair(&sender);
        sender.know_as(desktop.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
        let sender_manager = sender.sync_manager();
        sender_manager.start();
        wait_until(|| sender_manager.get_sync_handler(desktop.id()).is_some()).await;

        let chunk_started = Arc::new(Notify::new());
        let release_chunk = Arc::new(Notify::new());
        let file_bytes: &'static [u8] = b"pull-mode-payload";
        let server = sender
            .serve_routes(
                sender_manager.clone(),
                Router::new().route(
                    FILE_PULL_PATH,
                    post({
                        let chunk_started = chunk_started.clone();
                        let release_chunk = release_chunk.clone();
                        move || {
                            let chunk_started = chunk_started.clone();
                            let release_chunk = release_chunk.clone();
                            async move {
                                chunk_started.notify_one();
                                release_chunk.notified().await;
                                (
                                    [(header::CONTENT_TYPE, "application/octet-stream")],
                                    file_bytes,
                                )
                                    .into_response()
                            }
                        }
                    }),
                ),
            )
            .await;

        let mut peer_info = desktop.know(
            &sender,
            server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        peer_info.connect_network_prefix_length = Some(24);
        desktop.dao.update_connect_info(&peer_info).unwrap();

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler(sender.id()).is_some()).await;

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let sink = RecordingSink::new();
        let mut cfg = AppConfig::default();
        cfg.sync.enable_clipboard_relay = true;
        let (sync_queue, mut sync_rx) = PasteSyncQueue::new(true, None);
        let ingest = Arc::new(
            RemotePasteIngest::new(dao.clone(), desktop.dao.clone(), &cfg)
                .with_sync_manager(manager.clone())
                .with_pasteboard(sink.clone())
                .with_sync_queue(sync_queue),
        );
        let pull_client = PullClientApi::new(
            Arc::new(PasteClient::new(
                desktop.id().into(),
                desktop.secure_store.clone(),
            )),
            false,
        );
        let pull_service = PastePullService::new(dao.clone(), pull_client, manager.clone(), &cfg)
            .with_remote_ingest(ingest.clone());

        let files = create::files(
            Vec::new(),
            None,
            vec!["report.txt".into()],
            IndexMap::from([(
                "report.txt".into(),
                FileInfoTree::File {
                    size: file_bytes.len() as i64,
                    hash: "report-hash".into(),
                },
            )]),
            None,
        );
        // Deliberately spoof wire app_instance_id to verify authenticated origin binding.
        let file_paste = PasteData {
            id: 55,
            app_instance_id: "spoofed-sender".into(),
            remote: false,
            paste_type: PasteType::FILE.code,
            hash: files.hash.clone(),
            size: files.size,
            paste_appear_item: Some(PasteItem::Files(files)),
            ..PasteData::default()
        };
        let origin = RemoteOrigin::from_runtime_info(&peer_info);

        // 1. Live file notification returns durable ACK only after binding LOADING + pending receipt.
        pull_service
            .receive_live_file_with_origin(
                file_paste,
                origin.clone(),
                BTreeSet::from(["prior-hop".to_owned()]),
            )
            .await
            .unwrap();

        chunk_started.notified().await;
        // While download is still in flight: NOT LOADED yet, the durable receipt is bound to the
        // active LOADING row (so concurrent pulls neither re-claim 55 nor advance the cursor),
        // NO clipboard writeback, and NO relay triggered yet.
        assert!(dao.get_latest_loaded_paste_data().unwrap().is_none());
        assert!(
            dao.reserve_pull_receipts(sender.id(), &[55])
                .unwrap()
                .is_empty()
        );
        assert_eq!(dao.pull_after_id(sender.id()).unwrap(), None);
        assert!(sink.items().is_empty());
        assert!(sync_rx.try_recv().is_err());

        // 2. Release chunk download: files land -> fsync -> complete_file_pull commits LOADED &
        //    advances cursor -> THEN pasteboard & relay run.
        release_chunk.notify_one();
        wait_until(|| dao.get_latest_loaded_paste_data().unwrap().is_some()).await;
        let loaded = dao.get_latest_loaded_paste_data().unwrap().unwrap();
        assert_eq!(loaded.app_instance_id, sender.id());
        assert!(loaded.remote);
        assert_eq!(dao.pull_after_id(sender.id()).unwrap(), Some(55));
        let paths = get_file_paths(loaded.paste_appear_item.as_ref().unwrap(), &storage);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), file_bytes);

        wait_until(|| !sink.items().is_empty()).await;
        assert_eq!(sink.items()[0].id, loaded.id);
        match sync_rx.recv().await.unwrap() {
            SyncJob::Relay(relay) => {
                assert_eq!(relay.local_paste_id, loaded.id);
                assert_eq!(relay.origin, origin);
                assert_eq!(relay.seen, BTreeSet::from(["prior-hop".to_owned()]));
            }
            SyncJob::Local(_) => panic!("expected Relay job"),
        }

        pull_service.stop_downloads().await;
        manager.stop();
        sender_manager.stop();
    }

    #[tokio::test]
    async fn push_file_prepare_and_finalize_enforce_allow_receive_origin_binding_and_guard() {
        use crosspaste_core::paste::FileInfoTree;
        use indexmap::IndexMap;

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let mut peer_info = desktop.know_as(
            "phone",
            13129,
            Vec::new(),
            sync_state::CONNECTED,
            Some("192.168.5.7"),
        );
        peer_info.connect_network_prefix_length = Some(24);
        desktop.dao.update_connect_info(&peer_info).unwrap();

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let sink = RecordingSink::new();
        let mut cfg = AppConfig::default();
        cfg.sync.enable_clipboard_relay = true;
        let (sync_queue, mut sync_rx) = PasteSyncQueue::new(true, None);
        let ingest = Arc::new(
            RemotePasteIngest::new(dao.clone(), desktop.dao.clone(), &cfg)
                .with_pasteboard(sink.clone())
                .with_sync_queue(sync_queue),
        );
        let sessions = Arc::new(
            PushSessionManager::new(
                dao.clone(),
                storage,
                desktop.secure_store.secure_key_pair().clone(),
                &cfg,
            )
            .with_remote_ingest(ingest.clone()),
        );

        let make_file_paste = |remote_id: i64| {
            let files = create::files(
                Vec::new(),
                None,
                vec!["a.bin".into()],
                IndexMap::from([(
                    "a.bin".into(),
                    FileInfoTree::File {
                        size: 4,
                        hash: "abcd".into(),
                    },
                )]),
                None,
            );
            PasteData {
                id: remote_id,
                app_instance_id: "spoofed".into(),
                remote: false,
                paste_type: PasteType::FILE.code,
                hash: files.hash.clone(),
                size: files.size,
                paste_appear_item: Some(PasteItem::Files(files)),
                ..PasteData::default()
            }
        };
        let origin = RemoteOrigin::from_runtime_info(&peer_info);

        // 1. allowReceive = false blocks push prepare before creating LOADING rows.
        peer_info.allow_receive = false;
        desktop.dao.update_allow_receive(&peer_info).unwrap();
        assert_eq!(
            ingest
                .prepare_file_push(
                    make_file_paste(60),
                    origin.clone(),
                    BTreeSet::new(),
                    sessions.clone(),
                )
                .await,
            Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER)
        );
        assert!(dao.get_paste_data_list(10).unwrap().is_empty());

        // 2. Re-enable allowReceive -> prepare binds authenticated identity -> upload_chunk
        //    commits LOADED + settles cursor + writes pasteboard + enqueues Relay with origin.
        peer_info.allow_receive = true;
        desktop.dao.update_allow_receive(&peer_info).unwrap();
        let RemoteFilePushPrepare::Prepared(prepared) = ingest
            .prepare_file_push(
                make_file_paste(61),
                origin.clone(),
                BTreeSet::from(["hop-x".to_owned()]),
                sessions.clone(),
            )
            .await
            .unwrap()
        else {
            panic!("expected Prepared");
        };
        // Not LOADED and not relayed before chunks land.
        assert!(dao.get_latest_loaded_paste_data().unwrap().is_none());
        assert!(sink.items().is_empty());
        assert!(sync_rx.try_recv().is_err());

        sessions
            .upload_chunk(
                prepared.paste_id,
                "phone",
                &prepared.session_token,
                0,
                b"data",
            )
            .unwrap();
        let loaded = dao
            .get_loaded_paste_data(prepared.paste_id)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.app_instance_id, "phone");
        assert!(loaded.remote);
        assert_eq!(dao.pull_after_id("phone").unwrap(), Some(61));
        assert_eq!(sink.items().len(), 1);
        assert_eq!(sink.items()[0].id, prepared.paste_id);
        match sync_rx.try_recv().unwrap() {
            SyncJob::Relay(relay) => {
                assert_eq!(relay.local_paste_id, prepared.paste_id);
                assert_eq!(relay.origin, origin);
                assert_eq!(relay.seen, BTreeSet::from(["hop-x".to_owned()]));
            }
            SyncJob::Local(_) => panic!("expected Relay job"),
        }
    }
}
