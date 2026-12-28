//! SQLite DAO for `CloudOutboxEntity`: persistent outbound cloud mutation queue with
//! `targetScope` set-union coalescing, exponential-backoff retry scheduling, and optimistic
//! `version`-guarded worker completion.

use std::sync::Arc;

use crosspaste_core::cloud::CloudTargetScope;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Result, Row, params};

use crate::Database;
use crate::database::immediate;

use super::require_non_blank;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudOutboxOperation {
    Upsert,
    PatchManifest,
    Delete,
}

impl CloudOutboxOperation {
    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Upsert => "UPSERT",
            Self::PatchManifest => "PATCH_MANIFEST",
            Self::Delete => "DELETE",
        }
    }

    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "UPSERT" => Some(Self::Upsert),
            "PATCH_MANIFEST" => Some(Self::PatchManifest),
            "DELETE" => Some(Self::Delete),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudOutboxStatus {
    Pending,
    InFlight,
    Failed,
}

impl CloudOutboxStatus {
    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::InFlight => "IN_FLIGHT",
            Self::Failed => "FAILED",
        }
    }

    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "PENDING" => Some(Self::Pending),
            "IN_FLIGHT" => Some(Self::InFlight),
            "FAILED" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Metadata for a cancelled non-`DELETE` cloud outbox row returned atomically by cancel operations
/// so callers can clean up on-disk upload checkpoints scoped strictly to the cancelled row ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelledCloudOutboxEntry {
    pub id: i64,
    pub account_id: String,
    pub paste_uuid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudOutboxEntry {
    pub id: i64,
    pub account_id: String,
    pub paste_uuid: String,
    pub local_paste_id: Option<i64>,
    pub operation: CloudOutboxOperation,
    pub target_scope: CloudTargetScope,
    pub status: CloudOutboxStatus,
    pub attempt_count: i32,
    pub next_attempt_at: i64,
    pub last_error: Option<String>,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Parameters for [`SqlCloudOutboxDao::enqueue`].
#[derive(Debug, Clone)]
pub struct CloudOutboxEnqueue<'a> {
    pub account_id: &'a str,
    pub paste_uuid: &'a str,
    pub local_paste_id: Option<i64>,
    pub operation: CloudOutboxOperation,
    pub target_scope: CloudTargetScope,
    pub next_attempt_at: i64,
    pub now: i64,
    pub replace_target_scope: bool,
}

pub struct SqlCloudOutboxDao {
    database: Arc<Database>,
}

