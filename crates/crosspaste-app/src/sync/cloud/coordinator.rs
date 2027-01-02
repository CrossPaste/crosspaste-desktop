//! Top-level runtime coordinator for CrossPaste Cloud clipboard sync.
//!
//! Coordinates:
//! 1. **Lifecycle** (`start` / `on_network_or_wake` / `stop`):
//!    - Keeps [`AccountDeviceRegistry`] running whenever an account is signed in (used by Devices
//!      UI and origin display names even without an active cloud plan).
//!    - Activates [`CloudLink`], [`CloudOutbox`], and [`CloudListener`] ONLY when signed in with an
//!      active cloud entitlement (`plan.has_cloud_entitlement()`) and `sync.enable_cloud_sync`.
//!    - Reconciles cold-start [`ProvisionalCloudDeleteStore`] entries once entitlement resolves.
//! 2. **Outbound routing, edit cancellation, and user-delete tombstones**
//!    ([`CloudSyncOutboundBridge`]).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::{PasteData, PasteItem, PasteType};
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::account::client::BoxFuture;
use crate::account::{
    AccountDeviceRegistry, CloudContentKeyManager, CloudLink, CloudResult, CloudSession,
    CloudSessionSnapshot, CloudSessionState, ProvisionalCloudDeleteStore,
};
use crate::concurrency::lock;
use crate::config::ConfigManager;
use crate::sync::cloud::blob_download::CloudBlobDownloadManager;
use crate::sync::cloud::bridge::{CloudEnqueueOutcome, CloudSyncOutboundBridge};
use crate::sync::cloud::listener::CloudListener;
use crate::sync::cloud::outbox::{CloudOutbox, fits_inline_cloud_cipher_limit};
use crate::sync::cloud::state::{CloudSyncNotice, CloudTransferStateTracker};
use crate::sync::peer_router::{
    CloudRouteDecision, CloudRoutingPolicy, CloudSkipReason, PeerRouter,
};
use crate::sync::target_planner::TargetSelection;

/// Top-level CrossPaste Cloud sync coordinator owned by `AppModule`.
pub struct CloudSyncCoordinator {
    app_info: AppInfo,
    config_manager: Arc<ConfigManager>,
    cloud_session: Arc<CloudSession>,
    account_device_registry: Arc<AccountDeviceRegistry>,
    cloud_link: Arc<CloudLink>,
    cloud_outbox: Arc<CloudOutbox>,
    cloud_listener: Arc<CloudListener>,
    blob_download_manager: Option<Arc<CloudBlobDownloadManager>>,
    transfer_state_tracker: Arc<CloudTransferStateTracker>,
    content_key_manager: Arc<CloudContentKeyManager>,
    provisional_delete_store: Arc<dyn ProvisionalCloudDeleteStore>,
    running_tx: watch::Sender<bool>,
    entitlement_wake_tx: watch::Sender<u64>,
    fallback_wake_tx: watch::Sender<u64>,
    observer_task: Mutex<Option<JoinHandle<()>>>,
    entitlement_refresh_task: Mutex<Option<JoinHandle<()>>>,
    fallback_recovery_task: Mutex<Option<JoinHandle<()>>>,
    provisional_reconcile_mutex: AsyncMutex<()>,
}

