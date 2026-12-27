//! Narrow bridge decoupling LAN sync/paste services from the Cloud sync runtime
//! (`CloudSyncCoordinator`), avoiding circular dependencies and enabling isolated tests.

use std::collections::HashSet;

use crosspaste_core::paste::PasteData;

use crate::account::client::BoxFuture;
use crate::sync::target_planner::TargetSelection;

/// Outbound cloud routing, edit-cancellation, explicit user-delete tombstone, and same-account
/// peer lookup hooks consumed by `PasteSyncService`, `PasteService`, CLI, and MCP.
pub trait CloudSyncOutboundBridge: Send + Sync {
    /// Evaluates cloud upload routing after LAN target planning for a locally originated item.
    /// Returns `true` if a cloud upload/manifest patch was enqueued into `CloudOutbox`.
    fn on_local_sync_planned<'a>(
        &'a self,
        paste: &'a PasteData,
        selection: &'a TargetSelection,
        covered_lan_peer_ids: &'a HashSet<String>,
        explicit_manual_sync: bool,
        disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, bool>;

    /// Evaluates cloud fallback routing after one or more LAN deliveries fail for a locally
    /// originated item. Returns `true` if a cloud fallback was enqueued into `CloudOutbox`.
    fn on_lan_delivery_failed<'a>(
        &'a self,
        paste: &'a PasteData,
        selection: &'a TargetSelection,
        failed_lan_peer_ids: &'a HashSet<String>,
        explicit_manual_sync: bool,
        disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, bool>;

    /// Cancels any stale non-`DELETE` outbox entry for a locally edited paste so a subsequent
    /// manual retarget cannot merge pre-edit recipients into the edited snapshot.
    fn on_local_paste_content_edited(&self, paste: &PasteData);

    /// Records a local delete tombstone and enqueues a cloud `DELETE` mutation on explicit user
    /// deletion (never invoked for automatic expiration, space threshold, or same-hash dedup).
    fn on_user_delete_paste(&self, paste: &PasteData);

    /// Returns all `app_instance_id`s belonging to `account_id` so cloud-to-LAN clipboard relay
    /// only forwards to non-account LAN peers (such as Chrome extensions or unsigned devices).
    fn same_account_peer_app_instance_ids(&self, account_id: &str) -> HashSet<String>;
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
    ) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }

    fn on_lan_delivery_failed<'a>(
        &'a self,
        _paste: &'a PasteData,
        _selection: &'a TargetSelection,
        _failed_lan_peer_ids: &'a HashSet<String>,
        _explicit_manual_sync: bool,
        _disallowed_send_peer_ids: &'a HashSet<String>,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }

    fn on_local_paste_content_edited(&self, _paste: &PasteData) {}

    fn on_user_delete_paste(&self, _paste: &PasteData) {}

    fn same_account_peer_app_instance_ids(&self, _account_id: &str) -> HashSet<String> {
        HashSet::new()
    }
}
