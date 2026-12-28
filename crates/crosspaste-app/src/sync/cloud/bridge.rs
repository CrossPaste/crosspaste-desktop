//! Narrow bridge decoupling LAN sync/paste services from the Cloud sync runtime
//! (`CloudSyncCoordinator`), avoiding circular dependencies and enabling isolated tests.

use std::collections::HashSet;

use crosspaste_core::paste::PasteData;

use crate::account::client::BoxFuture;
use crate::sync::target_planner::TargetSelection;

/// Outcome of evaluating and enqueueing an outbound cloud sync / fallback item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudEnqueueOutcome {
    /// Upload or manifest patch was accepted and persisted to `CloudOutbox`.
    Enqueued,
    /// Cloud routing did not apply (signed out, disabled, LAN-covered, unsupported, or tombstoned).
    NotApplicable,
    /// Cloud routing selected an upload, but the payload exceeds the cloud item size limit
    /// (2 MiB non-file / 25 MiB image / 100 MiB file / server quota ceiling).
    PayloadTooLarge,
}

/// Outbound cloud routing, edit-cancellation, explicit user-delete tombstone, and same-account
/// peer lookup hooks consumed by `PasteSyncService`, `PasteService`, CLI, and MCP.
pub trait CloudSyncOutboundBridge: Send + Sync {
    /// Fast O(1) check indicating whether outbound cloud sync is currently active (signed in,
    /// cloud-entitled, and `sync.enableCloudSync` enabled). Used to skip LAN-device DB lookups
    /// when cloud routing cannot run.
    fn is_cloud_outbound_active(&self) -> bool {
        false
    }

    /// Evaluates cloud upload routing after LAN target planning for a locally originated item.
    fn on_local_sync_planned<'a>(
        &'a self,
        paste: &'a PasteData,
        selection: &'a TargetSelection,
        covered_lan_peer_ids: &'a HashSet<String>,
        explicit_manual_sync: bool,
        disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, CloudEnqueueOutcome>;

    /// Evaluates cloud fallback routing after one or more LAN deliveries fail for a locally
    /// originated item.
    fn on_lan_delivery_failed<'a>(
        &'a self,
        paste: &'a PasteData,
        selection: &'a TargetSelection,
        failed_lan_peer_ids: &'a HashSet<String>,
        explicit_manual_sync: bool,
        disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, CloudEnqueueOutcome>;

    /// Cancels any stale non-`DELETE` outbox entries for a locally edited paste across all
    /// accounts so neither a subsequent manual retarget nor a later re-sign-in can upload
    /// post-edit content to pre-edit recipients.
    fn on_local_paste_content_edited(&self, paste: &PasteData);

    /// Records a local delete tombstone and enqueues a cloud `DELETE` mutation on explicit user
    /// deletion (never invoked for automatic expiration, space threshold, or same-hash dedup).
    fn on_user_delete_paste(&self, paste: &PasteData);

    /// Returns all `app_instance_id`s belonging to `account_id` so cloud-to-LAN clipboard relay
    /// only forwards to non-account LAN peers (such as Chrome extensions or unsigned devices).
    fn same_account_peer_app_instance_ids(&self, account_id: &str) -> HashSet<String>;

    /// Ensures full-resolution original image file(s) are downloaded locally for `paste` when it
    /// currently holds an inline cloud thumbnail (`cloudOriginalPending == true`).
    fn ensure_original_image_loaded<'a>(
        &'a self,
        paste: &'a PasteData,
    ) -> BoxFuture<'a, Option<PasteData>> {
        Box::pin(async move { Some(paste.clone()) })
    }
}

/// No-op implementation used in pure-LAN tests or when cloud sync is not attached.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoOpCloudSyncOutboundBridge;

impl CloudSyncOutboundBridge for NoOpCloudSyncOutboundBridge {
    fn on_local_sync_planned<'a>(
        &'a self,
        _paste: &'a PasteData,
        _selection: &'a TargetSelection,
        _covered_lan_peer_ids: &'a HashSet<String>,
        _explicit_manual_sync: bool,
        _disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, CloudEnqueueOutcome> {
        Box::pin(async { CloudEnqueueOutcome::NotApplicable })
    }

    fn on_lan_delivery_failed<'a>(
        &'a self,
        _paste: &'a PasteData,
        _selection: &'a TargetSelection,
        _failed_lan_peer_ids: &'a HashSet<String>,
        _explicit_manual_sync: bool,
        _disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, CloudEnqueueOutcome> {
        Box::pin(async { CloudEnqueueOutcome::NotApplicable })
    }

    fn on_local_paste_content_edited(&self, _paste: &PasteData) {}

    fn on_user_delete_paste(&self, _paste: &PasteData) {}

    fn same_account_peer_app_instance_ids(&self, _account_id: &str) -> HashSet<String> {
        HashSet::new()
    }
}