impl SqlCloudOutboxDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    /// Atomically inserts or coalesces an outbox entry for `(account_id, paste_uuid)`.
    ///
    /// Coalescing invariants:
    /// - Once a `DELETE` is queued, later `UPSERT` or `PATCH_MANIFEST` calls cannot overwrite it
    ///   (anti-resurrection guard).
    /// - Enqueuing `DELETE` replaces any pending/in-flight `UPSERT` or `PATCH_MANIFEST`, clears
    ///   `local_paste_id`, resets `attempt_count` to `0`, and increments `version` so any stale
    ///   in-flight uploader fails its optimistic completion check.
    /// - Enqueuing `UPSERT`/`PATCH_MANIFEST` on top of an existing non-delete row preserves
    ///   `UPSERT` if already set and merges `target_scope` by set union unless
    ///   `replace_target_scope` is `true`.
    pub fn enqueue(&self, req: &CloudOutboxEnqueue<'_>) -> Result<CloudOutboxEntry> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let entry = enqueue_in_conn(&tx, req)?;
        tx.commit()?;
        Ok(entry)
    }

    pub fn get(&self, account_id: &str, paste_uuid: &str) -> Result<Option<CloudOutboxEntry>> {
        if account_id.trim().is_empty() || paste_uuid.trim().is_empty() {
            return Ok(None);
        }
        let conn = self.database.read_connection()?;
        get_in_conn(&conn, account_id, paste_uuid)
    }

    pub fn get_by_id(&self, id: i64) -> Result<Option<CloudOutboxEntry>> {
        let conn = self.database.read_connection()?;
        get_by_id_in_conn(&conn, id)
    }

    pub fn list_due(
        &self,
        account_id: &str,
        now: i64,
        limit: i64,
    ) -> Result<Vec<CloudOutboxEntry>> {
        if account_id.trim().is_empty() || limit <= 0 {
            return Ok(Vec::new());
        }
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT id, accountId, pasteUuid, localPasteId, operation, targetScope, status,
                    attemptCount, nextAttemptAt, lastError, version, createdAt, updatedAt
             FROM CloudOutboxEntity
             WHERE accountId = ?1
               AND status = 'PENDING'
               AND nextAttemptAt <= ?2
             ORDER BY nextAttemptAt ASC, id ASC
             LIMIT ?3",
        )?;
        stmt.query_map(params![account_id, now, limit], row_to_entry)?
            .collect()
    }

    pub fn list_by_account(&self, account_id: &str) -> Result<Vec<CloudOutboxEntry>> {
        if account_id.trim().is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT id, accountId, pasteUuid, localPasteId, operation, targetScope, status,
                    attemptCount, nextAttemptAt, lastError, version, createdAt, updatedAt
             FROM CloudOutboxEntity
             WHERE accountId = ?1
             ORDER BY createdAt ASC, id ASC",
        )?;
        stmt.query_map([account_id], row_to_entry)?.collect()
    }

    pub fn list_by_local_paste_id(&self, local_paste_id: i64) -> Result<Vec<CloudOutboxEntry>> {
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT id, accountId, pasteUuid, localPasteId, operation, targetScope, status,
                    attemptCount, nextAttemptAt, lastError, version, createdAt, updatedAt
             FROM CloudOutboxEntity
             WHERE localPasteId = ?1
             ORDER BY id ASC",
        )?;
        stmt.query_map([local_paste_id], row_to_entry)?.collect()
    }

    /// Transitions a `PENDING` row to `IN_FLIGHT`, incrementing `version`, and returns the claimed
    /// snapshot (`None` if already claimed or absent).
    pub fn mark_in_flight(&self, id: i64, updated_at: i64) -> Result<Option<CloudOutboxEntry>> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let changed = tx.execute(
            "UPDATE CloudOutboxEntity
             SET status = 'IN_FLIGHT',
                 version = version + 1,
                 updatedAt = ?1
             WHERE id = ?2
               AND status = 'PENDING'",
            params![updated_at, id],
        )?;
        let claimed = if changed > 0 {
            get_by_id_in_conn(&tx, id)?
        } else {
            None
        };
        tx.commit()?;
        Ok(claimed)
    }

    pub fn mark_retry(
        &self,
        id: i64,
        expected_version: i64,
        attempt_count: i32,
        next_attempt_at: i64,
        last_error: Option<&str>,
        updated_at: i64,
    ) -> Result<bool> {
        let changed = self.database.write_connection().execute(
            "UPDATE CloudOutboxEntity
             SET status = 'PENDING',
                 attemptCount = ?1,
                 nextAttemptAt = ?2,
                 lastError = ?3,
                 version = version + 1,
                 updatedAt = ?4
             WHERE id = ?5
               AND status = 'IN_FLIGHT'
               AND version = ?6",
            params![
                attempt_count.max(0),
                next_attempt_at,
                last_error,
                updated_at,
                id,
                expected_version,
            ],
        )?;
        Ok(changed > 0)
    }

    /// Requeues an in-flight entry back to `PENDING` while transitioning its `operation`
    /// (for example switching an `UPSERT` to `PATCH_MANIFEST` after `/complete` succeeded and
    /// only the post-complete recipient-scope `PATCH` needs to be retried).
    #[allow(clippy::too_many_arguments)]
    pub fn mark_retry_with_operation(
        &self,
        id: i64,
        expected_version: i64,
        operation: CloudOutboxOperation,
        attempt_count: i32,
        next_attempt_at: i64,
        last_error: Option<&str>,
        updated_at: i64,
    ) -> Result<bool> {
        let changed = self.database.write_connection().execute(
            "UPDATE CloudOutboxEntity
             SET operation = ?1,
                 status = 'PENDING',
                 attemptCount = ?2,
                 nextAttemptAt = ?3,
                 lastError = ?4,
                 version = version + 1,
                 updatedAt = ?5
             WHERE id = ?6
               AND status = 'IN_FLIGHT'
               AND version = ?7",
            params![
                operation.wire_value(),
                attempt_count.max(0),
                next_attempt_at,
                last_error,
                updated_at,
                id,
                expected_version,
            ],
        )?;
        Ok(changed > 0)
    }

    pub fn mark_failed(
        &self,
        id: i64,
        expected_version: i64,
        attempt_count: i32,
        last_error: Option<&str>,
        updated_at: i64,
    ) -> Result<bool> {
        let changed = self.database.write_connection().execute(
            "UPDATE CloudOutboxEntity
             SET status = 'FAILED',
                 attemptCount = ?1,
                 lastError = ?2,
                 version = version + 1,
                 updatedAt = ?3
             WHERE id = ?4
               AND status = 'IN_FLIGHT'
               AND version = ?5",
            params![
                attempt_count.max(0),
                last_error,
                updated_at,
                id,
                expected_version,
            ],
        )?;
        Ok(changed > 0)
    }

    /// Removes an in-flight entry only if its status is still `IN_FLIGHT` at `expected_version`.
    pub fn complete_in_flight(&self, id: i64, expected_version: i64) -> Result<bool> {
        let changed = self.database.write_connection().execute(
            "DELETE FROM CloudOutboxEntity
             WHERE id = ?1
               AND status = 'IN_FLIGHT'
               AND version = ?2",
            params![id, expected_version],
        )?;
        Ok(changed > 0)
    }

    /// Resets any rows stuck in `IN_FLIGHT` (for example after an unclean process exit) back to
    /// `PENDING` so workers pick them up on restart.
    pub fn reset_in_flight_to_pending(&self, account_id: &str, updated_at: i64) -> Result<usize> {
        require_non_blank(account_id, "account_id")?;
        self.database.write_connection().execute(
            "UPDATE CloudOutboxEntity
             SET status = 'PENDING',
                 version = version + 1,
                 updatedAt = ?1
             WHERE accountId = ?2
               AND status = 'IN_FLIGHT'",
            params![updated_at, account_id],
        )
    }

    pub fn delete(&self, account_id: &str, paste_uuid: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(paste_uuid, "paste_uuid")?;
        delete_in_conn(&self.database.write_connection(), account_id, paste_uuid)
    }

    /// Deletes any non-`DELETE` outbox row (`UPSERT` / `PATCH_MANIFEST`) for
    /// `(account_id, paste_uuid)` inside an `IMMEDIATE` transaction (used after an in-place local
    /// content edit so stale pre-edit recipients are not merged on a subsequent retarget).
    /// Existing `DELETE` rows are preserved.
    pub fn cancel_non_delete(&self, account_id: &str, paste_uuid: &str) -> Result<bool> {
        Ok(self
            .cancel_non_delete_returning(account_id, paste_uuid)?
            .is_some())
    }

    /// Like [`Self::cancel_non_delete`], returning the cancelled row metadata so callers can clean
    /// up on-disk upload checkpoints strictly matching the cancelled row ID.
    pub fn cancel_non_delete_returning(
        &self,
        account_id: &str,
        paste_uuid: &str,
    ) -> Result<Option<CancelledCloudOutboxEntry>> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(paste_uuid, "paste_uuid")?;
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let cancelled = tx
            .query_row(
                "SELECT id, accountId, pasteUuid FROM CloudOutboxEntity
                 WHERE accountId = ?1
                   AND pasteUuid = ?2
                   AND operation != 'DELETE'",
                params![account_id, paste_uuid],
                |row| {
                    Ok(CancelledCloudOutboxEntry {
                        id: row.get(0)?,
                        account_id: row.get(1)?,
                        paste_uuid: row.get(2)?,
                    })
                },
            )
            .optional()?;
        if let Some(ref entry) = cancelled {
            tx.execute("DELETE FROM CloudOutboxEntity WHERE id = ?1", [entry.id])?;
        }
        tx.commit()?;
        Ok(cancelled)
    }

    /// Deletes all non-`DELETE` outbox rows (`UPSERT` / `PATCH_MANIFEST`) matching `paste_uuid`
    /// and/or `local_paste_id` across **all** accounts inside an `IMMEDIATE` transaction.
    ///
    /// Prevents edits made while signed out or switched to another account from later being
    /// uploaded to an earlier account's original recipients when that account signs back in.
    /// Existing `DELETE` rows are never touched.
    pub fn cancel_non_delete_for_paste_all_accounts(
        &self,
        paste_uuid: Option<&str>,
        local_paste_id: Option<i64>,
    ) -> Result<usize> {
        Ok(self
            .cancel_non_delete_for_paste_all_accounts_returning(paste_uuid, local_paste_id)?
            .len())
    }

    /// Like [`Self::cancel_non_delete_for_paste_all_accounts`], returning each cancelled row's
    /// `(id, account_id, paste_uuid)` so callers can clean up matching on-disk upload checkpoints
    /// without touching newer replacement uploads.
    pub fn cancel_non_delete_for_paste_all_accounts_returning(
        &self,
        paste_uuid: Option<&str>,
        local_paste_id: Option<i64>,
    ) -> Result<Vec<CancelledCloudOutboxEntry>> {
        let trimmed_uuid = paste_uuid.map(str::trim).filter(|s| !s.is_empty());
        let valid_local_id = local_paste_id.filter(|&id| id > 0);
        if trimmed_uuid.is_none() && valid_local_id.is_none() {
            return Ok(Vec::new());
        }
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let map_row = |row: &rusqlite::Row<'_>| -> Result<CancelledCloudOutboxEntry> {
            Ok(CancelledCloudOutboxEntry {
                id: row.get(0)?,
                account_id: row.get(1)?,
                paste_uuid: row.get(2)?,
            })
        };
        let cancelled = match (trimmed_uuid, valid_local_id) {
            (Some(uuid), Some(local_id)) => {
                let mut stmt = tx.prepare(
                    "SELECT id, accountId, pasteUuid FROM CloudOutboxEntity
                     WHERE operation != 'DELETE'
                       AND (pasteUuid = ?1 OR localPasteId = ?2)",
                )?;
                let res = stmt
                    .query_map(params![uuid, local_id], map_row)?
                    .collect::<Result<Vec<_>>>();
                res?
            }
            (Some(uuid), None) => {
                let mut stmt = tx.prepare(
                    "SELECT id, accountId, pasteUuid FROM CloudOutboxEntity
                     WHERE operation != 'DELETE'
                       AND pasteUuid = ?1",
                )?;
                let res = stmt.query_map([uuid], map_row)?.collect::<Result<Vec<_>>>();
                res?
            }
            (None, Some(local_id)) => {
                let mut stmt = tx.prepare(
                    "SELECT id, accountId, pasteUuid FROM CloudOutboxEntity
                     WHERE operation != 'DELETE'
                       AND localPasteId = ?1",
                )?;
                let res = stmt
                    .query_map([local_id], map_row)?
                    .collect::<Result<Vec<_>>>();
                res?
            }
            (None, None) => Vec::new(),
        };
        for entry in &cancelled {
            tx.execute("DELETE FROM CloudOutboxEntity WHERE id = ?1", [entry.id])?;
        }
        tx.commit()?;
        Ok(cancelled)
    }

    pub fn delete_by_id(&self, id: i64) -> Result<()> {
        self.database
            .write_connection()
            .execute("DELETE FROM CloudOutboxEntity WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn delete_by_account(&self, account_id: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        delete_by_account_in_conn(&self.database.write_connection(), account_id)
    }
}