impl CloudSyncCoordinator {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_info: AppInfo,
        config_manager: Arc<ConfigManager>,
        cloud_session: Arc<CloudSession>,
        account_device_registry: Arc<AccountDeviceRegistry>,
        cloud_link: Arc<CloudLink>,
        cloud_outbox: Arc<CloudOutbox>,
        cloud_listener: Arc<CloudListener>,
        blob_download_manager: Option<Arc<CloudBlobDownloadManager>>,
        transfer_state_tracker: Arc<CloudTransferStateTracker>,
        content_key_manager: Arc<CloudContentKeyManager>,
        provisional_delete_store: Arc<dyn ProvisionalCloudDeleteStore>,
    ) -> Arc<Self> {
        let (running_tx, _) = watch::channel(false);
        let (entitlement_wake_tx, _) = watch::channel(0);
        let (fallback_wake_tx, _) = watch::channel(0);
        Arc::new(Self {
            app_info,
            config_manager,
            cloud_session,
            account_device_registry,
            cloud_link,
            cloud_outbox,
            cloud_listener,
            blob_download_manager,
            transfer_state_tracker,
            content_key_manager,
            provisional_delete_store,
            running_tx,
            entitlement_wake_tx,
            fallback_wake_tx,
            observer_task: Mutex::new(None),
            entitlement_refresh_task: Mutex::new(None),
            fallback_recovery_task: Mutex::new(None),
            provisional_reconcile_mutex: AsyncMutex::new(()),
        })
    }

    pub fn account_device_registry(&self) -> &Arc<AccountDeviceRegistry> {
        &self.account_device_registry
    }

    pub fn cloud_link(&self) -> &Arc<CloudLink> {
        &self.cloud_link
    }

    pub fn cloud_outbox(&self) -> &Arc<CloudOutbox> {
        &self.cloud_outbox
    }

    pub fn cloud_listener(&self) -> &Arc<CloudListener> {
        &self.cloud_listener
    }

    pub fn blob_download_manager(&self) -> Option<&Arc<CloudBlobDownloadManager>> {
        self.blob_download_manager.as_ref()
    }

    pub fn transfer_state(&self) -> &Arc<CloudTransferStateTracker> {
        &self.transfer_state_tracker
    }

    pub fn content_key_manager(&self) -> &Arc<CloudContentKeyManager> {
        &self.content_key_manager
    }

    /// Ensures full-resolution original image file(s) are downloaded locally when `paste`
    /// currently displays an inline cloud thumbnail (`cloudOriginalPending == true`).
    pub async fn ensure_original_image_loaded(&self, paste: &PasteData) -> Option<PasteData> {
        if !paste.is_cloud_original_pending() {
            return Some(paste.clone());
        }
        self.blob_download_manager
            .as_ref()?
            .ensure_original_loaded(paste)
            .await
    }

    /// Starts observing [`CloudSession`] and [`ConfigManager`] to manage cloud workers. Idempotent.
    pub fn start(self: &Arc<Self>) {
        self.running_tx.send_replace(true);
        self.account_device_registry.start();
        let mut handle = lock(&self.observer_task);
        if handle.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let this = Arc::clone(self);
        *handle = Some(tokio::spawn(async move {
            this.run_coordinator_loop().await;
        }));
    }

    /// Wakes WebSocket reconnect, catch-up pull, and outbox drain after network change or wake.
    ///
    /// Safe to invoke synchronously from any non-Tokio native OS thread (such as macOS
    /// `DispatchQueue` network/sleep observers via FFI): only sends on `watch` channels and
    /// delegates async entitlement refresh to [`Self::run_coordinator_loop`].
    pub fn on_network_or_wake(self: &Arc<Self>) {
        if !*self.running_tx.borrow() {
            return;
        }
        let snapshot = self.cloud_session.current_snapshot();
        let sync_cfg = self.config_manager.current().sync;
        if !matches!(snapshot.state, CloudSessionState::SignedIn { .. })
            || !sync_cfg.is_cloud_sync_active()
        {
            return;
        }
        if snapshot.entitlement.has_cloud() {
            self.cloud_link.reconnect_now();
            if sync_cfg.effective_cloud_allow_receive() {
                self.cloud_listener.trigger_catch_up_now(false);
                self.fallback_wake_tx.send_modify(|seq| {
                    *seq = seq.wrapping_add(1);
                });
            }
            if sync_cfg.effective_cloud_allow_send() {
                self.cloud_outbox.wake_now();
            }
        } else if !snapshot.entitlement.entitlement_resolved {
            self.entitlement_wake_tx.send_modify(|seq| {
                *seq = seq.wrapping_add(1);
            });
        }
    }

    /// Must only be invoked from inside the Tokio runtime (specifically `run_coordinator_loop`).
    fn schedule_unresolved_entitlement_refresh(self: &Arc<Self>) {
        let mut slot = lock(&self.entitlement_refresh_task);
        if slot.as_ref().is_some_and(|handle| !handle.is_finished()) {
            return;
        }
        let this = Arc::clone(self);
        *slot = Some(tokio::spawn(async move {
            if !*this.running_tx.borrow() {
                return;
            }
            if matches!(
                this.cloud_session.force_refresh_access_token().await,
                CloudResult::Ok(_)
            ) {
                this.account_device_registry.trigger_refresh_now();
            }
        }));
    }

    async fn stop_fallback_recovery(&self) {
        let handle = lock(&self.fallback_recovery_task).take();
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
    }

    /// Gracefully stops all cloud WebSocket and SQLite workers. Idempotent.
    pub async fn stop(&self) {
        self.running_tx.send_replace(false);
        let handles = [
            lock(&self.observer_task).take(),
            lock(&self.entitlement_refresh_task).take(),
            lock(&self.fallback_recovery_task).take(),
        ];
        for handle in handles.into_iter().flatten() {
            handle.abort();
            let _ = handle.await;
        }
        if let Some(manager) = &self.blob_download_manager {
            manager.stop().await;
        }
        self.cloud_listener.stop().await;
        self.cloud_outbox.stop().await;
        self.cloud_link.stop().await;
        self.account_device_registry.stop().await;
    }

    async fn run_coordinator_loop(self: Arc<Self>) {
        let mut running_rx = self.running_tx.subscribe();
        let mut session_rx = self.cloud_session.subscribe();
        let mut config_rx = self.config_manager.subscribe();
        let mut entitlement_wake_rx = self.entitlement_wake_tx.subscribe();
        let mut fallback_wake_rx = self.fallback_wake_tx.subscribe();
        let mut last_entitlement_wake = 0u64;
        let mut last_fallback_wake = 0u64;
        let mut was_running_cloud_listener = false;
        let mut previous_account_id: Option<String> = None;

        loop {
            let is_running = *running_rx.borrow_and_update();
            let snapshot = session_rx.borrow_and_update().clone();
            let (cloud_sync_active, cloud_allow_send, cloud_allow_receive) = {
                let sync = &config_rx.borrow_and_update().1.sync;
                (
                    sync.is_cloud_sync_active(),
                    sync.effective_cloud_allow_send(),
                    sync.effective_cloud_allow_receive(),
                )
            };
            let next_entitlement_wake = *entitlement_wake_rx.borrow_and_update();
            let next_fallback_wake = *fallback_wake_rx.borrow_and_update();

            let current_account_id = match &snapshot.state {
                CloudSessionState::SignedIn { account_id, .. } => Some(account_id.clone()),
                CloudSessionState::SignedOut => None,
            };

            let account_changed = previous_account_id.as_deref() != current_account_id.as_deref();
            if let Some(prev) = previous_account_id.as_deref()
                && current_account_id.as_deref() != Some(prev)
            {
                self.stop_fallback_recovery().await;
                if let Some(manager) = &self.blob_download_manager {
                    manager.stop().await;
                }
                self.transfer_state_tracker.clear_all();
                self.content_key_manager
                    .clear_memory_cache(Some(prev))
                    .await;
                self.provisional_delete_store.clear_account(prev);
            }
            previous_account_id = current_account_id.clone();

            if next_entitlement_wake != last_entitlement_wake {
                last_entitlement_wake = next_entitlement_wake;
                if is_running
                    && current_account_id.is_some()
                    && cloud_sync_active
                    && !snapshot.entitlement.has_cloud()
                    && !snapshot.entitlement.entitlement_resolved
                {
                    self.schedule_unresolved_entitlement_refresh();
                }
            }

            if snapshot.entitlement.entitlement_resolved
                && let Some(account_id) = current_account_id.as_deref()
            {
                self.reconcile_provisional_deletes(
                    account_id,
                    snapshot.entitlement.has_cloud() && cloud_allow_send,
                )
                .await;
            }

            let should_run_cloud_link = is_running
                && current_account_id.is_some()
                && snapshot.entitlement.has_cloud()
                && cloud_sync_active;
            let should_run_cloud_outbox = should_run_cloud_link && cloud_allow_send;
            let should_run_cloud_listener = should_run_cloud_link && cloud_allow_receive;

            if should_run_cloud_link {
                self.cloud_link.start();
            }
            if should_run_cloud_outbox {
                self.cloud_outbox.start();
            } else {
                self.cloud_outbox.stop().await;
            }
            if should_run_cloud_listener {
                self.cloud_listener.start();
                let should_recover_fallbacks = !was_running_cloud_listener
                    || account_changed
                    || next_fallback_wake != last_fallback_wake;
                last_fallback_wake = next_fallback_wake;
                if should_recover_fallbacks
                    && let (Some(manager), Some(account_id)) =
                        (&self.blob_download_manager, current_account_id.clone())
                {
                    self.stop_fallback_recovery().await;
                    let manager = Arc::clone(manager);
                    let handle = tokio::spawn(async move {
                        manager.recover_pending_fallbacks(&account_id).await;
                    });
                    *lock(&self.fallback_recovery_task) = Some(handle);
                }
                was_running_cloud_listener = true;
            } else {
                last_fallback_wake = next_fallback_wake;
                self.stop_fallback_recovery().await;
                if let Some(manager) = &self.blob_download_manager {
                    manager.stop().await;
                }
                self.cloud_listener.stop().await;
                was_running_cloud_listener = false;
            }
            if !should_run_cloud_link {
                self.cloud_link.stop().await;
            }

            tokio::select! {
                res = running_rx.changed() => {
                    if res.is_err() { break; }
                }
                res = session_rx.changed() => {
                    if res.is_err() { break; }
                }
                res = config_rx.changed() => {
                    if res.is_err() { break; }
                }
                res = entitlement_wake_rx.changed() => {
                    if res.is_err() { break; }
                }
                res = fallback_wake_rx.changed() => {
                    if res.is_err() { break; }
                }
            }
        }
    }

    async fn reconcile_provisional_deletes(&self, account_id: &str, promote: bool) {
        let _guard = self.provisional_reconcile_mutex.lock().await;
        let staged = self.provisional_delete_store.list(account_id);
        if staged.is_empty() {
            return;
        }
        if promote {
            for paste_uuid in staged {
                if self
                    .cloud_outbox
                    .enqueue_user_delete(account_id, &paste_uuid)
                    .is_some()
                {
                    self.provisional_delete_store
                        .remove(account_id, &paste_uuid);
                } else {
                    warn!(
                        account = account_id,
                        %paste_uuid,
                        "Failed to promote provisional cloud delete"
                    );
                }
            }
        } else {
            self.provisional_delete_store.clear_account(account_id);
        }
    }

    fn current_routing_policy(&self, explicit_manual_sync: bool) -> CloudRoutingPolicy {
        let snapshot = self.cloud_session.current_snapshot();
        let cfg = self.config_manager.current();
        CloudRoutingPolicy::from_session_snapshot(
            &snapshot,
            cfg.sync.effective_cloud_allow_send(),
            cfg.sync.enable_cloud_history_backup,
            cfg.sync.cloud_auto_upload_max_size_mib,
            explicit_manual_sync,
        )
    }

    fn enqueue_or_stage_user_delete(&self, paste_uuid: &str) {
        if !self
            .config_manager
            .current()
            .sync
            .effective_cloud_allow_send()
        {
            return;
        }
        let snapshot: CloudSessionSnapshot = self.cloud_session.current_snapshot();
        let CloudSessionState::SignedIn { ref account_id, .. } = snapshot.state else {
            return;
        };
        if snapshot.entitlement.has_cloud() {
            let _ = self
                .cloud_outbox
                .enqueue_user_delete(account_id, paste_uuid);
            return;
        }
        if snapshot.entitlement.entitlement_resolved {
            return;
        }

        // Cold-start unresolved entitlement: persist in isolated provisional store until server
        // confirms plan/entitlement.
        self.provisional_delete_store.add(account_id, paste_uuid);

        let latest = self.cloud_session.current_snapshot();
        match &latest.state {
            CloudSessionState::SignedIn {
                account_id: latest_acc,
                ..
            } if latest_acc == account_id
                && self
                    .config_manager
                    .current()
                    .sync
                    .effective_cloud_allow_send() =>
            {
                if latest.entitlement.entitlement_resolved {
                    if latest.entitlement.has_cloud() {
                        if self
                            .cloud_outbox
                            .enqueue_user_delete(account_id, paste_uuid)
                            .is_some()
                        {
                            self.provisional_delete_store.remove(account_id, paste_uuid);
                        }
                    } else {
                        self.provisional_delete_store.remove(account_id, paste_uuid);
                    }
                }
            }
            _ => {
                self.provisional_delete_store.remove(account_id, paste_uuid);
            }
        }
    }
}

