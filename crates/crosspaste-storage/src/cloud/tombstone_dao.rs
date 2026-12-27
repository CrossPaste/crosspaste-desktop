//! SQLite DAO for `CloudTombstoneEntity`: account-scoped 30-day deletion tombstones
//! `(accountId, pasteUuid, deletedAt)` preventing cross-channel resurrection when LAN deliveries
//! arrive out of order after a cloud delete tombstone.

use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, Result, Row, params};

use crate::Database;

use super::require_non_blank;

/// Default retention window for local cloud deletion tombstones (30 days in milliseconds).
pub const DEFAULT_TOMBSTONE_RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudTombstone {
    pub account_id: String,
    pub paste_uuid: String,
    pub deleted_at: i64,
}

pub struct SqlCloudTombstoneDao {
    database: Arc<Database>,
}

impl SqlCloudTombstoneDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    pub fn upsert(&self, account_id: &str, paste_uuid: &str, deleted_at: i64) -> Result<()> {
        upsert_in_conn(
            &self.database.write_connection(),
            account_id,
            paste_uuid,
            deleted_at,
        )
    }

    pub fn exists(&self, account_id: &str, paste_uuid: &str) -> Result<bool> {
        if account_id.trim().is_empty() || paste_uuid.trim().is_empty() {
            return Ok(false);
        }
        self.database.read_connection()?.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM CloudTombstoneEntity
                WHERE accountId = ?1
                  AND pasteUuid = ?2
            ) AS isExist",
            params![account_id, paste_uuid],
            |row| row.get(0),
        )
    }

    pub fn get(&self, account_id: &str, paste_uuid: &str) -> Result<Option<CloudTombstone>> {
        if account_id.trim().is_empty() || paste_uuid.trim().is_empty() {
            return Ok(None);
        }
        self.database
            .read_connection()?
            .query_row(
                "SELECT accountId, pasteUuid, deletedAt
                 FROM CloudTombstoneEntity
                 WHERE accountId = ?1
                   AND pasteUuid = ?2",
                params![account_id, paste_uuid],
                row_to_tombstone,
            )
            .optional()
    }

    pub fn list_by_account(&self, account_id: &str, limit: i64) -> Result<Vec<CloudTombstone>> {
        if account_id.trim().is_empty() || limit <= 0 {
            return Ok(Vec::new());
        }
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT accountId, pasteUuid, deletedAt
             FROM CloudTombstoneEntity
             WHERE accountId = ?1
             ORDER BY deletedAt DESC, pasteUuid ASC
             LIMIT ?2",
        )?;
        stmt.query_map(params![account_id, limit], row_to_tombstone)?
            .collect()
    }

    pub fn count_by_account(&self, account_id: &str) -> Result<i64> {
        if account_id.trim().is_empty() {
            return Ok(0);
        }
        self.database.read_connection()?.query_row(
            "SELECT count(*) FROM CloudTombstoneEntity WHERE accountId = ?1",
            [account_id],
            |row| row.get(0),
        )
    }

    pub fn prune_older_than(&self, account_id: &str, cutoff_timestamp: i64) -> Result<usize> {
        require_non_blank(account_id, "account_id")?;
        self.database.write_connection().execute(
            "DELETE FROM CloudTombstoneEntity
             WHERE accountId = ?1
               AND deletedAt < ?2",
            params![account_id, cutoff_timestamp],
        )
    }

    pub fn prune_all_older_than(&self, cutoff_timestamp: i64) -> Result<usize> {
        self.database.write_connection().execute(
            "DELETE FROM CloudTombstoneEntity WHERE deletedAt < ?1",
            [cutoff_timestamp],
        )
    }

    pub fn delete_by_account(&self, account_id: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        delete_by_account_in_conn(&self.database.write_connection(), account_id)
    }
}

pub(super) fn upsert_in_conn(
    conn: &Connection,
    account_id: &str,
    paste_uuid: &str,
    deleted_at: i64,
) -> Result<()> {
    require_non_blank(account_id, "account_id")?;
    require_non_blank(paste_uuid, "paste_uuid")?;
    conn.execute(
        "INSERT INTO CloudTombstoneEntity(accountId, pasteUuid, deletedAt)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(accountId, pasteUuid) DO UPDATE SET
             deletedAt = MAX(CloudTombstoneEntity.deletedAt, excluded.deletedAt)",
        params![account_id, paste_uuid, deleted_at],
    )?;
    Ok(())
}

pub(super) fn delete_by_account_in_conn(conn: &Connection, account_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudTombstoneEntity WHERE accountId = ?1",
        [account_id],
    )?;
    Ok(())
}

fn row_to_tombstone(row: &Row<'_>) -> Result<CloudTombstone> {
    Ok(CloudTombstone {
        account_id: row.get(0)?,
        paste_uuid: row.get(1)?,
        deleted_at: row.get(2)?,
    })
}
