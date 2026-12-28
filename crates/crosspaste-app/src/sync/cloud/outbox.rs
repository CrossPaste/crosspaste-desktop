//! Persistent outbound sync queue for CrossPaste Cloud (`CloudOutboxEntity`).
//!
//! Responsibilities:
//! - Persists uploads (`UPSERT` / `PATCH_MANIFEST`) and explicit user deletes (`DELETE`) keyed
//!   uniquely by `(accountId, pasteUuid)`.
//! - Startup scan resets interrupted `IN_FLIGHT` entries to `PENDING` and drains due entries with
//!   exponential backoff (honoring HTTP 429 `Retry-After`).
//! - Only locally originated (`remote == false`) items may upload; repeat sends / LAN fallbacks
//!   reuse the canonical `pasteUuid` via `GET` + `PATCH /manifest` (`expectedSeq` optimistic lock),
//!   falling back to `PUT /v1/items/{pasteUuid}` on `404`.
//! - Terminal `409 item_deleted` / `deleted == true` immediately stops retries and atomically
//!   persists a local `CloudTombstoneEntity` so deleted items can never resurrect.
//! - Uses version-guarded `complete_in_flight` / `mark_retry` / `mark_failed` so an in-flight
//!   upload finishing after a concurrent `DELETE` or edit cancellation never clobbers newer intent.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::codec::{base64_decode, base64_encode};
use crosspaste_core::paste::{
    FileInfoTree, FilesPasteItem, ImagesPasteItem, PasteCollection, PasteData, PasteItem,
    PasteType, paste_state,
};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_crypto::cloud_envelope::{
    CloudBlobDescriptor, CloudBlobKind, CloudEnvelopeError, CloudItemPayloadV1,
    CloudLargePayloadBodyV1, DEFAULT_CHUNK_SIZE_BYTES, MAX_INLINE_CIPHER_BYTES,
    MAX_THUMBNAIL_BYTES, V1_OVERHEAD_BYTES, compute_encrypted_blob_size,
    compute_sha256_hex_and_size, encrypt_payload_v1,
};
use crosspaste_storage::cloud::{
    CloudOutboxEnqueue, CloudOutboxEntry, CloudOutboxOperation, CloudOutboxStatus,
    SqlCloudSyncStore,
};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use indexmap::IndexMap;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use crate::account::{
    CloudBlobDeclaration, CloudBlobTransferClient, CloudBlobUploadRequest, CloudContentKey,
    CloudContentKeyManager, CloudFailure, CloudItemKind, CloudItemUpsertRequest,
    CloudManifestMergeResult, CloudResult, CloudSession, CloudSessionState, CloudSyncApi,
    ContentKeyResolution, DEFAULT_MANIFEST_MERGE_MAX_ATTEMPTS, ERROR_PRESIGNED_EXPIRED,
    ERROR_SOURCE_MODIFIED, MAX_BLOBS_PER_ITEM, expand_item_target_scope,
};
use crate::concurrency::lock;
use crate::sync::cloud::folder_archive::{
    self, CloudArchiveErrorReason, MAX_FOLDER_ARCHIVE_BYTES, MAX_FOLDER_ARCHIVE_FILES,
};
use crate::sync::cloud::state::{
    CloudSyncNotice, CloudTransferDirection, CloudTransferStateTracker,
};
use crate::sync::cloud::thumbnail::{
    CloudImageThumbnailEncoder, DEFAULT_THUMBNAIL_MAX_DIMENSION, NoOpCloudImageThumbnailEncoder,
};
use crate::sync::peer_router::{
    DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_IMAGE_BYTES, DEFAULT_MAX_NON_FILE_BYTES,
};

/// Builds the inline `CloudItemPayloadV1` manifest for a non-file local paste.
pub(crate) fn build_inline_cloud_payload(
    paste_data: &PasteData,
    paste_uuid: &str,
    target_scope: &CloudTargetScope,
) -> CloudItemPayloadV1 {
    CloudItemPayloadV1 {
        schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
        paste_uuid: paste_uuid.to_owned(),
        paste_type: paste_data.paste_type,
        source: paste_data.source.clone(),
        size: paste_data.size,
        hash: paste_data.hash.clone(),
        origin_create_time: paste_data.create_time,
        target_scope: Some(target_scope.clone()),
        appear_item: paste_data.paste_appear_item.clone(),
        collection: paste_data.paste_collection.clone(),
        thumbnail_base64: None,
        blobs: Vec::new(),
        content_revision: None,
    }
}

/// Checks whether the serialized inline manifest plus `CloudEnvelope` v1 framing overhead fits
/// within the 64 KiB `inlineCipher` limit.
#[allow(dead_code)]
pub(crate) fn fits_inline_cloud_cipher_limit(
    paste_data: &PasteData,
    target_scope: &CloudTargetScope,
) -> Result<bool, CloudEnvelopeError> {
    let payload = build_inline_cloud_payload(paste_data, &paste_data.paste_uuid, target_scope);
    let encoded_json = payload.encode_to_json()?;
    Ok(encoded_json.len().saturating_add(V1_OVERHEAD_BYTES) <= MAX_INLINE_CIPHER_BYTES)
}

/// Retry and batch parameters for [`CloudOutbox`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloudOutboxConfig {
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub backoff_multiplier: f64,
    pub max_retry_attempts: i32,
    pub batch_size: i64,
    pub max_retry_after_ms: u64,
    pub max_inline_blob_retry_attempts: usize,
    pub blob_retry_delay_ms: u64,
    pub presigned_refresh_slack_seconds: i64,
}

impl Default for CloudOutboxConfig {
    fn default() -> Self {
        Self {
            initial_backoff_ms: 1_000,
            max_backoff_ms: 300_000,
            backoff_multiplier: 2.0,
            max_retry_attempts: 12,
            batch_size: 20,
            max_retry_after_ms: 300_000,
            max_inline_blob_retry_attempts: 3,
            blob_retry_delay_ms: 1_000,
            presigned_refresh_slack_seconds: 15,
        }
    }
}

/// Optional media / R2 blob dependencies for [`CloudOutbox`].
pub struct CloudOutboxMediaDeps {
    pub blob_transfer_client: Arc<dyn CloudBlobTransferClient>,
    pub user_data_path_provider: Arc<UserDataPathProvider>,
    pub thumbnail_encoder: Arc<dyn CloudImageThumbnailEncoder>,
    pub transfer_state_tracker: Arc<CloudTransferStateTracker>,
}

/// Persistent SQLite-backed outbound cloud sync worker.
pub struct CloudOutbox {
    cloud_session: Arc<CloudSession>,
    sync_api: Arc<dyn CloudSyncApi>,
    content_key_manager: Arc<CloudContentKeyManager>,
    cloud_sync_store: Arc<SqlCloudSyncStore>,
    paste_dao: Arc<SqlPasteDao>,
    blob_transfer_client: Option<Arc<dyn CloudBlobTransferClient>>,
    user_data_path_provider: Option<Arc<UserDataPathProvider>>,
    thumbnail_encoder: Arc<dyn CloudImageThumbnailEncoder>,
    transfer_state_tracker: Arc<CloudTransferStateTracker>,
    config: CloudOutboxConfig,
    clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    runner: Mutex<Option<JoinHandle<()>>>,
    wake_tx: watch::Sender<u64>,
}

impl CloudOutbox {
    pub fn new(
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        content_key_manager: Arc<CloudContentKeyManager>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        paste_dao: Arc<SqlPasteDao>,
        config: CloudOutboxConfig,
    ) -> Arc<Self> {
        Self::with_clock_and_media(
            cloud_session,
            sync_api,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            None,
            config,
            Arc::new(now_epoch_millis),
        )
    }

    pub fn new_with_media(
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        content_key_manager: Arc<CloudContentKeyManager>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        paste_dao: Arc<SqlPasteDao>,
        media: CloudOutboxMediaDeps,
        config: CloudOutboxConfig,
    ) -> Arc<Self> {
        Self::with_clock_and_media(
            cloud_session,
            sync_api,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            Some(media),
            config,
            Arc::new(now_epoch_millis),
        )
    }