impl CloudSyncCoordinator {
    fn effective_cloud_payload_size(paste: &PasteData) -> i64 {
        let appear_size = match paste.paste_appear_item.as_ref() {
            Some(PasteItem::Files(files)) => files.size,
            Some(PasteItem::Images(images)) => images.size,
            _ => 0,
        };
        paste.size.max(appear_size)
    }

    fn emit_hard_limit_notice(
        &self,
        paste: &PasteData,
        actual_bytes: i64,
        policy: &CloudRoutingPolicy,
    ) {
        let paste_uuid = paste.paste_uuid.clone();
        let paste_type = paste.paste_type();
        let type_limit = match paste_type {
            PasteType::IMAGE => policy.max_image_bytes,
            PasteType::FILE => policy.max_file_bytes,
            _ => policy.max_non_file_bytes,
        };
        let max_bytes = if policy.quota_max_item_bytes > 0 {
            type_limit.min(policy.quota_max_item_bytes)
        } else {
            type_limit
        };
        let notice = match paste_type {
            PasteType::IMAGE => CloudSyncNotice::ImageTooLarge {
                paste_uuid,
                actual_bytes,
                max_bytes,
            },
            PasteType::FILE => CloudSyncNotice::FileTooLarge {
                paste_uuid,
                actual_bytes,
                max_bytes,
            },
            _ => CloudSyncNotice::ContentTooLarge {
                paste_uuid,
                actual_bytes,
                max_bytes,
            },
        };
        self.transfer_state_tracker.emit_notice(notice);
    }

