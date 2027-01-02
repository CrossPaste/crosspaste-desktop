//! Inbound sync consumer for CrossPaste Cloud (`GET /v1/items?after=lastSeq`).
//!
//! Executes the strict pre-R2 filtering and deduplication pipeline for every item:
//! - **L0 Tombstone**: atomically persists `CloudTombstoneEntity`, soft-deletes any matching local
//!   `LOADED`/`LOADING` row, clears `CloudPendingFallbackEntity` & `CloudOutboxEntity`, and
//!   advances `lastSeq` inside one SQLite `IMMEDIATE` transaction.
//! - **L1 Local Echo / Local Tombstone**: skips own-device echoes and already-tombstoned items.
//! - **L1.5 TargetScope**: decrypts `inlineCipher` (`CloudItemPayloadV1`), validates canonical
//!   `payload.paste_uuid == item.item_id`, and checks `targetScope` against local device & platform.
//! - **L2 Exact `pasteUuid` Dedup**: skips `LOADED` rows; persists `CloudPendingFallbackEntity`
//!   atomically with `lastSeq` when a matching local row is `LOADING`.
//! - **L3 Legacy LAN Peer 24h Hash Fallback**: matches recent `legacy:*` rows by
//!   `(origin, hash, pasteType)`, backfills canonical `pasteUuid`, and either skips (`LOADED`) or
//!   persists `CloudPendingFallbackEntity` (`LOADING`).
//! - **L4 Ingest**: delivers inline text/URL/HTML/RTF/Color items through
//!   [`RemotePasteIngest::ingest_cloud_non_file`] with [`RemoteOrigin::Cloud`], deferring
//!   blob-backed items via `CloudPendingFallbackEntity`.

use std::fs;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::codec::{self, base64_decode};
use crosspaste_core::paste::{
    FileInfoTree, PasteCollection, PasteCoordinate, PasteData, PasteItem, PasteType,
    SameUuidConflictAction, create, paste_state,
};
use crosspaste_core::platform::Platform;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_crypto::cloud_envelope::{
    CloudBlobKind, CloudItemPayloadV1, INLINE_BLOB_IDX, MAX_THUMBNAIL_BYTES, decrypt_v1,
};
use crosspaste_storage::cloud::{
    CloudPendingFallback, DEFAULT_TOMBSTONE_RETENTION_MS, SqlCloudSyncStore,
};
use crosspaste_storage::paste::{CloudFileReceivePrepare, SqlPasteDao};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider, create_paste_relative_path};
use indexmap::IndexMap;
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast, watch};
use tokio::task::JoinHandle;
use tracing::{debug, error, warn};

use crate::account::{
    CloudContentKeyManager, CloudItem, CloudLink, CloudLinkEvent, CloudLinkState, CloudResult,
    CloudSession, CloudSessionSnapshot, CloudSessionState, CloudSyncApi, ContentKeyResolution,
    DEFAULT_LIST_LIMIT, ProvisionalCloudDeleteStore,
};
use crate::concurrency::lock;
use crate::config::ConfigManager;
use crate::sync::cloud::blob_download::CloudBlobDownloadManager;
use crate::sync::cloud::thumbnail::thumbnail_file_name_for_bytes;
use crate::sync::remote_paste_ingest::{CloudIngestOutcome, RemoteOrigin, RemotePasteIngest};

/// Tuning parameters for [`CloudListener`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloudListenerConfig {
    pub page_limit: usize,
    pub max_pages_per_drain: usize,
    pub legacy_dedup_window_ms: i64,
    pub tombstone_prune_interval_ms: i64,
    pub tombstone_retention_ms: i64,
    pub initial_retry_delay_ms: u64,
    pub max_retry_delay_ms: u64,
    pub retry_backoff_multiplier: f64,
    pub max_retry_after_ms: u64,
}

impl Default for CloudListenerConfig {
    fn default() -> Self {
        Self {
            page_limit: DEFAULT_LIST_LIMIT,
            max_pages_per_drain: 20,
            legacy_dedup_window_ms: 24 * 60 * 60 * 1000,
            tombstone_prune_interval_ms: 6 * 60 * 60 * 1000,
            tombstone_retention_ms: DEFAULT_TOMBSTONE_RETENTION_MS,
            initial_retry_delay_ms: 1_000,
            max_retry_delay_ms: 60_000,
            retry_backoff_multiplier: 2.0,
            max_retry_after_ms: 300_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SignalState {
    live_seq: u64,
    non_live_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatchUpOutcome {
    Completed {
        examined: usize,
    },
    MorePages {
        examined: usize,
    },
    RetryableFailure {
        examined: usize,
        retry_after_seconds: Option<u32>,
        advanced: bool,
    },
    Stopped {
        examined: usize,
    },
}

impl CatchUpOutcome {
    fn examined(self) -> usize {
        match self {
            Self::Completed { examined }
            | Self::MorePages { examined }
            | Self::RetryableFailure { examined, .. }
            | Self::Stopped { examined } => examined,
        }
    }
}

enum ItemProcessOutcome {
    Advanced,
    RetryLater { retry_after_seconds: Option<u32> },
    Stopped,
}

enum ThumbnailPersistOutcome {
    Committed,
    DeferredToActiveLan { local_id: i64 },
    Skipped,
    FallbackToDirectDownload,
}

/// Serialized per-account inbound cloud clipboard consumer.
pub struct CloudListener {
    app_info: AppInfo,
    platform: Platform,
    cloud_session: Arc<CloudSession>,
    sync_api: Arc<dyn CloudSyncApi>,
    cloud_link: Arc<CloudLink>,
    content_key_manager: Arc<CloudContentKeyManager>,
    cloud_sync_store: Arc<SqlCloudSyncStore>,
    paste_dao: Arc<SqlPasteDao>,
    remote_ingest: Arc<RemotePasteIngest>,
    provisional_delete_store: Option<Arc<dyn ProvisionalCloudDeleteStore>>,
    clean_delete_drain_notifier: Option<Arc<Notify>>,
    blob_download_manager: OnceLock<Arc<CloudBlobDownloadManager>>,
    user_data_path_provider: OnceLock<Arc<UserDataPathProvider>>,
    config_manager: OnceLock<Arc<ConfigManager>>,
    config: CloudListenerConfig,
    clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    lifecycle_task: Mutex<Option<JoinHandle<()>>>,
    drain_mutex: AsyncMutex<()>,
    signal_tx: watch::Sender<SignalState>,
    last_prune_at_ms: AtomicI64,
}

impl CloudListener {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_info: AppInfo,
        platform: Platform,
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        cloud_link: Arc<CloudLink>,
        content_key_manager: Arc<CloudContentKeyManager>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        paste_dao: Arc<SqlPasteDao>,
        remote_ingest: Arc<RemotePasteIngest>,
        provisional_delete_store: Option<Arc<dyn ProvisionalCloudDeleteStore>>,
        clean_delete_drain_notifier: Option<Arc<Notify>>,
        config: CloudListenerConfig,
    ) -> Arc<Self> {
        Self::with_clock(
            app_info,
            platform,
            cloud_session,
            sync_api,
            cloud_link,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            remote_ingest,
            provisional_delete_store,
            clean_delete_drain_notifier,
            config,
            Arc::new(now_epoch_millis),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_clock(
        app_info: AppInfo,
        platform: Platform,
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        cloud_link: Arc<CloudLink>,
        content_key_manager: Arc<CloudContentKeyManager>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        paste_dao: Arc<SqlPasteDao>,
        remote_ingest: Arc<RemotePasteIngest>,
        provisional_delete_store: Option<Arc<dyn ProvisionalCloudDeleteStore>>,
        clean_delete_drain_notifier: Option<Arc<Notify>>,
        config: CloudListenerConfig,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        let (signal_tx, _) = watch::channel(SignalState {
            live_seq: 0,
            non_live_seq: 0,
        });
        Arc::new(Self {
            app_info,
            platform,
            cloud_session,
            sync_api,
            cloud_link,
            content_key_manager,
            cloud_sync_store,
            paste_dao,
            remote_ingest,
            provisional_delete_store,
            clean_delete_drain_notifier,
            blob_download_manager: OnceLock::new(),
            user_data_path_provider: OnceLock::new(),
            config_manager: OnceLock::new(),
            config,
            clock_ms,
            lifecycle_task: Mutex::new(None),
            drain_mutex: AsyncMutex::new(()),
            signal_tx,
            last_prune_at_ms: AtomicI64::new(0),
        })
    }

    /// Attaches R2 blob download, storage path provider, and config support for progressive
    /// image thumbnails and streaming file/archive downloads.
    pub fn attach_blob_support(
        &self,
        blob_download_manager: Arc<CloudBlobDownloadManager>,
        user_data_path_provider: Arc<UserDataPathProvider>,
        config_manager: Arc<ConfigManager>,
    ) {
        let _ = self.blob_download_manager.set(blob_download_manager);
        let _ = self.user_data_path_provider.set(user_data_path_provider);
        let _ = self.config_manager.set(config_manager);
    }

    fn auto_download_cloud_original_image(&self) -> bool {
        self.config_manager
            .get()
            .is_none_or(|cm| cm.current().sync.auto_download_cloud_original_image)
    }

    /// Starts observing entitled signed-in accounts, `CloudLink`, and catch-up triggers. Idempotent.
    pub fn start(self: &Arc<Self>) {
        let mut handle = lock(&self.lifecycle_task);
        if handle.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let this = Arc::clone(self);
        *handle = Some(tokio::spawn(async move {
            this.run_session_observer().await;
        }));
    }

    /// Stops background catch-up and WebSocket observers. Idempotent.
    pub async fn stop(&self) {
        let handle = { lock(&self.lifecycle_task).take() };
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
    }

    /// Requests a serialized `GET /v1/items?after=lastSeq` catch-up pass (coalesced if already
    /// pending). Non-live triggers dominate live pushes so reconnect bursts follow batch semantics.
    pub fn trigger_catch_up_now(&self, live_push: bool) {
        self.signal_tx.send_modify(|s| {
            if live_push {
                s.live_seq = s.live_seq.wrapping_add(1);
            } else {
                s.non_live_seq = s.non_live_seq.wrapping_add(1);
            }
        });
    }

    /// Runs one serialized catch-up drain for `account_id`. Returns the number of cloud items
    /// examined. Exposed for deterministic tests and foreground/wake synchronization.
    pub async fn catch_up_once(&self, account_id: &str, live_push: bool) -> usize {
        self.catch_up_pass(account_id, live_push).await.examined()
    }

    async fn catch_up_pass(&self, account_id: &str, live_push: bool) -> CatchUpOutcome {
        let _drain_guard = self.drain_mutex.lock().await;
        if !self.is_account_entitled(account_id) {
            return CatchUpOutcome::Stopped { examined: 0 };
        }

        self.maybe_prune_expired_tombstones(account_id).await;

        let mut total_examined = 0usize;
        let existing_state = {
            let store = Arc::clone(&self.cloud_sync_store);
            let acc = account_id.to_owned();
            tokio::task::spawn_blocking(move || store.sync_state().get(&acc))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
        };
        let start_after = existing_state.as_ref().map_or(0, |s| s.last_seq);
        let mut current_after = start_after;
        // Track initial bootstrap via `last_sync_at > 0` rather than `last_seq == 0` so a brand-new
        // empty account that already completed its first empty listItems() pass treats its very
        // first live push as a live delivery.
        let initial_bootstrap = existing_state.as_ref().is_none_or(|s| s.last_sync_at <= 0);
        let max_pages = self.config.max_pages_per_drain.max(1);

        for page_index in 0..max_pages {
            if !self.is_account_entitled(account_id) {
                return CatchUpOutcome::Stopped {
                    examined: total_examined,
                };
            }

            let page = match self
                .sync_api
                .list_items(current_after, self.config.page_limit)
                .await
            {
                CloudResult::Ok(page) => page,
                CloudResult::SignedOut { code } => {
                    warn!(account = %account_id, %code, "CloudListener catch-up stopped: signed out");
                    return CatchUpOutcome::Stopped {
                        examined: total_examined,
                    };
                }
                CloudResult::ClockSkew { .. } => {
                    warn!(account = %account_id, "CloudListener catch-up paused on clock skew");
                    return CatchUpOutcome::RetryableFailure {
                        examined: total_examined,
                        retry_after_seconds: None,
                        advanced: current_after > start_after,
                    };
                }
                CloudResult::Failed(failure) => {
                    warn!(
                        account = %account_id,
                        after = current_after,
                        status = ?failure.status,
                        code = ?failure.code,
                        msg = ?failure.message,
                        "CloudListener list_items failed"
                    );
                    return if failure.is_retryable() {
                        CatchUpOutcome::RetryableFailure {
                            examined: total_examined,
                            retry_after_seconds: failure.retry_after_seconds,
                            advanced: current_after > start_after,
                        }
                    } else {
                        CatchUpOutcome::Stopped {
                            examined: total_examined,
                        }
                    };
                }
            };

            let mut sorted_items = page.items;
            sorted_items.sort_by_key(|item| item.seq);

            if sorted_items.is_empty() {
                let prev_after = current_after;
                let next_seq = current_after.max(page.next_after);
                if next_seq > current_after || !page.has_more {
                    if self
                        .advance_last_seq(account_id, next_seq, (self.clock_ms)())
                        .await
                        .is_err()
                    {
                        return CatchUpOutcome::RetryableFailure {
                            examined: total_examined,
                            retry_after_seconds: None,
                            advanced: current_after > start_after,
                        };
                    }
                    current_after = next_seq;
                }
                if !page.has_more {
                    return CatchUpOutcome::Completed {
                        examined: total_examined,
                    };
                }
                if page.next_after <= prev_after {
                    warn!(
                        cursor = prev_after,
                        "CloudListener received empty page with hasMore=true and non-advancing cursor"
                    );
                    return CatchUpOutcome::RetryableFailure {
                        examined: total_examined,
                        retry_after_seconds: None,
                        advanced: current_after > start_after,
                    };
                }
                if page_index + 1 == max_pages {
                    return CatchUpOutcome::MorePages {
                        examined: total_examined,
                    };
                }
                continue;
            }

            let is_remote_candidate = |item: &CloudItem| {
                !item.deleted
                    && item
                        .inline_cipher
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    && item.origin_app_instance_id.as_deref()
                        != Some(self.app_info.app_instance_id.as_str())
            };
            let remote_content_candidates = sorted_items
                .iter()
                .filter(|item| is_remote_candidate(item))
                .count();
            let is_single_live_delivery = live_push
                && !initial_bootstrap
                && page_index == 0
                && !page.has_more
                && remote_content_candidates == 1;
            let relay_eligible = live_push && !initial_bootstrap;
            let last_remote_content_index = sorted_items.iter().rposition(is_remote_candidate);

            for (index, item) in sorted_items.iter().enumerate() {
                if !self.is_account_entitled(account_id) {
                    return CatchUpOutcome::Stopped {
                        examined: total_examined,
                    };
                }
                let is_final_item_of_drain =
                    !page.has_more && last_remote_content_index == Some(index);
                match self
                    .process_item(
                        account_id,
                        item,
                        is_single_live_delivery,
                        is_final_item_of_drain,
                        relay_eligible,
                    )
                    .await
                {
                    ItemProcessOutcome::Advanced => {
                        total_examined += 1;
                        if item.seq > current_after {
                            current_after = item.seq;
                        }
                    }
                    ItemProcessOutcome::RetryLater {
                        retry_after_seconds,
                    } => {
                        return CatchUpOutcome::RetryableFailure {
                            examined: total_examined,
                            retry_after_seconds,
                            advanced: current_after > start_after,
                        };
                    }
                    ItemProcessOutcome::Stopped => {
                        return CatchUpOutcome::Stopped {
                            examined: total_examined,
                        };
                    }
                }
            }

            if page.next_after > current_after {
                if self
                    .advance_last_seq(account_id, page.next_after, (self.clock_ms)())
                    .await
                    .is_err()
                {
                    return CatchUpOutcome::RetryableFailure {
                        examined: total_examined,
                        retry_after_seconds: None,
                        advanced: current_after > start_after,
                    };
                }
                current_after = page.next_after;
            }
            if !page.has_more {
                return CatchUpOutcome::Completed {
                    examined: total_examined,
                };
            }
            if page_index + 1 == max_pages {
                return CatchUpOutcome::MorePages {
                    examined: total_examined,
                };
            }
        }

        CatchUpOutcome::Completed {
            examined: total_examined,
        }
    }

    pub(crate) fn compute_retry_delay_ms(
        &self,
        attempt_count: u32,
        retry_after_seconds: Option<u32>,
    ) -> u64 {
        let normalized = attempt_count.max(1);
        let initial = self.config.initial_retry_delay_ms.max(1);
        let max_delay = self.config.max_retry_delay_ms.max(initial);
        let multiplier = self.config.retry_backoff_multiplier.max(1.0);

        let mut base = initial as f64;
        for _ in 1..normalized {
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
                        this.run_account_observers(acc).await;
                    })));
                }
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
        drop(account_task.take());
    }

    async fn run_account_observers(self: Arc<Self>, account_id: String) {
        struct AbortOnDrop(JoinHandle<()>);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }

        let state_this = Arc::clone(&self);
        let _link_state_task = AbortOnDrop(tokio::spawn(async move {
            let mut rx = state_this.cloud_link.subscribe_state();
            let mut prev = *rx.borrow_and_update();
            while rx.changed().await.is_ok() {
                let next = *rx.borrow_and_update();
                if next == CloudLinkState::Connected && prev != CloudLinkState::Connected {
                    state_this.trigger_catch_up_now(false);
                }
                prev = next;
            }
        }));

        let events_this = Arc::clone(&self);
        let events_account = account_id.clone();
        let _link_events_task = AbortOnDrop(tokio::spawn(async move {
            let mut rx = events_this.cloud_link.subscribe_events();
            loop {
                match rx.recv().await {
                    Ok(CloudLinkEvent::Seq { account_id, .. }) if account_id == events_account => {
                        events_this.trigger_catch_up_now(true);
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        events_this.trigger_catch_up_now(false);
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }));

        let mut signal_rx = self.signal_tx.subscribe();
        let initial_signal = *signal_rx.borrow_and_update();
        let mut last_live_seq = initial_signal.live_seq;
        let mut last_non_live_seq = initial_signal.non_live_seq;
        let mut immediate_non_live = true;
        let mut consecutive_failures: u32 = 0;

        while self.is_account_entitled(&account_id) {
            let effective_live = if immediate_non_live {
                immediate_non_live = false;
                let state = *signal_rx.borrow_and_update();
                last_live_seq = state.live_seq;
                last_non_live_seq = state.non_live_seq;
                false
            } else {
                let mut state = *signal_rx.borrow_and_update();
                if state.live_seq == last_live_seq && state.non_live_seq == last_non_live_seq {
                    if signal_rx.changed().await.is_err() {
                        break;
                    }
                    state = *signal_rx.borrow_and_update();
                }
                let has_non_live = state.non_live_seq != last_non_live_seq;
                let has_live = state.live_seq != last_live_seq;
                last_live_seq = state.live_seq;
                last_non_live_seq = state.non_live_seq;
                if !has_non_live && !has_live {
                    continue;
                }
                !has_non_live && has_live
            };

            if !self.is_account_entitled(&account_id) {
                break;
            }

            let outcome = self.catch_up_pass(&account_id, effective_live).await;
            match outcome {
                CatchUpOutcome::Completed { .. } | CatchUpOutcome::Stopped { .. } => {
                    consecutive_failures = 0;
                }
                CatchUpOutcome::MorePages { .. } => {
                    consecutive_failures = 0;
                    tokio::task::yield_now().await;
                    immediate_non_live = true;
                }
                CatchUpOutcome::RetryableFailure {
                    retry_after_seconds,
                    advanced,
                    ..
                } => {
                    consecutive_failures = if advanced {
                        1
                    } else {
                        consecutive_failures.saturating_add(1)
                    };
                    let delay_ms =
                        self.compute_retry_delay_ms(consecutive_failures, retry_after_seconds);
                    let enforce_full_cooldown = retry_after_seconds.unwrap_or(0) > 0;
                    self.wait_for_retry_window(
                        delay_ms,
                        enforce_full_cooldown,
                        &mut signal_rx,
                        &mut last_non_live_seq,
                    )
                    .await;
                    immediate_non_live = true;
                }
            }
        }
    }

    async fn wait_for_retry_window(
        &self,
        delay_ms: u64,
        enforce_full_cooldown: bool,
        signal_rx: &mut watch::Receiver<SignalState>,
        last_non_live_seq: &mut u64,
    ) {
        if enforce_full_cooldown {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let state = *signal_rx.borrow_and_update();
            *last_non_live_seq = state.non_live_seq;
            return;
        }
        let sleep = tokio::time::sleep(Duration::from_millis(delay_ms));
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                biased;
                () = &mut sleep => break,
                changed = signal_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let state = *signal_rx.borrow_and_update();
                    if state.non_live_seq != *last_non_live_seq {
                        *last_non_live_seq = state.non_live_seq;
                        break;
                    }
                }
            }
        }
    }

