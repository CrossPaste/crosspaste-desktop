//! Cloud clipboard SQLite DAOs and atomic multi-table transaction coordinators (schema v11+).

pub mod account_device_dao;
pub mod outbox_dao;
pub mod pending_fallback_dao;
pub mod sync_state_dao;
pub mod tombstone_dao;

use std::sync::Arc;

use crosspaste_core::cloud::CloudTargetScope;
use rusqlite::{OptionalExtension, Result};

use crate::Database;
use crate::database::immediate;
use crate::paste::mark_deleted_and_settle_paste_in_tx;

pub use account_device_dao::{CloudAccountDeviceRecord, SqlCloudAccountDeviceDao};
pub use outbox_dao::{
    CancelledCloudOutboxEntry, CloudOutboxEnqueue, CloudOutboxEntry, CloudOutboxOperation,
    CloudOutboxStatus, SqlCloudOutboxDao,
};
pub use pending_fallback_dao::{CloudPendingFallback, SqlCloudPendingFallbackDao};
pub use sync_state_dao::{CLOUD_PLAN_NONE, CloudSyncState, SqlCloudSyncStateDao};
pub use tombstone_dao::{CloudTombstone, DEFAULT_TOMBSTONE_RETENTION_MS, SqlCloudTombstoneDao};

/// Outcome of applying an incoming cloud delete tombstone atomically with local paste cleanup
/// and `lastSeq` advancement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTombstoneOutcome {
    pub deleted_local_paste_id: Option<i64>,
    pub was_loading: bool,
    pub queued_delete_tasks: Vec<i64>,
    pub sync_state: CloudSyncState,
}

/// Coordinates atomic multi-table cloud sync transactions across the v11 cloud tables and
/// `PasteDataEntity`.
pub struct SqlCloudSyncStore {
    database: Arc<Database>,
    account_devices: SqlCloudAccountDeviceDao,
    outbox: SqlCloudOutboxDao,
    pending_fallbacks: SqlCloudPendingFallbackDao,
    tombstones: SqlCloudTombstoneDao,
    sync_state: SqlCloudSyncStateDao,
}

impl SqlCloudSyncStore {
    pub fn new(database: Arc<Database>) -> Self {
        Self {
            account_devices: SqlCloudAccountDeviceDao::new(database.clone()),
            outbox: SqlCloudOutboxDao::new(database.clone()),
            pending_fallbacks: SqlCloudPendingFallbackDao::new(database.clone()),
            tombstones: SqlCloudTombstoneDao::new(database.clone()),
            sync_state: SqlCloudSyncStateDao::new(database.clone()),
            database,
        }
    }

    pub fn account_devices(&self) -> &SqlCloudAccountDeviceDao {
        &self.account_devices
    }

    pub fn outbox(&self) -> &SqlCloudOutboxDao {
        &self.outbox
    }

    pub fn pending_fallbacks(&self) -> &SqlCloudPendingFallbackDao {
        &self.pending_fallbacks
    }

    pub fn tombstones(&self) -> &SqlCloudTombstoneDao {
        &self.tombstones
    }

    pub fn sync_state(&self) -> &SqlCloudSyncStateDao {
        &self.sync_state
    }

    /// Atomically applies a remote cloud delete tombstone (L0 branch):
    /// 1. Persists `(account_id, paste_uuid, deleted_at)` in `CloudTombstoneEntity` even if no
    ///    local row exists yet.
    /// 2. Soft-deletes any active (`pasteState != -1`) `PasteDataEntity` matching `paste_uuid`,
    ///    settles any pending LAN receipt for it, and queues its file-reclaim delete task.
    /// 3. Removes any `CloudPendingFallbackEntity` associated with `(account_id, paste_uuid)` or
    ///    the deleted `local_paste_id`.
    /// 4. Advances `CloudSyncStateEntity.lastSeq` monotonically to `seq`.
    pub fn apply_remote_tombstone_and_advance_seq(
        &self,
        account_id: &str,
        paste_uuid: &str,
        seq: i64,
        now: i64,
    ) -> Result<RemoteTombstoneOutcome> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(paste_uuid, "paste_uuid")?;

        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;

        tombstone_dao::upsert_in_conn(&tx, account_id, paste_uuid, now)?;
        pending_fallback_dao::delete_in_conn(&tx, account_id, paste_uuid)?;
        outbox_dao::delete_in_conn(&tx, account_id, paste_uuid)?;
        tx.execute(
            "DELETE FROM RemotePasteRevisionEntity WHERE pasteUuid = ?1",
            [paste_uuid],
        )?;

