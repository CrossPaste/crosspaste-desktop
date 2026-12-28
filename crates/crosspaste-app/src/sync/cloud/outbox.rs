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

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::codec::base64_encode;
use crosspaste_core::paste::{PasteData, paste_state};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_crypto::cloud_envelope::{
    CloudEnvelopeError, CloudItemPayloadV1, MAX_INLINE_CIPHER_BYTES, V1_OVERHEAD_BYTES,
    encrypt_payload_v1,
};
use crosspaste_storage::cloud::{
    CloudOutboxEnqueue, CloudOutboxEntry, CloudOutboxOperation, CloudOutboxStatus,
    SqlCloudSyncStore,
};
use crosspaste_storage::paste::SqlPasteDao;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use crate::account::{
    CloudContentKeyManager, CloudFailure, CloudItemKind, CloudItemUpsertRequest,
    CloudManifestMergeResult, CloudResult, CloudSession, CloudSessionState, CloudSyncApi,
    ContentKeyResolution, DEFAULT_MANIFEST_MERGE_MAX_ATTEMPTS, expand_item_target_scope,
};
use crate::concurrency::lock;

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
    }
}

/// Checks whether the serialized inline manifest plus `CloudEnvelope` v1 framing overhead fits
/// within the 64 KiB `inlineCipher` limit (exact pre-check before R2 blob upload support lands).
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
        }
    }
}