pub(super) fn enqueue_in_conn(
    conn: &Connection,
    req: &CloudOutboxEnqueue<'_>,
) -> Result<CloudOutboxEntry> {
    require_non_blank(req.account_id, "account_id")?;
    require_non_blank(req.paste_uuid, "paste_uuid")?;

    let existing = get_in_conn(conn, req.account_id, req.paste_uuid)?;
    let Some(existing) = existing else {
        let scope = if req.operation == CloudOutboxOperation::Delete {
            &CloudTargetScope::All
        } else {
            &req.target_scope
        };
        let encoded_scope = encode_scope(scope)?;
        let local_paste_id = if req.operation == CloudOutboxOperation::Delete {
            None
        } else {
            req.local_paste_id
        };
        conn.execute(
            "INSERT INTO CloudOutboxEntity(
                accountId, pasteUuid, localPasteId, operation, targetScope, status,
                attemptCount, nextAttemptAt, lastError, version, createdAt, updatedAt
            )
            VALUES (?1, ?2, ?3, ?4, ?5, 'PENDING', 0, ?6, NULL, 0, ?7, ?7)",
            params![
                req.account_id,
                req.paste_uuid,
                local_paste_id,
                req.operation.wire_value(),
                encoded_scope,
                req.next_attempt_at,
                req.now,
            ],
        )?;
        let id = conn.last_insert_rowid();
        return get_by_id_in_conn(conn, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows);
    };

    if existing.operation == CloudOutboxOperation::Delete
        && req.operation != CloudOutboxOperation::Delete
    {
        return Ok(existing);
    }

    let next_op = match (existing.operation, req.operation) {
        (_, CloudOutboxOperation::Delete) => CloudOutboxOperation::Delete,
        (CloudOutboxOperation::Upsert, _) => CloudOutboxOperation::Upsert,
        (_, op) => op,
    };
    let next_local_paste_id = if next_op == CloudOutboxOperation::Delete {
        None
    } else {
        req.local_paste_id.or(existing.local_paste_id)
    };
    let next_scope = if next_op == CloudOutboxOperation::Delete {
        CloudTargetScope::All
    } else if req.replace_target_scope {
        req.target_scope.clone()
    } else {
        existing.target_scope.merge(&req.target_scope)
    };
    let next_attempt_count = if req.operation == CloudOutboxOperation::Delete {
        0
    } else {
        existing.attempt_count
    };
    let encoded_scope = encode_scope(&next_scope)?;

    conn.execute(
        "UPDATE CloudOutboxEntity
         SET localPasteId = ?1,
             operation = ?2,
             targetScope = ?3,
             status = 'PENDING',
             attemptCount = ?4,
             nextAttemptAt = ?5,
             lastError = NULL,
             version = version + 1,
             updatedAt = ?6
         WHERE id = ?7",
        params![
            next_local_paste_id,
            next_op.wire_value(),
            encoded_scope,
            next_attempt_count,
            req.next_attempt_at,
            req.now,
            existing.id,
        ],
    )?;
    get_by_id_in_conn(conn, existing.id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)
}