    fn enqueue_upload_plan(
        &self,
        paste: &PasteData,
        plan: &crate::sync::peer_router::CloudUploadPlan,
        prefer_manifest_patch: bool,
    ) -> CloudEnqueueOutcome {
        if self.cloud_outbox.has_media_support() {
            return if self
                .cloud_outbox
                .enqueue_upload(
                    &plan.account_id,
                    &paste.paste_uuid,
                    Some(paste.id),
                    plan.target_scope.clone(),
                    prefer_manifest_patch,
                )
                .is_some()
            {
                CloudEnqueueOutcome::Enqueued
            } else {
                CloudEnqueueOutcome::NotApplicable
            };
        }
        if paste.is_file_type() {
            return CloudEnqueueOutcome::NotApplicable;
        }
        match fits_inline_cloud_cipher_limit(paste, &plan.target_scope) {
            Ok(true) => {
                if self
                    .cloud_outbox
                    .enqueue_upload(
                        &plan.account_id,
                        &paste.paste_uuid,
                        Some(paste.id),
                        plan.target_scope.clone(),
                        prefer_manifest_patch,
                    )
                    .is_some()
                {
                    CloudEnqueueOutcome::Enqueued
                } else {
                    CloudEnqueueOutcome::NotApplicable
                }
            }
            Ok(false) => {
                debug!(
                    paste_uuid = %paste.paste_uuid,
                    size = paste.size,
                    "Skipping cloud inline enqueue: serialized manifest + framing exceeds 64 KiB limit"
                );
                CloudEnqueueOutcome::PayloadTooLarge
            }
            Err(err) => {
                warn!(
                    paste_uuid = %paste.paste_uuid,
                    error = %err,
                    "Skipping cloud inline enqueue: manifest serialization check failed"
                );
                CloudEnqueueOutcome::NotApplicable
            }
        }
    }
}

