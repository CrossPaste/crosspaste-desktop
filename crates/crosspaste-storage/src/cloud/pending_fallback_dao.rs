//! SQLite DAO for `CloudPendingFallbackEntity`: persists recoverable cloud manifest/blob
//! references when a matching LAN receive is currently in `LOADING` state, allowing automatic
//! cloud takeover if the LAN transfer fails or is interrupted.

use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, Result, Row, params};

use crate::Database;
use crate::database::immediate;

use super::require_non_blank;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudPendingFallback {
    pub account_id: String,
    pub paste_uuid: String,
    pub local_paste_id: Option<i64>,
    pub cloud_item_id: String,
    pub seq: i64,
    pub key_id: String,
    pub origin_app_instance_id: String,
    pub manifest_json: String,
    pub blobs_json: String,
    pub created_at: i64,
    pub updated_at: i64,
}

pub struct SqlCloudPendingFallbackDao {
    database: Arc<Database>,
}

impl SqlCloudPendingFallbackDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    /// Upserts a pending fallback record in an `IMMEDIATE` transaction, ignoring stale updates
    /// whose `seq` is strictly smaller than the already-stored record.
    pub fn upsert(&self, fallback: &CloudPendingFallback) -> Result<CloudPendingFallback> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let saved = upsert_in_conn(&tx, fallback)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn get(&self, account_id: &str, paste_uuid: &str) -> Result<Option<CloudPendingFallback>> {
        if account_id.trim().is_empty() || paste_uuid.trim().is_empty() {
            return Ok(None);
        }
        let conn = self.database.read_connection()?;
        get_in_conn(&conn, account_id, paste_uuid)
    }

    pub fn list_by_local_paste_id(&self, local_paste_id: i64) -> Result<Vec<CloudPendingFallback>> {
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT accountId, pasteUuid, localPasteId, cloudItemId, seq, keyId,
                    originAppInstanceId, manifestJson, blobsJson, createdAt, updatedAt
             FROM CloudPendingFallbackEntity
             WHERE localPasteId = ?1
             ORDER BY createdAt ASC, pasteUuid ASC",
        )?;
        stmt.query_map([local_paste_id], row_to_fallback)?.collect()
    }

    pub fn list_by_account(&self, account_id: &str) -> Result<Vec<CloudPendingFallback>> {
        if account_id.trim().is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT accountId, pasteUuid, localPasteId, cloudItemId, seq, keyId,
                    originAppInstanceId, manifestJson, blobsJson, createdAt, updatedAt
             FROM CloudPendingFallbackEntity
             WHERE accountId = ?1
             ORDER BY createdAt ASC, pasteUuid ASC",
        )?;
        stmt.query_map([account_id], row_to_fallback)?.collect()
    }

    pub fn delete(&self, account_id: &str, paste_uuid: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(paste_uuid, "paste_uuid")?;
        delete_in_conn(&self.database.write_connection(), account_id, paste_uuid)
    }

    pub fn delete_by_local_paste_id(&self, local_paste_id: i64) -> Result<()> {
        delete_by_local_paste_id_in_conn(&self.database.write_connection(), local_paste_id)
    }

    pub fn delete_by_account(&self, account_id: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        delete_by_account_in_conn(&self.database.write_connection(), account_id)
    }

    pub fn delete_older_than(&self, account_id: &str, cutoff_timestamp: i64) -> Result<usize> {
        require_non_blank(account_id, "account_id")?;
        self.database.write_connection().execute(
            "DELETE FROM CloudPendingFallbackEntity
             WHERE accountId = ?1
               AND createdAt < ?2",
            params![account_id, cutoff_timestamp],
        )
    }
}

pub(crate) fn upsert_in_conn(
    conn: &Connection,
    fallback: &CloudPendingFallback,
) -> Result<CloudPendingFallback> {
    require_non_blank(&fallback.account_id, "account_id")?;
    require_non_blank(&fallback.paste_uuid, "paste_uuid")?;
    require_non_blank(&fallback.cloud_item_id, "cloud_item_id")?;

    if let Some(existing) = get_in_conn(conn, &fallback.account_id, &fallback.paste_uuid)?
        && existing.seq > fallback.seq
    {
        return Ok(existing);
    }

    conn.execute(
        "INSERT INTO CloudPendingFallbackEntity(
            accountId, pasteUuid, localPasteId, cloudItemId, seq, keyId,
            originAppInstanceId, manifestJson, blobsJson, createdAt, updatedAt
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
        ON CONFLICT(accountId, pasteUuid) DO UPDATE SET
            localPasteId = excluded.localPasteId,
            cloudItemId = excluded.cloudItemId,
            seq = excluded.seq,
            keyId = excluded.keyId,
            originAppInstanceId = excluded.originAppInstanceId,
            manifestJson = excluded.manifestJson,
            blobsJson = excluded.blobsJson,
            updatedAt = excluded.updatedAt",
        params![
            fallback.account_id,
            fallback.paste_uuid,
            fallback.local_paste_id,
            fallback.cloud_item_id,
            fallback.seq,
            fallback.key_id,
            fallback.origin_app_instance_id,
            fallback.manifest_json,
            fallback.blobs_json,
            fallback.created_at,
            fallback.updated_at,
        ],
    )?;

    get_in_conn(conn, &fallback.account_id, &fallback.paste_uuid)?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)
}

pub(super) fn delete_in_conn(conn: &Connection, account_id: &str, paste_uuid: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudPendingFallbackEntity
         WHERE accountId = ?1
           AND pasteUuid = ?2",
        params![account_id, paste_uuid],
    )?;
    Ok(())
}

pub(super) fn delete_by_local_paste_id_in_conn(
    conn: &Connection,
    local_paste_id: i64,
) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudPendingFallbackEntity WHERE localPasteId = ?1",
        [local_paste_id],
    )?;
    Ok(())
}

pub(super) fn delete_by_account_in_conn(conn: &Connection, account_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudPendingFallbackEntity WHERE accountId = ?1",
        [account_id],
    )?;
    Ok(())
}

fn get_in_conn(
    conn: &Connection,
    account_id: &str,
    paste_uuid: &str,
) -> Result<Option<CloudPendingFallback>> {
    conn.query_row(
        "SELECT accountId, pasteUuid, localPasteId, cloudItemId, seq, keyId,
                originAppInstanceId, manifestJson, blobsJson, createdAt, updatedAt
         FROM CloudPendingFallbackEntity
         WHERE accountId = ?1
           AND pasteUuid = ?2",
        params![account_id, paste_uuid],
        row_to_fallback,
    )
    .optional()
}

fn row_to_fallback(row: &Row<'_>) -> Result<CloudPendingFallback> {
    Ok(CloudPendingFallback {
        account_id: row.get(0)?,
        paste_uuid: row.get(1)?,
        local_paste_id: row.get(2)?,
        cloud_item_id: row.get(3)?,
        seq: row.get(4)?,
        key_id: row.get(5)?,
        origin_app_instance_id: row.get(6)?,
        manifest_json: row.get(7)?,
        blobs_json: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}
