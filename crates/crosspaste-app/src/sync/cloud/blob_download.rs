//! Streaming R2 blob download engine for CrossPaste Cloud (`CloudBlobDownloadManager`).
//!
//! Handles:
//! 1. **Pre-R2 Deduplication & Tombstone Guard**: checks `CloudTombstoneEntity`,
//!    `ProvisionalCloudDeleteStore`, and existing `LOADED` `pasteUuid` rows BEFORE calling
//!    `POST /v1/items/{itemId}/downloads` or pulling any byte from R2.
//! 2. **Large Non-File Payloads** (`CloudBlobKind::Payload`): streams & decrypts > 64 KiB
//!    text/URL/HTML/RTF/Color payloads and delivers through [`RemotePasteIngest::ingest_cloud_non_file`].
//! 3. **Progressive Image Original Upgrades** (`CloudBlobKind::Image`): upgrades
//!    `cloudOriginalPending` thumbnail preview rows in place (automatically per setting or on
//!    demand via [`Self::ensure_original_loaded`]), removing `.cloud_thumb.*` after commit.
//! 4. **Files & Single-Package Folder Archives** (`CloudBlobKind::File` / `CloudBlobKind::Archive`):
//!    streams 4 MiB AEAD chunks to `<storage_root>/temp/cloud_dl/` with HTTP `206` Range resume,
//!    presigned URL refresh, full-file SHA-256 verification, safe ZIP folder extraction, and
//!    atomic move into the existing `files/<appInstanceId>/<date>/<id>/` (or `images/...`) layout.
//! 5. **LAN `LOADING` Failure Automatic Cloud Takeover**: takes over failed or startup-discarded
//!    LAN `LOADING` file receives from `CloudPendingFallbackEntity`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::file_utils::{copy_path, get_file_info_tree};
use crosspaste_core::paste::{
    ExtraInfo, FileInfoTree, FilesPasteItem, PasteCollection, PasteCoordinate, PasteData,
    PasteItem, PasteType, create, paste_state, properties,
};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_crypto::cloud_envelope::{
    CloudBlobDescriptor, CloudBlobDownloadCheckpoint, CloudBlobKind, CloudItemPayloadV1,
    CloudLargePayloadBodyV1, compute_sha256_hex_and_size, verify_plaintext_sha256,
};
use crosspaste_storage::cloud::{CloudPendingFallback, SqlCloudSyncStore};
use crosspaste_storage::paste::files::{
    get_file_paths, resolve_non_conflict_component, resolve_non_conflict_component_with,
    sanitize_local_component,
};
use crosspaste_storage::paste::{CloudFileReceivePrepare, CompleteFileReceiveOutcome, SqlPasteDao};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider, create_paste_relative_path};
use indexmap::IndexMap;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use crate::account::{
    CloudBlobDownloadRequest, CloudBlobTransferClient, CloudContentKeyManager, CloudDownloadTarget,
    CloudResult, CloudSession, CloudSessionState, CloudSyncApi, ContentKeyResolution,
    ERROR_INTEGRITY_MISMATCH, ERROR_PRESIGNED_EXPIRED, ERROR_RANGE_RESET_REQUIRED,
    ProvisionalCloudDeleteStore,
};
use crate::concurrency::lock;
use crate::config::ConfigManager;
use crate::striped_mutex::StripedMutex;
use crate::sync::cloud::folder_archive::{
    self, MAX_FOLDER_ARCHIVE_BYTES, MAX_FOLDER_ARCHIVE_FILES,
};
use crate::sync::cloud::state::{CloudTransferDirection, CloudTransferStateTracker};
use crate::sync::cloud::thumbnail::is_cloud_thumb_file_name;
use crate::sync::file_receive_destination::FileReceiveDestination;
use crate::sync::remote_paste_ingest::{CloudIngestOutcome, RemoteOrigin, RemotePasteIngest};

const CLOUD_DL_TEMP_SUBDIR: &str = "cloud_dl";

/// Tuning parameters for [`CloudBlobDownloadManager`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloudBlobDownloadConfig {
    pub max_blob_retry_attempts: usize,
    pub initial_retry_delay_ms: u64,
    pub max_retry_delay_ms: u64,
    pub retry_backoff_multiplier: f64,
    pub presigned_refresh_slack_seconds: i64,
}

impl Default for CloudBlobDownloadConfig {
    fn default() -> Self {
        Self {
            max_blob_retry_attempts: 4,
            initial_retry_delay_ms: 1_000,
            max_retry_delay_ms: 30_000,
            retry_backoff_multiplier: 2.0,
            presigned_refresh_slack_seconds: 15,
        }
    }
}

/// Terminal or intermediate outcome of downloading one `CloudPendingFallbackEntity`.
#[derive(Debug, Clone)]
pub enum CloudBlobDownloadOutcome {
    Completed { paste_data: Option<PasteData> },
    AlreadyLoaded { paste_data: PasteData },
    DeferredToActiveLan,
    Suppressed,
    SkippedByPolicy,
    NotFound,
    Failed { reason: String, retryable: bool },
}

#[derive(Debug, Clone)]
struct PendingEnqueueRequest {
    account_id: String,
    paste_uuid: String,
    write_to_pasteboard: bool,
    allow_relay: bool,
    user_initiated: bool,
}

/// Streaming R2 blob download coordinator owned by `AppModule` / `CloudSyncCoordinator`.
pub struct CloudBlobDownloadManager {
    config_manager: Arc<ConfigManager>,
    cloud_session: Arc<CloudSession>,
    sync_api: Arc<dyn CloudSyncApi>,
    blob_transfer_client: Arc<dyn CloudBlobTransferClient>,
    content_key_manager: Arc<CloudContentKeyManager>,
    cloud_sync_store: Arc<SqlCloudSyncStore>,
    paste_dao: Arc<SqlPasteDao>,
    remote_ingest: Arc<RemotePasteIngest>,
    user_data_path_provider: Arc<UserDataPathProvider>,
    transfer_state_tracker: Arc<CloudTransferStateTracker>,
    provisional_delete_store: Option<Arc<dyn ProvisionalCloudDeleteStore>>,
    destination: FileReceiveDestination,
    config: CloudBlobDownloadConfig,
    clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    item_mutex: StripedMutex,
    jobs: Mutex<HashMap<String, JoinHandle<()>>>,
    pending_reenqueue: Mutex<HashMap<String, PendingEnqueueRequest>>,
    download_checkpoints: Mutex<HashMap<String, CloudBlobDownloadCheckpoint>>,
    destination_dir_lock: Mutex<()>,
    reserved_destination_paths: Mutex<HashSet<PathBuf>>,
    latest_clipboard_seq: Mutex<HashMap<String, i64>>,
}