impl CloudSyncOutboundBridge for CloudSyncCoordinator {
    fn is_cloud_outbound_active(&self) -> bool {
        let snapshot = self.cloud_session.current_snapshot();
        matches!(snapshot.state, CloudSessionState::SignedIn { .. })
            && snapshot.entitlement.has_cloud()
            && self
                .config_manager
                .current()
                .sync
                .effective_cloud_allow_send()
    }

    fn on_local_sync_planned<'a>(
        &'a self,
        paste: &'a PasteData,
        selection: &'a TargetSelection,
        covered_lan_peer_ids: &'a HashSet<String>,
        explicit_manual_sync: bool,
        disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, CloudEnqueueOutcome> {
        Box::pin(async move {
            if paste.remote {
                return CloudEnqueueOutcome::NotApplicable;
            }
            let policy = self.current_routing_policy(explicit_manual_sync);
            let sync_config = self.config_manager.current().sync.paste_sync_policy();
            let account_devices = self.account_device_registry.current_snapshot().devices;
            let effective_size = Self::effective_cloud_payload_size(paste);
            let decision = PeerRouter::plan_cloud_upload(
                &self.app_info.app_instance_id,
                paste.remote,
                paste.paste_type(),
                selection,
                covered_lan_peer_ids,
                &sync_config,
                &account_devices,
                &policy,
                Some(effective_size),
                explicit_manual_sync,
                disallowed_send_peer_ids,
            );
            match decision {
                CloudRouteDecision::Upload(plan) => {
                    self.enqueue_upload_plan(paste, &plan, explicit_manual_sync)
                }
                CloudRouteDecision::Skip(CloudSkipReason::ExceedsHardLimit) => {
                    // Only surface a cloud size-limit notice when an off-LAN cloud peer or cloud
                    // history backup actually wanted to upload this paste (avoiding noisy cloud
                    // warnings during pure-LAN large file sync).
                    let uncapped = PeerRouter::plan_cloud_upload(
                        &self.app_info.app_instance_id,
                        paste.remote,
                        paste.paste_type(),
                        selection,
                        covered_lan_peer_ids,
                        &sync_config,
                        &account_devices,
                        &policy,
                        None,
                        explicit_manual_sync,
                        disallowed_send_peer_ids,
                    );
                    if matches!(uncapped, CloudRouteDecision::Upload(_)) {
                        self.emit_hard_limit_notice(paste, effective_size, &policy);
                        CloudEnqueueOutcome::PayloadTooLarge
                    } else {
                        CloudEnqueueOutcome::NotApplicable
                    }
                }
                CloudRouteDecision::Skip(_) => CloudEnqueueOutcome::NotApplicable,
            }
        })
    }