    pub fn with_clock(
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        content_key_manager: Arc<CloudContentKeyManager>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        paste_dao: Arc<SqlPasteDao>,
        config: CloudOutboxConfig,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        Self::with_clock_and_media(
            cloud_session,
            sync_api,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            None,
            config,
            clock_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_clock_and_media(
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        content_key_manager: Arc<CloudContentKeyManager>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        paste_dao: Arc<SqlPasteDao>,
        media: Option<CloudOutboxMediaDeps>,
        config: CloudOutboxConfig,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        let (wake_tx, _) = watch::channel(0u64);
        let (
            blob_transfer_client,
            user_data_path_provider,
            thumbnail_encoder,
            transfer_state_tracker,
        ) = match media {
            Some(m) => (
                Some(m.blob_transfer_client),
                Some(m.user_data_path_provider),
                m.thumbnail_encoder,
                m.transfer_state_tracker,
            ),
            None => (
                None,
                None,
                Arc::new(NoOpCloudImageThumbnailEncoder) as Arc<dyn CloudImageThumbnailEncoder>,
                Arc::new(CloudTransferStateTracker::new()),
            ),
        };
        Arc::new(Self {
            cloud_session,
            sync_api,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            blob_transfer_client,
            user_data_path_provider,
            thumbnail_encoder,
            transfer_state_tracker,
            config,
            clock_ms,
            runner: Mutex::new(None),
            wake_tx,
        })
    }

    pub fn transfer_state_tracker(&self) -> &Arc<CloudTransferStateTracker> {
        &self.transfer_state_tracker
    }

    pub fn has_media_support(&self) -> bool {
        self.blob_transfer_client.is_some() && self.user_data_path_provider.is_some()
    }

    /// Starts observing entitled signed-in accounts and draining `CloudOutboxEntity`. Idempotent.
    pub fn start(self: &Arc<Self>) {
        let mut runner = lock(&self.runner);
        if runner.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let this = Arc::clone(self);
        *runner = Some(tokio::spawn(async move {
            this.run_session_observer().await;
        }));
    }

    /// Stops background draining. Idempotent.
    pub async fn stop(&self) {
        let handle = { lock(&self.runner).take() };
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
    }

    /// Wakes the background worker immediately to drain newly enqueued or due rows.
    pub fn wake_now(&self) {
        self.wake_tx.send_modify(|seq| {
            *seq = seq.wrapping_add(1);
        });
    }

    /// Enqueues a cloud upload or manifest scope expansion for `(account_id, paste_uuid)`.
    /// Returns `None` without enqueuing if a local delete tombstone already exists.
    pub fn enqueue_upload(
        &self,
        account_id: &str,
        paste_uuid: &str,
        local_paste_id: Option<i64>,
        target_scope: CloudTargetScope,
        prefer_manifest_patch: bool,
    ) -> Option<CloudOutboxEntry> {
        let trimmed_account = account_id.trim();
        let trimmed_uuid = paste_uuid.trim();
        if trimmed_account.is_empty() || trimmed_uuid.is_empty() {
            return None;
        }
        if self
            .cloud_sync_store
            .tombstones()
            .exists(trimmed_account, trimmed_uuid)
            .unwrap_or(false)
        {
            debug!(
                paste_uuid = trimmed_uuid,
                account = trimmed_account,
                "Skipping CloudOutbox upload enqueue for tombstoned pasteUuid"
            );
            return None;
        }
        let now = (self.clock_ms)();
        let operation = if prefer_manifest_patch {
            CloudOutboxOperation::PatchManifest
        } else {
            CloudOutboxOperation::Upsert
        };
        let entry = self
            .cloud_sync_store
            .outbox()
            .enqueue(&CloudOutboxEnqueue {
                account_id: trimmed_account,
                paste_uuid: trimmed_uuid,
                local_paste_id,
                operation,
                target_scope,
                next_attempt_at: now,
                now,
                replace_target_scope: false,
            })
            .ok()?;
        self.wake_now();
        Some(entry)
    }

    /// Cancels any non-`DELETE` outbox row for `(account_id, paste_uuid)` after an in-place local
    /// content edit changes the paste body. Existing `DELETE` rows are never touched.
    pub fn cancel_pending_upload_for_edited_paste(&self, account_id: &str, paste_uuid: &str) {
        let trimmed_account = account_id.trim();
        let trimmed_uuid = paste_uuid.trim();
        if trimmed_account.is_empty() || trimmed_uuid.is_empty() {
            return;
        }
        match self
            .cloud_sync_store
            .outbox()
            .cancel_non_delete_returning(trimmed_account, trimmed_uuid)
        {
            Ok(Some(cancelled)) => {
                self.cleanup_upload_checkpoint_for_outbox_sync(
                    &cancelled.account_id,
                    &cancelled.paste_uuid,
                    Some(cancelled.id),
                );
            }
            Ok(None) => {}
            Err(err) => {
                warn!(
                    paste_uuid = trimmed_uuid,
                    error = %err,
                    "Failed to cancel stale pre-edit CloudOutbox upload"
                );
            }
        }
    }

    /// Cancels all non-`DELETE` outbox rows matching `paste_uuid` and/or `local_paste_id` across
    /// **all** accounts after an in-place local content edit (even while signed out or switched
    /// to another account). Existing `DELETE` rows are never touched.
    pub fn cancel_pending_uploads_for_edited_paste_all_accounts(
        &self,
        paste_uuid: Option<&str>,
        local_paste_id: Option<i64>,
    ) {
        match self
            .cloud_sync_store
            .outbox()
            .cancel_non_delete_for_paste_all_accounts_returning(paste_uuid, local_paste_id)
        {
            Ok(cancelled_entries) => {
                for cancelled in cancelled_entries {
                    self.cleanup_upload_checkpoint_for_outbox_sync(
                        &cancelled.account_id,
                        &cancelled.paste_uuid,
                        Some(cancelled.id),
                    );
                }
            }
            Err(err) => {
                warn!(
                    ?paste_uuid,
                    ?local_paste_id,
                    error = %err,
                    "Failed to cancel stale pre-edit CloudOutbox uploads across accounts"
                );
            }
        }
    }

    /// Atomically persists a local `CloudTombstoneEntity`, clears any `CloudPendingFallbackEntity`,
    /// and enqueues/overwrites the outbox entry with `DELETE` inside one SQLite transaction.
    pub fn enqueue_user_delete(
        &self,
        account_id: &str,
        paste_uuid: &str,
    ) -> Option<CloudOutboxEntry> {
        let trimmed_account = account_id.trim();
        let trimmed_uuid = paste_uuid.trim();
        if trimmed_account.is_empty() || trimmed_uuid.is_empty() {
            return None;
        }
        let now = (self.clock_ms)();
        let entry = match self
            .cloud_sync_store
            .record_local_delete_tombstone_and_enqueue(trimmed_account, trimmed_uuid, now)
        {
            Ok(entry) => entry,
            Err(err) => {
                error!(
                    paste_uuid = trimmed_uuid,
                    error = %err,
                    "Failed to record local delete tombstone and enqueue DELETE"
                );
                return None;
            }
        };
        self.cleanup_upload_checkpoint_for_outbox_sync(trimmed_account, trimmed_uuid, None);
        self.wake_now();
        Some(entry)
    }

    /// Drains all currently due outbox entries for `account_id` once. Returns the number of
    /// entries attempted in this pass. Safe to call directly in deterministic tests.
    pub async fn drain_due_once(&self, account_id: &str) -> usize {
        if account_id.trim().is_empty() {
            return 0;
        }
        let mut processed = 0usize;
        loop {
            if !self.is_account_entitled(account_id) {
                return processed;
            }
            let now = (self.clock_ms)();
            let store = Arc::clone(&self.cloud_sync_store);
            let acc = account_id.to_owned();
            let batch_size = self.config.batch_size;
            let due_entries =
                tokio::task::spawn_blocking(move || store.outbox().list_due(&acc, now, batch_size))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
            if due_entries.is_empty() {
                return processed;
            }
            let mut made_progress = false;
            for entry in due_entries {
                if !self.is_account_entitled(account_id) {
                    return processed;
                }
                let claim_now = (self.clock_ms)();
                let store = Arc::clone(&self.cloud_sync_store);
                let id = entry.id;
                let claimed = tokio::task::spawn_blocking(move || {
                    store.outbox().mark_in_flight(id, claim_now)
                })
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
                let Some(claimed) = claimed else {
                    continue;
                };
                made_progress = true;
                processed += 1;
                if self.process_entry(claimed).await {
                    return processed;
                }
            }
            if !made_progress {
                return processed;
            }
        }
    }

    pub(crate) fn compute_backoff_delay_ms(
        &self,
        attempt_count: i32,
        retry_after_seconds: Option<u32>,
    ) -> u64 {
        let normalized_attempt = attempt_count.max(1) as u32;
        let initial = self.config.initial_backoff_ms.max(1);
        let max_delay = self.config.max_backoff_ms.max(initial);
        let multiplier = self.config.backoff_multiplier.max(1.0);

        let mut base = initial as f64;
        for _ in 1..normalized_attempt {
            if base >= max_delay as f64 {
                break;
            }
            base = (base * multiplier).min(max_delay as f64);
        }
        let capped = (base.round() as u64).clamp(initial, max_delay);
        match retry_after_seconds.filter(|&s| s > 0) {
            Some(secs) => {
                let retry_ms = (u64::from(secs) * 1_000).min(self.config.max_retry_after_ms);
                capped.max(retry_ms)
            }
            None => capped,
        }
    }

    async fn run_session_observer(self: Arc<Self>) {
        struct AbortOnDrop(JoinHandle<()>);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }

        let mut rx = self.cloud_session.subscribe();
        let mut active_account: Option<String> = None;
        let mut account_task: Option<AbortOnDrop> = None;

        loop {
            let next_account = entitled_account_id(&rx.borrow_and_update());
            if next_account != active_account {
                drop(account_task.take());
                active_account = next_account.clone();
                if let Some(acc) = next_account {
                    let this = Arc::clone(&self);
                    account_task = Some(AbortOnDrop(tokio::spawn(async move {
                        this.run_account_loop(acc).await;
                    })));
                }
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
        drop(account_task.take());
    }

    async fn run_account_loop(self: Arc<Self>, account_id: String) {
        let reset_now = (self.clock_ms)();
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.clone();
        match tokio::task::spawn_blocking(move || {
            store.outbox().reset_in_flight_to_pending(&acc, reset_now)
        })
        .await
        {
            Ok(Ok(count)) if count > 0 => {
                info!(
                    count,
                    account = %account_id,
                    "Reset interrupted IN_FLIGHT CloudOutbox entries to PENDING"
                );
            }
            Ok(Err(err)) => {
                error!(
                    account = %account_id,
                    error = %err,
                    "Failed to reset IN_FLIGHT CloudOutbox entries"
                );
            }
            _ => {}
        }

        let mut wake_rx = self.wake_tx.subscribe();
        while self.is_account_entitled(&account_id) {
            let _ = wake_rx.borrow_and_update();
            let _ = self.drain_due_once(&account_id).await;
            if !self.is_account_entitled(&account_id) {
                break;
            }
            let delay_ms = self.next_pending_delay_ms(&account_id).await;
            match delay_ms {
                None => {
                    if wake_rx.changed().await.is_err() {
                        break;
                    }
                }
                Some(0) => {
                    tokio::task::yield_now().await;
                }
                Some(ms) => {
                    tokio::select! {
                        biased;
                        res = wake_rx.changed() => {
                            if res.is_err() {
                                break;
                            }
                        }
                        () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                    }
                }
            }
        }
    }

    async fn next_pending_delay_ms(&self, account_id: &str) -> Option<u64> {
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let entries = tokio::task::spawn_blocking(move || store.outbox().list_by_account(&acc))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let earliest = entries
            .into_iter()
            .filter(|e| e.status == CloudOutboxStatus::Pending)
            .map(|e| e.next_attempt_at)
            .min()?;
        let now = (self.clock_ms)();
        Some(earliest.saturating_sub(now).max(0) as u64)
    }

    /// Executes one claimed `IN_FLIGHT` entry. Returns `true` when the caller should stop the
    /// current drain batch (e.g. session signed out).
    async fn process_entry(&self, entry: CloudOutboxEntry) -> bool {
        match entry.operation {
            CloudOutboxOperation::Delete => self.process_delete(entry).await,
            CloudOutboxOperation::Upsert | CloudOutboxOperation::PatchManifest => {
                self.process_upload(entry).await
            }
        }
    }

    async fn process_delete(&self, entry: CloudOutboxEntry) -> bool {
        self.cleanup_upload_checkpoint_for_outbox(&entry.account_id, &entry.paste_uuid, None)
            .await;
        let now = (self.clock_ms)();
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = entry.account_id.clone();
        let uuid = entry.paste_uuid.clone();
        let _ =
            tokio::task::spawn_blocking(move || store.tombstones().upsert(&acc, &uuid, now)).await;

        match self.sync_api.delete_item(&entry.paste_uuid).await {
            CloudResult::Ok(()) => {
                self.complete_in_flight(entry.id, entry.version).await;
                false
            }
            CloudResult::SignedOut { code } => {
                self.requeue_entry(&entry, &code, None, false).await;
                true
            }
            CloudResult::ClockSkew { .. } => {
                self.requeue_entry(&entry, "clock_skew", None, true).await;
                false
            }
            CloudResult::Failed(failure) => {
                if failure.is_not_found() || failure.is_item_deleted() {
                    self.complete_in_flight(entry.id, entry.version).await;
                } else if failure.is_retryable() {
                    self.requeue_or_fail(&entry, &failure.describe(), failure.retry_after_seconds)
                        .await;
                } else {
                    self.mark_terminal_failure(&entry, &failure.describe())
                        .await;
                }
                false
            }
        }
    }

    async fn process_upload(&self, entry: CloudOutboxEntry) -> bool {
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = entry.account_id.clone();
        let uuid = entry.paste_uuid.clone();
        let tombstoned =
            tokio::task::spawn_blocking(move || store.tombstones().exists(&acc, &uuid))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(false);
        if tombstoned {
            debug!(
                paste_uuid = %entry.paste_uuid,
                "Dropping CloudOutbox upload for tombstoned pasteUuid"
            );
            self.cleanup_upload_checkpoint_for_outbox(
                &entry.account_id,
                &entry.paste_uuid,
                Some(entry.id),
            )
            .await;
            self.complete_in_flight(entry.id, entry.version).await;
            return false;
        }

        let Some(paste_data) = self.load_local_paste_for_upload(&entry).await else {
            debug!(
                paste_uuid = %entry.paste_uuid,
                "Dropping CloudOutbox upload for missing/deleted/ineligible local paste"
            );
            self.cleanup_upload_checkpoint_for_outbox(
                &entry.account_id,
                &entry.paste_uuid,
                Some(entry.id),
            )
            .await;
            self.complete_in_flight(entry.id, entry.version).await;
            return false;
        };

        let Some(kind) = CloudItemKind::from_paste_type(paste_data.paste_type()) else {
            self.mark_terminal_failure(
                &entry,
                &format!("unsupported_paste_type:{}", paste_data.paste_type),
            )
            .await;
            return false;
        };

        let local_snapshot_for_patch = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: entry.paste_uuid.clone(),
            paste_type: paste_data.paste_type,
            source: paste_data.source.clone(),
            size: paste_data.size,
            hash: paste_data.hash.clone(),
            origin_create_time: paste_data.create_time,
            target_scope: Some(entry.target_scope.clone()),
            appear_item: if paste_data.is_file_type() {
                None
            } else {
                paste_data.paste_appear_item.clone()
            },
            collection: if paste_data.is_file_type() {
                PasteCollection::default()
            } else {
                paste_data.paste_collection.clone()
            },
            thumbnail_base64: None,
            blobs: Vec::new(),
            content_revision: None,
        };

        let should_try_manifest_patch_first = entry.operation
            == CloudOutboxOperation::PatchManifest
            || matches!(entry.target_scope, CloudTargetScope::IncludeDevices { .. });

        if !self.ensure_still_owned_in_flight_or_cleanup(&entry).await {
            return false;
        }

        if should_try_manifest_patch_first {
            let merge_result = self
                .run_manifest_patch_merge(&entry, Some(&local_snapshot_for_patch))
                .await;
            match merge_result {
                CloudManifestMergeResult::Updated { .. } => {
                    self.cleanup_upload_checkpoint_for_outbox(
                        &entry.account_id,
                        &entry.paste_uuid,
                        Some(entry.id),
                    )
                    .await;
                    self.complete_in_flight(entry.id, entry.version).await;
                    return false;
                }
                CloudManifestMergeResult::ItemDeleted { .. } => {
                    self.cleanup_upload_checkpoint_for_outbox(
                        &entry.account_id,
                        &entry.paste_uuid,
                        Some(entry.id),
                    )
                    .await;
                    self.record_remote_tombstone_and_complete(&entry).await;
                    return false;
                }
                CloudManifestMergeResult::SignedOut { code } => {
                    self.requeue_entry(&entry, &code, None, false).await;
                    return true;
                }
                CloudManifestMergeResult::NotFound { .. } => {
                    // Item does not exist on server yet; fall through to PUT.
                }
                CloudManifestMergeResult::Failed(failure) => {
                    if failure.code.as_deref() == Some("inline_cipher_too_large") {
                        // Stage B rejects adding a PAYLOAD blob to an already-existing inline-only
                        // itemId. Because `inline_cipher_too_large` only fires after GET confirmed
                        // the item exists on the server, stop immediately and surface a clear error.
                        self.transfer_state_tracker.emit_notice(
                            CloudSyncNotice::EditedInlineContentTooLarge {
                                paste_uuid: entry.paste_uuid.clone(),
                                actual_bytes: paste_data.size,
                                max_bytes: MAX_INLINE_CIPHER_BYTES as i64,
                            },
                        );
                        self.mark_terminal_failure(
                            &entry,
                            "edited_inline_item_exceeds_64kib_limit",
                        )
                        .await;
                        return false;
                    }
                    self.handle_manifest_merge_failure(&entry, &paste_data, failure, false)
                        .await;
                    return false;
                }
            }
        }

        // Reuse the persisted byte-exact PUT request snapshot across retries, app restarts, and
        // mid-upload recipient scope expansions so Stage B `putMatchesExisting` matches identical
        // `inlineCipher` + `blobs` declarations when recovering an unfinished upload.
        let prepared =
            if let Some(reused) = self.load_persisted_upload(&entry, &paste_data, kind).await {
                reused
            } else {
                match self.check_in_flight_ownership(&entry).await {
                    InFlightOwnership::Owned => {
                        self.cleanup_upload_checkpoint_for_outbox(
                            &entry.account_id,
                            &entry.paste_uuid,
                            None,
                        )
                        .await;
                    }
                    InFlightOwnership::SupersededSameRow => return false,
                    InFlightOwnership::CancelledOrReplaced => {
                        self.cleanup_upload_checkpoint_for_outbox(
                            &entry.account_id,
                            &entry.paste_uuid,
                            Some(entry.id),
                        )
                        .await;
                        return false;
                    }
                }
                let content_key = match self
                    .content_key_manager
                    .resolve_encrypt_key(&entry.account_id)
                    .await
                {
                    ContentKeyResolution::Ready(key) => key,
                    ContentKeyResolution::SignedOut { code } => {
                        self.requeue_entry(&entry, &code, None, false).await;
                        return true;
                    }
                    ContentKeyResolution::ClockSkew { .. } => {
                        self.requeue_entry(&entry, "clock_skew", None, true).await;
                        return false;
                    }
                    ContentKeyResolution::Failed(failure) => {
                        if failure.is_subscription_required() {
                            self.transfer_state_tracker.emit_notice(
                                CloudSyncNotice::SubscriptionRequired {
                                    paste_uuid: entry.paste_uuid.clone(),
                                    message: failure.message.clone(),
                                },
                            );
                            self.mark_terminal_failure(&entry, &failure.describe())
                                .await;
                        } else if failure.is_retryable() {
                            self.requeue_or_fail(
                                &entry,
                                &failure.describe(),
                                failure.retry_after_seconds,
                            )
                            .await;
                        } else {
                            self.mark_terminal_failure(&entry, &failure.describe())
                                .await;
                        }
                        return false;
                    }
                    ContentKeyResolution::KeyMismatch { .. } => {
                        self.mark_terminal_failure(&entry, "content_key_mismatch")
                            .await;
                        return false;
                    }
                };

                let prepared = match self
                    .prepare_upload(&entry, &paste_data, kind, content_key)
                    .await
                {
                    PrepareUploadOutcome::Ready(prepared) => *prepared,
                    PrepareUploadOutcome::SkipDropped(reason) => {
                        debug!(
                            paste_uuid = %entry.paste_uuid,
                            %reason,
                            "Dropping CloudOutbox upload"
                        );
                        self.complete_in_flight(entry.id, entry.version).await;
                        return false;
                    }
                    PrepareUploadOutcome::TerminalError { error_code, notice } => {
                        if let Some(notice) = notice {
                            self.transfer_state_tracker.emit_notice(notice);
                        }
                        self.mark_terminal_failure(&entry, &error_code).await;
                        return false;
                    }
                };

                // Re-verify ownership right before persisting the new checkpoint so an edit
                // cancellation or recipient expansion racing with `prepare_upload` never leaves
                // orphaned plaintext temp files or stale checkpoints on disk.
                match self.check_in_flight_ownership(&entry).await {
                    InFlightOwnership::Owned => {
                        // Persist the exact encrypted manifest + blob declarations BEFORE the first
                        // PUT so retries and restarts replay byte-for-byte identical requests.
                        self.save_persisted_upload(&entry, &paste_data, &prepared)
                            .await;
                        prepared
                    }
                    InFlightOwnership::SupersededSameRow => {
                        remove_temp_paths_async(prepared.temp_paths_to_clean).await;
                        return false;
                    }
                    InFlightOwnership::CancelledOrReplaced => {
                        remove_temp_paths_async(prepared.temp_paths_to_clean).await;
                        self.cleanup_upload_checkpoint_for_outbox(
                            &entry.account_id,
                            &entry.paste_uuid,
                            Some(entry.id),
                        )
                        .await;
                        return false;
                    }
                }
            };

        let _progress_guard = UploadProgressGuard {
            paste_uuid: entry.paste_uuid.clone(),
            tracker: Arc::clone(&self.transfer_state_tracker),
        };
        self.execute_prepared_upload(&entry, &paste_data, &local_snapshot_for_patch, prepared)
            .await
    }

    async fn prepare_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        kind: CloudItemKind,
        content_key: CloudContentKey,
    ) -> PrepareUploadOutcome {
        let quota_max = self
            .cloud_session
            .current_snapshot()
            .entitlement
            .quota
            .max_item_bytes;
        let paste_type = paste_data.paste_type();
        let type_hard_limit = match paste_type {
            PasteType::IMAGE => DEFAULT_MAX_IMAGE_BYTES,
            PasteType::FILE => DEFAULT_MAX_FILE_BYTES,
            _ => DEFAULT_MAX_NON_FILE_BYTES,
        };
        let effective_hard_limit = if quota_max > 0 {
            type_hard_limit.min(quota_max)
        } else {
            type_hard_limit
        };

        let outcome = if !paste_data.is_file_type() {
            self.prepare_non_file_upload(entry, paste_data, kind, content_key, effective_hard_limit)
                .await
        } else if paste_type == PasteType::IMAGE {
            self.prepare_image_upload(entry, paste_data, kind, content_key, effective_hard_limit)
                .await
        } else {
            self.prepare_file_or_folder_upload(
                entry,
                paste_data,
                kind,
                content_key,
                effective_hard_limit,
            )
            .await
        };

        let PrepareUploadOutcome::Ready(prepared) = outcome else {
            return outcome;
        };

        // Stage B enforces `inlineBytes + sum(blob.cipherSize) <= quota.maxItemBytes`. Validate
        // total ciphertext size before issuing PUT so exact-boundary items (e.g. 100 MiB plaintext
        // whose AEAD overhead exceeds 100 MiB) fail fast with a clear notice and zero R2 PUTs.
        let inline_bytes =
            base64_decode(&prepared.inline_cipher_base64).map_or(0, |bytes| bytes.len() as i64);
        let blobs_cipher_bytes: i64 = prepared
            .blobs
            .iter()
            .map(|b| b.declaration.cipher_size)
            .fold(0i64, i64::saturating_add);
        let total_cipher_bytes = inline_bytes.saturating_add(blobs_cipher_bytes);
        let max_cipher_bytes = if quota_max > 0 {
            quota_max
        } else {
            DEFAULT_MAX_FILE_BYTES
        };
        if total_cipher_bytes > max_cipher_bytes {
            for path in &prepared.temp_paths_to_clean {
                let _ = fs::remove_file(path);
            }
            let notice = match paste_type {
                PasteType::IMAGE => CloudSyncNotice::ImageTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: total_cipher_bytes,
                    max_bytes: max_cipher_bytes,
                },
                PasteType::FILE => CloudSyncNotice::FileTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: total_cipher_bytes,
                    max_bytes: max_cipher_bytes,
                },
                _ => CloudSyncNotice::ContentTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: total_cipher_bytes,
                    max_bytes: max_cipher_bytes,
                },
            };
            return PrepareUploadOutcome::TerminalError {
                error_code: format!("item_cipher_too_large:{total_cipher_bytes}"),
                notice: Some(notice),
            };
        }

        PrepareUploadOutcome::Ready(prepared)
    }

    async fn prepare_non_file_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        kind: CloudItemKind,
        content_key: CloudContentKey,
        effective_hard_limit: i64,
    ) -> PrepareUploadOutcome {
        let Some(appear_item) = paste_data.paste_appear_item.clone() else {
            return PrepareUploadOutcome::SkipDropped("missing_appear_item".to_owned());
        };
        if paste_data.size > effective_hard_limit {
            return PrepareUploadOutcome::TerminalError {
                error_code: format!("content_too_large:{}", paste_data.size),
                notice: Some(CloudSyncNotice::ContentTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: paste_data.size,
                    max_bytes: effective_hard_limit,
                }),
            };
        }

        let full_snapshot =
            build_inline_cloud_payload(paste_data, &entry.paste_uuid, &entry.target_scope);
        let inline_encrypted = match encrypt_payload_v1(
            content_key.key_bytes(),
            &entry.account_id,
            &full_snapshot,
            &entry.paste_uuid,
            false,
        ) {
            Ok(bytes) => bytes,
            Err(err) => {
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("envelope_error:{:?}", err.reason),
                    notice: None,
                };
            }
        };

        if inline_encrypted.len() <= MAX_INLINE_CIPHER_BYTES {
            return PrepareUploadOutcome::Ready(Box::new(PreparedUpload {
                kind,
                persisted_target_scope: entry.target_scope.clone(),
                content_key,
                inline_cipher_base64: base64_encode(&inline_encrypted),
                blobs: Vec::new(),
                temp_paths_to_clean: Vec::new(),
            }));
        }

        // > 64 KiB encrypted non-file payload -> stage full JSON as CloudBlobKind::Payload blob 0
        // while keeping <= 64 KiB lightweight manifest in inlineCipher.
        let Some(path_provider) = self.user_data_path_provider.as_ref() else {
            return PrepareUploadOutcome::TerminalError {
                error_code: format!("inline_cipher_too_large:{}", inline_encrypted.len()),
                notice: None,
            };
        };
        if self.blob_transfer_client.is_none() {
            return PrepareUploadOutcome::TerminalError {
                error_code: format!("inline_cipher_too_large:{}", inline_encrypted.len()),
                notice: None,
            };
        }

        let body_json = match (CloudLargePayloadBodyV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            appear_item,
            collection: paste_data.paste_collection.clone(),
        })
        .encode_to_json()
        {
            Ok(json) => json,
            Err(err) => {
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("large_payload_encode_error:{err}"),
                    notice: None,
                };
            }
        };
        let body_len = body_json.len() as i64;
        if body_len > effective_hard_limit {
            return PrepareUploadOutcome::TerminalError {
                error_code: format!("content_too_large:{body_len}"),
                notice: Some(CloudSyncNotice::ContentTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: body_len,
                    max_bytes: effective_hard_limit,
                }),
            };
        }

        let temp_path = self.upload_temp_path(path_provider, &entry.paste_uuid, "payload.json");
        let write_path = temp_path.clone();
        let staged = tokio::task::spawn_blocking(move || -> Result<(String, u64), String> {
            if let Some(parent) = write_path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&write_path, body_json.as_bytes()).map_err(|e| e.to_string())?;
            let mut file = File::open(&write_path).map_err(|e| e.to_string())?;
            compute_sha256_hex_and_size(&mut file).map_err(|e| e.to_string())
        })
        .await;

        let (sha256, plain_size) = match staged {
            Ok(Ok(res)) => res,
            Ok(Err(err)) => {
                let _ = fs::remove_file(&temp_path);
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("large_payload_stage_error:{err}"),
                    notice: None,
                };
            }
            Err(err) => {
                let _ = fs::remove_file(&temp_path);
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("large_payload_stage_panic:{err}"),
                    notice: None,
                };
            }
        };

        let cipher_size = match compute_encrypted_blob_size(plain_size, DEFAULT_CHUNK_SIZE_BYTES) {
            Ok(size) => size as i64,
            Err(err) => {
                let _ = fs::remove_file(&temp_path);
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("envelope_error:{:?}", err.reason),
                    notice: None,
                };
            }
        };
        let descriptor = CloudBlobDescriptor {
            idx: 0,
            file_name: "payload.json".to_owned(),
            relative_path: None,
            size: plain_size as i64,
            sha256,
            mime_type: Some("application/json".to_owned()),
            kind: CloudBlobKind::Payload,
            chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
        };
        let lightweight_manifest = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: entry.paste_uuid.clone(),
            paste_type: paste_data.paste_type,
            source: paste_data.source.clone(),
            size: paste_data.size,
            hash: paste_data.hash.clone(),
            origin_create_time: paste_data.create_time,
            target_scope: Some(entry.target_scope.clone()),
            appear_item: None,
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: vec![descriptor.clone()],
            content_revision: Some(paste_data.content_revision()),
        };
        let encrypted_manifest = match encrypt_payload_v1(
            content_key.key_bytes(),
            &entry.account_id,
            &lightweight_manifest,
            &entry.paste_uuid,
            true,
        ) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = fs::remove_file(&temp_path);
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("large_payload_manifest_error:{err}"),
                    notice: None,
                };
            }
        };

        PrepareUploadOutcome::Ready(Box::new(PreparedUpload {
            kind,
            persisted_target_scope: entry.target_scope.clone(),
            content_key,
            inline_cipher_base64: base64_encode(&encrypted_manifest),
            blobs: vec![StagedBlob {
                descriptor,
                declaration: CloudBlobDeclaration {
                    idx: 0,
                    cipher_size,
                },
                local_source_path: temp_path.clone(),
            }],
            temp_paths_to_clean: vec![temp_path],
        }))
    }

    async fn prepare_image_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        kind: CloudItemKind,
        content_key: CloudContentKey,
        effective_hard_limit: i64,
    ) -> PrepareUploadOutcome {
        let Some(path_provider) = self.user_data_path_provider.as_ref() else {
            return PrepareUploadOutcome::SkipDropped("blob_upload_unconfigured".to_owned());
        };
        if self.blob_transfer_client.is_none() {
            return PrepareUploadOutcome::SkipDropped(
                "blob_transfer_client_unconfigured".to_owned(),
            );
        }
        let Some(appear_item @ PasteItem::Images(images_item)) =
            paste_data.paste_appear_item.as_ref()
        else {
            return PrepareUploadOutcome::SkipDropped("missing_images_item".to_owned());
        };
        let file_paths = get_file_paths(appear_item, path_provider);
        if file_paths.is_empty() {
            return PrepareUploadOutcome::SkipDropped("empty_image_paths".to_owned());
        }
        if file_paths.len() > MAX_BLOBS_PER_ITEM {
            return PrepareUploadOutcome::TerminalError {
                error_code: format!("too_many_image_blobs:{}", file_paths.len()),
                notice: None,
            };
        }

        let mut staged_blobs = Vec::with_capacity(file_paths.len());
        let mut total_plain_bytes: i64 = 0;

        for (idx, path) in file_paths.iter().enumerate() {
            let meta = match fs::symlink_metadata(path) {
                Ok(m) => m,
                Err(_) => {
                    return PrepareUploadOutcome::SkipDropped(format!(
                        "missing_image_file:{}",
                        path.display()
                    ));
                }
            };
            if meta.file_type().is_symlink() {
                return PrepareUploadOutcome::TerminalError {
                    error_code: "image_symlink_not_allowed".to_owned(),
                    notice: Some(CloudSyncNotice::FolderLimitExceeded {
                        paste_uuid: entry.paste_uuid.clone(),
                        reason: CloudArchiveErrorReason::SymlinkNotAllowed,
                        detail: format!("Symbolic link image rejected: {}", path.display()),
                    }),
                };
            }
            if !meta.is_file() {
                return PrepareUploadOutcome::SkipDropped(format!(
                    "non_regular_image_file:{}",
                    path.display()
                ));
            }

            let path_for_hash = path.clone();
            let hashed = tokio::task::spawn_blocking(move || {
                let mut file = File::open(&path_for_hash).map_err(|e| e.to_string())?;
                compute_sha256_hex_and_size(&mut file).map_err(|e| e.to_string())
            })
            .await;
            let (sha256, plain_size) = match hashed {
                Ok(Ok(res)) => res,
                Ok(Err(err)) => {
                    return PrepareUploadOutcome::TerminalError {
                        error_code: format!("image_hash_error:{err}"),
                        notice: None,
                    };
                }
                Err(err) => {
                    return PrepareUploadOutcome::TerminalError {
                        error_code: format!("image_hash_panic:{err}"),
                        notice: None,
                    };
                }
            };

            total_plain_bytes = total_plain_bytes.saturating_add(plain_size as i64);
            if total_plain_bytes > effective_hard_limit {
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("image_too_large:{total_plain_bytes}"),
                    notice: Some(CloudSyncNotice::ImageTooLarge {
                        paste_uuid: entry.paste_uuid.clone(),
                        actual_bytes: total_plain_bytes,
                        max_bytes: effective_hard_limit,
                    }),
                };
            }

            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image.png")
                .to_owned();
            let cipher_size =
                match compute_encrypted_blob_size(plain_size, DEFAULT_CHUNK_SIZE_BYTES) {
                    Ok(size) => size as i64,
                    Err(err) => {
                        return PrepareUploadOutcome::TerminalError {
                            error_code: format!("envelope_error:{:?}", err.reason),
                            notice: None,
                        };
                    }
                };
            let descriptor = CloudBlobDescriptor {
                idx: idx as i32,
                file_name: file_name.clone(),
                relative_path: Some(file_name.clone()),
                size: plain_size as i64,
                sha256,
                mime_type: Some(guess_mime_type(path).to_owned()),
                kind: CloudBlobKind::Image,
                chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
            };
            staged_blobs.push(StagedBlob {
                descriptor,
                declaration: CloudBlobDeclaration {
                    idx: idx as i32,
                    cipher_size,
                },
                local_source_path: path.clone(),
            });
        }

        let mut tree_map = IndexMap::with_capacity(staged_blobs.len());
        let mut rel_paths = Vec::with_capacity(staged_blobs.len());
        for blob in &staged_blobs {
            tree_map.insert(
                blob.descriptor.file_name.clone(),
                FileInfoTree::File {
                    size: blob.descriptor.size,
                    hash: images_item.hash.clone(),
                },
            );
            rel_paths.push(blob.descriptor.file_name.clone());
        }
        let lightweight_appear = PasteItem::Images(ImagesPasteItem {
            identifiers: images_item.identifiers.clone(),
            count: staged_blobs.len() as i64,
            hash: images_item.hash.clone(),
            size: total_plain_bytes,
            base_path: None,
            file_info_tree_map: tree_map,
            relative_path_list: rel_paths,
            extra_info: images_item.extra_info.clone(),
        });

        let descriptors: Vec<CloudBlobDescriptor> =
            staged_blobs.iter().map(|b| b.descriptor.clone()).collect();
        let Some(encrypted_manifest) = self
            .encrypt_lightweight_image_manifest(
                &entry.account_id,
                &entry.paste_uuid,
                paste_data,
                &entry.target_scope,
                &content_key,
                &file_paths[0],
                &lightweight_appear,
                &descriptors,
                total_plain_bytes,
            )
            .await
        else {
            return PrepareUploadOutcome::TerminalError {
                error_code: "image_manifest_too_large".to_owned(),
                notice: None,
            };
        };

        PrepareUploadOutcome::Ready(Box::new(PreparedUpload {
            kind,
            persisted_target_scope: entry.target_scope.clone(),
            content_key,
            inline_cipher_base64: base64_encode(&encrypted_manifest),
            blobs: staged_blobs,
            temp_paths_to_clean: Vec::new(),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn encrypt_lightweight_image_manifest(
        &self,
        account_id: &str,
        paste_uuid: &str,
        paste_data: &PasteData,
        target_scope: &CloudTargetScope,
        content_key: &CloudContentKey,
        first_image_path: &Path,
        lightweight_appear: &PasteItem,
        descriptors: &[CloudBlobDescriptor],
        total_plain_bytes: i64,
    ) -> Option<Vec<u8>> {
        let thumb_budgets = [MAX_THUMBNAIL_BYTES, 20 * 1024, 8 * 1024, 0];
        for budget in thumb_budgets {
            let thumb_base64 = if budget > 0 {
                let encoder = Arc::clone(&self.thumbnail_encoder);
                let img_path = first_image_path.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    encoder.encode_thumbnail(&img_path, DEFAULT_THUMBNAIL_MAX_DIMENSION, budget)
                })
                .await
                .ok()
                .flatten()
                .filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_THUMBNAIL_BYTES)
                .map(|bytes| base64_encode(&bytes))
            } else {
                None
            };
            let manifest = CloudItemPayloadV1 {
                schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
                paste_uuid: paste_uuid.to_owned(),
                paste_type: paste_data.paste_type,
                source: paste_data.source.clone(),
                size: total_plain_bytes,
                hash: paste_data.hash.clone(),
                origin_create_time: paste_data.create_time,
                target_scope: Some(target_scope.clone()),
                appear_item: Some(lightweight_appear.clone()),
                collection: PasteCollection::default(),
                thumbnail_base64: thumb_base64,
                blobs: descriptors.to_vec(),
                content_revision: None,
            };
            if let Ok(encrypted) = encrypt_payload_v1(
                content_key.key_bytes(),
                account_id,
                &manifest,
                paste_uuid,
                true,
            ) {
                return Some(encrypted);
            }
        }
        // Final fallback without appearItem metadata (keeps blobs + essential manifest <= 64 KiB).
        let minimal = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: paste_uuid.to_owned(),
            paste_type: paste_data.paste_type,
            source: paste_data.source.clone(),
            size: total_plain_bytes,
            hash: paste_data.hash.clone(),
            origin_create_time: paste_data.create_time,
            target_scope: Some(target_scope.clone()),
            appear_item: None,
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: descriptors.to_vec(),
            content_revision: None,
        };
        encrypt_payload_v1(
            content_key.key_bytes(),
            account_id,
            &minimal,
            paste_uuid,
            true,
        )
        .ok()
    }

    async fn prepare_file_or_folder_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        kind: CloudItemKind,
        content_key: CloudContentKey,
        effective_hard_limit: i64,
    ) -> PrepareUploadOutcome {
        let Some(path_provider) = self.user_data_path_provider.as_ref() else {
            return PrepareUploadOutcome::SkipDropped("blob_upload_unconfigured".to_owned());
        };
        if self.blob_transfer_client.is_none() {
            return PrepareUploadOutcome::SkipDropped(
                "blob_transfer_client_unconfigured".to_owned(),
            );
        }
        let Some(appear_item @ (PasteItem::Files(files_item) | PasteItem::Images(files_item))) =
            paste_data.paste_appear_item.as_ref()
        else {
            return PrepareUploadOutcome::SkipDropped("missing_files_item".to_owned());
        };
        let file_paths = get_file_paths(appear_item, path_provider);
        if file_paths.is_empty() {
            return PrepareUploadOutcome::SkipDropped("empty_file_paths".to_owned());
        }

        let contains_directory = files_item
            .file_info_tree_map
            .values()
            .any(|tree| !tree.is_file())
            || file_paths
                .iter()
                .any(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()));

        if contains_directory {
            self.prepare_folder_archive_upload(
                entry,
                paste_data,
                files_item,
                &file_paths,
                kind,
                content_key,
                (effective_hard_limit.max(0) as u64).min(MAX_FOLDER_ARCHIVE_BYTES),
            )
            .await
        } else {
            self.prepare_direct_files_upload(
                entry,
                paste_data,
                files_item,
                &file_paths,
                kind,
                content_key,
                effective_hard_limit,
            )
            .await
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_folder_archive_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        files_item: &FilesPasteItem,
        file_paths: &[PathBuf],
        kind: CloudItemKind,
        content_key: CloudContentKey,
        effective_hard_limit: u64,
    ) -> PrepareUploadOutcome {
        let path_provider = self
            .user_data_path_provider
            .as_ref()
            .expect("path_provider checked");
        let temp_zip_path = self.upload_temp_path(path_provider, &entry.paste_uuid, "folder.zip");

        let pack_entries: Vec<(String, PathBuf)> = file_paths
            .iter()
            .map(|p| {
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_owned();
                (name, p.clone())
            })
            .collect();
        let dest_for_pack = temp_zip_path.clone();
        let packed = tokio::task::spawn_blocking(move || {
            let result = folder_archive::pack_to_zip(
                &pack_entries,
                &dest_for_pack,
                effective_hard_limit,
                MAX_FOLDER_ARCHIVE_FILES,
            )?;
            let mut file = File::open(&dest_for_pack).map_err(|e| {
                folder_archive::CloudArchiveError::new(CloudArchiveErrorReason::Io, e.to_string())
            })?;
            let (sha256, zip_size) = compute_sha256_hex_and_size(&mut file).map_err(|e| {
                folder_archive::CloudArchiveError::new(CloudArchiveErrorReason::Io, e.to_string())
            })?;
            Ok::<_, folder_archive::CloudArchiveError>((result, sha256, zip_size))
        })
        .await;

        let (pack_result, sha256, zip_size) = match packed {
            Ok(Ok(res)) => res,
            Ok(Err(err)) => {
                let _ = fs::remove_file(&temp_zip_path);
                let notice = match err.reason {
                    CloudArchiveErrorReason::ArchiveTooLarge => CloudSyncNotice::FileTooLarge {
                        paste_uuid: entry.paste_uuid.clone(),
                        actual_bytes: paste_data.size,
                        max_bytes: effective_hard_limit as i64,
                    },
                    _ => CloudSyncNotice::FolderLimitExceeded {
                        paste_uuid: entry.paste_uuid.clone(),
                        reason: err.reason,
                        detail: err.message.clone(),
                    },
                };
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("folder_archive_{}", err.reason.wire_code()),
                    notice: Some(notice),
                };
            }
            Err(err) => {
                let _ = fs::remove_file(&temp_zip_path);
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("folder_archive_panic:{err}"),
                    notice: None,
                };
            }
        };

        let archive_name = format!(
            "{}.zip",
            pack_result
                .top_level_names
                .first()
                .map(String::as_str)
                .unwrap_or("folder")
        );
        let cipher_size = match compute_encrypted_blob_size(zip_size, DEFAULT_CHUNK_SIZE_BYTES) {
            Ok(size) => size as i64,
            Err(err) => {
                let _ = fs::remove_file(&temp_zip_path);
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("envelope_error:{:?}", err.reason),
                    notice: None,
                };
            }
        };
        let descriptor = CloudBlobDescriptor {
            idx: 0,
            file_name: archive_name.clone(),
            relative_path: Some(archive_name.clone()),
            size: zip_size as i64,
            sha256,
            mime_type: Some("application/zip".to_owned()),
            kind: CloudBlobKind::Archive,
            chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
        };
        let declared_size = (pack_result.total_plaintext_bytes.max(zip_size)) as i64;
        let mut tree_map = IndexMap::new();
        tree_map.insert(
            archive_name.clone(),
            FileInfoTree::File {
                size: zip_size as i64,
                hash: files_item.hash.clone(),
            },
        );
        let lightweight_appear = PasteItem::Files(FilesPasteItem {
            identifiers: files_item.identifiers.clone(),
            count: pack_result.file_count as i64,
            hash: files_item.hash.clone(),
            size: declared_size,
            base_path: None,
            file_info_tree_map: tree_map,
            relative_path_list: vec![archive_name],
            extra_info: files_item.extra_info.clone(),
        });
        let manifest = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: entry.paste_uuid.clone(),
            paste_type: paste_data.paste_type,
            source: paste_data.source.clone(),
            size: declared_size,
            hash: paste_data.hash.clone(),
            origin_create_time: paste_data.create_time,
            target_scope: Some(entry.target_scope.clone()),
            appear_item: Some(lightweight_appear),
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: vec![descriptor.clone()],
            content_revision: None,
        };
        let encrypted_manifest = match encrypt_payload_v1(
            content_key.key_bytes(),
            &entry.account_id,
            &manifest,
            &entry.paste_uuid,
            true,
        ) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = fs::remove_file(&temp_zip_path);
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("folder_manifest_error:{err}"),
                    notice: None,
                };
            }
        };

        PrepareUploadOutcome::Ready(Box::new(PreparedUpload {
            kind,
            persisted_target_scope: entry.target_scope.clone(),
            content_key,
            inline_cipher_base64: base64_encode(&encrypted_manifest),
            blobs: vec![StagedBlob {
                descriptor,
                declaration: CloudBlobDeclaration {
                    idx: 0,
                    cipher_size,
                },
                local_source_path: temp_zip_path.clone(),
            }],
            temp_paths_to_clean: vec![temp_zip_path],
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_direct_files_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        files_item: &FilesPasteItem,
        file_paths: &[PathBuf],
        kind: CloudItemKind,
        content_key: CloudContentKey,
        effective_hard_limit: i64,
    ) -> PrepareUploadOutcome {
        if file_paths.len() > MAX_BLOBS_PER_ITEM {
            return PrepareUploadOutcome::TerminalError {
                error_code: format!("too_many_file_blobs:{}", file_paths.len()),
                notice: Some(CloudSyncNotice::FolderLimitExceeded {
                    paste_uuid: entry.paste_uuid.clone(),
                    reason: CloudArchiveErrorReason::TooManyFiles,
                    detail: format!(
                        "File item has {} files (max {MAX_BLOBS_PER_ITEM})",
                        file_paths.len()
                    ),
                }),
            };
        }

        let mut staged_blobs = Vec::with_capacity(file_paths.len());
        let mut total_plain_bytes: i64 = 0;

        for (idx, path) in file_paths.iter().enumerate() {
            let meta = match fs::symlink_metadata(path) {
                Ok(m) => m,
                Err(_) => {
                    return PrepareUploadOutcome::SkipDropped(format!(
                        "missing_file:{}",
                        path.display()
                    ));
                }
            };
            if meta.file_type().is_symlink() {
                return PrepareUploadOutcome::TerminalError {
                    error_code: "file_symlink_not_allowed".to_owned(),
                    notice: Some(CloudSyncNotice::FolderLimitExceeded {
                        paste_uuid: entry.paste_uuid.clone(),
                        reason: CloudArchiveErrorReason::SymlinkNotAllowed,
                        detail: format!("Symbolic link file rejected: {}", path.display()),
                    }),
                };
            }
            if !meta.is_file() {
                return PrepareUploadOutcome::SkipDropped(format!(
                    "non_regular_file:{}",
                    path.display()
                ));
            }

            let path_for_hash = path.clone();
            let hashed = tokio::task::spawn_blocking(move || {
                let mut file = File::open(&path_for_hash).map_err(|e| e.to_string())?;
                compute_sha256_hex_and_size(&mut file).map_err(|e| e.to_string())
            })
            .await;
            let (sha256, plain_size) = match hashed {
                Ok(Ok(res)) => res,
                Ok(Err(err)) => {
                    return PrepareUploadOutcome::TerminalError {
                        error_code: format!("file_hash_error:{err}"),
                        notice: None,
                    };
                }
                Err(err) => {
                    return PrepareUploadOutcome::TerminalError {
                        error_code: format!("file_hash_panic:{err}"),
                        notice: None,
                    };
                }
            };

            total_plain_bytes = total_plain_bytes.saturating_add(plain_size as i64);
            if total_plain_bytes > effective_hard_limit {
                return PrepareUploadOutcome::TerminalError {
                    error_code: format!("file_too_large:{total_plain_bytes}"),
                    notice: Some(CloudSyncNotice::FileTooLarge {
                        paste_uuid: entry.paste_uuid.clone(),
                        actual_bytes: total_plain_bytes,
                        max_bytes: effective_hard_limit,
                    }),
                };
            }

            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file.bin")
                .to_owned();
            let cipher_size =
                match compute_encrypted_blob_size(plain_size, DEFAULT_CHUNK_SIZE_BYTES) {
                    Ok(size) => size as i64,
                    Err(err) => {
                        return PrepareUploadOutcome::TerminalError {
                            error_code: format!("envelope_error:{:?}", err.reason),
                            notice: None,
                        };
                    }
                };
            let descriptor = CloudBlobDescriptor {
                idx: idx as i32,
                file_name: file_name.clone(),
                relative_path: Some(file_name),
                size: plain_size as i64,
                sha256,
                mime_type: Some(guess_mime_type(path).to_owned()),
                kind: CloudBlobKind::File,
                chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
            };
            staged_blobs.push(StagedBlob {
                descriptor,
                declaration: CloudBlobDeclaration {
                    idx: idx as i32,
                    cipher_size,
                },
                local_source_path: path.clone(),
            });
        }

        let mut tree_map = IndexMap::with_capacity(staged_blobs.len());
        let mut rel_paths = Vec::with_capacity(staged_blobs.len());
        for blob in &staged_blobs {
            tree_map.insert(
                blob.descriptor.file_name.clone(),
                FileInfoTree::File {
                    size: blob.descriptor.size,
                    hash: files_item.hash.clone(),
                },
            );
            rel_paths.push(blob.descriptor.file_name.clone());
        }
        let lightweight_appear = PasteItem::Files(FilesPasteItem {
            identifiers: files_item.identifiers.clone(),
            count: staged_blobs.len() as i64,
            hash: files_item.hash.clone(),
            size: total_plain_bytes,
            base_path: None,
            file_info_tree_map: tree_map,
            relative_path_list: rel_paths,
            extra_info: files_item.extra_info.clone(),
        });
        let descriptors: Vec<CloudBlobDescriptor> =
            staged_blobs.iter().map(|b| b.descriptor.clone()).collect();
        let manifest_with_appear = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: entry.paste_uuid.clone(),
            paste_type: paste_data.paste_type,
            source: paste_data.source.clone(),
            size: total_plain_bytes,
            hash: paste_data.hash.clone(),
            origin_create_time: paste_data.create_time,
            target_scope: Some(entry.target_scope.clone()),
            appear_item: Some(lightweight_appear),
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: descriptors.clone(),
            content_revision: None,
        };
        let encrypted_manifest = match encrypt_payload_v1(
            content_key.key_bytes(),
            &entry.account_id,
            &manifest_with_appear,
            &entry.paste_uuid,
            true,
        ) {
            Ok(bytes) => bytes,
            Err(_) => {
                // Drop appearItem summary if file list is large so inlineCipher stays <= 64 KiB.
                let minimal = CloudItemPayloadV1 {
                    appear_item: None,
                    ..manifest_with_appear
                };
                match encrypt_payload_v1(
                    content_key.key_bytes(),
                    &entry.account_id,
                    &minimal,
                    &entry.paste_uuid,
                    true,
                ) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return PrepareUploadOutcome::TerminalError {
                            error_code: "file_manifest_too_large".to_owned(),
                            notice: None,
                        };
                    }
                }
            }
        };

        PrepareUploadOutcome::Ready(Box::new(PreparedUpload {
            kind,
            persisted_target_scope: entry.target_scope.clone(),
            content_key,
            inline_cipher_base64: base64_encode(&encrypted_manifest),
            blobs: staged_blobs,
            temp_paths_to_clean: Vec::new(),
        }))
    }

    async fn execute_prepared_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        local_snapshot_for_patch: &CloudItemPayloadV1,
        prepared: PreparedUpload,
    ) -> bool {
        if !self.ensure_still_owned_in_flight_or_cleanup(entry).await {
            return false;
        }

        let request = CloudItemUpsertRequest {
            kind: prepared.kind,
            key_id: prepared.content_key.key_id.clone(),
            inline_cipher: Some(prepared.inline_cipher_base64),
            blobs: (!prepared.blobs.is_empty()).then(|| {
                prepared
                    .blobs
                    .iter()
                    .map(|b| b.declaration.clone())
                    .collect()
            }),
            created_at: Some(paste_data.create_time),
        };

        let mut upsert_response = match self.sync_api.put_item(&entry.paste_uuid, &request).await {
            CloudResult::Ok(resp) => resp,
            CloudResult::SignedOut { code } => {
                self.requeue_entry(entry, &code, None, false).await;
                return true;
            }
            CloudResult::ClockSkew { .. } => {
                self.requeue_entry(entry, "clock_skew", None, true).await;
                return false;
            }
            CloudResult::Failed(failure) => {
                return self
                    .handle_api_upload_failure(
                        entry,
                        paste_data,
                        local_snapshot_for_patch,
                        failure,
                        true,
                    )
                    .await;
            }
        };

        if upsert_response.complete || prepared.blobs.is_empty() {
            return self
                .finish_completed_upload(entry, paste_data, &prepared.persisted_target_scope)
                .await;
        }

        let Some(transfer_client) = self.blob_transfer_client.as_ref() else {
            self.mark_terminal_failure(entry, "blob_transfer_client_unconfigured")
                .await;
            return false;
        };

        let total_blob_bytes: u64 = prepared
            .blobs
            .iter()
            .map(|b| b.descriptor.size.max(0) as u64)
            .sum::<u64>()
            .max(1);
        let mut uploaded_indices: HashSet<i32> = HashSet::with_capacity(prepared.blobs.len());
        let mut targets_by_idx: HashMap<i32, crate::account::CloudUploadTarget> = upsert_response
            .uploads
            .into_iter()
            .map(|t| (t.idx, t))
            .collect();

        self.transfer_state_tracker.report_progress(
            &entry.paste_uuid,
            Some(paste_data.id),
            CloudTransferDirection::Upload,
            0,
            total_blob_bytes,
        );

        let mut complete_rounds = 0usize;
        while complete_rounds < 3 {
            complete_rounds += 1;
            let mut completed_bytes_so_far: u64 = prepared
                .blobs
                .iter()
                .filter(|b| uploaded_indices.contains(&b.descriptor.idx))
                .map(|b| b.descriptor.size.max(0) as u64)
                .sum();

            for blob in &prepared.blobs {
                let idx = blob.descriptor.idx;
                if uploaded_indices.contains(&idx) {
                    continue;
                }
                if !self.ensure_still_owned_in_flight_or_cleanup(entry).await {
                    return false;
                }

                let mut blob_uploaded = false;
                let mut presigned_refreshes = 0usize;
                let mut transient_attempt = 0usize;
                let max_transient = self.config.max_inline_blob_retry_attempts.max(1);

                while !blob_uploaded {
                    if !self.ensure_still_owned_in_flight_or_cleanup(entry).await {
                        return false;
                    }

                    let now_sec = (self.clock_ms)() / 1_000;
                    let needs_refresh = match targets_by_idx.get(&idx) {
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
                        match self.sync_api.put_item(&entry.paste_uuid, &request).await {
                            CloudResult::Ok(refreshed) => {
                                upsert_response = refreshed;
                                if upsert_response.complete {
                                    return self
                                        .finish_completed_upload(
                                            entry,
                                            paste_data,
                                            &prepared.persisted_target_scope,
                                        )
                                        .await;
                                }
                                targets_by_idx = upsert_response
                                    .uploads
                                    .into_iter()
                                    .map(|t| (t.idx, t))
                                    .collect();
                            }
                            CloudResult::SignedOut { code } => {
                                self.requeue_entry(entry, &code, None, false).await;
                                return true;
                            }
                            CloudResult::ClockSkew { .. } => {
                                self.requeue_entry(entry, "clock_skew", None, true).await;
                                return false;
                            }
                            CloudResult::Failed(failure) => {
                                return self
                                    .handle_api_upload_failure(
                                        entry,
                                        paste_data,
                                        local_snapshot_for_patch,
                                        failure,
                                        true,
                                    )
                                    .await;
                            }
                        }
                    }

                    let Some(active_target) = targets_by_idx.get(&idx).cloned() else {
                        self.requeue_or_fail(entry, &format!("missing_upload_target:{idx}"), None)
                            .await;
                        return false;
                    };

                    let tracker = Arc::clone(&self.transfer_state_tracker);
                    let progress_uuid = entry.paste_uuid.clone();
                    let local_id = paste_data.id;
                    let base_done = completed_bytes_so_far;
                    let progress_cb = Arc::new(move |blob_done: u64, _blob_total: u64| {
                        tracker.report_progress(
                            &progress_uuid,
                            Some(local_id),
                            CloudTransferDirection::Upload,
                            base_done.saturating_add(blob_done),
                            total_blob_bytes,
                        );
                    });

                    let put_blob_res = transfer_client
                        .upload_encrypted_blob(CloudBlobUploadRequest {
                            target: &active_target,
                            key: prepared.content_key.key_bytes(),
                            account_id: &entry.account_id,
                            item_id: &entry.paste_uuid,
                            blob_idx: idx,
                            source_path: &blob.local_source_path,
                            expected_plaintext_size: blob.descriptor.size.max(0) as u64,
                            expected_plaintext_sha256: &blob.descriptor.sha256,
                            chunk_size: blob.descriptor.chunk_size,
                            on_progress: Some(progress_cb),
                        })
                        .await;

                    match put_blob_res {
                        CloudResult::Ok(_) => {
                            uploaded_indices.insert(idx);
                            completed_bytes_so_far = completed_bytes_so_far
                                .saturating_add(blob.descriptor.size.max(0) as u64);
                            blob_uploaded = true;
                        }
                        CloudResult::SignedOut { code } => {
                            self.requeue_entry(entry, &code, None, false).await;
                            return true;
                        }
                        CloudResult::ClockSkew { .. } => {
                            self.requeue_entry(entry, "clock_skew", None, true).await;
                            return false;
                        }
                        CloudResult::Failed(failure) => {
                            if failure.code.as_deref() == Some(ERROR_PRESIGNED_EXPIRED)
                                && presigned_refreshes < 2
                            {
                                presigned_refreshes += 1;
                                targets_by_idx.remove(&idx);
                                continue;
                            }
                            if failure.code.as_deref() == Some(ERROR_SOURCE_MODIFIED) {
                                self.cleanup_upload_checkpoint_for_outbox(
                                    &entry.account_id,
                                    &entry.paste_uuid,
                                    Some(entry.id),
                                )
                                .await;
                                self.requeue_or_fail(entry, &failure.describe(), None).await;
                                return false;
                            }
                            if failure.is_retryable() && transient_attempt + 1 < max_transient {
                                transient_attempt += 1;
                                let wait_ms = self
                                    .config
                                    .blob_retry_delay_ms
                                    .saturating_mul(transient_attempt as u64);
                                if wait_ms > 0 {
                                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                                }
                                continue;
                            }
                            if failure.is_retryable() {
                                self.requeue_or_fail(
                                    entry,
                                    &failure.describe(),
                                    failure.retry_after_seconds,
                                )
                                .await;
                                return false;
                            }
                            self.mark_terminal_failure(entry, &failure.describe()).await;
                            return false;
                        }
                    }
                }
            }

            if !self.ensure_still_owned_in_flight_or_cleanup(entry).await {
                return false;
            }

            match self.sync_api.complete_item(&entry.paste_uuid).await {
                CloudResult::Ok(_) => {
                    return self
                        .finish_completed_upload(
                            entry,
                            paste_data,
                            &prepared.persisted_target_scope,
                        )
                        .await;
                }
                CloudResult::SignedOut { code } => {
                    self.requeue_entry(entry, &code, None, false).await;
                    return true;
                }
                CloudResult::ClockSkew { .. } => {
                    self.requeue_entry(entry, "clock_skew", None, true).await;
                    return false;
                }
                CloudResult::Failed(failure) => {
                    if !failure.missing_blob_indices.is_empty() && complete_rounds < 3 {
                        for missing in &failure.missing_blob_indices {
                            uploaded_indices.remove(missing);
                        }
                        targets_by_idx.clear();
                        continue;
                    }
                    return self
                        .handle_api_upload_failure(
                            entry,
                            paste_data,
                            local_snapshot_for_patch,
                            failure,
                            false,
                        )
                        .await;
                }
            }
        }

        self.requeue_or_fail(entry, "complete_missing_blobs_exhausted", None)
            .await;
        false
    }

    /// Finalizes an upload whose pending server item has now reached the completed state.
    ///
    /// Always removes the persisted PUT checkpoint for `entry.id`. If new recipients were merged
    /// into `entry.target_scope` while the original upload was in flight
    /// (`persisted_target_scope != &entry.target_scope`), immediately runs a pure recipient-scope
    /// `GET + PATCH` against the newly completed item so every target device receives it.
    async fn finish_completed_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        persisted_target_scope: &CloudTargetScope,
    ) -> bool {
        self.cleanup_upload_checkpoint_for_outbox(
            &entry.account_id,
            &entry.paste_uuid,
            Some(entry.id),
        )
        .await;

        if persisted_target_scope == &entry.target_scope {
            self.complete_in_flight(entry.id, entry.version).await;
            return false;
        }

        match self.run_manifest_patch_merge(entry, None).await {
            CloudManifestMergeResult::Updated { .. } => {
                self.complete_in_flight(entry.id, entry.version).await;
                false
            }
            CloudManifestMergeResult::ItemDeleted { .. } => {
                self.record_remote_tombstone_and_complete(entry).await;
                false
            }
            CloudManifestMergeResult::SignedOut { code } => {
                self.requeue_entry_with_operation(
                    entry,
                    Some(CloudOutboxOperation::PatchManifest),
                    &code,
                    None,
                    false,
                )
                .await;
                true
            }
            CloudManifestMergeResult::NotFound { .. } => {
                self.requeue_or_fail_with_operation(
                    entry,
                    Some(CloudOutboxOperation::PatchManifest),
                    "complete_then_patch_not_found",
                    None,
                )
                .await;
                false
            }
            CloudManifestMergeResult::Failed(failure) => {
                self.handle_manifest_merge_failure(entry, paste_data, failure, true)
                    .await;
                false
            }
        }
    }

    async fn handle_api_upload_failure(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        local_snapshot_for_patch: &CloudItemPayloadV1,
        failure: CloudFailure,
        allow_conflict_manifest_reconcile: bool,
    ) -> bool {
        if failure.is_item_deleted() {
            self.cleanup_upload_checkpoint_for_outbox(
                &entry.account_id,
                &entry.paste_uuid,
                Some(entry.id),
            )
            .await;
            self.record_remote_tombstone_and_complete(entry).await;
            return false;
        }
        if failure.is_quota_exceeded() {
            self.transfer_state_tracker
                .emit_notice(CloudSyncNotice::QuotaExceeded {
                    paste_uuid: entry.paste_uuid.clone(),
                    message: failure.message.clone(),
                });
            self.mark_terminal_failure(entry, &failure.describe()).await;
            return false;
        }
        if failure.is_subscription_required() {
            self.transfer_state_tracker
                .emit_notice(CloudSyncNotice::SubscriptionRequired {
                    paste_uuid: entry.paste_uuid.clone(),
                    message: failure.message.clone(),
                });
            self.mark_terminal_failure(entry, &failure.describe()).await;
            return false;
        }
        if failure.is_item_too_large() {
            let notice = match paste_data.paste_type() {
                PasteType::IMAGE => CloudSyncNotice::ImageTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: paste_data.size,
                    max_bytes: DEFAULT_MAX_IMAGE_BYTES,
                },
                PasteType::FILE => CloudSyncNotice::FileTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: paste_data.size,
                    max_bytes: DEFAULT_MAX_FILE_BYTES,
                },
                _ => CloudSyncNotice::ContentTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: paste_data.size,
                    max_bytes: DEFAULT_MAX_NON_FILE_BYTES,
                },
            };
            self.transfer_state_tracker.emit_notice(notice);
            self.mark_terminal_failure(entry, &failure.describe()).await;
            return false;
        }
        if allow_conflict_manifest_reconcile && failure.is_conflict() {
            // Item already exists on the server with a different manifest (e.g. edited content or
            // completed earlier from another attempt). Reconcile via GET + PATCH manifest.
            let merge_result = self
                .run_manifest_patch_merge(entry, Some(local_snapshot_for_patch))
                .await;
            match merge_result {
                CloudManifestMergeResult::Updated { .. } => {
                    self.cleanup_upload_checkpoint_for_outbox(
                        &entry.account_id,
                        &entry.paste_uuid,
                        Some(entry.id),
                    )
                    .await;
                    self.complete_in_flight(entry.id, entry.version).await;
                }
                CloudManifestMergeResult::ItemDeleted { .. } => {
                    self.cleanup_upload_checkpoint_for_outbox(
                        &entry.account_id,
                        &entry.paste_uuid,
                        Some(entry.id),
                    )
                    .await;
                    self.record_remote_tombstone_and_complete(entry).await;
                }
                CloudManifestMergeResult::SignedOut { code } => {
                    self.requeue_entry(entry, &code, None, false).await;
                    return true;
                }
                CloudManifestMergeResult::NotFound { .. } => {
                    self.requeue_or_fail(entry, "put_conflict_then_not_found", None)
                        .await;
                }
                CloudManifestMergeResult::Failed(merge_failure) => {
                    self.handle_manifest_merge_failure(entry, paste_data, merge_failure, false)
                        .await;
                }
            }
            return false;
        }
        if failure.is_retryable() {
            self.requeue_or_fail(entry, &failure.describe(), failure.retry_after_seconds)
                .await;
        } else {
            self.mark_terminal_failure(entry, &failure.describe()).await;
        }
        false
    }

    fn upload_checkpoint_path(
        &self,
        path_provider: &UserDataPathProvider,
        account_id: &str,
        paste_uuid: &str,
    ) -> PathBuf {
        let acc_hash = crosspaste_core::codec::hash_str(account_id);
        let acc_prefix: String = acc_hash.chars().take(12).collect();
        let safe_uuid: String = paste_uuid
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let uuid_token = if safe_uuid.is_empty() {
            "upload".to_owned()
        } else {
            safe_uuid
        };
        path_provider
            .resolve(AppFileType::Temp)
            .join("cloud_ul")
            .join(format!("{acc_prefix}__{uuid_token}.put_req.json"))
    }

    async fn load_persisted_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        expected_kind: CloudItemKind,
    ) -> Option<PreparedUpload> {
        let path_provider = self.user_data_path_provider.as_ref()?;
        let ckpt_path =
            self.upload_checkpoint_path(path_provider, &entry.account_id, &entry.paste_uuid);
        let saved: PersistedPreparedUpload = tokio::task::spawn_blocking(move || {
            let bytes = fs::read(&ckpt_path).ok()?;
            serde_json::from_slice(&bytes).ok()
        })
        .await
        .ok()??;

        // Do NOT reject when `saved.target_scope != entry.target_scope`: if another recipient was
        // added while the initial upload was still pending on Stage B, we must replay the exact
        // original PUT manifest to satisfy `putMatchesExisting`, finish `/complete`, and then
        // `PATCH` the expanded `entry.target_scope` onto the completed item.
        if saved.outbox_id != entry.id
            || saved.local_paste_id != paste_data.id
            || saved.paste_hash != paste_data.hash
            || saved.content_revision != paste_data.content_revision()
            || saved.kind != expected_kind
        {
            return None;
        }

        let content_key = match self
            .content_key_manager
            .resolve_decrypt_key(&entry.account_id, &saved.key_id)
            .await
        {
            ContentKeyResolution::Ready(key) => key,
            _ => return None,
        };

        // Ensure every staged blob source file still exists as a non-symlink regular file with
        // the exact byte size declared in the persisted PUT manifest.
        let blob_checks: Vec<(PathBuf, u64)> = saved
            .blobs
            .iter()
            .map(|b| (b.local_source_path.clone(), b.descriptor.size.max(0) as u64))
            .collect();
        let sources_valid = tokio::task::spawn_blocking(move || {
            blob_checks.into_iter().all(|(path, expected_len)| {
                fs::symlink_metadata(&path).is_ok_and(|meta| {
                    !meta.file_type().is_symlink() && meta.is_file() && meta.len() == expected_len
                })
            })
        })
        .await
        .ok()
        .unwrap_or(false);
        if !sources_valid {
            return None;
        }

        Some(PreparedUpload {
            kind: saved.kind,
            persisted_target_scope: saved.target_scope,
            content_key,
            inline_cipher_base64: saved.inline_cipher_base64,
            blobs: saved
                .blobs
                .into_iter()
                .map(|b| StagedBlob {
                    descriptor: b.descriptor,
                    declaration: b.declaration,
                    local_source_path: b.local_source_path,
                })
                .collect(),
            temp_paths_to_clean: saved.temp_paths_to_clean,
        })
    }

    async fn save_persisted_upload(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        prepared: &PreparedUpload,
    ) {
        let Some(path_provider) = self.user_data_path_provider.as_ref() else {
            return;
        };
        let ckpt_path =
            self.upload_checkpoint_path(path_provider, &entry.account_id, &entry.paste_uuid);
        let payload = PersistedPreparedUpload {
            outbox_id: entry.id,
            local_paste_id: paste_data.id,
            paste_hash: paste_data.hash.clone(),
            content_revision: paste_data.content_revision(),
            target_scope: prepared.persisted_target_scope.clone(),
            kind: prepared.kind,
            key_id: prepared.content_key.key_id.clone(),
            inline_cipher_base64: prepared.inline_cipher_base64.clone(),
            blobs: prepared
                .blobs
                .iter()
                .map(|b| PersistedStagedBlob {
                    descriptor: b.descriptor.clone(),
                    declaration: b.declaration.clone(),
                    local_source_path: b.local_source_path.clone(),
                })
                .collect(),
            temp_paths_to_clean: prepared.temp_paths_to_clean.clone(),
        };
        let Ok(json_bytes) = serde_json::to_vec(&payload) else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(parent) = ckpt_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let tmp_path = ckpt_path.with_extension("json.tmp");
            if let Ok(mut f) = File::create(&tmp_path) {
                if std::io::Write::write_all(&mut f, &json_bytes).is_ok() && f.sync_all().is_ok() {
                    let _ = fs::rename(&tmp_path, &ckpt_path);
                } else {
                    let _ = fs::remove_file(&tmp_path);
                }
            }
        })
        .await;
    }

    fn cleanup_upload_checkpoint_for_outbox_sync(
        &self,
        account_id: &str,
        paste_uuid: &str,
        expected_outbox_id: Option<i64>,
    ) {
        let Some(path_provider) = self.user_data_path_provider.as_ref() else {
            return;
        };
        let ckpt_path = self.upload_checkpoint_path(path_provider, account_id, paste_uuid);
        cleanup_upload_checkpoint_file(&ckpt_path, expected_outbox_id);
    }

    async fn cleanup_upload_checkpoint_for_outbox(
        &self,
        account_id: &str,
        paste_uuid: &str,
        expected_outbox_id: Option<i64>,
    ) {
        let Some(path_provider) = self.user_data_path_provider.as_ref() else {
            return;
        };
        let ckpt_path = self.upload_checkpoint_path(path_provider, account_id, paste_uuid);
        let _ = tokio::task::spawn_blocking(move || {
            cleanup_upload_checkpoint_file(&ckpt_path, expected_outbox_id);
        })
        .await;
    }

    fn upload_temp_path(
        &self,
        path_provider: &UserDataPathProvider,
        paste_uuid: &str,
        suffix: &str,
    ) -> PathBuf {
        let safe_token: String = paste_uuid
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let token = if safe_token.is_empty() {
            "upload".to_owned()
        } else {
            safe_token
        };
        path_provider
            .resolve(AppFileType::Temp)
            .join("cloud_ul")
            .join(format!("{token}_{}_{suffix}", (self.clock_ms)()))
    }

    async fn run_manifest_patch_merge(
        &self,
        entry: &CloudOutboxEntry,
        local_snapshot: Option<&CloudItemPayloadV1>,
    ) -> CloudManifestMergeResult {
        expand_item_target_scope(
            self.sync_api.as_ref(),
            &entry.account_id,
            &entry.paste_uuid,
            &entry.target_scope,
            |key_id| {
                let km = Arc::clone(&self.content_key_manager);
                let acc = entry.account_id.clone();
                async move { km.resolve_decrypt_key(&acc, &key_id).await }
            },
            || {
                let km = Arc::clone(&self.content_key_manager);
                let acc = entry.account_id.clone();
                async move { km.resolve_encrypt_key(&acc).await }
            },
            DEFAULT_MANIFEST_MERGE_MAX_ATTEMPTS,
            local_snapshot,
        )
        .await
    }

    async fn handle_manifest_merge_failure(
        &self,
        entry: &CloudOutboxEntry,
        paste_data: &PasteData,
        failure: CloudFailure,
        requeue_as_patch_manifest: bool,
    ) {
        let retry_op = requeue_as_patch_manifest.then_some(CloudOutboxOperation::PatchManifest);
        if failure.code.as_deref() == Some("inline_cipher_too_large") {
            self.transfer_state_tracker
                .emit_notice(CloudSyncNotice::EditedInlineContentTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: paste_data.size,
                    max_bytes: MAX_INLINE_CIPHER_BYTES as i64,
                });
            self.mark_terminal_failure(entry, "edited_inline_item_exceeds_64kib_limit")
                .await;
        } else if failure.is_item_deleted() {
            self.cleanup_upload_checkpoint_for_outbox(
                &entry.account_id,
                &entry.paste_uuid,
                Some(entry.id),
            )
            .await;
            self.record_remote_tombstone_and_complete(entry).await;
        } else if failure.is_quota_exceeded() {
            self.transfer_state_tracker
                .emit_notice(CloudSyncNotice::QuotaExceeded {
                    paste_uuid: entry.paste_uuid.clone(),
                    message: failure.message.clone(),
                });
            self.mark_terminal_failure(entry, &failure.describe()).await;
        } else if failure.is_subscription_required() {
            self.transfer_state_tracker
                .emit_notice(CloudSyncNotice::SubscriptionRequired {
                    paste_uuid: entry.paste_uuid.clone(),
                    message: failure.message.clone(),
                });
            self.mark_terminal_failure(entry, &failure.describe()).await;
        } else if failure.is_item_too_large() {
            let notice = match paste_data.paste_type() {
                PasteType::IMAGE => CloudSyncNotice::ImageTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: paste_data.size,
                    max_bytes: DEFAULT_MAX_IMAGE_BYTES,
                },
                PasteType::FILE => CloudSyncNotice::FileTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: paste_data.size,
                    max_bytes: DEFAULT_MAX_FILE_BYTES,
                },
                _ => CloudSyncNotice::ContentTooLarge {
                    paste_uuid: entry.paste_uuid.clone(),
                    actual_bytes: paste_data.size,
                    max_bytes: DEFAULT_MAX_NON_FILE_BYTES,
                },
            };
            self.transfer_state_tracker.emit_notice(notice);
            self.mark_terminal_failure(entry, &failure.describe()).await;
        } else if failure.code.as_deref() == Some("clock_skew") {
            self.requeue_entry_with_operation(entry, retry_op, "clock_skew", None, true)
                .await;
        } else if failure.is_retryable() || failure.is_seq_conflict() {
            self.requeue_or_fail_with_operation(
                entry,
                retry_op,
                &failure.describe(),
                failure.retry_after_seconds,
            )
            .await;
        } else {
            self.mark_terminal_failure(entry, &failure.describe()).await;
        }
    }

    async fn load_local_paste_for_upload(&self, entry: &CloudOutboxEntry) -> Option<PasteData> {
        let dao = Arc::clone(&self.paste_dao);
        let local_id = entry.local_paste_id;
        let uuid = entry.paste_uuid.clone();
        tokio::task::spawn_blocking(move || {
            let candidate = local_id
                .and_then(|id| dao.get_no_delete_paste_data(id).ok().flatten())
                .or_else(|| dao.get_no_delete_paste_data_by_uuid(&uuid).ok().flatten())?;
            if candidate.remote
                || candidate.paste_state != paste_state::LOADED
                || candidate.paste_uuid != uuid
            {
                return None;
            }
            Some(candidate)
        })
        .await
        .ok()
        .flatten()
    }

    async fn record_remote_tombstone_and_complete(&self, entry: &CloudOutboxEntry) {
        let now = (self.clock_ms)();
        info!(
            paste_uuid = %entry.paste_uuid,
            "Server reported 409 item_deleted; persisting local tombstone and completing outbox"
        );
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = entry.account_id.clone();
        let uuid = entry.paste_uuid.clone();
        let id = entry.id;
        let ver = entry.version;
        let _ = tokio::task::spawn_blocking(move || {
            store.record_remote_tombstone_and_complete_outbox(&acc, &uuid, id, ver, now)
        })
        .await;
    }

    async fn complete_in_flight(&self, id: i64, expected_version: i64) {
        let store = Arc::clone(&self.cloud_sync_store);
        let _ = tokio::task::spawn_blocking(move || {
            store.outbox().complete_in_flight(id, expected_version)
        })
        .await;
    }

    async fn requeue_or_fail(
        &self,
        entry: &CloudOutboxEntry,
        error_code: &str,
        retry_after_seconds: Option<u32>,
    ) {
        self.requeue_or_fail_with_operation(entry, None, error_code, retry_after_seconds)
            .await;
    }

    async fn requeue_or_fail_with_operation(
        &self,
        entry: &CloudOutboxEntry,
        next_operation: Option<CloudOutboxOperation>,
        error_code: &str,
        retry_after_seconds: Option<u32>,
    ) {
        let next_attempt = entry.attempt_count + 1;
        if next_attempt >= self.config.max_retry_attempts {
            self.mark_terminal_failure(
                entry,
                &format!("{error_code} (exhausted {next_attempt} attempts)"),
            )
            .await;
            return;
        }
        self.requeue_entry_with_operation(
            entry,
            next_operation,
            error_code,
            retry_after_seconds,
            true,
        )
        .await;
    }

    async fn requeue_entry(
        &self,
        entry: &CloudOutboxEntry,
        error_code: &str,
        retry_after_seconds: Option<u32>,
        increment_attempt: bool,
    ) {
        self.requeue_entry_with_operation(
            entry,
            None,
            error_code,
            retry_after_seconds,
            increment_attempt,
        )
        .await;
    }

    async fn requeue_entry_with_operation(
        &self,
        entry: &CloudOutboxEntry,
        next_operation: Option<CloudOutboxOperation>,
        error_code: &str,
        retry_after_seconds: Option<u32>,
        increment_attempt: bool,
    ) {
        let now = (self.clock_ms)();
        let attempt_count = if increment_attempt {
            entry.attempt_count + 1
        } else {
            entry.attempt_count
        };
        let delay_ms = if increment_attempt {
            self.compute_backoff_delay_ms(attempt_count, retry_after_seconds) as i64
        } else {
            0
        };
        let store = Arc::clone(&self.cloud_sync_store);
        let id = entry.id;
        let version = entry.version;
        let err_str = error_code.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(op) = next_operation {
                store.outbox().mark_retry_with_operation(
                    id,
                    version,
                    op,
                    attempt_count,
                    now.saturating_add(delay_ms),
                    Some(&err_str),
                    now,
                )
            } else {
                store.outbox().mark_retry(
                    id,
                    version,
                    attempt_count,
                    now.saturating_add(delay_ms),
                    Some(&err_str),
                    now,
                )
            }
        })
        .await;
    }

    async fn mark_terminal_failure(&self, entry: &CloudOutboxEntry, error_code: &str) {
        self.cleanup_upload_checkpoint_for_outbox(
            &entry.account_id,
            &entry.paste_uuid,
            Some(entry.id),
        )
        .await;
        let now = (self.clock_ms)();
        warn!(
            paste_uuid = %entry.paste_uuid,
            op = entry.operation.wire_value(),
            error = error_code,
            "CloudOutbox terminal failure"
        );
        let store = Arc::clone(&self.cloud_sync_store);
        let id = entry.id;
        let version = entry.version;
        let attempt_count = entry.attempt_count + 1;
        let err_str = error_code.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            store
                .outbox()
                .mark_failed(id, version, attempt_count, Some(&err_str), now)
        })
        .await;
    }

    async fn check_in_flight_ownership(&self, entry: &CloudOutboxEntry) -> InFlightOwnership {
        let store = Arc::clone(&self.cloud_sync_store);
        let id = entry.id;
        let version = entry.version;
        match tokio::task::spawn_blocking(move || store.outbox().get_by_id(id).ok().flatten())
            .await
            .ok()
            .flatten()
        {
            Some(cur) if cur.status == CloudOutboxStatus::InFlight && cur.version == version => {
                InFlightOwnership::Owned
            }
            Some(cur) if cur.operation != CloudOutboxOperation::Delete => {
                InFlightOwnership::SupersededSameRow
            }
            _ => InFlightOwnership::CancelledOrReplaced,
        }
    }

    async fn ensure_still_owned_in_flight_or_cleanup(&self, entry: &CloudOutboxEntry) -> bool {
        match self.check_in_flight_ownership(entry).await {
            InFlightOwnership::Owned => true,
            InFlightOwnership::SupersededSameRow => false,
            InFlightOwnership::CancelledOrReplaced => {
                self.cleanup_upload_checkpoint_for_outbox(
                    &entry.account_id,
                    &entry.paste_uuid,
                    Some(entry.id),
                )
                .await;
                false
            }
        }
    }

    fn is_account_entitled(&self, account_id: &str) -> bool {
        entitled_account_id(&self.cloud_session.current_snapshot()).as_deref() == Some(account_id)
    }
}