impl CloudBlobDownloadManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config_manager: Arc<ConfigManager>,
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        blob_transfer_client: Arc<dyn CloudBlobTransferClient>,
        content_key_manager: Arc<CloudContentKeyManager>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        paste_dao: Arc<SqlPasteDao>,
        remote_ingest: Arc<RemotePasteIngest>,
        user_data_path_provider: Arc<UserDataPathProvider>,
        transfer_state_tracker: Arc<CloudTransferStateTracker>,
        provisional_delete_store: Option<Arc<dyn ProvisionalCloudDeleteStore>>,
        config: CloudBlobDownloadConfig,
    ) -> Arc<Self> {
        Self::with_clock(
            config_manager,
            cloud_session,
            sync_api,
            blob_transfer_client,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            remote_ingest,
            user_data_path_provider,
            transfer_state_tracker,
            provisional_delete_store,
            config,
            Arc::new(now_epoch_millis),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_clock(
        config_manager: Arc<ConfigManager>,
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        blob_transfer_client: Arc<dyn CloudBlobTransferClient>,
        content_key_manager: Arc<CloudContentKeyManager>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        paste_dao: Arc<SqlPasteDao>,
        remote_ingest: Arc<RemotePasteIngest>,
        user_data_path_provider: Arc<UserDataPathProvider>,
        transfer_state_tracker: Arc<CloudTransferStateTracker>,
        provisional_delete_store: Option<Arc<dyn ProvisionalCloudDeleteStore>>,
        config: CloudBlobDownloadConfig,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        let initial_cfg = config_manager.current();
        let destination =
            FileReceiveDestination::new(&initial_cfg).with_config_manager(config_manager.clone());
        Arc::new(Self {
            config_manager,
            cloud_session,
            sync_api,
            blob_transfer_client,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            remote_ingest,
            user_data_path_provider,
            transfer_state_tracker,
            provisional_delete_store,
            destination,
            config,
            clock_ms,
            item_mutex: StripedMutex::default(),
            jobs: Mutex::new(HashMap::new()),
            pending_reenqueue: Mutex::new(HashMap::new()),
            download_checkpoints: Mutex::new(HashMap::new()),
            destination_dir_lock: Mutex::new(()),
            reserved_destination_paths: Mutex::new(HashSet::new()),
            latest_clipboard_seq: Mutex::new(HashMap::new()),
        })
    }

    /// Records the highest cloud `seq` eligible to write to the system clipboard for `account_id`,
    /// preventing an earlier slow R2 download finishing out-of-order from overwriting a newer entry.
    pub fn record_clipboard_eligible_seq(&self, account_id: &str, seq: i64) {
        if account_id.trim().is_empty() || seq <= 0 {
            return;
        }
        let mut map = lock(&self.latest_clipboard_seq);
        let entry = map.entry(account_id.to_owned()).or_insert(0);
        if seq > *entry {
            *entry = seq;
        }
    }

    pub(crate) fn is_still_latest_for_clipboard(&self, account_id: &str, seq: i64) -> bool {
        let map = lock(&self.latest_clipboard_seq);
        let latest = map.get(account_id).copied().unwrap_or(0);
        seq >= latest
    }

    fn is_background_receive_allowed(&self, account_id: &str) -> bool {
        self.is_account_entitled(account_id)
            && self
                .config_manager
                .current()
                .sync
                .effective_cloud_allow_receive()
    }

    /// Schedules an asynchronous R2 download for `(account_id, paste_uuid)` (coalesced if active).
    pub fn enqueue_fallback(
        self: &Arc<Self>,
        account_id: &str,
        paste_uuid: &str,
        write_to_pasteboard: bool,
        allow_relay: bool,
        user_initiated: bool,
    ) {
        if account_id.trim().is_empty() || paste_uuid.trim().is_empty() {
            return;
        }
        if !user_initiated && !self.is_background_receive_allowed(account_id) {
            return;
        }
        let Ok(handle) = Handle::try_current() else {
            debug!(
                account = account_id,
                paste_uuid, "No Tokio runtime available to spawn cloud blob download"
            );
            return;
        };
        let key = format!("{account_id}:{paste_uuid}");
        let mut jobs = lock(&self.jobs);
        if jobs.get(&key).is_some_and(|h| !h.is_finished()) {
            let mut pending = lock(&self.pending_reenqueue);
            let merged = match pending.get(&key) {
                Some(prev) => PendingEnqueueRequest {
                    account_id: account_id.to_owned(),
                    paste_uuid: paste_uuid.to_owned(),
                    write_to_pasteboard: write_to_pasteboard || prev.write_to_pasteboard,
                    allow_relay: allow_relay || prev.allow_relay,
                    user_initiated: user_initiated || prev.user_initiated,
                },
                None => PendingEnqueueRequest {
                    account_id: account_id.to_owned(),
                    paste_uuid: paste_uuid.to_owned(),
                    write_to_pasteboard,
                    allow_relay,
                    user_initiated,
                },
            };
            pending.insert(key, merged);
            return;
        }

        let this = Arc::clone(self);
        let acc = account_id.to_owned();
        let uuid = paste_uuid.to_owned();
        let key_for_task = key.clone();
        let task = handle.spawn(async move {
            let _ = this
                .download_pending_fallback(
                    &acc,
                    &uuid,
                    write_to_pasteboard,
                    allow_relay,
                    user_initiated,
                )
                .await;
            let next_req = {
                let mut jobs = lock(&this.jobs);
                if jobs
                    .get(&key_for_task)
                    .is_some_and(|h| h.is_finished() || !h.is_finished())
                {
                    jobs.remove(&key_for_task);
                }
                lock(&this.pending_reenqueue).remove(&key_for_task)
            };
            if let Some(next) = next_req {
                this.enqueue_fallback(
                    &next.account_id,
                    &next.paste_uuid,
                    next.write_to_pasteboard,
                    next.allow_relay,
                    next.user_initiated,
                );
            }
        });
        jobs.insert(key, task);
    }

    /// Synchronous trigger invoked by [`super::ingest_guard::CloudRemoteIngestGuard`] whenever a
    /// LAN `LOADING` file receive fails, expires, or is cleaned up on startup.
    pub fn trigger_takeover_from_failed_lan_receive(
        self: &Arc<Self>,
        local_paste_id: i64,
        paste_uuid: Option<&str>,
    ) {
        let snapshot = self.cloud_session.current_snapshot();
        if !snapshot.entitlement.has_cloud() {
            return;
        }
        let CloudSessionState::SignedIn { account_id, .. } = snapshot.state else {
            return;
        };
        if !self
            .config_manager
            .current()
            .sync
            .effective_cloud_allow_receive()
        {
            return;
        }
        let candidates =
            self.collect_failed_lan_fallback_candidates(&account_id, local_paste_id, paste_uuid);
        for uuid in candidates {
            self.enqueue_fallback(&account_id, &uuid, false, false, false);
        }
    }

    /// Awaits takeover of any matching `CloudPendingFallbackEntity` for a failed LAN `LOADING`
    /// receive (deterministic entrypoint for tests and explicit recovery).
    pub async fn takeover_from_failed_lan_receive(
        self: &Arc<Self>,
        local_paste_id: i64,
        paste_uuid: Option<&str>,
    ) -> Option<CloudBlobDownloadOutcome> {
        let snapshot = self.cloud_session.current_snapshot();
        if !snapshot.entitlement.has_cloud() {
            return None;
        }
        let CloudSessionState::SignedIn { account_id, .. } = snapshot.state else {
            return None;
        };
        if !self
            .config_manager
            .current()
            .sync
            .effective_cloud_allow_receive()
        {
            return None;
        }
        let this = Arc::clone(self);
        let acc = account_id.clone();
        let uuid_owned = paste_uuid.map(str::to_owned);
        let candidates = tokio::task::spawn_blocking(move || {
            this.collect_failed_lan_fallback_candidates(&acc, local_paste_id, uuid_owned.as_deref())
        })
        .await
        .ok()
        .unwrap_or_default();

        let mut last_outcome = None;
        for uuid in candidates {
            last_outcome = Some(
                self.download_pending_fallback(&account_id, &uuid, false, false, false)
                    .await,
            );
        }
        last_outcome
    }

    fn collect_failed_lan_fallback_candidates(
        &self,
        account_id: &str,
        local_paste_id: i64,
        paste_uuid: Option<&str>,
    ) -> Vec<String> {
        let by_local_id = self
            .cloud_sync_store
            .pending_fallbacks()
            .list_by_local_paste_id(local_paste_id)
            .unwrap_or_default();
        let by_uuid = paste_uuid
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|uuid| {
                self.cloud_sync_store
                    .pending_fallbacks()
                    .get(account_id, uuid)
                    .ok()
                    .flatten()
            });

        let mut deduped: BTreeMap<String, CloudPendingFallback> = BTreeMap::new();
        for fb in by_local_id {
            if fb.account_id == account_id {
                deduped.insert(fb.paste_uuid.clone(), fb);
            }
        }
        if let Some(fb) = by_uuid {
            deduped.insert(fb.paste_uuid.clone(), fb);
        }

        let now = (self.clock_ms)();
        let mut eligible_uuids = Vec::new();
        for (uuid, mut fb) in deduped {
            if self.is_tombstoned_blocking(account_id, &uuid) {
                let _ = self
                    .cloud_sync_store
                    .pending_fallbacks()
                    .delete(account_id, &uuid);
                continue;
            }
            if let Ok(Some(existing)) = self.paste_dao.get_no_delete_paste_data_by_uuid(&uuid)
                && existing.paste_state == paste_state::LOADED
                && !existing.is_cloud_original_pending()
            {
                let _ = self
                    .cloud_sync_store
                    .pending_fallbacks()
                    .delete(account_id, &uuid);
                continue;
            }
            if fb.local_paste_id == Some(local_paste_id) {
                fb.local_paste_id = None;
                fb.updated_at = now;
                let _ = self.cloud_sync_store.pending_fallbacks().upsert(&fb);
            }
            info!(
                old_local_id = local_paste_id,
                paste_uuid = %uuid,
                "Taking over failed LAN LOADING receive via Cloud R2 blob download"
            );
            eligible_uuids.push(uuid);
        }
        eligible_uuids
    }

    /// Scans `CloudPendingFallbackEntity` on startup or network wake and dispatches R2 downloads
    /// for orphaned / startup-interrupted LAN receives and pending auto-download originals.
    pub async fn recover_pending_fallbacks(self: &Arc<Self>, account_id: &str) {
        if !self.is_background_receive_allowed(account_id) {
            return;
        }
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let fallbacks =
            tokio::task::spawn_blocking(move || store.pending_fallbacks().list_by_account(&acc))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
        if fallbacks.is_empty() {
            return;
        }

        let auto_original = self
            .config_manager
            .current()
            .sync
            .auto_download_cloud_original_image;
        let now = (self.clock_ms)();

        for mut fallback in fallbacks {
            if !self.is_background_receive_allowed(account_id) {
                return;
            }
            let uuid = fallback.paste_uuid.clone();
            if self.is_tombstoned(account_id, &uuid).await {
                self.delete_fallback(account_id, &uuid).await;
                continue;
            }

            let existing_by_uuid = self.get_paste_by_uuid(&uuid).await;
            if let Some(ref existing) = existing_by_uuid
                && existing.paste_state == paste_state::LOADED
                && !existing.is_cloud_original_pending()
            {
                self.delete_fallback(account_id, &uuid).await;
                continue;
            }

            if let Some(bound_id) = fallback.local_paste_id {
                let bound_row = self.get_paste_by_id(bound_id).await;
                match bound_row {
                    None => {
                        // Distinguish deleted/cut cloud thumbnail previews (never resurrect, and
                        // keep fallback intact while a delayed Cut could still be cancelled) from
                        // startup-interrupted LAN LOADING rows (`discard_file_receive` or legacy
                        // `discard_interrupted_receives` with `settle_receipts = false`).
                        if self.is_row_marked_deleted_preview(bound_id).await {
                            continue;
                        }
                        if !self.is_background_receive_allowed(account_id) {
                            return;
                        }
                        // Interrupted LAN LOADING row was discarded on startup: detach and take over.
                        fallback.local_paste_id = None;
                        fallback.updated_at = now;
                        let store = Arc::clone(&self.cloud_sync_store);
                        let updated = fallback.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            store.pending_fallbacks().upsert(&updated)
                        })
                        .await;
                        self.enqueue_fallback(account_id, &uuid, false, false, false);
                    }
                    Some(row)
                        if row.paste_state == paste_state::LOADED
                            && row.is_cloud_original_pending() =>
                    {
                        if auto_original {
                            self.enqueue_fallback(account_id, &uuid, false, false, false);
                        }
                    }
                    Some(_) => {
                        // Bound row is still actively LOADING over LAN; wait for finalize or failure.
                    }
                }
            } else if let Some(ref existing) = existing_by_uuid
                && existing.paste_state == paste_state::LOADING
            {
                // Active LAN LOADING transfer matched by pasteUuid; wait for finalize or failure.
            } else if let Some(ref existing) = existing_by_uuid
                && existing.is_cloud_original_pending()
                && !auto_original
            {
                // Keep lightweight thumbnail preview until user requests full-res original.
            } else {
                self.enqueue_fallback(account_id, &uuid, false, false, false);
            }
        }
    }

    /// Ensures full-resolution original image file(s) are downloaded locally for `paste_data`
    /// when it currently displays an inline cloud thumbnail (`cloudOriginalPending == true`).
    ///
    /// Returns the upgraded `PasteData` on success (or `Some(paste_data.clone())` immediately if
    /// already full-resolution), or `None` when download failed, signed out, or tombstoned.
    pub async fn ensure_original_loaded(
        self: &Arc<Self>,
        paste_data: &PasteData,
    ) -> Option<PasteData> {
        if !paste_data.is_cloud_original_pending() {
            return Some(paste_data.clone());
        }
        let paste_uuid = paste_data.paste_uuid.trim();
        if paste_uuid.is_empty() {
            return None;
        }
        let snapshot = self.cloud_session.current_snapshot();
        if !snapshot.entitlement.has_cloud() {
            return None;
        }
        let CloudSessionState::SignedIn { account_id, .. } = snapshot.state else {
            return None;
        };
        match self
            .download_pending_fallback(&account_id, paste_uuid, false, false, true)
            .await
        {
            CloudBlobDownloadOutcome::Completed { paste_data } => {
                if paste_data.is_some() {
                    paste_data
                } else {
                    self.get_paste_by_uuid(paste_uuid).await
                }
            }
            CloudBlobDownloadOutcome::AlreadyLoaded { paste_data } => Some(paste_data),
            _ => None,
        }
    }

    /// Gracefully stops all active background R2 download jobs (preserving SQLite fallbacks).
    pub async fn stop(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut jobs = lock(&self.jobs);
            lock(&self.pending_reenqueue).clear();
            jobs.drain().map(|(_, h)| h).collect()
        };
        for handle in handles {
            handle.abort();
            let _ = handle.await;
        }
    }

    /// Executes one serialized R2 blob download for `(account_id, paste_uuid)`.
    pub async fn download_pending_fallback(
        &self,
        account_id: &str,
        paste_uuid: &str,
        write_to_pasteboard: bool,
        allow_relay: bool,
        user_initiated: bool,
    ) -> CloudBlobDownloadOutcome {
        let mutex_key = format!("{account_id}:{paste_uuid}");
        let _guard = self.item_mutex.lock(&mutex_key).await;

        if !self.is_account_entitled(account_id) {
            return CloudBlobDownloadOutcome::Failed {
                reason: "not_entitled".to_owned(),
                retryable: false,
            };
        }
        if !user_initiated
            && !self
                .config_manager
                .current()
                .sync
                .effective_cloud_allow_receive()
        {
            return CloudBlobDownloadOutcome::SkippedByPolicy;
        }

        // 1. Strict pre-R2 tombstone guard.
        if self.is_tombstoned(account_id, paste_uuid).await {
            self.delete_fallback(account_id, paste_uuid).await;
            self.cleanup_blob_temp_files(paste_uuid);
            return CloudBlobDownloadOutcome::Suppressed;
        }

        // 2. Strict pre-R2 LOADED deduplication guard (LAN already won -> ZERO R2 calls!).
        let existing_by_uuid = self.get_paste_by_uuid(paste_uuid).await;
        if let Some(ref existing) = existing_by_uuid
            && existing.paste_state == paste_state::LOADED
            && !existing.is_cloud_original_pending()
        {
            self.delete_fallback(account_id, paste_uuid).await;
            self.cleanup_blob_temp_files(paste_uuid);
            return CloudBlobDownloadOutcome::AlreadyLoaded {
                paste_data: existing.clone(),
            };
        }

        // 3. Do not race an active LAN LOADING transfer.
        if let Some(ref existing) = existing_by_uuid
            && existing.paste_state == paste_state::LOADING
        {
            return CloudBlobDownloadOutcome::DeferredToActiveLan;
        }

        let Some(fallback) = self.get_fallback(account_id, paste_uuid).await else {
            return CloudBlobDownloadOutcome::NotFound;
        };

        let payload = match CloudItemPayloadV1::decode_from_json(&fallback.manifest_json) {
            Ok(p) => p,
            Err(err) => {
                error!(
                    paste_uuid,
                    error = %err,
                    "Corrupt CloudPendingFallback manifest; discarding"
                );
                self.delete_fallback(account_id, paste_uuid).await;
                return CloudBlobDownloadOutcome::Failed {
                    reason: "invalid_manifest".to_owned(),
                    retryable: false,
                };
            }
        };

        if payload.blobs.is_empty() {
            self.delete_fallback(account_id, paste_uuid).await;
            return CloudBlobDownloadOutcome::Failed {
                reason: "no_blobs_declared".to_owned(),
                retryable: false,
            };
        }

        let is_thumbnail_upgrade = existing_by_uuid.as_ref().is_some_and(|row| {
            row.paste_state == paste_state::LOADED && row.is_cloud_original_pending()
        });

        // 4. Pre-download allowReceive policy guard: never pull R2 bytes or leave temp files for
        //    senders whose `allowReceive` is disabled or when local cloud receive is paused
        //    (unless the user explicitly requested an already-accepted thumbnail preview's
        //    original image).
        if !user_initiated {
            if !self
                .config_manager
                .current()
                .sync
                .effective_cloud_allow_receive()
            {
                return CloudBlobDownloadOutcome::SkippedByPolicy;
            }
            let dao = Arc::clone(&self.paste_dao);
            let acc = account_id.to_owned();
            let origin_id = fallback.origin_app_instance_id.clone();
            let allowed =
                tokio::task::spawn_blocking(move || dao.is_cloud_receive_allowed(&acc, &origin_id))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(true);
            if !allowed {
                // Only drop the fallback for unaccepted items; preserve it for already-accepted
                // thumbnail previews (`is_thumbnail_upgrade`) so explicit user requests or a later
                // re-enable of `allowReceive` can still fetch the original image.
                if !is_thumbnail_upgrade {
                    self.delete_fallback(account_id, paste_uuid).await;
                }
                self.cleanup_blob_temp_files(paste_uuid);
                return CloudBlobDownloadOutcome::SkippedByPolicy;
            }
        }

        let origin = RemoteOrigin::Cloud {
            app_instance_id: fallback.origin_app_instance_id.clone(),
            account_id: account_id.to_owned(),
            cloud_item_id: fallback.cloud_item_id.clone(),
            seq: fallback.seq,
            history_pull: !allow_relay,
        };

        let decrypt_key = match self
            .content_key_manager
            .resolve_decrypt_key(account_id, &fallback.key_id)
            .await
        {
            ContentKeyResolution::Ready(key) => key,
            ContentKeyResolution::SignedOut { code } => {
                return CloudBlobDownloadOutcome::Failed {
                    reason: code,
                    retryable: false,
                };
            }
            ContentKeyResolution::ClockSkew { .. } => {
                return CloudBlobDownloadOutcome::Failed {
                    reason: "clock_skew".to_owned(),
                    retryable: true,
                };
            }
            ContentKeyResolution::KeyMismatch { .. } => {
                self.delete_fallback(account_id, paste_uuid).await;
                return CloudBlobDownloadOutcome::Failed {
                    reason: "key_mismatch".to_owned(),
                    retryable: false,
                };
            }
            ContentKeyResolution::Failed(failure) => {
                if !failure.is_retryable() {
                    self.delete_fallback(account_id, paste_uuid).await;
                }
                return CloudBlobDownloadOutcome::Failed {
                    reason: failure
                        .code
                        .clone()
                        .unwrap_or_else(|| "content_key_failed".to_owned()),
                    retryable: failure.is_retryable(),
                };
            }
        };

        let mut sorted_blobs = payload.blobs.clone();
        sorted_blobs.sort_by_key(|b| b.idx);
        let is_large_non_file_payload =
            sorted_blobs.len() == 1 && sorted_blobs[0].kind == CloudBlobKind::Payload;

        let total_bytes: u64 = sorted_blobs
            .iter()
            .map(|b| b.size.max(0) as u64)
            .sum::<u64>()
            .max(1);
        let tracking_paste_id = existing_by_uuid.as_ref().map(|r| r.id);

        self.transfer_state_tracker.report_progress(
            paste_uuid,
            tracking_paste_id,
            CloudTransferDirection::Download,
            0,
            total_bytes,
        );

        let _finish_guard = DownloadFinishGuard {
            paste_uuid: paste_uuid.to_owned(),
            tracker: Arc::clone(&self.transfer_state_tracker),
        };

        let temp_files_by_idx = match self
            .download_all_blobs(
                account_id,
                &fallback,
                decrypt_key.key_bytes(),
                &sorted_blobs,
                tracking_paste_id,
                total_bytes,
            )
            .await
        {
            BlobBatchDownloadResult::Success(map) => map,
            BlobBatchDownloadResult::ItemDeleted => {
                self.record_remote_tombstone(account_id, paste_uuid).await;
                self.cleanup_blob_temp_files(paste_uuid);
                return CloudBlobDownloadOutcome::Suppressed;
            }
            BlobBatchDownloadResult::NotFound => {
                self.delete_fallback(account_id, paste_uuid).await;
                self.cleanup_blob_temp_files(paste_uuid);
                return CloudBlobDownloadOutcome::NotFound;
            }
            BlobBatchDownloadResult::Failed { reason, retryable } => {
                if !retryable {
                    self.delete_fallback(account_id, paste_uuid).await;
                    self.cleanup_blob_temp_files(paste_uuid);
                }
                if user_initiated || is_thumbnail_upgrade {
                    self.transfer_state_tracker
                        .mark_download_failed(paste_uuid, reason.clone());
                }
                return CloudBlobDownloadOutcome::Failed { reason, retryable };
            }
        };

        let outcome = if is_large_non_file_payload {
            let blob_path = &temp_files_by_idx[&sorted_blobs[0].idx];
            self.finalize_large_non_file_payload(
                account_id,
                &fallback,
                &payload,
                origin,
                blob_path,
                write_to_pasteboard,
                allow_relay,
            )
            .await
        } else if is_thumbnail_upgrade {
            let existing_row = existing_by_uuid
                .as_ref()
                .expect("is_thumbnail_upgrade implies Some");
            self.finalize_thumbnail_image_upgrade(
                account_id,
                existing_row,
                &payload,
                &sorted_blobs,
                &temp_files_by_idx,
            )
            .await
        } else {
            self.finalize_new_file_or_image_paste(
                account_id,
                &fallback,
                &payload,
                origin,
                &sorted_blobs,
                &temp_files_by_idx,
                write_to_pasteboard,
                allow_relay,
            )
            .await
        };

        match &outcome {
            CloudBlobDownloadOutcome::Completed { .. }
            | CloudBlobDownloadOutcome::AlreadyLoaded { .. }
            | CloudBlobDownloadOutcome::Suppressed
            | CloudBlobDownloadOutcome::SkippedByPolicy
            | CloudBlobDownloadOutcome::NotFound => {
                self.cleanup_blob_temp_files(paste_uuid);
                if matches!(outcome, CloudBlobDownloadOutcome::Completed { .. }) {
                    self.transfer_state_tracker
                        .clear_failed_download(paste_uuid);
                }
            }
            CloudBlobDownloadOutcome::Failed { reason, retryable } => {
                if !retryable {
                    self.cleanup_blob_temp_files(paste_uuid);
                }
                if user_initiated || is_thumbnail_upgrade {
                    self.transfer_state_tracker
                        .mark_download_failed(paste_uuid, reason.clone());
                }
            }
            CloudBlobDownloadOutcome::DeferredToActiveLan => {}
        }

        outcome
    }

    async fn is_row_marked_deleted_preview(&self, local_id: i64) -> bool {
        let dao = Arc::clone(&self.paste_dao);
        tokio::task::spawn_blocking(move || dao.get_delete_paste_data(local_id))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .is_some_and(|row| row.is_cloud_original_pending())
    }

    async fn download_all_blobs(
        &self,
        account_id: &str,
        fallback: &CloudPendingFallback,
        key_bytes: &[u8],
        blobs: &[CloudBlobDescriptor],
        tracking_paste_id: Option<i64>,
        total_plaintext_bytes: u64,
    ) -> BlobBatchDownloadResult {
        let mut targets_by_idx = match self.fetch_download_targets(&fallback.cloud_item_id).await {
            TargetFetchResult::Ready(map) => map,
            TargetFetchResult::ItemDeleted => return BlobBatchDownloadResult::ItemDeleted,
            TargetFetchResult::NotFound => return BlobBatchDownloadResult::NotFound,
            TargetFetchResult::Failed { reason, retryable } => {
                return BlobBatchDownloadResult::Failed { reason, retryable };
            }
        };

        let mut completed_temp_files = HashMap::with_capacity(blobs.len());
        let mut completed_bytes_before: u64 = 0;

        for blob in blobs {
            if self.is_tombstoned(account_id, &fallback.paste_uuid).await {
                return BlobBatchDownloadResult::ItemDeleted;
            }
            let temp_path = self.blob_temp_file_path(&fallback.paste_uuid, blob.idx);
            let checkpoint_key = format!("{account_id}:{}:{}", fallback.paste_uuid, blob.idx);

            if is_completed_verified_temp_file(&temp_path, blob).await {
                completed_temp_files.insert(blob.idx, temp_path);
                completed_bytes_before =
                    completed_bytes_before.saturating_add(blob.size.max(0) as u64);
                self.transfer_state_tracker.report_progress(
                    &fallback.paste_uuid,
                    tracking_paste_id,
                    CloudTransferDirection::Download,
                    completed_bytes_before,
                    total_plaintext_bytes,
                );
                continue;
            }

            let res = self
                .download_single_blob_with_retry(
                    account_id,
                    fallback,
                    key_bytes,
                    blob,
                    &temp_path,
                    &checkpoint_key,
                    &mut targets_by_idx,
                    tracking_paste_id,
                    completed_bytes_before,
                    total_plaintext_bytes,
                )
                .await;
            match res {
                SingleBlobResult::Ok => {
                    completed_temp_files.insert(blob.idx, temp_path);
                    completed_bytes_before =
                        completed_bytes_before.saturating_add(blob.size.max(0) as u64);
                }
                SingleBlobResult::ItemDeleted => return BlobBatchDownloadResult::ItemDeleted,
                SingleBlobResult::NotFound => return BlobBatchDownloadResult::NotFound,
                SingleBlobResult::Failed { reason, retryable } => {
                    return BlobBatchDownloadResult::Failed { reason, retryable };
                }
            }
        }

        BlobBatchDownloadResult::Success(completed_temp_files)
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_single_blob_with_retry(
        &self,
        account_id: &str,
        fallback: &CloudPendingFallback,
        key_bytes: &[u8],
        blob: &CloudBlobDescriptor,
        temp_path: &Path,
        checkpoint_key: &str,
        targets_by_idx: &mut HashMap<i32, CloudDownloadTarget>,
        tracking_paste_id: Option<i64>,
        completed_bytes_before: u64,
        total_plaintext_bytes: u64,
    ) -> SingleBlobResult {
        let max_attempts = self.config.max_blob_retry_attempts.max(1);
        let mut presigned_refreshes = 0usize;
        let mut range_resets = 0usize;
        let mut transient_attempt = 0usize;

        loop {
            let now_sec = (self.clock_ms)() / 1_000;
            let needs_refresh = match targets_by_idx.get(&blob.idx) {
                None => true,
                Some(target) => {
                    target.expires_at > 0
                        && now_sec
                            >= target
                                .expires_at
                                .saturating_sub(self.config.presigned_refresh_slack_seconds)
                }
            };
            if needs_refresh {
                match self.fetch_download_targets(&fallback.cloud_item_id).await {
                    TargetFetchResult::Ready(refreshed) => {
                        *targets_by_idx = refreshed;
                    }
                    TargetFetchResult::ItemDeleted => return SingleBlobResult::ItemDeleted,
                    TargetFetchResult::NotFound => return SingleBlobResult::NotFound,
                    TargetFetchResult::Failed { reason, retryable } => {
                        return SingleBlobResult::Failed { reason, retryable };
                    }
                }
            }

            let Some(active_target) = targets_by_idx.get(&blob.idx).cloned() else {
                return SingleBlobResult::Failed {
                    reason: format!("missing_download_target:{}", blob.idx),
                    retryable: false,
                };
            };

            let checkpoint = lock(&self.download_checkpoints)
                .get(checkpoint_key)
                .copied();
            let cp_key_owned = checkpoint_key.to_owned();
            // Capture checkpoint updates into a local mutex and mirror after each attempt.
            let updated_cp: Arc<Mutex<Option<CloudBlobDownloadCheckpoint>>> =
                Arc::new(Mutex::new(checkpoint));
            let cp_slot = Arc::clone(&updated_cp);
            let on_chunk_verified = Arc::new(move |cp: CloudBlobDownloadCheckpoint| {
                *lock(&cp_slot) = Some(cp);
            });

            let tracker = Arc::clone(&self.transfer_state_tracker);
            let progress_uuid = fallback.paste_uuid.clone();
            let on_progress = Arc::new(move |blob_done: u64, _blob_total: u64| {
                tracker.report_progress(
                    &progress_uuid,
                    tracking_paste_id,
                    CloudTransferDirection::Download,
                    completed_bytes_before.saturating_add(blob_done),
                    total_plaintext_bytes,
                );
            });

            let attempt_res = self
                .blob_transfer_client
                .download_decrypted_blob(CloudBlobDownloadRequest {
                    target: &active_target,
                    key: key_bytes,
                    account_id,
                    item_id: &fallback.cloud_item_id,
                    blob_idx: blob.idx,
                    destination_temp_path: temp_path,
                    expected_plaintext_size: blob.size.max(0) as u64,
                    expected_plaintext_sha256: &blob.sha256,
                    resume_checkpoint: checkpoint,
                    on_chunk_verified: Some(on_chunk_verified),
                    on_progress: Some(on_progress),
                })
                .await;

            if let Some(latest_cp) = *lock(&updated_cp) {
                lock(&self.download_checkpoints).insert(cp_key_owned.clone(), latest_cp);
            }

            match attempt_res {
                CloudResult::Ok(_) => {
                    lock(&self.download_checkpoints).remove(&cp_key_owned);
                    return SingleBlobResult::Ok;
                }
                CloudResult::SignedOut { code } => {
                    return SingleBlobResult::Failed {
                        reason: code,
                        retryable: false,
                    };
                }
                CloudResult::ClockSkew { .. } => {
                    return SingleBlobResult::Failed {
                        reason: "clock_skew".to_owned(),
                        retryable: true,
                    };
                }
                CloudResult::Failed(failure) => {
                    if failure.code.as_deref() == Some(ERROR_PRESIGNED_EXPIRED)
                        && presigned_refreshes < 2
                    {
                        presigned_refreshes += 1;
                        targets_by_idx.remove(&blob.idx);
                        continue;
                    }
                    if failure.code.as_deref() == Some(ERROR_RANGE_RESET_REQUIRED)
                        && range_resets < 2
                    {
                        range_resets += 1;
                        lock(&self.download_checkpoints).remove(&cp_key_owned);
                        let _ = fs::remove_file(temp_path);
                        continue;
                    }
                    if failure.code.as_deref() == Some(ERROR_INTEGRITY_MISMATCH) {
                        lock(&self.download_checkpoints).remove(&cp_key_owned);
                        let _ = fs::remove_file(temp_path);
                        return SingleBlobResult::Failed {
                            reason: ERROR_INTEGRITY_MISMATCH.to_owned(),
                            retryable: false,
                        };
                    }
                    if failure.is_not_found() {
                        return SingleBlobResult::NotFound;
                    }
                    if failure.is_retryable() && transient_attempt + 1 < max_attempts {
                        transient_attempt += 1;
                        let backoff_ms = self
                            .compute_retry_delay_ms(transient_attempt, failure.retry_after_seconds);
                        if backoff_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        }
                        continue;
                    }
                    return SingleBlobResult::Failed {
                        reason: failure
                            .code
                            .clone()
                            .unwrap_or_else(|| "r2_download_failed".to_owned()),
                        retryable: failure.is_retryable(),
                    };
                }
            }
        }
    }

    async fn fetch_download_targets(&self, cloud_item_id: &str) -> TargetFetchResult {
        match self.sync_api.get_item_downloads(cloud_item_id).await {
            CloudResult::Ok(resp) => {
                TargetFetchResult::Ready(resp.blobs.into_iter().map(|t| (t.idx, t)).collect())
            }
            CloudResult::SignedOut { code } => TargetFetchResult::Failed {
                reason: code,
                retryable: false,
            },
            CloudResult::ClockSkew { .. } => TargetFetchResult::Failed {
                reason: "clock_skew".to_owned(),
                retryable: true,
            },
            CloudResult::Failed(failure) => {
                if failure.is_item_deleted() {
                    TargetFetchResult::ItemDeleted
                } else if failure.is_not_found() {
                    TargetFetchResult::NotFound
                } else {
                    TargetFetchResult::Failed {
                        reason: failure
                            .code
                            .clone()
                            .unwrap_or_else(|| "downloads_failed".to_owned()),
                        retryable: failure.is_retryable(),
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn finalize_large_non_file_payload(
        &self,
        account_id: &str,
        fallback: &CloudPendingFallback,
        payload: &CloudItemPayloadV1,
        origin: RemoteOrigin,
        blob_temp_path: &Path,
        write_to_pasteboard: bool,
        allow_relay: bool,
    ) -> CloudBlobDownloadOutcome {
        let path_owned = blob_temp_path.to_path_buf();
        let raw_json =
            match tokio::task::spawn_blocking(move || fs::read_to_string(&path_owned)).await {
                Ok(Ok(text)) => text,
                Ok(Err(err)) => {
                    error!(
                        paste_uuid = %payload.paste_uuid,
                        error = %err,
                        "Failed to read decrypted PAYLOAD blob"
                    );
                    return CloudBlobDownloadOutcome::Failed {
                        reason: "payload_read_failed".to_owned(),
                        retryable: false,
                    };
                }
                Err(err) => {
                    return CloudBlobDownloadOutcome::Failed {
                        reason: format!("payload_read_panic:{err}"),
                        retryable: false,
                    };
                }
            };

        let body = match CloudLargePayloadBodyV1::decode_from_json(&raw_json) {
            Ok(body) => body,
            Err(err) => {
                error!(
                    paste_uuid = %payload.paste_uuid,
                    error = %err,
                    "Corrupt CloudLargePayloadBodyV1 JSON"
                );
                self.delete_fallback(account_id, &payload.paste_uuid).await;
                return CloudBlobDownloadOutcome::Failed {
                    reason: "invalid_large_payload".to_owned(),
                    retryable: false,
                };
            }
        };

        let now = (self.clock_ms)();
        let paste_data = PasteData {
            id: 0,
            app_instance_id: fallback.origin_app_instance_id.clone(),
            paste_appear_item: Some(body.appear_item),
            paste_collection: body.collection,
            paste_type: payload.paste_type,
            source: payload.source.clone(),
            size: payload.size,
            hash: payload.hash.clone(),
            create_time: now,
            paste_state: paste_state::LOADED,
            remote: true,
            paste_uuid: payload.paste_uuid.clone(),
            ..PasteData::default()
        };

        let effective_write =
            write_to_pasteboard && self.is_still_latest_for_clipboard(account_id, fallback.seq);
        match self
            .remote_ingest
            .ingest_cloud_non_file(paste_data, origin, effective_write, allow_relay)
            .await
        {
            CloudIngestOutcome::Ingested { .. }
            | CloudIngestOutcome::DiscardedByPolicy
            | CloudIngestOutcome::Suppressed(_) => {
                self.delete_fallback(account_id, &payload.paste_uuid).await;
                let stored = self.get_paste_by_uuid(&payload.paste_uuid).await;
                CloudBlobDownloadOutcome::Completed { paste_data: stored }
            }
            CloudIngestOutcome::Failed(err) => CloudBlobDownloadOutcome::Failed {
                reason: format!("ingest_failed:{err}"),
                retryable: true,
            },
        }
    }

    async fn finalize_thumbnail_image_upgrade(
        &self,
        account_id: &str,
        existing_row: &PasteData,
        payload: &CloudItemPayloadV1,
        blobs: &[CloudBlobDescriptor],
        temp_files_by_idx: &HashMap<i32, PathBuf>,
    ) -> CloudBlobDownloadOutcome {
        let old_thumb_paths = existing_row
            .paste_appear_item
            .as_ref()
            .map(|item| get_file_paths(item, &self.user_data_path_provider))
            .unwrap_or_default();

        let coordinate = existing_row.paste_coordinate();
        let materialized = match self.materialize_direct_blob_files(
            &coordinate,
            AppFileType::Image,
            payload.size,
            false,
            blobs,
            temp_files_by_idx,
        ) {
            Ok(m) => m,
            Err(err) => {
                error!(
                    paste_uuid = %payload.paste_uuid,
                    error = %err,
                    "Failed to materialize full-resolution original image(s)"
                );
                return CloudBlobDownloadOutcome::Failed {
                    reason: format!("materialize_failed:{err}"),
                    retryable: false,
                };
            }
        };

        let cleaned_extra = strip_cloud_pending_extra_info(
            existing_row
                .paste_appear_item
                .as_ref()
                .and_then(PasteItem::extra_info),
        );
        let identifiers = existing_row
            .paste_appear_item
            .as_ref()
            .map(|i| i.identifiers().to_vec())
            .or_else(|| {
                payload
                    .appear_item
                    .as_ref()
                    .map(|i| i.identifiers().to_vec())
            })
            .unwrap_or_default();

        let mut images_item = create::files(
            identifiers,
            materialized.base_path.clone(),
            materialized.relative_path_list.clone(),
            materialized.file_info_tree_map.clone(),
            cleaned_extra,
        );
        if !payload.hash.is_empty() {
            images_item.hash = payload.hash.clone();
        }
        if payload.size > 0 {
            images_item.size = payload.size;
        }
        let upgraded_size = images_item.size;
        let upgraded_hash = images_item.hash.clone();
        let upgraded_paste = PasteData {
            paste_appear_item: Some(PasteItem::Images(images_item)),
            paste_collection: payload.collection.clone(),
            size: upgraded_size,
            hash: upgraded_hash,
            ..existing_row.clone()
        };

        let dao = Arc::clone(&self.paste_dao);
        let acc = account_id.to_owned();
        let paste_for_db = upgraded_paste.clone();
        let committed = tokio::task::spawn_blocking(move || {
            dao.upgrade_cloud_thumbnail_paste_in_place(&acc, &paste_for_db)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false);

        if !committed {
            remove_written_paths(&materialized.written_paths);
            return CloudBlobDownloadOutcome::Suppressed;
        }

        // Remove the old `.cloud_thumb.*` preview file once full-resolution files are committed.
        for old_path in old_thumb_paths {
            if !materialized.written_paths.contains(&old_path)
                && old_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_cloud_thumb_file_name)
            {
                let _ = fs::remove_file(&old_path);
            }
        }

        let refreshed = self.get_paste_by_id(existing_row.id).await;
        CloudBlobDownloadOutcome::Completed {
            paste_data: refreshed.or(Some(upgraded_paste)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn finalize_new_file_or_image_paste(
        &self,
        account_id: &str,
        fallback: &CloudPendingFallback,
        payload: &CloudItemPayloadV1,
        origin: RemoteOrigin,
        blobs: &[CloudBlobDescriptor],
        temp_files_by_idx: &HashMap<i32, PathBuf>,
        write_to_pasteboard: bool,
        allow_relay: bool,
    ) -> CloudBlobDownloadOutcome {
        let now = (self.clock_ms)();
        let is_image = PasteType::from_code(payload.paste_type) == PasteType::IMAGE;
        let app_file_type = if is_image {
            AppFileType::Image
        } else {
            AppFileType::File
        };
        let placeholder_paste = PasteData {
            id: 0,
            app_instance_id: fallback.origin_app_instance_id.clone(),
            paste_appear_item: None,
            paste_collection: PasteCollection::default(),
            paste_type: payload.paste_type,
            source: payload.source.clone(),
            size: payload.size,
            hash: payload.hash.clone(),
            create_time: now,
            paste_state: paste_state::LOADING,
            remote: true,
            paste_uuid: payload.paste_uuid.clone(),
            ..PasteData::default()
        };

        let mut local_paste_id = -1i64;
        for attempt in 0..3 {
            let dao = Arc::clone(&self.paste_dao);
            let acc = account_id.to_owned();
            let ph = placeholder_paste.clone();
            let prep = tokio::task::spawn_blocking(move || {
                dao.prepare_cloud_file_receive_guarded(&acc, &ph)
            })
            .await;
            match prep {
                Ok(Ok(CloudFileReceivePrepare::Prepared { local_id })) => {
                    local_paste_id = local_id;
                    break;
                }
                Ok(Ok(CloudFileReceivePrepare::ReceiveDisabled)) => {
                    self.delete_fallback(account_id, &payload.paste_uuid).await;
                    return CloudBlobDownloadOutcome::SkippedByPolicy;
                }
                Ok(Ok(CloudFileReceivePrepare::Suppressed(_))) => {
                    self.delete_fallback(account_id, &payload.paste_uuid).await;
                    return CloudBlobDownloadOutcome::Suppressed;
                }
                Ok(Ok(CloudFileReceivePrepare::AlreadyLoaded(existing))) => {
                    self.delete_fallback(account_id, &payload.paste_uuid).await;
                    self.cleanup_blob_temp_files(&payload.paste_uuid);
                    return CloudBlobDownloadOutcome::AlreadyLoaded {
                        paste_data: *existing,
                    };
                }
                Ok(Ok(CloudFileReceivePrepare::ConcurrentLanLoading { local_id })) => {
                    let live = self.get_paste_by_id(local_id).await;
                    if live.as_ref().is_some_and(|row| {
                        row.paste_state == paste_state::LOADED && !row.is_cloud_original_pending()
                    }) {
                        self.delete_fallback(account_id, &payload.paste_uuid).await;
                        self.cleanup_blob_temp_files(&payload.paste_uuid);
                        return CloudBlobDownloadOutcome::AlreadyLoaded {
                            paste_data: live.expect("checked Some above"),
                        };
                    } else if live.is_some_and(|r| r.paste_state == paste_state::LOADING) {
                        let mut bound = fallback.clone();
                        bound.local_paste_id = Some(local_id);
                        bound.updated_at = (self.clock_ms)();
                        let store = Arc::clone(&self.cloud_sync_store);
                        let _ = tokio::task::spawn_blocking(move || {
                            store.pending_fallbacks().upsert(&bound)
                        })
                        .await;

                        // Dekker re-check after binding localPasteId.
                        let post_bind = self.get_paste_by_id(local_id).await;
                        if post_bind
                            .as_ref()
                            .is_some_and(|r| r.paste_state == paste_state::LOADING)
                        {
                            info!(
                                paste_uuid = %payload.paste_uuid,
                                lan_local_id = local_id,
                                "Deferring cloud finalization to concurrent LAN LOADING row"
                            );
                            return CloudBlobDownloadOutcome::DeferredToActiveLan;
                        }
                        if let Some(row) = post_bind
                            && row.paste_state == paste_state::LOADED
                            && !row.is_cloud_original_pending()
                        {
                            self.delete_fallback(account_id, &payload.paste_uuid).await;
                            self.cleanup_blob_temp_files(&payload.paste_uuid);
                            return CloudBlobDownloadOutcome::AlreadyLoaded { paste_data: row };
                        }
                    }
                    // LAN row already failed/disappeared; unbind and retry insert immediately.
                    let mut unbound = fallback.clone();
                    unbound.local_paste_id = None;
                    unbound.updated_at = (self.clock_ms)();
                    let store = Arc::clone(&self.cloud_sync_store);
                    let _ = tokio::task::spawn_blocking(move || {
                        store.pending_fallbacks().upsert(&unbound)
                    })
                    .await;
                    if attempt == 2 {
                        return CloudBlobDownloadOutcome::Failed {
                            reason: "concurrent_lan_row_gone".to_owned(),
                            retryable: true,
                        };
                    }
                }
                Ok(Err(err)) => {
                    return CloudBlobDownloadOutcome::Failed {
                        reason: format!("prepare_cloud_receive_db:{err}"),
                        retryable: true,
                    };
                }
                Err(err) => {
                    return CloudBlobDownloadOutcome::Failed {
                        reason: format!("prepare_cloud_receive_panic:{err}"),
                        retryable: true,
                    };
                }
            }
        }

        if local_paste_id <= 0 {
            return CloudBlobDownloadOutcome::Failed {
                reason: "prepare_cloud_receive_failed".to_owned(),
                retryable: true,
            };
        }

        let coordinate = PasteCoordinate {
            id: local_paste_id,
            app_instance_id: placeholder_paste.app_instance_id.clone(),
            create_time: placeholder_paste.create_time,
        };
        let is_archive = blobs.len() == 1 && blobs[0].kind == CloudBlobKind::Archive;
        let sync_to_download = payload
            .appear_item
            .as_ref()
            .and_then(PasteItem::extra_info)
            .and_then(|extra| extra.get(properties::SYNC_TO_DOWNLOAD))
            .is_some_and(|v| v.as_bool() == Some(true) || v.as_str() == Some("true"));

        let materialized = if is_archive {
            match self.materialize_archive_blob(
                &payload.paste_uuid,
                &coordinate,
                payload.size,
                sync_to_download,
                &temp_files_by_idx[&blobs[0].idx],
            ) {
                Ok(m) => m,
                Err(MaterializeArchiveError::Archive(err)) => {
                    error!(
                        paste_uuid = %payload.paste_uuid,
                        reason = ?err.reason,
                        error = %err,
                        "Rejected unsafe cloud folder archive"
                    );
                    self.cleanup_unfinalized_cloud_row(local_paste_id, &placeholder_paste, &[])
                        .await;
                    self.delete_fallback(account_id, &payload.paste_uuid).await;
                    return CloudBlobDownloadOutcome::Failed {
                        reason: format!("archive_{}", err.reason.wire_code()),
                        retryable: false,
                    };
                }
                Err(MaterializeArchiveError::Io(err)) => {
                    error!(
                        paste_uuid = %payload.paste_uuid,
                        error = %err,
                        "Failed to materialize cloud folder archive"
                    );
                    self.cleanup_unfinalized_cloud_row(local_paste_id, &placeholder_paste, &[])
                        .await;
                    return CloudBlobDownloadOutcome::Failed {
                        reason: format!("materialize_error:{err}"),
                        retryable: false,
                    };
                }
            }
        } else {
            match self.materialize_direct_blob_files(
                &coordinate,
                app_file_type,
                payload.size,
                sync_to_download,
                blobs,
                temp_files_by_idx,
            ) {
                Ok(m) => m,
                Err(err) => {
                    error!(
                        paste_uuid = %payload.paste_uuid,
                        error = %err,
                        "Failed to materialize cloud blob files"
                    );
                    self.cleanup_unfinalized_cloud_row(local_paste_id, &placeholder_paste, &[])
                        .await;
                    return CloudBlobDownloadOutcome::Failed {
                        reason: format!("materialize_error:{err}"),
                        retryable: false,
                    };
                }
            }
        };

        let cleaned_extra = strip_cloud_pending_extra_info(
            payload.appear_item.as_ref().and_then(PasteItem::extra_info),
        );
        let identifiers = payload
            .appear_item
            .as_ref()
            .map(|i| i.identifiers().to_vec())
            .unwrap_or_default();

        let paste_item = if is_image && !is_archive {
            let mut item = create::files(
                identifiers,
                materialized.base_path.clone(),
                materialized.relative_path_list.clone(),
                materialized.file_info_tree_map.clone(),
                cleaned_extra,
            );
            if !payload.hash.is_empty() {
                item.hash = payload.hash.clone();
            }
            if payload.size > 0 {
                item.size = payload.size;
            }
            PasteItem::Images(item)
        } else {
            let mut item = create::files(
                identifiers,
                materialized.base_path.clone(),
                materialized.relative_path_list.clone(),
                materialized.file_info_tree_map.clone(),
                cleaned_extra,
            );
            if !payload.hash.is_empty() {
                item.hash = payload.hash.clone();
            }
            if payload.size > 0 {
                item.size = payload.size;
            }
            PasteItem::Files(item)
        };

        let final_size = paste_item.size();
        let final_hash = paste_item.hash().to_owned();
        let bound_paste = PasteData {
            id: local_paste_id,
            paste_appear_item: Some(paste_item),
            paste_collection: payload.collection.clone(),
            size: final_size,
            hash: final_hash,
            paste_state: paste_state::LOADED,
            ..placeholder_paste
        };

        let dao = Arc::clone(&self.paste_dao);
        let acc = account_id.to_owned();
        let paste_for_db = bound_paste.clone();
        let commit_res = tokio::task::spawn_blocking(move || {
            dao.complete_cloud_file_receive(&acc, &paste_for_db)
        })
        .await;

        match commit_res {
            Ok(Ok(CompleteFileReceiveOutcome::Committed)) => {
                let effective_write = write_to_pasteboard
                    && self.is_still_latest_for_clipboard(account_id, fallback.seq);
                self.remote_ingest.on_cloud_file_landed(
                    bound_paste.clone(),
                    origin,
                    effective_write,
                    allow_relay,
                );
                let stored = self.get_paste_by_id(local_paste_id).await;
                CloudBlobDownloadOutcome::Completed {
                    paste_data: stored.or(Some(bound_paste)),
                }
            }
            Ok(Ok(
                CompleteFileReceiveOutcome::Suppressed(_)
                | CompleteFileReceiveOutcome::NotFoundOrStale,
            )) => {
                self.cleanup_unfinalized_cloud_row(
                    local_paste_id,
                    &bound_paste,
                    &materialized.written_paths,
                )
                .await;
                self.delete_fallback(account_id, &payload.paste_uuid).await;
                CloudBlobDownloadOutcome::Suppressed
            }
            Ok(Err(err)) => {
                self.cleanup_unfinalized_cloud_row(
                    local_paste_id,
                    &bound_paste,
                    &materialized.written_paths,
                )
                .await;
                CloudBlobDownloadOutcome::Failed {
                    reason: format!("finalize_failed:{err}"),
                    retryable: true,
                }
            }
            Err(err) => {
                self.cleanup_unfinalized_cloud_row(
                    local_paste_id,
                    &bound_paste,
                    &materialized.written_paths,
                )
                .await;
                CloudBlobDownloadOutcome::Failed {
                    reason: format!("finalize_panic:{err}"),
                    retryable: true,
                }
            }
        }
    }

    fn select_external_destination(
        &self,
        total_size: i64,
        sync_to_download: bool,
    ) -> Option<PathBuf> {
        let mut probe_extra = ExtraInfo::new();
        if sync_to_download {
            probe_extra.insert(
                properties::SYNC_TO_DOWNLOAD.to_owned(),
                serde_json::Value::Bool(true),
            );
        }
        let probe_item = PasteItem::Files(FilesPasteItem {
            identifiers: Vec::new(),
            count: 1,
            hash: String::new(),
            size: total_size,
            base_path: None,
            file_info_tree_map: IndexMap::new(),
            relative_path_list: Vec::new(),
            extra_info: (!probe_extra.is_empty()).then_some(probe_extra),
        });
        let probe_paste = PasteData {
            paste_appear_item: Some(probe_item),
            ..PasteData::default()
        };
        match self
            .destination
            .select(&probe_paste, &self.user_data_path_provider)
        {
            Ok(dest) => dest,
            Err(err) => {
                warn!(
                    %err,
                    "External destination unavailable for cloud file; falling back to managed storage"
                );
                None
            }
        }
    }

    fn materialize_direct_blob_files(
        &self,
        coordinate: &PasteCoordinate,
        app_file_type: AppFileType,
        total_size: i64,
        sync_to_download: bool,
        blobs: &[CloudBlobDescriptor],
        temp_files_by_idx: &HashMap<i32, PathBuf>,
    ) -> io::Result<MaterializedFiles> {
        let destination_dir = self.select_external_destination(total_size, sync_to_download);
        let base_path = destination_dir
            .as_ref()
            .and_then(|d| d.to_str().map(str::to_owned));
        let managed_root = self.user_data_path_provider.resolve(app_file_type);

        if let Some(ref dir) = destination_dir {
            fs::create_dir_all(dir)?;
        }

        let mut relative_path_list = Vec::with_capacity(blobs.len());
        let mut file_info_tree_map = IndexMap::with_capacity(blobs.len());
        let mut written_paths = Vec::with_capacity(blobs.len());
        let mut used_names = HashSet::new();
        let mut reserved_keys = Vec::new();

        let res = (|| -> io::Result<()> {
            for blob in blobs {
                let raw_name = Path::new(&blob.file_name)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&blob.file_name);
                folder_archive::validate_path_segment(raw_name)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))?;
                let safe_name = sanitize_local_component(raw_name);
                let temp_src = &temp_files_by_idx[&blob.idx];

                let (resolved_name, relative_path, target_path) = if let Some(ref ext_dir) =
                    destination_dir
                {
                    let (shared_name, shared_target) = self.move_into_shared_destination(
                        temp_src,
                        ext_dir,
                        &safe_name,
                        &mut reserved_keys,
                    )?;
                    (shared_name.clone(), shared_name, shared_target)
                } else {
                    let unique = resolve_non_conflict_component(&safe_name, &mut used_names, true);
                    let rel = create_paste_relative_path(coordinate, &unique).replace('\\', "/");
                    let target = managed_root.join(&rel);
                    move_path_safely(temp_src, &target, true)?;
                    (unique, rel, target)
                };

                used_names.insert(resolved_name.to_ascii_lowercase());
                let tree = get_file_info_tree(&target_path)?;
                written_paths.push(target_path);
                relative_path_list.push(relative_path);
                file_info_tree_map.insert(resolved_name, tree);
            }
            Ok(())
        })();

        self.release_reserved_paths(&reserved_keys);
        if let Err(err) = res {
            remove_written_paths(&written_paths);
            return Err(err);
        }

        Ok(MaterializedFiles {
            base_path,
            relative_path_list,
            file_info_tree_map,
            written_paths,
        })
    }

    fn materialize_archive_blob(
        &self,
        paste_uuid: &str,
        coordinate: &PasteCoordinate,
        total_size: i64,
        sync_to_download: bool,
        archive_temp_path: &Path,
    ) -> Result<MaterializedFiles, MaterializeArchiveError> {
        let extract_staging = self
            .user_data_path_provider
            .resolve(AppFileType::Temp)
            .join(CLOUD_DL_TEMP_SUBDIR)
            .join(format!("extract_{}", sanitize_temp_token(paste_uuid)));
        let _ = fs::remove_dir_all(&extract_staging);

        let extracted = folder_archive::extract_safe_zip(
            archive_temp_path,
            &extract_staging,
            MAX_FOLDER_ARCHIVE_BYTES,
            MAX_FOLDER_ARCHIVE_FILES,
        )
        .map_err(MaterializeArchiveError::Archive)?;

        let effective_total = total_size.max(extracted.total_extracted_bytes as i64);
        let destination_dir = self.select_external_destination(effective_total, sync_to_download);
        let base_path = destination_dir
            .as_ref()
            .and_then(|d| d.to_str().map(str::to_owned));
        let managed_root = self.user_data_path_provider.resolve(AppFileType::File);

        if let Some(ref dir) = destination_dir {
            fs::create_dir_all(dir).map_err(MaterializeArchiveError::Io)?;
        }

        let mut top_entries: Vec<PathBuf> = fs::read_dir(&extract_staging)
            .map_err(MaterializeArchiveError::Io)?
            .collect::<io::Result<Vec<_>>>()
            .map_err(MaterializeArchiveError::Io)?
            .into_iter()
            .map(|e| e.path())
            .collect();
        top_entries.sort();

        let mut relative_path_list = Vec::with_capacity(top_entries.len());
        let mut file_info_tree_map = IndexMap::with_capacity(top_entries.len());
        let mut written_paths = Vec::with_capacity(top_entries.len());
        let mut reserved_keys = Vec::new();

        let move_res = (|| -> io::Result<()> {
            for staged_top in &top_entries {
                let raw_name =
                    staged_top
                        .file_name()
                        .and_then(|n| n.to_str())
                        .ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 entry")
                        })?;
                folder_archive::validate_path_segment(raw_name)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))?;
                let safe_name = sanitize_local_component(raw_name);

                let (resolved_name, relative_path, target_path) = if let Some(ref ext_dir) =
                    destination_dir
                {
                    let (shared_name, shared_target) = self.move_into_shared_destination(
                        staged_top,
                        ext_dir,
                        &safe_name,
                        &mut reserved_keys,
                    )?;
                    (shared_name.clone(), shared_name, shared_target)
                } else {
                    let rel = create_paste_relative_path(coordinate, &safe_name).replace('\\', "/");
                    let target = managed_root.join(&rel);
                    move_path_safely(staged_top, &target, true)?;
                    (safe_name, rel, target)
                };

                let tree = get_file_info_tree(&target_path)?;
                written_paths.push(target_path);
                relative_path_list.push(relative_path);
                file_info_tree_map.insert(resolved_name, tree);
            }
            Ok(())
        })();

        self.release_reserved_paths(&reserved_keys);
        let _ = fs::remove_dir_all(&extract_staging);

        if let Err(err) = move_res {
            remove_written_paths(&written_paths);
            return Err(MaterializeArchiveError::Io(err));
        }

        Ok(MaterializedFiles {
            base_path,
            relative_path_list,
            file_info_tree_map,
            written_paths,
        })
    }

    fn move_into_shared_destination(
        &self,
        src: &Path,
        destination_dir: &Path,
        raw_name: &str,
        reserved_keys: &mut Vec<PathBuf>,
    ) -> io::Result<(String, PathBuf)> {
        let mut taken = HashSet::new();
        for _ in 0..10_000 {
            let (resolved_name, target_path) = {
                let _dir_guard = lock(&self.destination_dir_lock);
                fs::create_dir_all(destination_dir)?;
                let mut reserved = lock(&self.reserved_destination_paths);
                let name =
                    resolve_non_conflict_component_with(raw_name, &mut taken, true, |cand| {
                        let path = destination_dir.join(cand);
                        !reserved.contains(&path) && fs::symlink_metadata(&path).is_err()
                    });
                let path = destination_dir.join(&name);
                reserved.insert(path.clone());
                reserved_keys.push(path.clone());
                (name, path)
            };

            let moved_direct = {
                let _dir_guard = lock(&self.destination_dir_lock);
                if fs::symlink_metadata(&target_path).is_ok() {
                    false
                } else {
                    fs::rename(src, &target_path).is_ok()
                }
            };
            if moved_direct {
                return Ok((resolved_name, target_path));
            }

            if fs::symlink_metadata(&target_path).is_ok() {
                lock(&self.reserved_destination_paths).remove(&target_path);
                reserved_keys.retain(|p| p != &target_path);
                continue;
            }

            // Cross-filesystem move fallback while keeping target_path reserved.
            match copy_path(src, &target_path) {
                Ok(()) => {
                    let _ = remove_path_any(src);
                    return Ok((resolved_name, target_path));
                }
                Err(err) => {
                    let _ = remove_path_any(&target_path);
                    return Err(err);
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "Unable to reserve unique filename for {raw_name} in {}",
                destination_dir.display()
            ),
        ))
    }

    fn release_reserved_paths(&self, reserved_keys: &[PathBuf]) {
        if reserved_keys.is_empty() {
            return;
        }
        let mut reserved = lock(&self.reserved_destination_paths);
        for key in reserved_keys {
            reserved.remove(key);
        }
    }

    fn blob_temp_file_path(&self, paste_uuid: &str, blob_idx: i32) -> PathBuf {
        self.user_data_path_provider
            .resolve(AppFileType::Temp)
            .join(CLOUD_DL_TEMP_SUBDIR)
            .join(format!(
                "{}_blob_{blob_idx}.tmp",
                sanitize_temp_token(paste_uuid)
            ))
    }

    fn cleanup_blob_temp_files(&self, paste_uuid: &str) {
        let token = sanitize_temp_token(paste_uuid);
        let dir = self
            .user_data_path_provider
            .resolve(AppFileType::Temp)
            .join(CLOUD_DL_TEMP_SUBDIR);
        let prefix = format!("{token}_blob_");
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && name.starts_with(&prefix)
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let extract_dir = dir.join(format!("extract_{token}"));
        let _ = fs::remove_dir_all(&extract_dir);
    }

    async fn cleanup_unfinalized_cloud_row(
        &self,
        local_paste_id: i64,
        paste: &PasteData,
        written_paths: &[PathBuf],
    ) {
        remove_written_paths(written_paths);
        let mut paste_with_id = paste.clone();
        paste_with_id.id = local_paste_id;
        self.user_data_path_provider
            .delete_paste_directories(&paste_with_id);
        let dao = Arc::clone(&self.paste_dao);
        let _ = tokio::task::spawn_blocking(move || dao.discard_file_receive(local_paste_id)).await;
    }

    fn compute_retry_delay_ms(&self, attempt: usize, retry_after_seconds: Option<u32>) -> u64 {
        let initial = self.config.initial_retry_delay_ms.max(1);
        let max_delay = self.config.max_retry_delay_ms.max(initial);
        let mult = self.config.retry_backoff_multiplier.max(1.0);
        let mut base = initial as f64;
        for _ in 1..attempt.max(1) {
            if base >= max_delay as f64 {
                break;
            }
            base = (base * mult).min(max_delay as f64);
        }
        let capped = (base.round() as u64).clamp(initial, max_delay);
        match retry_after_seconds.filter(|&s| s > 0) {
            Some(secs) => capped.max((u64::from(secs) * 1_000).min(300_000)),
            None => capped,
        }
    }

    fn is_account_entitled(&self, account_id: &str) -> bool {
        let snapshot = self.cloud_session.current_snapshot();
        snapshot.entitlement.has_cloud()
            && matches!(
                snapshot.state,
                CloudSessionState::SignedIn {
                    account_id: ref acc,
                    ..
                } if acc == account_id
            )
    }

    fn is_tombstoned_blocking(&self, account_id: &str, paste_uuid: &str) -> bool {
        if self
            .provisional_delete_store
            .as_ref()
            .is_some_and(|s| s.contains(account_id, paste_uuid))
        {
            return true;
        }
        self.cloud_sync_store
            .tombstones()
            .exists(account_id, paste_uuid)
            .unwrap_or(false)
    }

    async fn is_tombstoned(&self, account_id: &str, paste_uuid: &str) -> bool {
        if self
            .provisional_delete_store
            .as_ref()
            .is_some_and(|s| s.contains(account_id, paste_uuid))
        {
            return true;
        }
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let uuid = paste_uuid.to_owned();
        tokio::task::spawn_blocking(move || store.tombstones().exists(&acc, &uuid))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
    }

    async fn record_remote_tombstone(&self, account_id: &str, paste_uuid: &str) {
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let uuid = paste_uuid.to_owned();
        let now = (self.clock_ms)();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = store.tombstones().upsert(&acc, &uuid, now);
            let _ = store.pending_fallbacks().delete(&acc, &uuid);
        })
        .await;
    }

    async fn delete_fallback(&self, account_id: &str, paste_uuid: &str) {
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let uuid = paste_uuid.to_owned();
        let _ = tokio::task::spawn_blocking(move || store.pending_fallbacks().delete(&acc, &uuid))
            .await;
    }

    async fn get_fallback(
        &self,
        account_id: &str,
        paste_uuid: &str,
    ) -> Option<CloudPendingFallback> {
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let uuid = paste_uuid.to_owned();
        tokio::task::spawn_blocking(move || store.pending_fallbacks().get(&acc, &uuid))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    }

    async fn get_paste_by_uuid(&self, paste_uuid: &str) -> Option<PasteData> {
        let dao = Arc::clone(&self.paste_dao);
        let uuid = paste_uuid.to_owned();
        tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data_by_uuid(&uuid))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    }

    async fn get_paste_by_id(&self, local_id: i64) -> Option<PasteData> {
        let dao = Arc::clone(&self.paste_dao);
        tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(local_id))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    }
}