pub(super) fn complete_in_flight_in_conn(
    conn: &Connection,
    id: i64,
    expected_version: i64,
) -> Result<bool> {
    let changed = conn.execute(
        "DELETE FROM CloudOutboxEntity
         WHERE id = ?1
           AND status = 'IN_FLIGHT'
           AND version = ?2",
        params![id, expected_version],
    )?;
    Ok(changed > 0)
}

pub(super) fn delete_in_conn(conn: &Connection, account_id: &str, paste_uuid: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudOutboxEntity
         WHERE accountId = ?1
           AND pasteUuid = ?2",
        params![account_id, paste_uuid],
    )?;
    Ok(())
}

pub(super) fn delete_by_account_in_conn(conn: &Connection, account_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudOutboxEntity WHERE accountId = ?1",
        [account_id],
    )?;
    Ok(())
}

fn get_in_conn(
    conn: &Connection,
    account_id: &str,
    paste_uuid: &str,
) -> Result<Option<CloudOutboxEntry>> {
    conn.query_row(
        "SELECT id, accountId, pasteUuid, localPasteId, operation, targetScope, status,
                attemptCount, nextAttemptAt, lastError, version, createdAt, updatedAt
         FROM CloudOutboxEntity
         WHERE accountId = ?1
           AND pasteUuid = ?2",
        params![account_id, paste_uuid],
        row_to_entry,
    )
    .optional()
}