fn entitled_account_id(snapshot: &crate::account::CloudSessionSnapshot) -> Option<String> {
    if !snapshot.entitlement.has_cloud() {
        return None;
    }
    match &snapshot.state {
        CloudSessionState::SignedIn { account_id, .. } => Some(account_id.clone()),
        CloudSessionState::SignedOut => None,
    }
}

fn cleanup_upload_checkpoint_file(ckpt_path: &Path, expected_outbox_id: Option<i64>) {
    match fs::read(ckpt_path) {
        Ok(bytes) => {
            if let Ok(saved) = serde_json::from_slice::<PersistedPreparedUpload>(&bytes) {
                if let Some(expected_id) = expected_outbox_id
                    && saved.outbox_id != expected_id
                {
                    return;
                }
                for temp_path in saved.temp_paths_to_clean {
                    let _ = fs::remove_file(temp_path);
                }
            } else if expected_outbox_id.is_some() {
                return;
            }
            let _ = fs::remove_file(ckpt_path);
            let _ = fs::remove_file(ckpt_path.with_extension("json.tmp"));
        }
        Err(_) => {
            if expected_outbox_id.is_none() {
                let _ = fs::remove_file(ckpt_path);
                let _ = fs::remove_file(ckpt_path.with_extension("json.tmp"));
            }
        }
    }
}