    fn on_lan_delivery_failed<'a>(
        &'a self,
        paste: &'a PasteData,
        selection: &'a TargetSelection,
        failed_lan_peer_ids: &'a HashSet<String>,
        explicit_manual_sync: bool,
        disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, CloudEnqueueOutcome> {
        Box::pin(async move {
            if paste.remote || failed_lan_peer_ids.is_empty() {
                return CloudEnqueueOutcome::NotApplicable;
            }
            let policy = self.current_routing_policy(explicit_manual_sync);
            let sync_config = self.config_manager.current().sync.paste_sync_policy();
            let account_devices = self.account_device_registry.current_snapshot().devices;
            let effective_size = Self::effective_cloud_payload_size(paste);
            let decision = PeerRouter::plan_lan_failure_fallback(
                &self.app_info.app_instance_id,
                paste.remote,
                paste.paste_type(),
                selection,
                failed_lan_peer_ids,
                &sync_config,
                &account_devices,
                &policy,
                Some(effective_size),
                explicit_manual_sync,
                disallowed_send_peer_ids,
            );
            match decision {
                CloudRouteDecision::Upload(plan) => self.enqueue_upload_plan(paste, &plan, true),
                CloudRouteDecision::Skip(CloudSkipReason::ExceedsHardLimit) => {
                    let uncapped = PeerRouter::plan_lan_failure_fallback(
                        &self.app_info.app_instance_id,
                        paste.remote,
                        paste.paste_type(),
                        selection,
                        failed_lan_peer_ids,
                        &sync_config,
                        &account_devices,
                        &policy,
                        None,
                        explicit_manual_sync,
                        disallowed_send_peer_ids,
                    );
                    if matches!(uncapped, CloudRouteDecision::Upload(_)) {
                        self.emit_hard_limit_notice(paste, effective_size, &policy);
                        CloudEnqueueOutcome::PayloadTooLarge
                    } else {
                        CloudEnqueueOutcome::NotApplicable
                    }
                }
                CloudRouteDecision::Skip(_) => CloudEnqueueOutcome::NotApplicable,
            }
        })
    }

    fn on_local_paste_content_edited(&self, paste: &PasteData) {
        if paste.remote || paste.is_file_type() {
            return;
        }
        let paste_uuid = paste.paste_uuid.trim();
        let valid_uuid = (!paste_uuid.is_empty()
            && !PasteData::is_legacy_synthesized_paste_uuid(paste_uuid))
        .then_some(paste_uuid);
        let valid_local_id = (paste.id > 0).then_some(paste.id);
        if valid_uuid.is_none() && valid_local_id.is_none() {
            return;
        }
        self.cloud_outbox
            .cancel_pending_uploads_for_edited_paste_all_accounts(valid_uuid, valid_local_id);
    }

    fn on_user_delete_paste(&self, paste: &PasteData) {
        let paste_uuid = paste.paste_uuid.trim();
        if paste_uuid.is_empty() || PasteData::is_legacy_synthesized_paste_uuid(paste_uuid) {
            return;
        }
        self.enqueue_or_stage_user_delete(paste_uuid);
    }

    fn same_account_peer_app_instance_ids(&self, account_id: &str) -> HashSet<String> {
        self.account_device_registry
            .account_device_app_instance_ids(account_id)
    }

    fn ensure_original_image_loaded<'a>(
        &'a self,
        paste: &'a PasteData,
    ) -> BoxFuture<'a, Option<PasteData>> {
        Box::pin(
            async move { CloudSyncCoordinator::ensure_original_image_loaded(self, paste).await },
        )
    }
}