/// Persistent SQLite-backed outbound cloud sync worker.
pub struct CloudOutbox {
    cloud_session: Arc<CloudSession>,
    sync_api: Arc<dyn CloudSyncApi>,
    content_key_manager: Arc<CloudContentKeyManager>,
    cloud_sync_store: Arc<SqlCloudSyncStore>,
    paste_dao: Arc<SqlPasteDao>,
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
        Self::with_clock(
            cloud_session,
            sync_api,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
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
        let (wake_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            cloud_session,
            sync_api,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            config,
            clock_ms,
            runner: Mutex::new(None),
            wake_tx,
        })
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
        if let Err(err) = self
            .cloud_sync_store
            .outbox()
            .cancel_non_delete(trimmed_account, trimmed_uuid)
        {
            warn!(
                paste_uuid = trimmed_uuid,
                error = %err,
                "Failed to cancel stale pre-edit CloudOutbox upload"
            );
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
        if let Err(err) = self
            .cloud_sync_store
            .outbox()
            .cancel_non_delete_for_paste_all_accounts(paste_uuid, local_paste_id)
        {
            warn!(
                ?paste_uuid,
                ?local_paste_id,
                error = %err,
                "Failed to cancel stale pre-edit CloudOutbox uploads across accounts"
            );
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
            self.complete_in_flight(entry.id, entry.version).await;
            return false;
        }

        let Some(paste_data) = self.load_local_paste_for_upload(&entry).await else {
            debug!(
                paste_uuid = %entry.paste_uuid,
                "Dropping CloudOutbox upload for missing/deleted/ineligible local paste"
            );
            self.complete_in_flight(entry.id, entry.version).await;
            return false;
        };

        if paste_data.is_file_type() {
            debug!(
                paste_uuid = %entry.paste_uuid,
                "Skipping file-type CloudOutbox upload in text-sync phase"
            );
            self.complete_in_flight(entry.id, entry.version).await;
            return false;
        }

        let Some(kind) = CloudItemKind::from_paste_type(paste_data.paste_type()) else {
            self.mark_terminal_failure(
                &entry,
                &format!("unsupported_paste_type:{}", paste_data.paste_type),
            )
            .await;
            return false;
        };

        let local_snapshot =
            build_inline_cloud_payload(&paste_data, &entry.paste_uuid, &entry.target_scope);

        let should_try_manifest_patch_first = entry.operation
            == CloudOutboxOperation::PatchManifest
            || matches!(entry.target_scope, CloudTargetScope::IncludeDevices { .. });

        if !self.is_still_owned_in_flight(&entry).await {
            return false;
        }

        if should_try_manifest_patch_first {
            let merge_result = self.run_manifest_patch_merge(&entry, &local_snapshot).await;
            match merge_result {
                CloudManifestMergeResult::Updated { .. } => {
                    self.complete_in_flight(entry.id, entry.version).await;
                    return false;
                }
                CloudManifestMergeResult::ItemDeleted { .. } => {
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
                    self.handle_manifest_merge_failure(&entry, failure).await;
                    return false;
                }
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
                if failure.is_retryable() {
                    self.requeue_or_fail(&entry, &failure.describe(), failure.retry_after_seconds)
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

        let encrypted = match encrypt_payload_v1(
            content_key.key_bytes(),
            &entry.account_id,
            &local_snapshot,
            &entry.paste_uuid,
            false,
        ) {
            Ok(bytes) => bytes,
            Err(err) => {
                error!(
                    paste_uuid = %entry.paste_uuid,
                    error = %err,
                    "Failed to encode/encrypt CloudItemPayloadV1"
                );
                self.mark_terminal_failure(&entry, &format!("envelope_error:{:?}", err.reason))
                    .await;
                return false;
            }
        };
        if encrypted.len() > MAX_INLINE_CIPHER_BYTES {
            warn!(
                paste_uuid = %entry.paste_uuid,
                size = encrypted.len(),
                "Encrypted inline payload exceeds 64 KiB limit; requires R2 blob upload"
            );
            self.mark_terminal_failure(
                &entry,
                &format!("inline_cipher_too_large:{}", encrypted.len()),
            )
            .await;
            return false;
        }

        let request = CloudItemUpsertRequest {
            kind,
            key_id: content_key.key_id,
            inline_cipher: Some(base64_encode(&encrypted)),
            blobs: None,
            created_at: Some(paste_data.create_time),
        };

        if !self.is_still_owned_in_flight(&entry).await {
            return false;
        }

        match self.sync_api.put_item(&entry.paste_uuid, &request).await {
            CloudResult::Ok(_) => {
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
                if failure.is_item_deleted() {
                    self.record_remote_tombstone_and_complete(&entry).await;
                } else if failure.is_conflict() {
                    // A prior PUT may have succeeded on the server before the response dropped
                    // (and fresh encryption uses a new random nonce, so idempotent PUT returns
                    // 409 conflict). Reconcile via the optimistic-lock GET + PATCH manifest flow
                    // so newly merged targetScope or edited content is preserved without failing.
                    let merge_result = self.run_manifest_patch_merge(&entry, &local_snapshot).await;
                    match merge_result {
                        CloudManifestMergeResult::Updated { .. } => {
                            self.complete_in_flight(entry.id, entry.version).await;
                        }
                        CloudManifestMergeResult::ItemDeleted { .. } => {
                            self.record_remote_tombstone_and_complete(&entry).await;
                        }
                        CloudManifestMergeResult::SignedOut { code } => {
                            self.requeue_entry(&entry, &code, None, false).await;
                            return true;
                        }
                        CloudManifestMergeResult::NotFound { .. } => {
                            self.requeue_or_fail(&entry, "put_conflict_then_not_found", None)
                                .await;
                        }
                        CloudManifestMergeResult::Failed(merge_failure) => {
                            self.handle_manifest_merge_failure(&entry, merge_failure)
                                .await;
                        }
                    }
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

    async fn run_manifest_patch_merge(
        &self,
        entry: &CloudOutboxEntry,
        local_snapshot: &CloudItemPayloadV1,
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
            Some(local_snapshot),
        )
        .await
    }

    async fn handle_manifest_merge_failure(&self, entry: &CloudOutboxEntry, failure: CloudFailure) {
        if failure.is_item_deleted() {
            self.record_remote_tombstone_and_complete(entry).await;
        } else if failure.code.as_deref() == Some("clock_skew") {
            self.requeue_entry(entry, "clock_skew", None, true).await;
        } else if failure.is_retryable() || failure.is_seq_conflict() {
            self.requeue_or_fail(entry, &failure.describe(), failure.retry_after_seconds)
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
        let next_attempt = entry.attempt_count + 1;
        if next_attempt >= self.config.max_retry_attempts {
            self.mark_terminal_failure(
                entry,
                &format!("{error_code} (exhausted {next_attempt} attempts)"),
            )
            .await;
            return;
        }
        self.requeue_entry(entry, error_code, retry_after_seconds, true)
            .await;
    }

    async fn requeue_entry(
        &self,
        entry: &CloudOutboxEntry,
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
            store.outbox().mark_retry(
                id,
                version,
                attempt_count,
                now.saturating_add(delay_ms),
                Some(&err_str),
                now,
            )
        })
        .await;
    }

    async fn mark_terminal_failure(&self, entry: &CloudOutboxEntry, error_code: &str) {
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

    async fn is_still_owned_in_flight(&self, entry: &CloudOutboxEntry) -> bool {
        let store = Arc::clone(&self.cloud_sync_store);
        let id = entry.id;
        let version = entry.version;
        tokio::task::spawn_blocking(move || store.outbox().get_by_id(id).ok().flatten())
            .await
            .ok()
            .flatten()
            .is_some_and(|cur| cur.status == CloudOutboxStatus::InFlight && cur.version == version)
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
        EmailCodeStartResponse, EmailCodeVerifyRequest, PluginAssertionRequest,
        PluginAssertionResponse, StoredCloudSession,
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
                    entitlements: Vec::new(),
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
        fn issue_plugin_assertion<'a>(
            &'a self,
            _token: &'a str,
            _req: &'a PluginAssertionRequest,
        ) -> BoxFuture<'a, CloudResult<PluginAssertionResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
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