async fn remove_temp_paths_async(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || {
        for path in paths {
            let _ = fs::remove_file(path);
        }
    })
    .await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InFlightOwnership {
    Owned,
    SupersededSameRow,
    CancelledOrReplaced,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedStagedBlob {
    descriptor: CloudBlobDescriptor,
    declaration: CloudBlobDeclaration,
    local_source_path: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedPreparedUpload {
    outbox_id: i64,
    local_paste_id: i64,
    paste_hash: String,
    content_revision: u64,
    target_scope: CloudTargetScope,
    kind: CloudItemKind,
    key_id: String,
    inline_cipher_base64: String,
    blobs: Vec<PersistedStagedBlob>,
    temp_paths_to_clean: Vec<PathBuf>,
}

struct StagedBlob {
    descriptor: CloudBlobDescriptor,
    declaration: CloudBlobDeclaration,
    local_source_path: PathBuf,
}

struct PreparedUpload {
    kind: CloudItemKind,
    persisted_target_scope: CloudTargetScope,
    content_key: CloudContentKey,
    inline_cipher_base64: String,
    blobs: Vec<StagedBlob>,
    temp_paths_to_clean: Vec<PathBuf>,
}

enum PrepareUploadOutcome {
    Ready(Box<PreparedUpload>),
    SkipDropped(String),
    TerminalError {
        error_code: String,
        notice: Option<CloudSyncNotice>,
    },
}

struct UploadProgressGuard {
    paste_uuid: String,
    tracker: Arc<CloudTransferStateTracker>,
}

impl Drop for UploadProgressGuard {
    fn drop(&mut self) {
        self.tracker.finish_transfer(&self.paste_uuid);
    }
}

fn guess_mime_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("heic") => "image/heic",
        Some("heif") => "image/heif",
        Some("bmp") => "image/bmp",
        Some("tiff" | "tif") => "image/tiff",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("txt") => "text/plain",
        Some("json") => "application/json",
        Some("mp4") => "video/mp4",
        Some("mov") => "video/quicktime",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use crosspaste_core::codec::base64_encode;
    use crosspaste_core::paste::{PasteItem, PasteType, create};
    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::account::client::{BoxFuture, CloudAccountClient};
    use crate::account::content_key::{CloudContentKey, InMemoryCloudContentKeyStore};
    use crate::account::device_key::CloudDeviceKey;
    use crate::account::session::CloudSessionStore;
    use crate::account::sync_models::{
        CloudItem, CloudItemCompleteResponse, CloudItemDownloadsResponse, CloudItemPage,
        CloudItemUpsertResponse, CloudManifestPatchRequest, CloudManifestPatchResponse,
        CloudWebSocketSession,
    };
    use crate::account::types::{
        AccessToken, AuthSessionResponse, CloudAccount, CloudDeviceList, CloudFailure, CloudPlan,
        CloudQuota, ContentKeyResponse, DeviceTokenRequest, EmailCodeStartRequest,
        EmailCodeStartResponse, EmailCodeVerifyRequest, StoredCloudSession,
    };
    use crate::app_info_factory::create_app_info;

    struct MemSessionStore(Mutex<Option<StoredCloudSession>>);
    impl CloudSessionStore for MemSessionStore {
        fn load(&self) -> Option<StoredCloudSession> {
            self.0.lock().unwrap().clone()
        }
        fn save(&self, session: StoredCloudSession) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(session);
            Ok(())
        }
        fn clear(&self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    struct StubAccountClient;
    impl CloudAccountClient for StubAccountClient {
        fn start_email_code<'a>(
            &'a self,
            _req: &'a EmailCodeStartRequest,
        ) -> BoxFuture<'a, CloudResult<EmailCodeStartResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn verify_email_code<'a>(
            &'a self,
            _req: &'a EmailCodeVerifyRequest,
        ) -> BoxFuture<'a, CloudResult<AuthSessionResponse>> {
            Box::pin(async {
                CloudResult::Ok(AuthSessionResponse {
                    account_id: "acc-1".into(),
                    device_id: "dev-1".into(),
                    is_new_account: false,
                    token: AccessToken {
                        access_token: "jwt-1".into(),
                        expires_in: 3600,
                        plan: CloudPlan::CloudMonthly,
                        quota: CloudQuota::default(),
                    },
                })
            })
        }
        fn device_token<'a>(
            &'a self,
            _req: &'a DeviceTokenRequest,
        ) -> BoxFuture<'a, CloudResult<AccessToken>> {
            Box::pin(async {
                CloudResult::Ok(AccessToken {
                    access_token: "jwt-1".into(),
                    expires_in: 3600,
                    plan: CloudPlan::CloudMonthly,
                    quota: CloudQuota::default(),
                })
            })
        }
        fn get_account<'a>(&'a self, _token: &'a str) -> BoxFuture<'a, CloudResult<CloudAccount>> {
            Box::pin(async {
                CloudResult::Ok(CloudAccount {
                    account_id: "acc-1".into(),
                    plan: CloudPlan::CloudMonthly,
                    entitlement_ends_at: None,
                    quota: CloudQuota::default(),
                    used_bytes: 0,
                    identities: Vec::new(),
                    created_at: 0,
                    can_delete_account: true,
                })
            })
        }
        fn get_content_key<'a>(
            &'a self,
            _token: &'a str,
        ) -> BoxFuture<'a, CloudResult<ContentKeyResponse>> {
            Box::pin(async {
                CloudResult::Ok(ContentKeyResponse {
                    key_id: "k1".into(),
                    key: base64_encode(&[9u8; 32]),
                    algorithm: "AES-256-GCM".into(),
                    created_at: 100,
                })
            })
        }
        fn get_devices<'a>(
            &'a self,
            _token: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudDeviceList>> {
            Box::pin(async {
                CloudResult::Ok(CloudDeviceList {
                    devices: Vec::new(),
                    can_manage_devices: true,
                    max_devices: 5,
                })
            })
        }
        fn remove_device<'a>(
            &'a self,
            _token: &'a str,
            _device_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn delete_account<'a>(&'a self, _token: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
    }

    struct ScriptedOutboxApi {
        key_responses: Mutex<VecDeque<CloudResult<CloudContentKey>>>,
        get_responses: Mutex<VecDeque<CloudResult<CloudItem>>>,
        put_responses: Mutex<VecDeque<CloudResult<CloudItemUpsertResponse>>>,
        patch_responses: Mutex<VecDeque<CloudResult<CloudManifestPatchResponse>>>,
        puts: Mutex<Vec<(String, CloudItemUpsertRequest)>>,
        patches: Mutex<Vec<(String, CloudManifestPatchRequest)>>,
        deletes: Mutex<Vec<String>>,
    }

    impl ScriptedOutboxApi {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                key_responses: Mutex::new(VecDeque::new()),
                get_responses: Mutex::new(VecDeque::new()),
                put_responses: Mutex::new(VecDeque::new()),
                patch_responses: Mutex::new(VecDeque::new()),
                puts: Mutex::new(Vec::new()),
                patches: Mutex::new(Vec::new()),
                deletes: Mutex::new(Vec::new()),
            })
        }
    }

    impl CloudSyncApi for ScriptedOutboxApi {
        fn base_url(&self) -> &str {
            "http://mock"
        }
        fn get_content_key(&self) -> BoxFuture<'_, CloudResult<CloudContentKey>> {
            Box::pin(async move {
                self.key_responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| {
                        CloudResult::Ok(CloudContentKey::new(
                            "k1",
                            CloudContentKey::ALGORITHM_AES_256_GCM,
                            [9u8; 32],
                            100,
                        ))
                    })
            })
        }
        fn list_items(
            &self,
            _after: i64,
            _limit: usize,
        ) -> BoxFuture<'_, CloudResult<CloudItemPage>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<CloudItem>> {
            Box::pin(async move {
                self.get_responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| {
                        CloudResult::Failed(CloudFailure {
                            status: Some(404),
                            code: Some(CloudFailure::NOT_FOUND.into()),
                            ..CloudFailure::default()
                        })
                    })
            })
        }
        fn put_item<'a>(
            &'a self,
            item_id: &'a str,
            request: &'a CloudItemUpsertRequest,
        ) -> BoxFuture<'a, CloudResult<CloudItemUpsertResponse>> {
            self.puts
                .lock()
                .unwrap()
                .push((item_id.to_owned(), request.clone()));
            let item_id_owned = item_id.to_owned();
            Box::pin(async move {
                self.put_responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| {
                        CloudResult::Ok(CloudItemUpsertResponse {
                            item_id: item_id_owned,
                            complete: true,
                            seq: Some(1),
                            uploads: Vec::new(),
                        })
                    })
            })
        }
        fn patch_item_manifest<'a>(
            &'a self,
            item_id: &'a str,
            request: &'a CloudManifestPatchRequest,
        ) -> BoxFuture<'a, CloudResult<CloudManifestPatchResponse>> {
            self.patches
                .lock()
                .unwrap()
                .push((item_id.to_owned(), request.clone()));
            let item_id_owned = item_id.to_owned();
            Box::pin(async move {
                self.patch_responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(CloudResult::Ok(CloudManifestPatchResponse {
                        item_id: item_id_owned,
                        seq: 2,
                    }))
            })
        }
        fn complete_item<'a>(
            &'a self,
            _item_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudItemCompleteResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_item_downloads<'a>(
            &'a self,
            _item_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudItemDownloadsResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn delete_item<'a>(&'a self, item_id: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            self.deletes.lock().unwrap().push(item_id.to_owned());
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn open_sync_websocket(
            &self,
        ) -> BoxFuture<'_, CloudResult<Arc<dyn CloudWebSocketSession>>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
    }

    async fn setup_outbox() -> (
        tempfile::TempDir,
        Arc<CloudOutbox>,
        Arc<ScriptedOutboxApi>,
        Arc<SqlCloudSyncStore>,
        Arc<SqlPasteDao>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let store = Arc::new(SqlCloudSyncStore::new(db.clone()));
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = create_app_info("app-local".into());
        let paste_dao = Arc::new(SqlPasteDao::new(app_info.clone(), db, paths));
        let session = CloudSession::new(
            app_info,
            Arc::new(StubAccountClient),
            CloudDeviceKey::new(Arc::new(SecureKeyPair::generate())),
            Arc::new(MemSessionStore(Mutex::new(None))),
            Arc::new(InMemoryCloudContentKeyStore::default()),
        );
        assert!(matches!(
            session
                .verify_email_code("u@example.com", "ch", "123456")
                .await,
            CloudResult::Ok(())
        ));
        let api = ScriptedOutboxApi::new();
        let key_mgr = Arc::new(CloudContentKeyManager::new(
            api.clone(),
            session.content_key_store().clone(),
            Some(store.clone()),
        ));
        let outbox = CloudOutbox::new(
            session,
            api.clone(),
            key_mgr,
            store.clone(),
            paste_dao.clone(),
            CloudOutboxConfig::default(),
        );
        (dir, outbox, api, store, paste_dao)
    }

    fn insert_local_text(dao: &SqlPasteDao, uuid: &str, text: &str) -> i64 {
        let item = PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None));
        let paste = PasteData {
            app_instance_id: "app-local".into(),
            remote: false,
            paste_type: PasteType::TEXT.code,
            hash: item.hash().to_owned(),
            size: item.size(),
            paste_appear_item: Some(item),
            paste_state: paste_state::LOADED,
            paste_uuid: uuid.into(),
            create_time: 1_700_000_000_000,
            ..PasteData::default()
        };
        dao.create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap()
    }

    #[tokio::test]
    async fn outbox_fallback_404_uses_put_409_item_deleted_tombstones_and_edit_cancels_upsert() {
        let (_dir, outbox, api, store, dao) = setup_outbox().await;

        // 1. Fallback enqueue (is_fallback=true) when item does not exist on cloud (404) falls
        //    back to PUT reusing the exact canonical pasteUuid.
        let id1 = insert_local_text(&dao, "uuid-fb-1", "fallback text");
        assert!(
            outbox
                .enqueue_upload(
                    "acc-1",
                    "uuid-fb-1",
                    Some(id1),
                    CloudTargetScope::include_devices(["peer-b"]),
                    true,
                )
                .is_some()
        );
        assert_eq!(outbox.drain_due_once("acc-1").await, 1);
        assert_eq!(api.puts.lock().unwrap().len(), 1);
        assert_eq!(api.puts.lock().unwrap()[0].0, "uuid-fb-1");
        assert!(store.outbox().list_by_account("acc-1").unwrap().is_empty());

        // 2. PUT returning 409 item_deleted is terminal: persists local tombstone and deletes outbox.
        let id2 = insert_local_text(&dao, "uuid-del-409", "deleted remotely");
        api.put_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Failed(CloudFailure {
                status: Some(409),
                code: Some(CloudFailure::ITEM_DELETED.into()),
                ..CloudFailure::default()
            }));
        assert!(
            outbox
                .enqueue_upload(
                    "acc-1",
                    "uuid-del-409",
                    Some(id2),
                    CloudTargetScope::All,
                    false
                )
                .is_some()
        );
        assert_eq!(outbox.drain_due_once("acc-1").await, 1);
        assert!(store.tombstones().exists("acc-1", "uuid-del-409").unwrap());
        assert!(store.outbox().list_by_account("acc-1").unwrap().is_empty());

        // 3. In-place edit cancels pending UPSERT without touching DELETE outbox entries.
        let id3 = insert_local_text(&dao, "uuid-edit-3", "before edit");
        assert!(
            outbox
                .enqueue_upload(
                    "acc-1",
                    "uuid-edit-3",
                    Some(id3),
                    CloudTargetScope::All,
                    false
                )
                .is_some()
        );
        outbox.cancel_pending_upload_for_edited_paste("acc-1", "uuid-edit-3");
        assert!(store.outbox().list_by_account("acc-1").unwrap().is_empty());

        assert!(
            outbox
                .enqueue_user_delete("acc-1", "uuid-keep-del")
                .is_some()
        );
        outbox.cancel_pending_upload_for_edited_paste("acc-1", "uuid-keep-del");
        assert_eq!(store.outbox().list_by_account("acc-1").unwrap().len(), 1);
        assert_eq!(outbox.drain_due_once("acc-1").await, 1);
        assert_eq!(api.deletes.lock().unwrap().as_slice(), ["uuid-keep-del"]);
    }

    #[tokio::test]
    async fn outbox_startup_resets_stuck_in_flight_entries() {
        let (_dir, outbox, api, store, dao) = setup_outbox().await;
        let id = insert_local_text(&dao, "uuid-crash-1", "recover me");
        let entry = outbox
            .enqueue_upload(
                "acc-1",
                "uuid-crash-1",
                Some(id),
                CloudTargetScope::All,
                false,
            )
            .unwrap();
        // Simulate process crash while entry was IN_FLIGHT.
        assert!(
            store
                .outbox()
                .mark_in_flight(entry.id, 1_700_000_000_000)
                .unwrap()
                .is_some()
        );
        assert_eq!(outbox.drain_due_once("acc-1").await, 0);

        outbox.start();
        tokio::time::timeout(Duration::from_secs(2), async {
            while api.puts.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("startup IN_FLIGHT reset must recover and upload entry");
        outbox.stop().await;
        assert_eq!(api.puts.lock().unwrap()[0].0, "uuid-crash-1");
    }

    #[tokio::test]
    async fn outbox_put_409_conflict_reconciles_via_manifest_patch_and_preserves_retryable_key_errors()
     {
        let (_dir, outbox, api, store, dao) = setup_outbox().await;
        let key =
            CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [9u8; 32], 100);

        // 1. PUT hits ordinary 409 conflict (e.g. previous PUT succeeded on server before response
        //    dropped and retry used a new random nonce). Outbox reconciles via GET + PATCH instead
        //    of permanently failing the entry.
        let id1 = insert_local_text(&dao, "uuid-put-conflict", "already on server");
        let existing_paste = dao.get_loaded_paste_data(id1).unwrap().unwrap();
        let existing_payload = build_inline_cloud_payload(
            &existing_paste,
            "uuid-put-conflict",
            &CloudTargetScope::include_devices(["peer-old"]),
        );
        let existing_cipher = encrypt_payload_v1(
            key.key_bytes(),
            "acc-1",
            &existing_payload,
            "uuid-put-conflict",
            false,
        )
        .unwrap();
        api.put_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Failed(CloudFailure {
                status: Some(409),
                code: Some(CloudFailure::CONFLICT.into()),
                message: Some("itemId already exists with different ciphertext".into()),
                ..CloudFailure::default()
            }));
        api.get_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(CloudItem {
                item_id: "uuid-put-conflict".into(),
                seq: 7,
                kind: CloudItemKind::Text,
                origin_device_id: "dev-1".into(),
                origin_app_instance_id: Some("app-local".into()),
                key_id: "k1".into(),
                cipher_size: existing_cipher.len() as i64,
                inline_cipher: Some(base64_encode(&existing_cipher)),
                blob_count: 0,
                created_at: 1_700_000_000,
                deleted: false,
            }));
        api.patch_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(CloudManifestPatchResponse {
                item_id: "uuid-put-conflict".into(),
                seq: 8,
            }));
        assert!(
            outbox
                .enqueue_upload(
                    "acc-1",
                    "uuid-put-conflict",
                    Some(id1),
                    CloudTargetScope::All,
                    false,
                )
                .is_some()
        );
        assert_eq!(outbox.drain_due_once("acc-1").await, 1);
        assert!(
            store.outbox().list_by_account("acc-1").unwrap().is_empty(),
            "409 conflict must reconcile via PATCH and complete instead of marking FAILED"
        );
        {
            let patches = api.patches.lock().unwrap();
            assert_eq!(patches.len(), 1);
            assert_eq!(patches[0].0, "uuid-put-conflict");
            assert_eq!(patches[0].1.expected_seq, 7);
        }

        // 2. Retryable content-key failure (HTTP 429 + Retry-After) during PATCH path must requeue
        //    as PENDING with backoff instead of permanently failing as missing_content_key.
        let id2 = insert_local_text(&dao, "uuid-key-429", "needs uncached key");
        let paste2 = dao.get_loaded_paste_data(id2).unwrap().unwrap();
        let payload2 = build_inline_cloud_payload(
            &paste2,
            "uuid-key-429",
            &CloudTargetScope::include_devices(["peer-a"]),
        );
        let cipher2 =
            encrypt_payload_v1(key.key_bytes(), "acc-1", &payload2, "uuid-key-429", false).unwrap();
        // Force a fresh remote key fetch by requesting key_id "k2" (not cached locally).
        api.get_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(CloudItem {
                item_id: "uuid-key-429".into(),
                seq: 9,
                kind: CloudItemKind::Text,
                origin_device_id: "dev-1".into(),
                origin_app_instance_id: Some("app-local".into()),
                key_id: "k2".into(),
                cipher_size: cipher2.len() as i64,
                inline_cipher: Some(base64_encode(&cipher2)),
                blob_count: 0,
                created_at: 1_700_000_000,
                deleted: false,
            }));
        api.key_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Failed(CloudFailure {
                status: Some(429),
                code: Some(CloudFailure::RATE_LIMITED.into()),
                retry_after_seconds: Some(30),
                ..CloudFailure::default()
            }));
        assert!(
            outbox
                .enqueue_upload(
                    "acc-1",
                    "uuid-key-429",
                    Some(id2),
                    CloudTargetScope::include_devices(["peer-b"]),
                    true,
                )
                .is_some()
        );
        assert_eq!(outbox.drain_due_once("acc-1").await, 1);
        let entry2 = store
            .outbox()
            .get("acc-1", "uuid-key-429")
            .unwrap()
            .expect("entry must remain queued for retry");
        assert_eq!(
            entry2.status,
            CloudOutboxStatus::Pending,
            "429 from content key lookup during PATCH must be retried, not FAILED"
        );
        assert_eq!(entry2.attempt_count, 1);
        assert!(entry2.next_attempt_at >= entry2.updated_at + 30_000);
    }

    #[tokio::test]
    async fn cross_account_edit_cancel_clears_signed_out_account_uploads_without_touching_deletes()
    {
        let (_dir, outbox, _api, store, dao) = setup_outbox().await;
        let local_id = insert_local_text(&dao, "uuid-cross-acc", "before offline edit");
        assert!(
            outbox
                .enqueue_upload(
                    "acc-a",
                    "uuid-cross-acc",
                    Some(local_id),
                    CloudTargetScope::All,
                    false,
                )
                .is_some()
        );
        assert!(
            outbox
                .enqueue_upload(
                    "acc-b",
                    "uuid-cross-acc",
                    Some(local_id),
                    CloudTargetScope::include_devices(["peer-b"]),
                    true,
                )
                .is_some()
        );
        assert!(
            outbox
                .enqueue_user_delete("acc-a", "uuid-delete-must-stay")
                .is_some()
        );

        outbox.cancel_pending_uploads_for_edited_paste_all_accounts(
            Some("uuid-cross-acc"),
            Some(local_id),
        );

        assert!(
            store
                .outbox()
                .get("acc-a", "uuid-cross-acc")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .outbox()
                .get("acc-b", "uuid-cross-acc")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .outbox()
                .get("acc-a", "uuid-delete-must-stay")
                .unwrap()
                .is_some(),
            "DELETE outbox entries must never be removed by edit cancellation"
        );
    }
}