enum BlobBatchDownloadResult {
    Success(HashMap<i32, PathBuf>),
    ItemDeleted,
    NotFound,
    Failed { reason: String, retryable: bool },
}

enum TargetFetchResult {
    Ready(HashMap<i32, CloudDownloadTarget>),
    ItemDeleted,
    NotFound,
    Failed { reason: String, retryable: bool },
}

enum SingleBlobResult {
    Ok,
    ItemDeleted,
    NotFound,
    Failed { reason: String, retryable: bool },
}

enum MaterializeArchiveError {
    Archive(folder_archive::CloudArchiveError),
    Io(io::Error),
}

struct MaterializedFiles {
    base_path: Option<String>,
    relative_path_list: Vec<String>,
    file_info_tree_map: IndexMap<String, FileInfoTree>,
    written_paths: Vec<PathBuf>,
}

struct DownloadFinishGuard {
    paste_uuid: String,
    tracker: Arc<CloudTransferStateTracker>,
}

impl Drop for DownloadFinishGuard {
    fn drop(&mut self) {
        self.tracker.finish_transfer(&self.paste_uuid);
    }
}

async fn is_completed_verified_temp_file(path: &Path, blob: &CloudBlobDescriptor) -> bool {
    let path_owned = path.to_path_buf();
    let expected_size = blob.size.max(0) as u64;
    let expected_sha = blob.sha256.clone();
    tokio::task::spawn_blocking(move || {
        let Ok(meta) = fs::symlink_metadata(&path_owned) else {
            return false;
        };
        if !meta.is_file() || meta.len() != expected_size {
            return false;
        }
        let Ok(mut file) = File::open(&path_owned) else {
            return false;
        };
        let Ok((sha, size)) = compute_sha256_hex_and_size(&mut file) else {
            return false;
        };
        size == expected_size && verify_plaintext_sha256(&sha, &expected_sha).is_ok()
    })
    .await
    .ok()
    .unwrap_or(false)
}

fn strip_cloud_pending_extra_info(extra: Option<&ExtraInfo>) -> Option<ExtraInfo> {
    let mut map = extra?.clone();
    map.shift_remove(properties::CLOUD_ORIGINAL_PENDING);
    map.shift_remove(properties::CLOUD_ORIGINAL_COUNT);
    (!map.is_empty()).then_some(map)
}

fn sanitize_temp_token(paste_uuid: &str) -> String {
    let clean: String = paste_uuid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "item".to_owned()
    } else {
        clean
    }
}

fn move_path_safely(src: &Path, dest: &Path, allow_overwrite: bool) -> io::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if allow_overwrite && fs::symlink_metadata(dest).is_ok() {
        remove_path_any(dest)?;
    }
    if fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    // Cross-volume fallback: stream copy then delete source.
    copy_path(src, dest)?;
    let _ = remove_path_any(src);
    Ok(())
}

fn remove_path_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn remove_written_paths(paths: &[PathBuf]) {
    for path in paths {
        let _ = remove_path_any(path);
    }
}