    async fn process_item(
        &self,
        account_id: &str,
        item: &CloudItem,
        is_single_live_delivery: bool,
        is_final_item_of_drain: bool,
        relay_eligible: bool,
    ) -> ItemProcessOutcome {
        let now = (self.clock_ms)();

        // L0: Tombstone branch — persist tombstone, soft-delete any local LOADED/LOADING row,
        // clear pending fallback & outbox, and advance lastSeq in one atomic transaction.
        if item.deleted {
            return match self
                .apply_remote_tombstone(account_id, &item.item_id, item.seq, now)
                .await
            {
                Ok(()) => ItemProcessOutcome::Advanced,
                Err(_) => ItemProcessOutcome::RetryLater {
                    retry_after_seconds: None,
                },
            };
        }

        let Some(raw_inline_b64) = item
            .inline_cipher
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        else {
            warn!(
                item_id = %item.item_id,
                seq = item.seq,
                "Skipping non-deleted cloud item without inlineCipher manifest"
            );
            return self.finish_advance(account_id, item.seq, now).await;
        };

        // L1: Own-device echo or local tombstone interception.
        if item.origin_app_instance_id.as_deref() == Some(self.app_info.app_instance_id.as_str()) {
            return self.finish_advance(account_id, item.seq, now).await;
        }
        match self.is_locally_tombstoned(account_id, &item.item_id).await {
            Ok(true) => return self.finish_advance(account_id, item.seq, now).await,
            Ok(false) => {}
            Err(_) => {
                return ItemProcessOutcome::RetryLater {
                    retry_after_seconds: None,
                };
            }
        }

        // L1.5: Decrypt lightweight inlineCipher manifest & evaluate targetScope.
        let raw_cipher = match base64_decode(raw_inline_b64.trim()) {
            Ok(bytes) => bytes,
            Err(err) => {
                error!(
                    item_id = %item.item_id,
                    error = %err,
                    "Skipping malformed base64 inlineCipher"
                );
                return self.finish_advance(account_id, item.seq, now).await;
            }
        };

        let decrypt_key = match self
            .content_key_manager
            .resolve_decrypt_key(account_id, &item.key_id)
            .await
        {
            ContentKeyResolution::Ready(key) => key,
            ContentKeyResolution::SignedOut { .. } => return ItemProcessOutcome::Stopped,
            ContentKeyResolution::ClockSkew { .. } => {
                return ItemProcessOutcome::RetryLater {
                    retry_after_seconds: None,
                };
            }
            ContentKeyResolution::Failed(failure) => {
                if failure.is_retryable() {
                    return ItemProcessOutcome::RetryLater {
                        retry_after_seconds: failure.retry_after_seconds,
                    };
                }
                error!(
                    item_id = %item.item_id,
                    status = ?failure.status,
                    code = ?failure.code,
                    "Skipping cloud item due to non-retryable content key failure"
                );
                return self.finish_advance(account_id, item.seq, now).await;
            }
            ContentKeyResolution::KeyMismatch {
                expected_key_id,
                actual_key_id,
            } => {
                error!(
                    item_id = %item.item_id,
                    expected = %expected_key_id,
                    actual = %actual_key_id,
                    "Skipping cloud item due to content key mismatch"
                );
                return self.finish_advance(account_id, item.seq, now).await;
            }
        };

        let plaintext_bytes = match decrypt_v1(
            decrypt_key.key_bytes(),
            account_id,
            &item.item_id,
            &raw_cipher,
            INLINE_BLOB_IDX,
        ) {
            Ok(bytes) => bytes,
            Err(err) => {
                error!(
                    item_id = %item.item_id,
                    reason = ?err.reason,
                    "Skipping cloud item: CloudEnvelope v1 decrypt failed"
                );
                return self.finish_advance(account_id, item.seq, now).await;
            }
        };
        let plaintext_json = match String::from_utf8(plaintext_bytes) {
            Ok(s) => s,
            Err(err) => {
                error!(
                    item_id = %item.item_id,
                    error = %err,
                    "Skipping cloud item: decrypted manifest is not UTF-8"
                );
                return self.finish_advance(account_id, item.seq, now).await;
            }
        };
        let payload = match CloudItemPayloadV1::decode_from_json(&plaintext_json) {
            Ok(payload) => payload,
            Err(err) => {
                error!(
                    item_id = %item.item_id,
                    error = %err,
                    "Skipping cloud item: invalid CloudItemPayloadV1 JSON"
                );
                return self.finish_advance(account_id, item.seq, now).await;
            }
        };

        // Canonical AAD identity guard: payload.pasteUuid must match item.itemId.
        if payload.paste_uuid != item.item_id {
            warn!(
                payload_uuid = %payload.paste_uuid,
                item_id = %item.item_id,
                "Rejecting cloud item with mismatched pasteUuid vs itemId"
            );
            return self.finish_advance(account_id, item.seq, now).await;
        }

        if !payload.matches_target(&self.app_info.app_instance_id, &self.platform) {
            debug!(
                item_id = %item.item_id,
                scope = ?payload.effective_target_scope(),
                "Cloud item excluded by targetScope"
            );
            return self.finish_advance(account_id, item.seq, now).await;
        }

        let origin_app_instance_id = item
            .origin_app_instance_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let dev = item.origin_device_id.trim();
                (!dev.is_empty()).then_some(dev)
            })
            .unwrap_or("cloud-unknown")
            .to_owned();

        // L2: Exact pasteUuid deduplication — distinguish LOADED vs LOADING, and permit strictly
        // newer edited inline content updates from the same origin device.
        let existing_by_uuid = {
            let dao = Arc::clone(&self.paste_dao);
            let uuid = payload.paste_uuid.clone();
            match tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data_by_uuid(&uuid))
                .await
            {
                Ok(Ok(row)) => row,
                Ok(Err(err)) => {
                    error!(item_id = %item.item_id, error = %err, "Failed to query existing pasteUuid");
                    return ItemProcessOutcome::RetryLater {
                        retry_after_seconds: None,
                    };
                }
                Err(err) => {
                    error!(item_id = %item.item_id, error = %err, "pasteUuid lookup worker panicked");
                    return ItemProcessOutcome::RetryLater {
                        retry_after_seconds: None,
                    };
                }
            }
        };
        if let Some(existing) = existing_by_uuid {
            if existing.paste_state == paste_state::LOADED {
                if existing.is_cloud_original_pending() && !payload.blobs.is_empty() {
                    if self
                        .save_pending_fallback_and_advance(
                            account_id,
                            item,
                            &origin_app_instance_id,
                            Some(existing.id),
                            &plaintext_json,
                            &payload,
                            now,
                        )
                        .await
                        .is_err()
                    {
                        return ItemProcessOutcome::RetryLater {
                            retry_after_seconds: None,
                        };
                    }
                    if self.auto_download_cloud_original_image()
                        && let Some(manager) = self.blob_download_manager.get()
                    {
                        manager.enqueue_fallback(
                            account_id,
                            &payload.paste_uuid,
                            false,
                            false,
                            false,
                        );
                    }
                    return ItemProcessOutcome::Advanced;
                }
                let needs_in_tx_reconciliation = payload.blobs.is_empty()
                    && payload.appear_item.as_ref().is_some_and(|appear_item| {
                        let candidate = PasteData {
                            id: 0,
                            app_instance_id: origin_app_instance_id.clone(),
                            paste_appear_item: Some(appear_item.clone()),
                            paste_collection: payload.collection.clone(),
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
                        candidate.classify_same_uuid_loaded(&existing)
                            != SameUuidConflictAction::Suppress
                    });
                if !needs_in_tx_reconciliation {
                    return self.finish_advance(account_id, item.seq, now).await;
                }
            } else {
                // Existing row is LOADING (e.g. in-flight LAN file transfer): persist recoverable
                // fallback atomically with lastSeq advancement, then Dekker re-check in case LAN
                // failed or completed concurrently before our bind landed.
                return self
                    .save_lan_loading_fallback_with_dekker_check(
                        account_id,
                        item,
                        &origin_app_instance_id,
                        existing.id,
                        &plaintext_json,
                        &payload,
                        now,
                    )
                    .await;
            }
        } else if payload.blobs.is_empty() {
            // Check forked-remote revision watermark: if an earlier synced row for
            // `(origin, pasteUuid)` was locally edited on this device (detaching its UUID),
            // stale deliveries with `revision <= maxRevision` must stay suppressed while strictly
            // newer revisions (`> maxRevision`) flow through to L4 without clobbering the fork.
            let forked_max_rev = {
                let dao = Arc::clone(&self.paste_dao);
                let origin_id = origin_app_instance_id.clone();
                let uuid = payload.paste_uuid.clone();
                match tokio::task::spawn_blocking(move || {
                    dao.get_forked_remote_max_revision(&origin_id, &uuid)
                })
                .await
                {
                    Ok(Ok(rev)) => rev,
                    Ok(Err(err)) => {
                        error!(
                            item_id = %item.item_id,
                            error = %err,
                            "Failed to query forked remote revision watermark"
                        );
                        return ItemProcessOutcome::RetryLater {
                            retry_after_seconds: None,
                        };
                    }
                    Err(err) => {
                        error!(
                            item_id = %item.item_id,
                            error = %err,
                            "Forked remote revision lookup worker panicked"
                        );
                        return ItemProcessOutcome::RetryLater {
                            retry_after_seconds: None,
                        };
                    }
                }
            };
            let incoming_rev = payload
                .appear_item
                .as_ref()
                .map_or(0, crosspaste_core::paste::PasteItem::content_revision);
            if let Some(max_rev) = forked_max_rev
                && incoming_rev <= max_rev
            {
                return self.finish_advance(account_id, item.seq, now).await;
            }
        }

        // L3: Legacy LAN peer 24h hash fallback.
        if let Some(origin_app) = item
            .origin_app_instance_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !payload.hash.is_empty()
        {
            let dao = Arc::clone(&self.paste_dao);
            let origin_owned = origin_app.to_owned();
            let hash = payload.hash.clone();
            let paste_type = payload.paste_type;
            let min_create_time = now
                .saturating_sub(self.config.legacy_dedup_window_ms)
                .max(0);
            let legacy_match = tokio::task::spawn_blocking(move || {
                dao.find_recent_legacy_paste_by_origin_hash_type(
                    &origin_owned,
                    &hash,
                    paste_type,
                    min_create_time,
                )
            })
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();

            if let Some(legacy) = legacy_match {
                let dao = Arc::clone(&self.paste_dao);
                let legacy_id = legacy.id;
                let canonical_uuid = payload.paste_uuid.clone();
                if let Ok(Err(err)) = tokio::task::spawn_blocking(move || {
                    dao.update_paste_uuid(legacy_id, &canonical_uuid)
                })
                .await
                {
                    warn!(
                        legacy_id = legacy.id,
                        paste_uuid = %payload.paste_uuid,
                        error = %err,
                        "Failed to backfill canonical pasteUuid on legacy LAN row"
                    );
                }
                if legacy.paste_state == paste_state::LOADED {
                    return self.finish_advance(account_id, item.seq, now).await;
                }
                return self
                    .save_lan_loading_fallback_with_dekker_check(
                        account_id,
                        item,
                        &origin_app_instance_id,
                        legacy.id,
                        &plaintext_json,
                        &payload,
                        now,
                    )
                    .await;
            }
        }

        let write_clipboard = is_single_live_delivery
            || (is_final_item_of_drain && self.remote_ingest.live_auto_pull_write_clipboard());

        // L4: Blob-backed items (progressive images, files, folder archives, >64 KiB text).
        if !payload.blobs.is_empty() || payload.appear_item.is_none() {
            if write_clipboard && let Some(manager) = self.blob_download_manager.get() {
                manager.record_clipboard_eligible_seq(account_id, item.seq);
            }

            // Progressive image preview: persist inline thumbnail immediately with
            // `cloudOriginalPending = true`, then upgrade original automatically (if enabled)
            // or lazily on demand.
            if payload.paste_type == PasteType::IMAGE.code
                && payload.blobs.iter().any(|b| b.kind == CloudBlobKind::Image)
                && let Some(thumb_b64) = payload
                    .thumbnail_base64
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                && let Some(path_provider) = self.user_data_path_provider.get()
                && let Ok(thumb_bytes) = base64_decode(thumb_b64.trim())
                && !thumb_bytes.is_empty()
                && thumb_bytes.len() <= MAX_THUMBNAIL_BYTES
            {
                match self
                    .persist_inline_thumbnail_preview(
                        account_id,
                        item,
                        &origin_app_instance_id,
                        &plaintext_json,
                        &payload,
                        &thumb_bytes,
                        path_provider,
                        now,
                    )
                    .await
                {
                    ThumbnailPersistOutcome::Committed => {
                        if self.auto_download_cloud_original_image()
                            && let Some(manager) = self.blob_download_manager.get()
                        {
                            manager.enqueue_fallback(
                                account_id,
                                &payload.paste_uuid,
                                false,
                                false,
                                false,
                            );
                        }
                        return ItemProcessOutcome::Advanced;
                    }
                    ThumbnailPersistOutcome::DeferredToActiveLan { local_id } => {
                        return self
                            .save_lan_loading_fallback_with_dekker_check(
                                account_id,
                                item,
                                &origin_app_instance_id,
                                local_id,
                                &plaintext_json,
                                &payload,
                                now,
                            )
                            .await;
                    }
                    ThumbnailPersistOutcome::Skipped => {
                        return self.finish_advance(account_id, item.seq, now).await;
                    }
                    ThumbnailPersistOutcome::FallbackToDirectDownload => {
                        // Fall through to standard pending fallback + R2 download below.
                    }
                }
            }

            if self
                .save_pending_fallback_and_advance(
                    account_id,
                    item,
                    &origin_app_instance_id,
                    None,
                    &plaintext_json,
                    &payload,
                    now,
                )
                .await
                .is_err()
            {
                return ItemProcessOutcome::RetryLater {
                    retry_after_seconds: None,
                };
            }
            if let Some(manager) = self.blob_download_manager.get() {
                manager.enqueue_fallback(
                    account_id,
                    &payload.paste_uuid,
                    write_clipboard,
                    relay_eligible,
                    false,
                );
            }
            return ItemProcessOutcome::Advanced;
        }

        let Some(appear_item) = payload.appear_item.clone() else {
            return self.finish_advance(account_id, item.seq, now).await;
        };

        let paste_data = PasteData {
            id: 0,
            app_instance_id: origin_app_instance_id.clone(),
            paste_appear_item: Some(appear_item),
            paste_collection: payload.collection,
            paste_type: payload.paste_type,
            source: payload.source,
            size: payload.size,
            hash: payload.hash,
            create_time: now,
            paste_state: paste_state::LOADED,
            remote: true,
            paste_uuid: payload.paste_uuid,
            ..PasteData::default()
        };
        let origin = RemoteOrigin::Cloud {
            app_instance_id: origin_app_instance_id,
            account_id: account_id.to_owned(),
            cloud_item_id: item.item_id.clone(),
            seq: item.seq,
            history_pull: !relay_eligible,
        };

        match self
            .remote_ingest
            .ingest_cloud_non_file(paste_data, origin, write_clipboard, relay_eligible)
            .await
        {
            CloudIngestOutcome::Ingested { local_id } => {
                if write_clipboard
                    && local_id.is_some()
                    && let Some(manager) = self.blob_download_manager.get()
                {
                    manager.record_clipboard_eligible_seq(account_id, item.seq);
                }
                self.finish_advance(account_id, item.seq, now).await
            }
            CloudIngestOutcome::DiscardedByPolicy | CloudIngestOutcome::Suppressed(_) => {
                self.finish_advance(account_id, item.seq, now).await
            }
            CloudIngestOutcome::Failed(err) => {
                error!(
                    item_id = %item.item_id,
                    error = %err,
                    "Cloud non-file ingest failed; will retry without advancing lastSeq"
                );
                ItemProcessOutcome::RetryLater {
                    retry_after_seconds: None,
                }
            }
        }
    }

    /// Saves a `CloudPendingFallbackEntity` bound to an active LAN `LOADING` row and performs a
    /// post-commit Dekker re-check so a LAN failure or completion racing right before the bind
    /// never strands the fallback or leaves stale entries behind.
    #[allow(clippy::too_many_arguments)]
    async fn save_lan_loading_fallback_with_dekker_check(
        &self,
        account_id: &str,
        item: &CloudItem,
        origin_app_instance_id: &str,
        loading_local_id: i64,
        plaintext_json: &str,
        payload: &CloudItemPayloadV1,
        now: i64,
    ) -> ItemProcessOutcome {
        if self
            .save_pending_fallback_and_advance(
                account_id,
                item,
                origin_app_instance_id,
                Some(loading_local_id),
                plaintext_json,
                payload,
                now,
            )
            .await
            .is_err()
        {
            return ItemProcessOutcome::RetryLater {
                retry_after_seconds: None,
            };
        }

        let dao = Arc::clone(&self.paste_dao);
        let post_state = tokio::task::spawn_blocking(move || {
            let live = dao.get_no_delete_paste_data(loading_local_id)?;
            let deleted = if live.is_none() {
                dao.get_delete_paste_data(loading_local_id)?.is_some()
            } else {
                false
            };
            Ok::<_, crosspaste_storage::Error>((live, deleted))
        })
        .await
        .ok()
        .and_then(Result::ok);

        match post_state {
            Some((Some(row), _)) if row.paste_state == paste_state::LOADING => {
                // Bound LAN transfer is genuinely still active.
            }
            Some((Some(row), _))
                if row.paste_state == paste_state::LOADED && !row.is_cloud_original_pending() =>
            {
                // LAN completed concurrently before our bind landed: drop fallback immediately.
                let store = Arc::clone(&self.cloud_sync_store);
                let acc = account_id.to_owned();
                let uuid = payload.paste_uuid.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    store.pending_fallbacks().delete(&acc, &uuid)
                })
                .await;
            }
            Some((None, true)) => {
                // User soft-deleted the row concurrently: drop fallback and never resurrect.
                let store = Arc::clone(&self.cloud_sync_store);
                let acc = account_id.to_owned();
                let uuid = payload.paste_uuid.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    store.pending_fallbacks().delete(&acc, &uuid)
                })
                .await;
            }
            Some((None, false)) => {
                // LAN failed and discarded the LOADING row during our bind window: immediately
                // trigger cloud blob takeover so the item is not stranded until next wake.
                if let Some(manager) = self.blob_download_manager.get() {
                    manager.trigger_takeover_from_failed_lan_receive(
                        loading_local_id,
                        Some(&payload.paste_uuid),
                    );
                }
            }
            _ => {}
        }

        ItemProcessOutcome::Advanced
    }

    async fn finish_advance(&self, account_id: &str, seq: i64, now: i64) -> ItemProcessOutcome {
        match self.advance_last_seq(account_id, seq, now).await {
            Ok(()) => ItemProcessOutcome::Advanced,
            Err(_) => ItemProcessOutcome::RetryLater {
                retry_after_seconds: None,
            },
        }
    }

    async fn apply_remote_tombstone(
        &self,
        account_id: &str,
        item_id: &str,
        seq: i64,
        now: i64,
    ) -> Result<(), String> {
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let uuid = item_id.to_owned();
        let outcome = tokio::task::spawn_blocking(move || {
            store.apply_remote_tombstone_and_advance_seq(&acc, &uuid, seq, now)
        })
        .await;

        match outcome {
            Ok(Ok(outcome)) => {
                if let Some(deleted_id) = outcome.deleted_local_paste_id {
                    if outcome.was_loading {
                        let dao = Arc::clone(&self.paste_dao);
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(Some(row)) = dao.get_delete_paste_data(deleted_id) {
                                crosspaste_storage::paste::files::clear_paste_data(
                                    &row,
                                    dao.user_data_path_provider(),
                                );
                            }
                        })
                        .await;
                    }
                    if let Some(notifier) = &self.clean_delete_drain_notifier {
                        notifier.notify_one();
                    }
                }
                Ok(())
            }
            Ok(Err(err)) => {
                error!(
                    item_id,
                    seq,
                    error = %err,
                    "Failed to apply L0 remote tombstone transaction"
                );
                Err(err.to_string())
            }
            Err(err) => {
                error!(item_id, seq, error = %err, "L0 tombstone worker panicked");
                Err(err.to_string())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn persist_inline_thumbnail_preview(
        &self,
        account_id: &str,
        item: &CloudItem,
        origin_app_instance_id: &str,
        manifest_json: &str,
        payload: &CloudItemPayloadV1,
        thumb_bytes: &[u8],
        path_provider: &Arc<UserDataPathProvider>,
        now: i64,
    ) -> ThumbnailPersistOutcome {
        let placeholder = PasteData {
            id: 0,
            app_instance_id: origin_app_instance_id.to_owned(),
            paste_appear_item: None,
            paste_collection: PasteCollection::default(),
            paste_type: payload.paste_type,
            source: payload.source.clone(),
            size: payload.size.max(thumb_bytes.len() as i64),
            hash: payload.hash.clone(),
            create_time: now,
            paste_state: paste_state::LOADING,
            remote: true,
            paste_uuid: payload.paste_uuid.clone(),
            ..PasteData::default()
        };

        let dao = Arc::clone(&self.paste_dao);
        let acc = account_id.to_owned();
        let ph = placeholder.clone();
        let local_id = match tokio::task::spawn_blocking(move || {
            dao.prepare_cloud_file_receive_guarded(&acc, &ph)
        })
        .await
        {
            Ok(Ok(CloudFileReceivePrepare::Prepared { local_id })) => local_id,
            Ok(Ok(CloudFileReceivePrepare::ReceiveDisabled))
            | Ok(Ok(CloudFileReceivePrepare::Suppressed(_)))
            | Ok(Ok(CloudFileReceivePrepare::AlreadyLoaded(_))) => {
                return ThumbnailPersistOutcome::Skipped;
            }
            Ok(Ok(CloudFileReceivePrepare::ConcurrentLanLoading { local_id })) => {
                return ThumbnailPersistOutcome::DeferredToActiveLan { local_id };
            }
            Ok(Err(_)) | Err(_) => return ThumbnailPersistOutcome::FallbackToDirectDownload,
        };

        let coordinate = PasteCoordinate {
            id: local_id,
            app_instance_id: origin_app_instance_id.to_owned(),
            create_time: now,
        };
        let thumb_file_name = thumbnail_file_name_for_bytes(thumb_bytes);
        let thumb_rel_path =
            create_paste_relative_path(&coordinate, thumb_file_name).replace('\\', "/");
        let thumb_abs_path = path_provider
            .resolve(AppFileType::Image)
            .join(&thumb_rel_path);

        let write_path = thumb_abs_path.clone();
        let bytes_owned = thumb_bytes.to_vec();
        let write_ok = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            if let Some(parent) = write_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&write_path, &bytes_owned)?;
            Ok(())
        })
        .await
        .ok()
        .is_some_and(|r| r.is_ok());

        if !write_ok {
            let mut row = placeholder.clone();
            row.id = local_id;
            path_provider.delete_paste_directories(&row);
            let dao = Arc::clone(&self.paste_dao);
            let _ = tokio::task::spawn_blocking(move || dao.discard_file_receive(local_id)).await;
            return ThumbnailPersistOutcome::FallbackToDirectDownload;
        }

        let image_blob_count = payload
            .blobs
            .iter()
            .filter(|b| b.kind == CloudBlobKind::Image)
            .count()
            .max(1);
        let effective_hash = if payload.hash.is_empty() {
            codec::hash(thumb_bytes)
        } else {
            payload.hash.clone()
        };
        let effective_size = payload.size.max(thumb_bytes.len() as i64);
        let mut tree_map = IndexMap::new();
        tree_map.insert(
            thumb_file_name.to_owned(),
            FileInfoTree::File {
                size: effective_size,
                hash: effective_hash.clone(),
            },
        );
        let identifiers = payload
            .appear_item
            .as_ref()
            .map(|i| i.identifiers().to_vec())
            .unwrap_or_default();
        let mut images_item = create::files(
            identifiers,
            None,
            vec![thumb_rel_path],
            tree_map,
            payload
                .appear_item
                .as_ref()
                .and_then(PasteItem::extra_info)
                .cloned(),
        );
        images_item.count = image_blob_count as i64;
        images_item.hash = effective_hash.clone();
        images_item.size = effective_size;
        let mut appear_item = PasteItem::Images(images_item);
        appear_item.set_cloud_original_pending(image_blob_count);

        let committed_paste = PasteData {
            id: local_id,
            paste_appear_item: Some(appear_item),
            paste_collection: payload.collection.clone(),
            size: effective_size,
            hash: effective_hash,
            paste_state: paste_state::LOADED,
            ..placeholder.clone()
        };
        let blobs_json = payload
            .encode_blobs_to_json()
            .unwrap_or_else(|_| "[]".to_owned());
        let fallback = CloudPendingFallback {
            account_id: account_id.to_owned(),
            paste_uuid: payload.paste_uuid.clone(),
            local_paste_id: Some(local_id),
            cloud_item_id: item.item_id.clone(),
            seq: item.seq,
            key_id: item.key_id.clone(),
            origin_app_instance_id: origin_app_instance_id.to_owned(),
            manifest_json: manifest_json.to_owned(),
            blobs_json,
            created_at: now,
            updated_at: now,
        };

        let dao = Arc::clone(&self.paste_dao);
        let acc = account_id.to_owned();
        let paste_for_db = committed_paste.clone();
        let committed = tokio::task::spawn_blocking(move || {
            dao.commit_cloud_thumbnail_preview_and_advance_seq(&acc, &paste_for_db, &fallback, now)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false);

        if committed {
            ThumbnailPersistOutcome::Committed
        } else {
            let mut row = placeholder;
            row.id = local_id;
            path_provider.delete_paste_directories(&row);
            let dao = Arc::clone(&self.paste_dao);
            let _ = tokio::task::spawn_blocking(move || dao.discard_file_receive(local_id)).await;
            ThumbnailPersistOutcome::FallbackToDirectDownload
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn save_pending_fallback_and_advance(
        &self,
        account_id: &str,
        item: &CloudItem,
        origin_app_instance_id: &str,
        local_paste_id: Option<i64>,
        manifest_json: &str,
        payload: &CloudItemPayloadV1,
        now: i64,
    ) -> Result<(), String> {
        let blobs_json = payload
            .encode_blobs_to_json()
            .unwrap_or_else(|_| "[]".to_owned());
        let fallback = CloudPendingFallback {
            account_id: account_id.to_owned(),
            paste_uuid: payload.paste_uuid.clone(),
            local_paste_id,
            cloud_item_id: item.item_id.clone(),
            seq: item.seq,
            key_id: item.key_id.clone(),
            origin_app_instance_id: origin_app_instance_id.to_owned(),
            manifest_json: manifest_json.to_owned(),
            blobs_json,
            created_at: now,
            updated_at: now,
        };
        let store = Arc::clone(&self.cloud_sync_store);
        match tokio::task::spawn_blocking(move || {
            store.save_pending_fallback_and_advance_seq(&fallback, now)
        })
        .await
        {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => {
                error!(
                    item_id = %item.item_id,
                    error = %err,
                    "Failed to persist CloudPendingFallback and advance lastSeq"
                );
                Err(err.to_string())
            }
            Err(err) => {
                error!(
                    item_id = %item.item_id,
                    error = %err,
                    "CloudPendingFallback worker panicked"
                );
                Err(err.to_string())
            }
        }
    }

    async fn is_locally_tombstoned(
        &self,
        account_id: &str,
        paste_uuid: &str,
    ) -> Result<bool, String> {
        if self
            .provisional_delete_store
            .as_ref()
            .is_some_and(|s| s.contains(account_id, paste_uuid))
        {
            return Ok(true);
        }
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let uuid = paste_uuid.to_owned();
        match tokio::task::spawn_blocking(move || store.tombstones().exists(&acc, &uuid)).await {
            Ok(Ok(exists)) => Ok(exists),
            Ok(Err(err)) => {
                error!(account = account_id, paste_uuid, error = %err, "Failed to check local cloud tombstone");
                Err(err.to_string())
            }
            Err(err) => {
                error!(account = account_id, paste_uuid, error = %err, "Local tombstone check worker panicked");
                Err(err.to_string())
            }
        }
    }

    async fn advance_last_seq(&self, account_id: &str, seq: i64, now: i64) -> Result<(), String> {
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        match tokio::task::spawn_blocking(move || {
            store.sync_state().advance_last_seq(&acc, seq, now)
        })
        .await
        {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => {
                warn!(account = account_id, seq, error = %err, "Failed to advance CloudSyncState lastSeq");
                Err(err.to_string())
            }
            Err(err) => {
                warn!(account = account_id, seq, error = %err, "advance_last_seq worker panicked");
                Err(err.to_string())
            }
        }
    }

    async fn maybe_prune_expired_tombstones(&self, account_id: &str) {
        let now = (self.clock_ms)();
        let last = self.last_prune_at_ms.load(Ordering::Acquire);
        if last > 0 && now.saturating_sub(last) < self.config.tombstone_prune_interval_ms {
            return;
        }
        let cutoff = now
            .saturating_sub(self.config.tombstone_retention_ms)
            .max(0);
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        match tokio::task::spawn_blocking(move || store.tombstones().prune_older_than(&acc, cutoff))
            .await
        {
            Ok(Ok(pruned)) => {
                self.last_prune_at_ms.store(now, Ordering::Release);
                if pruned > 0 {
                    debug!(
                        pruned,
                        account = account_id,
                        "Pruned expired local cloud tombstones"
                    );
                }
            }
            Ok(Err(err)) => {
                warn!(account = account_id, error = %err, "Failed to prune expired cloud tombstones");
            }
            Err(_) => {}
        }
    }

    fn is_account_entitled(&self, account_id: &str) -> bool {
        entitled_account_id(&self.cloud_session.current_snapshot()).as_deref() == Some(account_id)
            && self
                .config_manager
                .get()
                .is_none_or(|cm| cm.current().sync.effective_cloud_allow_receive())
    }
}

fn entitled_account_id(snapshot: &CloudSessionSnapshot) -> Option<String> {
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

    use crosspaste_core::cloud::CloudTargetScope;
    use crosspaste_core::codec::base64_encode;
    use crosspaste_core::paste::{PasteCollection, PasteItem, PasteType, create};
    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_crypto::cloud_envelope::encrypt_payload_v1;
    use crosspaste_storage::Database;
    use crosspaste_storage::cloud::{CloudOutboxEnqueue, CloudOutboxOperation};
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;

    use super::*;
    use crate::account::client::{BoxFuture, CloudAccountClient};
    use crate::account::content_key::{CloudContentKey, InMemoryCloudContentKeyStore};
    use crate::account::device_key::CloudDeviceKey;
    use crate::account::session::CloudSessionStore;
    use crate::account::sync_models::{
        CloudItemCompleteResponse, CloudItemDownloadsResponse, CloudItemKind, CloudItemPage,
        CloudItemUpsertRequest, CloudItemUpsertResponse, CloudManifestPatchRequest,
        CloudManifestPatchResponse, CloudWebSocketSession,
    };
    use crate::account::types::{
        AccessToken, AuthSessionResponse, CloudAccount, CloudDeviceList, CloudFailure, CloudPlan,
        CloudQuota, ContentKeyResponse, DeviceTokenRequest, EmailCodeStartRequest,
        EmailCodeStartResponse, EmailCodeVerifyRequest, StoredCloudSession,
    };
    use crate::account::{CloudLinkConfig, InMemoryProvisionalCloudDeleteStore};
    use crate::app_info_factory::create_app_info;
    use crate::config::AppConfig;
    use crate::ports::RemotePasteSink;
    use crate::sync::cloud::CloudRemoteIngestGuard;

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
                    device_id: "dev-self".into(),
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
                    key: base64_encode(&[5u8; 32]),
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

    struct ScriptedListApi {
        pages: Mutex<VecDeque<CloudItemPage>>,
    }

    impl ScriptedListApi {
        fn new(pages: Vec<CloudItemPage>) -> Arc<Self> {
            Arc::new(Self {
                pages: Mutex::new(pages.into()),
            })
        }
    }

    impl CloudSyncApi for ScriptedListApi {
        fn base_url(&self) -> &str {
            "http://mock"
        }
        fn get_content_key(&self) -> BoxFuture<'_, CloudResult<CloudContentKey>> {
            Box::pin(async {
                CloudResult::Ok(CloudContentKey::new(
                    "k1",
                    CloudContentKey::ALGORITHM_AES_256_GCM,
                    [5u8; 32],
                    100,
                ))
            })
        }
        fn list_items(
            &self,
            after: i64,
            _limit: usize,
        ) -> BoxFuture<'_, CloudResult<CloudItemPage>> {
            Box::pin(async move {
                Ok(self
                    .pages
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(CloudItemPage {
                        items: Vec::new(),
                        next_after: after,
                        has_more: false,
                    }))
                .map_or_else(|_: ()| unreachable!(), CloudResult::Ok)
            })
        }
        fn get_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<CloudItem>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn put_item<'a>(
            &'a self,
            _item_id: &'a str,
            _request: &'a CloudItemUpsertRequest,
        ) -> BoxFuture<'a, CloudResult<CloudItemUpsertResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn patch_item_manifest<'a>(
            &'a self,
            _item_id: &'a str,
            _request: &'a CloudManifestPatchRequest,
        ) -> BoxFuture<'a, CloudResult<CloudManifestPatchResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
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
        fn delete_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn open_sync_websocket(
            &self,
        ) -> BoxFuture<'_, CloudResult<Arc<dyn CloudWebSocketSession>>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
    }

    struct RecordingClipboard(Mutex<Vec<PasteData>>);
    impl RemotePasteSink for RecordingClipboard {
        fn enqueue_remote_paste(&self, paste: PasteData) {
            self.0.lock().unwrap().push(paste);
        }
    }

    fn encrypt_text_item(
        key: &CloudContentKey,
        seq: i64,
        origin_app: &str,
        item_id: &str,
        payload_uuid: &str,
        text: &str,
        scope: CloudTargetScope,
    ) -> CloudItem {
        let item = PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None));
        let payload = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: payload_uuid.into(),
            paste_type: PasteType::TEXT.code,
            source: None,
            size: item.size(),
            hash: item.hash().to_owned(),
            origin_create_time: 1_700_000_000_000,
            target_scope: Some(scope),
            appear_item: Some(item),
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: Vec::new(),
            content_revision: None,
        };
        let cipher = encrypt_payload_v1(key.key_bytes(), "acc-1", &payload, item_id, true).unwrap();
        CloudItem {
            item_id: item_id.into(),
            seq,
            kind: CloudItemKind::Text,
            origin_device_id: "dev-remote".into(),
            origin_app_instance_id: Some(origin_app.into()),
            key_id: key.key_id.clone(),
            cipher_size: cipher.len() as i64,
            inline_cipher: Some(base64_encode(&cipher)),
            blob_count: 0,
            created_at: 1_700_000_000,
            deleted: false,
        }
    }

    #[tokio::test]
    async fn listener_pipeline_enforces_l0_l1_l15_l2_l3_and_empty_bootstrap() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let store = Arc::new(SqlCloudSyncStore::new(db.clone()));
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = create_app_info("app-self".into());
        let paste_dao = Arc::new(SqlPasteDao::new(app_info.clone(), db.clone(), paths));
        let peers_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db));
        let session = CloudSession::new(
            app_info.clone(),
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

        let key =
            CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [5u8; 32], 100);
        let provisional = Arc::new(InMemoryProvisionalCloudDeleteStore::default());
        let clipboard = Arc::new(RecordingClipboard(Mutex::new(Vec::new())));
        let guard = CloudRemoteIngestGuard::new(
            session.clone(),
            paste_dao.clone(),
            store.clone(),
            Some(provisional.clone()),
        );
        let remote_ingest = Arc::new(
            RemotePasteIngest::new(paste_dao.clone(), peers_dao, &AppConfig::default())
                .with_guard(guard)
                .with_pasteboard(clipboard.clone()),
        );

        // Pre-seed:
        // - An existing LOADED row + outbox row that L0 tombstone (seq=2) must atomically wipe
        // - An existing LOADING row for L2 pending fallback (seq=5)
        // - An existing legacy:* LOADED LAN row for L3 24h hash dedup & UUID backfill (seq=6)
        let now = 1_700_000_000_000i64;
        let to_tombstone = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "kill me".into(),
            None,
        ));
        let killed_id = paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "app-remote".into(),
                    remote: true,
                    paste_type: PasteType::TEXT.code,
                    hash: to_tombstone.hash().to_owned(),
                    size: to_tombstone.size(),
                    paste_appear_item: Some(to_tombstone),
                    paste_uuid: "uuid-l0-kill".into(),
                    create_time: now,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        store
            .outbox()
            .enqueue(&CloudOutboxEnqueue {
                account_id: "acc-1",
                paste_uuid: "uuid-l0-kill",
                local_paste_id: Some(killed_id),
                operation: CloudOutboxOperation::Upsert,
                target_scope: CloudTargetScope::All,
                next_attempt_at: now,
                now,
                replace_target_scope: false,
            })
            .unwrap();

        let loading_item = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "in flight".into(),
            None,
        ));
        let loading_id = paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "app-remote".into(),
                    remote: true,
                    paste_type: PasteType::TEXT.code,
                    hash: loading_item.hash().to_owned(),
                    size: loading_item.size(),
                    paste_appear_item: Some(loading_item),
                    paste_uuid: "uuid-l2-loading".into(),
                    create_time: now,
                    ..PasteData::default()
                },
                Some(paste_state::LOADING),
            )
            .unwrap();

        let legacy_item = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "legacy lan msg".into(),
            None,
        ));
        let legacy_id = paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "app-remote".into(),
                    remote: true,
                    paste_type: PasteType::TEXT.code,
                    hash: legacy_item.hash().to_owned(),
                    size: legacy_item.size(),
                    paste_appear_item: Some(legacy_item),
                    paste_uuid: "legacy:deadbeef".into(),
                    create_time: now - 10_000,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();

        let pages = vec![
            // Pass 1: empty bootstrap (sets lastSyncAt > 0 at lastSeq = 0).
            CloudItemPage {
                items: Vec::new(),
                next_after: 0,
                has_more: false,
            },
            // Pass 2: live single item (seq=1) after empty bootstrap MUST write to clipboard!
            CloudItemPage {
                items: vec![encrypt_text_item(
                    &key,
                    1,
                    "app-remote",
                    "uuid-live-1",
                    "uuid-live-1",
                    "hello live",
                    CloudTargetScope::All,
                )],
                next_after: 1,
                has_more: false,
            },
            // Pass 3: full L0/L1/L1.5/L2/L3 pipeline check.
            CloudItemPage {
                items: vec![
                    // L0 tombstone
                    CloudItem {
                        item_id: "uuid-l0-kill".into(),
                        seq: 2,
                        kind: CloudItemKind::Text,
                        origin_device_id: "dev-remote".into(),
                        origin_app_instance_id: Some("app-remote".into()),
                        key_id: "k1".into(),
                        cipher_size: 0,
                        inline_cipher: None,
                        blob_count: 0,
                        created_at: 1_700_000_000,
                        deleted: true,
                    },
                    // L1 own-device echo
                    encrypt_text_item(
                        &key,
                        3,
                        "app-self",
                        "uuid-echo",
                        "uuid-echo",
                        "my echo",
                        CloudTargetScope::All,
                    ),
                    // L1.5 excluded by targetScope (ExcludePlatforms macos)
                    encrypt_text_item(
                        &key,
                        4,
                        "app-remote",
                        "uuid-excluded-apple",
                        "uuid-excluded-apple",
                        "apple excluded",
                        CloudTargetScope::exclude_platforms(["macos"]),
                    ),
                    // L2 matching LOADING row -> persists CloudPendingFallbackEntity
                    encrypt_text_item(
                        &key,
                        5,
                        "app-remote",
                        "uuid-l2-loading",
                        "uuid-l2-loading",
                        "in flight",
                        CloudTargetScope::All,
                    ),
                    // L3 legacy LAN 24h hash match -> backfills canonical pasteUuid, no duplicate
                    encrypt_text_item(
                        &key,
                        6,
                        "app-remote",
                        "uuid-l3-canonical",
                        "uuid-l3-canonical",
                        "legacy lan msg",
                        CloudTargetScope::All,
                    ),
                    // L1.5 mismatched payload.pasteUuid != item.itemId -> rejected
                    encrypt_text_item(
                        &key,
                        7,
                        "app-remote",
                        "uuid-item-id",
                        "uuid-spoofed-payload",
                        "spoofed",
                        CloudTargetScope::All,
                    ),
                ],
                next_after: 7,
                has_more: false,
            },
        ];

        let api = ScriptedListApi::new(pages);
        let key_mgr = Arc::new(CloudContentKeyManager::new(
            api.clone(),
            session.content_key_store().clone(),
            Some(store.clone()),
        ));
        let link = CloudLink::new(session.clone(), api.clone(), CloudLinkConfig::default());
        let listener = CloudListener::with_clock(
            app_info,
            Platform {
                name: Platform::MACOS.into(),
                arch: "arm64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            session,
            api,
            link,
            key_mgr,
            store.clone(),
            paste_dao.clone(),
            remote_ingest,
            Some(provisional),
            None,
            CloudListenerConfig::default(),
            Arc::new(move || now),
        );

        // Pass 1: empty bootstrap
        assert_eq!(listener.catch_up_once("acc-1", false).await, 0);
        let state_after_boot = store.sync_state().get("acc-1").unwrap().unwrap();
        assert_eq!(state_after_boot.last_seq, 0);
        assert!(state_after_boot.last_sync_at > 0);

        // Pass 2: live push after empty bootstrap ingests & writes to clipboard
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        assert!(
            paste_dao
                .get_loaded_paste_data_by_uuid("uuid-live-1")
                .unwrap()
                .is_some()
        );
        assert_eq!(clipboard.0.lock().unwrap().len(), 1);

        // Pass 3: L0..L3 checks
        assert_eq!(listener.catch_up_once("acc-1", false).await, 6);
        assert_eq!(
            store.sync_state().get("acc-1").unwrap().unwrap().last_seq,
            7
        );

        // L0: tombstone persisted, local row soft-deleted, outbox cleared
        assert!(store.tombstones().exists("acc-1", "uuid-l0-kill").unwrap());
        assert!(
            paste_dao
                .get_no_delete_paste_data(killed_id)
                .unwrap()
                .is_none()
        );
        assert!(store.outbox().list_by_account("acc-1").unwrap().is_empty());

        // L1 & L1.5: echo, scope-excluded, and UUID-mismatched items were NOT stored
        assert!(
            paste_dao
                .get_no_delete_paste_data_by_uuid("uuid-echo")
                .unwrap()
                .is_none()
        );
        assert!(
            paste_dao
                .get_no_delete_paste_data_by_uuid("uuid-excluded-apple")
                .unwrap()
                .is_none()
        );
        assert!(
            paste_dao
                .get_no_delete_paste_data_by_uuid("uuid-item-id")
                .unwrap()
                .is_none()
        );

        // L2: LOADING row stayed LOADING and attached a CloudPendingFallbackEntity
        let fb = store
            .pending_fallbacks()
            .get("acc-1", "uuid-l2-loading")
            .unwrap()
            .expect("pending fallback must be recorded for LOADING row");
        assert_eq!(fb.local_paste_id, Some(loading_id));

        // L3: legacy LAN row backfilled canonical pasteUuid with zero duplicate rows
        let backfilled = paste_dao
            .get_no_delete_paste_data(legacy_id)
            .unwrap()
            .expect("legacy row preserved");
        assert_eq!(backfilled.paste_uuid, "uuid-l3-canonical");
        assert_eq!(
            paste_dao
                .get_paste_data_list(20)
                .unwrap()
                .iter()
                .filter(|p| p.paste_uuid == "uuid-l3-canonical")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn tombstone_or_pending_fallback_write_failure_stops_batch_without_advancing_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let store = Arc::new(SqlCloudSyncStore::new(db.clone()));
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = create_app_info("app-self".into());
        let paste_dao = Arc::new(SqlPasteDao::new(app_info.clone(), db.clone(), paths));
        let peers_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db.clone()));
        let session = CloudSession::new(
            app_info.clone(),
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

        let provisional = Arc::new(InMemoryProvisionalCloudDeleteStore::default());
        let guard = CloudRemoteIngestGuard::new(
            session.clone(),
            paste_dao.clone(),
            store.clone(),
            Some(provisional.clone()),
        );
        let remote_ingest = Arc::new(
            RemotePasteIngest::minimal(paste_dao.clone(), peers_dao, 2 * 1024 * 1024)
                .with_guard(guard),
        );
        let key = CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [5u8; 32], 10);

        // Inject a deterministic SQLite write failure on CloudTombstoneEntity for seq=1.
        db.write_connection()
            .execute_batch(
                "CREATE TRIGGER fail_tombstone_once
                 BEFORE INSERT ON CloudTombstoneEntity
                 WHEN NEW.pasteUuid = 'uuid-fail-tomb'
                 BEGIN
                     SELECT RAISE(ABORT, 'injected tombstone write failure');
                 END;",
            )
            .unwrap();

        let tomb_and_next = CloudItemPage {
            items: vec![
                CloudItem {
                    item_id: "uuid-fail-tomb".into(),
                    seq: 1,
                    kind: CloudItemKind::Text,
                    origin_device_id: "dev-remote".into(),
                    origin_app_instance_id: Some("app-remote".into()),
                    key_id: "k1".into(),
                    cipher_size: 0,
                    inline_cipher: None,
                    blob_count: 0,
                    created_at: 1_700_000_000,
                    deleted: true,
                },
                encrypt_text_item(
                    &key,
                    2,
                    "app-remote",
                    "uuid-after-tomb",
                    "uuid-after-tomb",
                    "must not skip seq 1",
                    CloudTargetScope::All,
                ),
            ],
            next_after: 2,
            has_more: false,
        };
        let fallback_and_next = CloudItemPage {
            items: vec![
                // Non-inline blob-backed item (appear_item=None) triggers pending fallback write.
                {
                    let payload = CloudItemPayloadV1 {
                        schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
                        paste_uuid: "uuid-fail-fb".into(),
                        paste_type: PasteType::FILE.code,
                        source: None,
                        size: 100,
                        hash: "fb-hash".into(),
                        origin_create_time: 1_700_000_000_000,
                        target_scope: Some(CloudTargetScope::All),
                        appear_item: None,
                        collection: PasteCollection::default(),
                        thumbnail_base64: None,
                        blobs: Vec::new(),
                        content_revision: None,
                    };
                    let cipher = encrypt_payload_v1(
                        key.key_bytes(),
                        "acc-1",
                        &payload,
                        "uuid-fail-fb",
                        false,
                    )
                    .unwrap();
                    CloudItem {
                        item_id: "uuid-fail-fb".into(),
                        seq: 3,
                        kind: CloudItemKind::File,
                        origin_device_id: "dev-remote".into(),
                        origin_app_instance_id: Some("app-remote".into()),
                        key_id: key.key_id.clone(),
                        cipher_size: cipher.len() as i64,
                        inline_cipher: Some(base64_encode(&cipher)),
                        blob_count: 0,
                        created_at: 1_700_000_000,
                        deleted: false,
                    }
                },
                encrypt_text_item(
                    &key,
                    4,
                    "app-remote",
                    "uuid-after-fb",
                    "uuid-after-fb",
                    "must not skip seq 3",
                    CloudTargetScope::All,
                ),
            ],
            next_after: 4,
            has_more: false,
        };

        let api = ScriptedListApi::new(vec![
            tomb_and_next.clone(),
            tomb_and_next,
            fallback_and_next.clone(),
            fallback_and_next,
        ]);
        let key_mgr = Arc::new(CloudContentKeyManager::new(
            api.clone(),
            session.content_key_store().clone(),
            Some(store.clone()),
        ));
        let link = CloudLink::new(session.clone(), api.clone(), CloudLinkConfig::default());
        let listener = CloudListener::with_clock(
            app_info,
            Platform {
                name: Platform::MACOS.into(),
                arch: "arm64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            session,
            api,
            link,
            key_mgr,
            store.clone(),
            paste_dao.clone(),
            remote_ingest,
            Some(provisional),
            None,
            CloudListenerConfig::default(),
            Arc::new(|| 1_700_000_000_000),
        );

        // 1. Tombstone write fails at seq=1 -> batch aborts, seq=2 is NOT applied, lastSeq stays 0.
        let outcome = listener.catch_up_pass("acc-1", false).await;
        assert!(matches!(
            outcome,
            CatchUpOutcome::RetryableFailure {
                examined: 0,
                advanced: false,
                ..
            }
        ));
        assert_eq!(
            store
                .sync_state()
                .get("acc-1")
                .unwrap()
                .map_or(0, |s| s.last_seq),
            0
        );
        assert!(
            paste_dao
                .get_no_delete_paste_data_by_uuid("uuid-after-tomb")
                .unwrap()
                .is_none()
        );

        // Removing the failure allows seq=1 and seq=2 to commit cleanly on retry.
        db.write_connection()
            .execute_batch("DROP TRIGGER fail_tombstone_once;")
            .unwrap();
        assert_eq!(listener.catch_up_once("acc-1", false).await, 2);
        assert!(
            store
                .tombstones()
                .exists("acc-1", "uuid-fail-tomb")
                .unwrap()
        );
        assert!(
            paste_dao
                .get_loaded_paste_data_by_uuid("uuid-after-tomb")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store.sync_state().get("acc-1").unwrap().unwrap().last_seq,
            2
        );

        // 2. Pending fallback write fails at seq=3 -> batch aborts, seq=4 is NOT applied, lastSeq stays 2.
        db.write_connection()
            .execute_batch(
                "CREATE TRIGGER fail_fallback_once
                 BEFORE INSERT ON CloudPendingFallbackEntity
                 WHEN NEW.pasteUuid = 'uuid-fail-fb'
                 BEGIN
                     SELECT RAISE(ABORT, 'injected fallback write failure');
                 END;",
            )
            .unwrap();
        let outcome = listener.catch_up_pass("acc-1", false).await;
        assert!(matches!(
            outcome,
            CatchUpOutcome::RetryableFailure {
                examined: 0,
                advanced: false,
                ..
            }
        ));
        assert_eq!(
            store.sync_state().get("acc-1").unwrap().unwrap().last_seq,
            2
        );
        assert!(
            paste_dao
                .get_no_delete_paste_data_by_uuid("uuid-after-fb")
                .unwrap()
                .is_none()
        );

        db.write_connection()
            .execute_batch("DROP TRIGGER fail_fallback_once;")
            .unwrap();
        assert_eq!(listener.catch_up_once("acc-1", false).await, 2);
        assert!(
            store
                .pending_fallbacks()
                .get("acc-1", "uuid-fail-fb")
                .unwrap()
                .is_some()
        );
        assert!(
            paste_dao
                .get_loaded_paste_data_by_uuid("uuid-after-fb")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store.sync_state().get("acc-1").unwrap().unwrap().last_seq,
            4
        );
    }

    #[tokio::test]
    async fn cloud_listener_accepts_newer_edited_revision_and_rejects_stale_revision() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let store = Arc::new(SqlCloudSyncStore::new(db.clone()));
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = create_app_info("app-self".into());
        let paste_dao = Arc::new(SqlPasteDao::new(app_info.clone(), db.clone(), paths));
        let peers_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db));
        let session = CloudSession::new(
            app_info.clone(),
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
        let clipboard = Arc::new(RecordingClipboard(Mutex::new(Vec::new())));
        let guard =
            CloudRemoteIngestGuard::new(session.clone(), paste_dao.clone(), store.clone(), None);
        let remote_ingest = Arc::new(
            RemotePasteIngest::minimal(paste_dao.clone(), peers_dao, 2 * 1024 * 1024)
                .with_pasteboard(clipboard.clone())
                .with_guard(guard),
        );
        let key = CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [5u8; 32], 10);

        let encrypt_rev = |seq: i64, text: &str, rev: u64| {
            let mut item =
                PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None));
            item.set_content_revision(rev);
            let payload = CloudItemPayloadV1 {
                schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
                paste_uuid: "uuid-edit-sync".into(),
                paste_type: PasteType::TEXT.code,
                source: Some("Notes".into()),
                size: item.size(),
                hash: item.hash().to_owned(),
                origin_create_time: 1_700_000_000_000,
                target_scope: Some(CloudTargetScope::All),
                appear_item: Some(item),
                collection: PasteCollection::default(),
                thumbnail_base64: None,
                blobs: Vec::new(),
                content_revision: None,
            };
            let cipher =
                encrypt_payload_v1(key.key_bytes(), "acc-1", &payload, "uuid-edit-sync", false)
                    .unwrap();
            CloudItem {
                item_id: "uuid-edit-sync".into(),
                seq,
                kind: CloudItemKind::Text,
                origin_device_id: "dev-remote".into(),
                origin_app_instance_id: Some("app-remote".into()),
                key_id: key.key_id.clone(),
                cipher_size: cipher.len() as i64,
                inline_cipher: Some(base64_encode(&cipher)),
                blob_count: 0,
                created_at: 1_700_000_000,
                deleted: false,
            }
        };

        let pages = vec![
            CloudItemPage {
                items: Vec::new(),
                next_after: 0,
                has_more: false,
            },
            CloudItemPage {
                items: vec![encrypt_rev(1, "original v1", 0)],
                next_after: 1,
                has_more: false,
            },
            CloudItemPage {
                items: vec![encrypt_rev(2, "edited v2", 1)],
                next_after: 2,
                has_more: false,
            },
            CloudItemPage {
                items: vec![encrypt_rev(3, "stale v1 retry", 0)],
                next_after: 3,
                has_more: false,
            },
        ];

        let api = ScriptedListApi::new(pages);
        let key_mgr = Arc::new(CloudContentKeyManager::new(
            api.clone(),
            session.content_key_store().clone(),
            Some(store.clone()),
        ));
        let link = CloudLink::new(session.clone(), api.clone(), CloudLinkConfig::default());
        let listener = CloudListener::with_clock(
            app_info,
            Platform {
                name: Platform::MACOS.into(),
                arch: "arm64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            session,
            api,
            link,
            key_mgr,
            store.clone(),
            paste_dao.clone(),
            remote_ingest,
            None,
            None,
            CloudListenerConfig::default(),
            Arc::new(|| 1_700_000_000_000),
        );

        assert_eq!(listener.catch_up_once("acc-1", false).await, 0);
        // 1. Initial v1 delivered.
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        let row_v1 = paste_dao
            .get_loaded_paste_data_by_uuid("uuid-edit-sync")
            .unwrap()
            .unwrap();
        assert_eq!(row_v1.content_revision(), 0);
        assert_eq!(clipboard.0.lock().unwrap().len(), 1);

        // 2. Edited v2 (rev=1) updates v1 in place and writes updated text to clipboard, retaining
        //    both canonical pasteUuid and row id.
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        let row_v2 = paste_dao
            .get_loaded_paste_data_by_uuid("uuid-edit-sync")
            .unwrap()
            .unwrap();
        assert_eq!(row_v2.id, row_v1.id);
        assert_eq!(row_v2.content_revision(), 1);
        assert!(matches!(
            row_v2.paste_appear_item.as_ref(),
            Some(PasteItem::Text(t)) if t.text == "edited v2"
        ));
        assert_eq!(clipboard.0.lock().unwrap().len(), 2);

        // 3. Stale v1 (rev=0) arriving later MUST NOT overwrite v2 or write to clipboard.
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        let still_v2 = paste_dao
            .get_loaded_paste_data_by_uuid("uuid-edit-sync")
            .unwrap()
            .unwrap();
        assert_eq!(still_v2.id, row_v2.id);
        assert_eq!(still_v2.content_revision(), 1);
        assert!(matches!(
            still_v2.paste_appear_item.as_ref(),
            Some(PasteItem::Text(t)) if t.text == "edited v2"
        ));
        assert_eq!(clipboard.0.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn x0_x2_y1_out_of_order_advances_revision_without_clipboard_rewrite_and_blocks_stale_y1()
    {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let store = Arc::new(SqlCloudSyncStore::new(db.clone()));
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = create_app_info("app-self".into());
        let paste_dao = Arc::new(SqlPasteDao::new(app_info.clone(), db.clone(), paths));
        let peers_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db));
        peers_dao
            .insert_or_update_sync_info(
                &crosspaste_core::dto::sync::SyncInfo {
                    app_info: create_app_info("app-remote".into()),
                    endpoint_info: crosspaste_core::dto::sync::EndpointInfo {
                        device_id: "dev-remote".into(),
                        device_name: "Remote".into(),
                        platform: Platform {
                            name: Platform::MACOS.into(),
                            arch: "arm64".into(),
                            bit_mode: 64,
                            version: "15.0".into(),
                        },
                        host_info_list: Vec::new(),
                        port: 9000,
                    },
                },
                None,
            )
            .unwrap();
        let session = CloudSession::new(
            app_info.clone(),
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
        let clipboard = Arc::new(RecordingClipboard(Mutex::new(Vec::new())));
        let guard =
            CloudRemoteIngestGuard::new(session.clone(), paste_dao.clone(), store.clone(), None);
        let remote_ingest = Arc::new(
            RemotePasteIngest::minimal(paste_dao.clone(), peers_dao, 2 * 1024 * 1024)
                .with_pasteboard(clipboard.clone())
                .with_guard(guard),
        );
        let key = CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [5u8; 32], 10);

        let encrypt_rev = |seq: i64, text: &str, rev: u64| {
            let mut item =
                PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None));
            item.set_content_revision(rev);
            let payload = CloudItemPayloadV1 {
                schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
                paste_uuid: "uuid-revert-race".into(),
                paste_type: PasteType::TEXT.code,
                source: Some("Notes".into()),
                size: item.size(),
                hash: item.hash().to_owned(),
                origin_create_time: 1_700_000_000_000,
                target_scope: Some(CloudTargetScope::All),
                appear_item: Some(item),
                collection: PasteCollection::default(),
                thumbnail_base64: None,
                blobs: Vec::new(),
                content_revision: None,
            };
            let cipher = encrypt_payload_v1(
                key.key_bytes(),
                "acc-1",
                &payload,
                "uuid-revert-race",
                false,
            )
            .unwrap();
            CloudItem {
                item_id: "uuid-revert-race".into(),
                seq,
                kind: CloudItemKind::Text,
                origin_device_id: "dev-remote".into(),
                origin_app_instance_id: Some("app-remote".into()),
                key_id: key.key_id.clone(),
                cipher_size: cipher.len() as i64,
                inline_cipher: Some(base64_encode(&cipher)),
                blob_count: 0,
                created_at: 1_700_000_000,
                deleted: false,
            }
        };

        let pages = vec![
            CloudItemPage {
                items: Vec::new(),
                next_after: 0,
                has_more: false,
            },
            // X0 arrives first.
            CloudItemPage {
                items: vec![encrypt_rev(1, "X", 0)],
                next_after: 1,
                has_more: false,
            },
            // Sender edits X0 -> Y1 -> X2; X2 arrives via Cloud before delayed Y1 arrives via LAN.
            CloudItemPage {
                items: vec![encrypt_rev(2, "X", 2)],
                next_after: 2,
                has_more: false,
            },
        ];

        let api = ScriptedListApi::new(pages);
        let key_mgr = Arc::new(CloudContentKeyManager::new(
            api.clone(),
            session.content_key_store().clone(),
            Some(store.clone()),
        ));
        let link = CloudLink::new(session.clone(), api.clone(), CloudLinkConfig::default());
        let listener = CloudListener::with_clock(
            app_info,
            Platform {
                name: Platform::MACOS.into(),
                arch: "arm64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            session,
            api,
            link,
            key_mgr,
            store,
            paste_dao.clone(),
            remote_ingest.clone(),
            None,
            None,
            CloudListenerConfig::default(),
            Arc::new(|| 1_700_000_000_000),
        );

        assert_eq!(listener.catch_up_once("acc-1", false).await, 0);
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        let row_x0 = paste_dao
            .get_loaded_paste_data_by_uuid("uuid-revert-race")
            .unwrap()
            .unwrap();
        assert_eq!(row_x0.content_revision(), 0);
        assert_eq!(clipboard.0.lock().unwrap().len(), 1);

        // X2 advances stored contentRevision 0 -> 2 in place WITHOUT rewriting the clipboard!
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        let row_x2 = paste_dao
            .get_loaded_paste_data_by_uuid("uuid-revert-race")
            .unwrap()
            .unwrap();
        assert_eq!(row_x2.id, row_x0.id);
        assert_eq!(row_x2.content_revision(), 2);
        assert_eq!(
            clipboard.0.lock().unwrap().len(),
            1,
            "same-content revision advance must not rewrite OS clipboard"
        );

        // Delayed Y1 arrives over LAN -> must be suppressed because stored revision is already 2!
        let mut y1_item =
            PasteItem::Text(create::text(vec!["text/plain".into()], "Y".into(), None));
        y1_item.set_content_revision(1);
        let y1_paste = PasteData {
            id: 55,
            app_instance_id: "app-remote".into(),
            remote: true,
            paste_type: PasteType::TEXT.code,
            source: Some("Notes".into()),
            size: y1_item.size(),
            hash: y1_item.hash().to_owned(),
            paste_appear_item: Some(y1_item),
            paste_state: paste_state::LOADED,
            paste_uuid: "uuid-revert-race".into(),
            ..PasteData::default()
        };
        let lan_res = remote_ingest
            .ingest_live_non_file(
                y1_paste,
                RemoteOrigin::lan("app-remote", None),
                Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(lan_res, None, "delayed Y1 must be suppressed after X2");

        let final_row = paste_dao
            .get_loaded_paste_data_by_uuid("uuid-revert-race")
            .unwrap()
            .unwrap();
        assert_eq!(final_row.id, row_x0.id);
        assert_eq!(final_row.content_revision(), 2);
        assert!(matches!(
            final_row.paste_appear_item.as_ref(),
            Some(PasteItem::Text(t)) if t.text == "X"
        ));
        assert_eq!(clipboard.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn forked_remote_edit_retains_revision_watermark_blocks_delayed_y1_and_allows_x3() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let store = Arc::new(SqlCloudSyncStore::new(db.clone()));
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = create_app_info("app-self".into());
        let paste_dao = Arc::new(SqlPasteDao::new(app_info.clone(), db.clone(), paths));
        let peers_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db));
        peers_dao
            .insert_or_update_sync_info(
                &crosspaste_core::dto::sync::SyncInfo {
                    app_info: create_app_info("app-remote".into()),
                    endpoint_info: crosspaste_core::dto::sync::EndpointInfo {
                        device_id: "dev-remote".into(),
                        device_name: "Remote".into(),
                        platform: Platform {
                            name: Platform::MACOS.into(),
                            arch: "arm64".into(),
                            bit_mode: 64,
                            version: "15.0".into(),
                        },
                        host_info_list: Vec::new(),
                        port: 9000,
                    },
                },
                None,
            )
            .unwrap();
        let session = CloudSession::new(
            app_info.clone(),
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
        let clipboard = Arc::new(RecordingClipboard(Mutex::new(Vec::new())));
        let guard =
            CloudRemoteIngestGuard::new(session.clone(), paste_dao.clone(), store.clone(), None);
        let mut cfg = crate::config::AppConfig::default();
        cfg.sync.enable_auto_pull_write_clipboard = true;
        let remote_ingest = Arc::new(
            RemotePasteIngest::new(paste_dao.clone(), peers_dao, &cfg)
                .with_pasteboard(clipboard.clone())
                .with_guard(guard),
        );
        let key = CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [5u8; 32], 10);

        // 1. Receiver gets X2 (rev=2) via LAN while offline from Cloud.
        let mut x2_item =
            PasteItem::Text(create::text(vec!["text/plain".into()], "X2".into(), None));
        x2_item.set_content_revision(2);
        let x2_paste = PasteData {
            id: 20,
            app_instance_id: "app-remote".into(),
            remote: true,
            paste_type: PasteType::TEXT.code,
            source: Some("Notes".into()),
            size: x2_item.size(),
            hash: x2_item.hash().to_owned(),
            paste_appear_item: Some(x2_item),
            paste_state: paste_state::LOADED,
            paste_uuid: "uuid-fork-wm".into(),
            ..PasteData::default()
        };
        let x2_id = remote_ingest
            .ingest_live_non_file(
                x2_paste,
                RemoteOrigin::lan("app-remote", None),
                Default::default(),
            )
            .await
            .unwrap()
            .expect("X2 must be ingested");
        assert_eq!(clipboard.0.lock().unwrap().len(), 1);

        // 2. Receiver edits X2 locally -> forks pasteUuid & records maxRevision=2 watermark.
        let snap = paste_dao
            .get_no_delete_paste_snapshot(x2_id)
            .unwrap()
            .unwrap();
        let edited_item = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "receiver local edit of X2".into(),
            None,
        ));
        assert!(
            paste_dao
                .update_paste_content_raw_json(
                    &snap,
                    &edited_item,
                    "[]",
                    "receiver local edit of X2",
                    edited_item.size() - snap.paste.size,
                    &snap.paste.hash,
                )
                .unwrap()
        );
        assert_eq!(
            paste_dao
                .get_forked_remote_max_revision("app-remote", "uuid-fork-wm")
                .unwrap(),
            Some(2)
        );

        let encrypt_rev = |seq: i64, text: &str, rev: u64| {
            let mut item =
                PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None));
            item.set_content_revision(rev);
            let payload = CloudItemPayloadV1 {
                schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
                paste_uuid: "uuid-fork-wm".into(),
                paste_type: PasteType::TEXT.code,
                source: Some("Notes".into()),
                size: item.size(),
                hash: item.hash().to_owned(),
                origin_create_time: 1_700_000_000_000,
                target_scope: Some(CloudTargetScope::All),
                appear_item: Some(item),
                collection: PasteCollection::default(),
                thumbnail_base64: None,
                blobs: Vec::new(),
                content_revision: None,
            };
            let cipher =
                encrypt_payload_v1(key.key_bytes(), "acc-1", &payload, "uuid-fork-wm", false)
                    .unwrap();
            CloudItem {
                item_id: "uuid-fork-wm".into(),
                seq,
                kind: CloudItemKind::Text,
                origin_device_id: "dev-remote".into(),
                origin_app_instance_id: Some("app-remote".into()),
                key_id: key.key_id.clone(),
                cipher_size: cipher.len() as i64,
                inline_cipher: Some(base64_encode(&cipher)),
                blob_count: 0,
                created_at: 1_700_000_000,
                deleted: false,
            }
        };

        let pages = vec![
            // Pass 1: Cloud comes back online and catches up delayed Y1 (rev=1 < watermark 2).
            CloudItemPage {
                items: vec![encrypt_rev(1, "Y1 stale", 1)],
                next_after: 1,
                has_more: false,
            },
            // Pass 2: Sender later edits to X3 (rev=3 > watermark 2) and sends over Cloud.
            CloudItemPage {
                items: vec![encrypt_rev(2, "X3 newer", 3)],
                next_after: 2,
                has_more: false,
            },
        ];

        let api = ScriptedListApi::new(pages);
        let key_mgr = Arc::new(CloudContentKeyManager::new(
            api.clone(),
            session.content_key_store().clone(),
            Some(store.clone()),
        ));
        let link = CloudLink::new(session.clone(), api.clone(), CloudLinkConfig::default());
        let listener = CloudListener::with_clock(
            app_info,
            Platform {
                name: Platform::MACOS.into(),
                arch: "arm64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            session,
            api,
            link,
            key_mgr,
            store,
            paste_dao.clone(),
            remote_ingest,
            None,
            None,
            CloudListenerConfig::default(),
            Arc::new(|| 1_700_000_000_000),
        );

        // 3. Delayed Y1 (rev=1) MUST be suppressed: neither inserted into history nor written to
        //    clipboard (even with enable_auto_pull_write_clipboard=true).
        assert_eq!(listener.catch_up_once("acc-1", false).await, 1);
        assert!(
            paste_dao
                .get_no_delete_paste_data_by_uuid("uuid-fork-wm")
                .unwrap()
                .is_none(),
            "delayed Y1 (rev=1) must not resurrect after local edit of X2 (rev=2)"
        );
        assert_eq!(
            clipboard.0.lock().unwrap().len(),
            1,
            "suppressed Y1 must not overwrite clipboard"
        );

        // 4. Valid newer X3 (rev=3) MUST be accepted cleanly with canonical pasteUuid while
        //    preserving the receiver's independent locally edited copy!
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        let x3_row = paste_dao
            .get_loaded_paste_data_by_uuid("uuid-fork-wm")
            .unwrap()
            .expect("newer X3 (rev=3) must be accepted");
        assert_ne!(x3_row.id, x2_id);
        assert_eq!(x3_row.content_revision(), 3);
        assert!(matches!(
            x3_row.paste_appear_item.as_ref(),
            Some(PasteItem::Text(t)) if t.text == "X3 newer"
        ));
        let preserved_fork = paste_dao.get_loaded_paste_data(x2_id).unwrap().unwrap();
        assert!(matches!(
            preserved_fork.paste_appear_item.as_ref(),
            Some(PasteItem::Text(t)) if t.text == "receiver local edit of X2"
        ));
        assert_eq!(clipboard.0.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn suppressed_revision_advanced_inline_update_does_not_advance_clipboard_seq() {
        let dir = tempfile::tempdir().unwrap();
        let path_provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let db = Arc::new(Database::open_in_memory().unwrap());
        let store = Arc::new(SqlCloudSyncStore::new(db.clone()));
        let app_info = create_app_info("app-local".into());
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            db.clone(),
            path_provider.clone(),
        ));
        let peers_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db));
        peers_dao
            .insert_or_update_sync_info(
                &crosspaste_core::dto::sync::SyncInfo {
                    app_info: create_app_info("app-remote".into()),
                    endpoint_info: crosspaste_core::dto::sync::EndpointInfo {
                        device_id: "dev-remote".into(),
                        device_name: "Remote".into(),
                        platform: Platform {
                            name: Platform::MACOS.into(),
                            arch: "arm64".into(),
                            bit_mode: 64,
                            version: "15.0".into(),
                        },
                        host_info_list: Vec::new(),
                        port: 9000,
                    },
                },
                None,
            )
            .unwrap();
        let session = CloudSession::new(
            app_info.clone(),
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
        let clipboard = Arc::new(RecordingClipboard(Mutex::new(Vec::new())));
        let guard =
            CloudRemoteIngestGuard::new(session.clone(), paste_dao.clone(), store.clone(), None);
        let mut cfg = crate::config::AppConfig::default();
        cfg.sync.enable_auto_pull_write_clipboard = true;
        let config_manager = Arc::new(crate::config::ConfigManager::for_user_dir(
            dir.path(),
            cfg.clone(),
        ));
        let remote_ingest = Arc::new(
            RemotePasteIngest::new(paste_dao.clone(), peers_dao, &cfg)
                .with_pasteboard(clipboard.clone())
                .with_guard(guard.clone()),
        );
        let key = CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [5u8; 32], 10);

        // Seed an already-LOADED paste with rev=1 ("same body").
        let mut initial_item = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "same body".into(),
            None,
        ));
        initial_item.set_content_revision(1);
        paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "app-remote".into(),
                    remote: true,
                    paste_type: PasteType::TEXT.code,
                    source: Some("Notes".into()),
                    size: initial_item.size(),
                    hash: initial_item.hash().to_owned(),
                    paste_appear_item: Some(initial_item),
                    paste_state: paste_state::LOADED,
                    paste_uuid: "uuid-same-body".into(),
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();

        let make_inline = |seq: i64, uuid: &str, text: &str, rev: u64| {
            let mut item =
                PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None));
            item.set_content_revision(rev);
            let payload = CloudItemPayloadV1 {
                schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
                paste_uuid: uuid.into(),
                paste_type: PasteType::TEXT.code,
                source: Some("Notes".into()),
                size: item.size(),
                hash: item.hash().to_owned(),
                origin_create_time: 1_700_000_000_000,
                target_scope: Some(CloudTargetScope::All),
                appear_item: Some(item),
                collection: PasteCollection::default(),
                thumbnail_base64: None,
                blobs: Vec::new(),
                content_revision: None,
            };
            let cipher =
                encrypt_payload_v1(key.key_bytes(), "acc-1", &payload, uuid, false).unwrap();
            CloudItem {
                item_id: uuid.into(),
                seq,
                kind: CloudItemKind::Text,
                origin_device_id: "dev-remote".into(),
                origin_app_instance_id: Some("app-remote".into()),
                key_id: key.key_id.clone(),
                cipher_size: cipher.len() as i64,
                inline_cipher: Some(base64_encode(&cipher)),
                blob_count: 0,
                created_at: 1_700_000_000,
                deleted: false,
            }
        };

        let pages = vec![
            // Pass 1: seq=11 has identical content ("same body") with rev=2 -> RevisionAdvanced
            // (Suppressed, does NOT write clipboard). MUST NOT raise clipboard seq past 10!
            CloudItemPage {
                items: vec![make_inline(11, "uuid-same-body", "same body", 2)],
                next_after: 11,
                has_more: false,
            },
            // Pass 2: seq=12 is a genuinely new text item -> Accepted & written to clipboard.
            // MUST raise clipboard seq to 12 so seq=10 is now superseded.
            CloudItemPage {
                items: vec![make_inline(12, "uuid-brand-new", "new content", 0)],
                next_after: 12,
                has_more: false,
            },
        ];

        let api = ScriptedListApi::new(pages);
        let key_mgr = Arc::new(CloudContentKeyManager::new(
            api.clone(),
            session.content_key_store().clone(),
            Some(store.clone()),
        ));
        let link = CloudLink::new(session.clone(), api.clone(), CloudLinkConfig::default());
        let blob_manager = crate::sync::cloud::blob_download::CloudBlobDownloadManager::new(
            config_manager.clone(),
            session.clone(),
            api.clone(),
            Arc::new(crate::account::HttpCloudBlobTransferClient::new(
                config_manager.clone(),
            )),
            key_mgr.clone(),
            store.clone(),
            paste_dao.clone(),
            remote_ingest.clone(),
            path_provider.clone(),
            Arc::new(crate::sync::cloud::state::CloudTransferStateTracker::new()),
            None,
            crate::sync::cloud::blob_download::CloudBlobDownloadConfig::default(),
        );
        guard.attach_blob_download_manager(blob_manager.clone());
        let listener = CloudListener::with_clock(
            app_info,
            Platform {
                name: Platform::MACOS.into(),
                arch: "arm64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            session,
            api,
            link,
            key_mgr,
            store,
            paste_dao.clone(),
            remote_ingest,
            None,
            None,
            CloudListenerConfig::default(),
            Arc::new(|| 1_700_000_000_000),
        );
        listener.attach_blob_support(blob_manager.clone(), path_provider, config_manager);
        // Simulate an in-flight file blob download at seq=10 already registered.
        blob_manager.record_clipboard_eligible_seq("acc-1", 10);

        // Pass 1: RevisionAdvanced inline update at seq=11 is suppressed (no clipboard write).
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        assert_eq!(
            paste_dao
                .get_loaded_paste_data_by_uuid("uuid-same-body")
                .unwrap()
                .unwrap()
                .content_revision(),
            2,
            "Pass 1 must actually decrypt and advance revision via RevisionAdvanced"
        );
        assert!(
            clipboard.0.lock().unwrap().is_empty(),
            "RevisionAdvanced update must not write to clipboard"
        );
        assert!(
            blob_manager.is_still_latest_for_clipboard("acc-1", 10),
            "suppressed RevisionAdvanced update at seq=11 must NOT supersede in-flight seq=10"
        );

        // Pass 2: Genuinely accepted inline item at seq=12 writes to clipboard and advances seq.
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        assert_eq!(clipboard.0.lock().unwrap().len(), 1);
        assert!(
            !blob_manager.is_still_latest_for_clipboard("acc-1", 10),
            "accepted clipboard write at seq=12 must supersede older in-flight seq=10"
        );
    }

    #[tokio::test]
    async fn cloud_listener_ingests_items_from_cloud_extension_and_honors_allow_receive() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let path_provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = create_app_info("app-self-desktop".into());
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            db.clone(),
            path_provider,
        ));
        let peers = Arc::new(SqlSyncRuntimeInfoDao::new(db.clone()));
        let store = Arc::new(SqlCloudSyncStore::new(db));
        let now = 1_760_000_000_000i64;

        // Register a pure-cloud Chrome extension (`platform: "extension"`) with NO LAN row in
        // SyncRuntimeInfoDao.
        store
            .account_devices()
            .upsert(&crosspaste_storage::cloud::CloudAccountDeviceRecord {
                account_id: "acc-1".into(),
                app_instance_id: "ext-cloud-1".into(),
                device_id: "dev-ext-cloud-1".into(),
                device_name: "Chrome on macOS".into(),
                platform: "extension".into(),
                last_seen_at: now,
                is_current: false,
                is_owner: false,
                allow_receive: true,
                updated_at: now,
            })
            .unwrap();
        assert!(peers.get_all_sync_runtime_infos().unwrap().is_empty());

        let session = CloudSession::new(
            app_info.clone(),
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
        let key = CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [5u8; 32], 10);
        assert!(session.content_key_store().save("acc-1", &key));

        let pages = vec![
            CloudItemPage {
                items: vec![encrypt_text_item(
                    &key,
                    1,
                    "ext-cloud-1",
                    "uuid-ext-1",
                    "uuid-ext-1",
                    "copied from chrome extension",
                    CloudTargetScope::All,
                )],
                next_after: 1,
                has_more: false,
            },
            CloudItemPage {
                items: vec![encrypt_text_item(
                    &key,
                    2,
                    "ext-cloud-1",
                    "uuid-ext-2",
                    "uuid-ext-2",
                    "blocked after allowReceive disabled",
                    CloudTargetScope::All,
                )],
                next_after: 2,
                has_more: false,
            },
        ];
        let api = ScriptedListApi::new(pages);
        let key_mgr = Arc::new(CloudContentKeyManager::new(
            api.clone(),
            session.content_key_store().clone(),
            Some(store.clone()),
        ));
        let link = CloudLink::new(session.clone(), api.clone(), CloudLinkConfig::default());
        let guard =
            CloudRemoteIngestGuard::new(session.clone(), paste_dao.clone(), store.clone(), None);
        let clipboard = Arc::new(RecordingClipboard(Mutex::new(Vec::new())));
        let mut cfg = crate::config::AppConfig::default();
        cfg.sync.enable_auto_pull_write_clipboard = true;
        let remote_ingest = Arc::new(
            RemotePasteIngest::new(paste_dao.clone(), peers, &cfg)
                .with_pasteboard(clipboard.clone())
                .with_guard(guard),
        );
        let listener = CloudListener::with_clock(
            app_info,
            Platform::named(Platform::MACOS),
            session,
            api,
            link,
            key_mgr,
            store.clone(),
            paste_dao.clone(),
            remote_ingest,
            None,
            None,
            CloudListenerConfig::default(),
            Arc::new(move || now),
        );

        // Pass 1: allowReceive = true -> accepted into desktop history and written to clipboard.
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        let ingested = paste_dao
            .get_loaded_paste_data_by_uuid("uuid-ext-1")
            .unwrap()
            .expect("cloud item from platform=extension must be ingested");
        assert_eq!(ingested.app_instance_id, "ext-cloud-1");
        assert!(ingested.remote);
        assert_eq!(clipboard.0.lock().unwrap().len(), 1);

        // Disable allowReceive on the pure-cloud extension device.
        store
            .account_devices()
            .update_allow_receive("acc-1", "ext-cloud-1", false, now + 1000)
            .unwrap();

        // Pass 2: allowReceive = false -> discarded cleanly without storing or writing clipboard.
        assert_eq!(listener.catch_up_once("acc-1", true).await, 1);
        assert!(
            paste_dao
                .get_loaded_paste_data_by_uuid("uuid-ext-2")
                .unwrap()
                .is_none()
        );
        assert_eq!(clipboard.0.lock().unwrap().len(), 1);
    }
}