        let active_local: Option<(i64, i32)> = tx
            .query_row(
                "SELECT id, pasteState FROM PasteDataEntity
                 WHERE pasteUuid = ?1 AND pasteState != -1
                 LIMIT 1",
                [paste_uuid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let (deleted_local_paste_id, was_loading, queued_delete_tasks) =
            if let Some((local_id, state)) = active_local {
                pending_fallback_dao::delete_by_local_paste_id_in_conn(&tx, local_id)?;
                let tasks = mark_deleted_and_settle_paste_in_tx(&tx, local_id)?;
                (Some(local_id), state == 0, tasks)
            } else {
                (None, false, Vec::new())
            };

        let sync_state = sync_state_dao::advance_last_seq_in_conn(&tx, account_id, seq, now)?;
        tx.commit()?;

        Ok(RemoteTombstoneOutcome {
            deleted_local_paste_id,
            was_loading,
            queued_delete_tasks,
            sync_state,
        })
    }

    /// Atomically persists a local tombstone when the server reports terminal `409 item_deleted`,
    /// clears any pending cloud fallback, and completes the claimed `IN_FLIGHT` outbox row.
    pub fn record_remote_tombstone_and_complete_outbox(
        &self,
        account_id: &str,
        paste_uuid: &str,
        outbox_id: i64,
        expected_version: i64,
        now: i64,
    ) -> Result<bool> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(paste_uuid, "paste_uuid")?;

        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tombstone_dao::upsert_in_conn(&tx, account_id, paste_uuid, now)?;
        pending_fallback_dao::delete_in_conn(&tx, account_id, paste_uuid)?;
        let completed = outbox_dao::complete_in_flight_in_conn(&tx, outbox_id, expected_version)?;
        tx.commit()?;
        Ok(completed)
    }

    /// Atomically records a local user-initiated deletion tombstone, clears any pending fallback,
    /// and enqueues a `DELETE` outbox mutation for `(account_id, paste_uuid)`.
    pub fn record_local_delete_tombstone_and_enqueue(
        &self,
        account_id: &str,
        paste_uuid: &str,
        now: i64,
    ) -> Result<CloudOutboxEntry> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(paste_uuid, "paste_uuid")?;

        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;

        tombstone_dao::upsert_in_conn(&tx, account_id, paste_uuid, now)?;
        pending_fallback_dao::delete_in_conn(&tx, account_id, paste_uuid)?;
        let outbox = outbox_dao::enqueue_in_conn(
            &tx,
            &CloudOutboxEnqueue {
                account_id,
                paste_uuid,
                local_paste_id: None,
                operation: CloudOutboxOperation::Delete,
                target_scope: CloudTargetScope::All,
                next_attempt_at: 0,
                now,
                replace_target_scope: true,
            },
        )?;

        tx.commit()?;
        Ok(outbox)
    }

    /// Atomically persists a `CloudPendingFallback` (protecting a LAN `LOADING` receive from
    /// silent loss) and advances `CloudSyncStateEntity.lastSeq`.
    pub fn save_pending_fallback_and_advance_seq(
        &self,
        fallback: &CloudPendingFallback,
        synced_at: i64,
    ) -> Result<(CloudPendingFallback, CloudSyncState)> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;

        let saved_fallback = pending_fallback_dao::upsert_in_conn(&tx, fallback)?;
        let sync_state = sync_state_dao::advance_last_seq_in_conn(
            &tx,
            &fallback.account_id,
            fallback.seq,
            synced_at,
        )?;
        tx.commit()?;
        Ok((saved_fallback, sync_state))
    }

    /// Clears all cloud-sync metadata tables for `account_id` in one atomic transaction (used on
    /// sign-out or account deletion). Local clipboard history (`PasteDataEntity`) is untouched.
    pub fn clear_account_data(&self, account_id: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        account_device_dao::delete_by_account_in_conn(&tx, account_id)?;
        outbox_dao::delete_by_account_in_conn(&tx, account_id)?;
        pending_fallback_dao::delete_by_account_in_conn(&tx, account_id)?;
        tombstone_dao::delete_by_account_in_conn(&tx, account_id)?;
        sync_state_dao::delete_in_conn(&tx, account_id)?;
        tx.commit()
    }
}

pub(crate) fn require_non_blank(value: &str, field: &'static str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "{field} must not be blank"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