fn get_by_id_in_conn(conn: &Connection, id: i64) -> Result<Option<CloudOutboxEntry>> {
    conn.query_row(
        "SELECT id, accountId, pasteUuid, localPasteId, operation, targetScope, status,
                attemptCount, nextAttemptAt, lastError, version, createdAt, updatedAt
         FROM CloudOutboxEntity
         WHERE id = ?1",
        [id],
        row_to_entry,
    )
    .optional()
}

fn encode_scope(scope: &CloudTargetScope) -> Result<String> {
    scope
        .encode_to_json()
        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))
}

fn row_to_entry(row: &Row<'_>) -> Result<CloudOutboxEntry> {
    let raw_op: String = row.get(4)?;
    let operation = CloudOutboxOperation::from_wire(&raw_op).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            Type::Text,
            format!("unknown CloudOutboxOperation: '{raw_op}'").into(),
        )
    })?;

    let raw_scope: String = row.get(5)?;
    let target_scope = CloudTargetScope::decode_from_json(&raw_scope)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(5, Type::Text, Box::new(err)))?;

    let raw_status: String = row.get(6)?;
    let status = CloudOutboxStatus::from_wire(&raw_status).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            6,
            Type::Text,
            format!("unknown CloudOutboxStatus: '{raw_status}'").into(),
        )
    })?;

    let raw_attempts: i64 = row.get(7)?;
    let attempt_count = i32::try_from(raw_attempts).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            7,
            Type::Integer,
            format!("attemptCount out of i32 range: {raw_attempts}").into(),
        )
    })?;

    Ok(CloudOutboxEntry {
        id: row.get(0)?,
        account_id: row.get(1)?,
        paste_uuid: row.get(2)?,
        local_paste_id: row.get(3)?,
        operation,
        target_scope,
        status,
        attempt_count,
        next_attempt_at: row.get(8)?,
        last_error: row.get(9)?,
        version: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}
