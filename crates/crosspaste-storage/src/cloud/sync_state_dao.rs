//! SQLite DAO for `CloudSyncStateEntity`: per-account monotonic `lastSeq` cursor, active
//! content key ID, quota/usage snapshot, and plan metadata.

use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, Result, Row, params};

use crate::Database;
use crate::database::immediate;

use super::require_non_blank;

pub const CLOUD_PLAN_NONE: &str = "none";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudSyncState {
    pub account_id: String,
    pub last_seq: i64,
    pub last_sync_at: i64,
    pub active_key_id: Option<String>,
    pub used_bytes: i64,
    pub quota_bytes: i64,
    pub plan: String,
    pub entitlement_ends_at: Option<i64>,
    pub updated_at: i64,
}

impl CloudSyncState {
    pub fn new(account_id: impl Into<String>) -> Self {
        Self {
            account_id: account_id.into(),
            last_seq: 0,
            last_sync_at: 0,
            active_key_id: None,
            used_bytes: 0,
            quota_bytes: 0,
            plan: CLOUD_PLAN_NONE.to_owned(),
            entitlement_ends_at: None,
            updated_at: 0,
        }
    }
}

pub struct SqlCloudSyncStateDao {
    database: Arc<Database>,
}

impl SqlCloudSyncStateDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    pub fn get(&self, account_id: &str) -> Result<Option<CloudSyncState>> {
        if account_id.trim().is_empty() {
            return Ok(None);
        }
        let conn = self.database.read_connection()?;
        get_in_conn(&conn, account_id)
    }

    pub fn upsert(&self, state: &CloudSyncState) -> Result<CloudSyncState> {
        require_non_blank(&state.account_id, "account_id")?;
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "INSERT INTO CloudSyncStateEntity(
                accountId, lastSeq, lastSyncAt, activeKeyId, usedBytes,
                quotaBytes, plan, entitlementEndsAt, updatedAt
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(accountId) DO UPDATE SET
                lastSeq = MAX(CloudSyncStateEntity.lastSeq, excluded.lastSeq),
                lastSyncAt = MAX(CloudSyncStateEntity.lastSyncAt, excluded.lastSyncAt),
                activeKeyId = excluded.activeKeyId,
                usedBytes = excluded.usedBytes,
                quotaBytes = excluded.quotaBytes,
                plan = excluded.plan,
                entitlementEndsAt = excluded.entitlementEndsAt,
                updatedAt = excluded.updatedAt",
            params![
                state.account_id,
                state.last_seq,
                state.last_sync_at,
                state.active_key_id,
                state.used_bytes,
                state.quota_bytes,
                state.plan,
                state.entitlement_ends_at,
                state.updated_at,
            ],
        )?;
        let saved =
            get_in_conn(&tx, &state.account_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn advance_last_seq(
        &self,
        account_id: &str,
        last_seq: i64,
        synced_at: i64,
    ) -> Result<CloudSyncState> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let saved = advance_last_seq_in_conn(&tx, account_id, last_seq, synced_at)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn update_quota_and_plan(
        &self,
        account_id: &str,
        plan: &str,
        entitlement_ends_at: Option<i64>,
        used_bytes: i64,
        quota_bytes: i64,
        updated_at: i64,
    ) -> Result<CloudSyncState> {
        require_non_blank(account_id, "account_id")?;
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "INSERT INTO CloudSyncStateEntity(
                accountId, plan, entitlementEndsAt, usedBytes, quotaBytes, updatedAt
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(accountId) DO UPDATE SET
                plan = excluded.plan,
                entitlementEndsAt = excluded.entitlementEndsAt,
                usedBytes = excluded.usedBytes,
                quotaBytes = excluded.quotaBytes,
                updatedAt = excluded.updatedAt",
            params![
                account_id,
                plan,
                entitlement_ends_at,
                used_bytes,
                quota_bytes,
                updated_at,
            ],
        )?;
        let saved = get_in_conn(&tx, account_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn update_active_key_id(
        &self,
        account_id: &str,
        active_key_id: Option<&str>,
        updated_at: i64,
    ) -> Result<CloudSyncState> {
        require_non_blank(account_id, "account_id")?;
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "INSERT INTO CloudSyncStateEntity(accountId, activeKeyId, updatedAt)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(accountId) DO UPDATE SET
                 activeKeyId = excluded.activeKeyId,
                 updatedAt = excluded.updatedAt",
            params![account_id, active_key_id, updated_at],
        )?;
        let saved = get_in_conn(&tx, account_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn delete(&self, account_id: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        delete_in_conn(&self.database.write_connection(), account_id)
    }
}

pub(crate) fn advance_last_seq_in_conn(
    conn: &Connection,
    account_id: &str,
    last_seq: i64,
    synced_at: i64,
) -> Result<CloudSyncState> {
    require_non_blank(account_id, "account_id")?;
    conn.execute(
        "INSERT INTO CloudSyncStateEntity(accountId, lastSeq, lastSyncAt, updatedAt)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(accountId) DO UPDATE SET
             lastSeq = MAX(CloudSyncStateEntity.lastSeq, excluded.lastSeq),
             lastSyncAt = MAX(CloudSyncStateEntity.lastSyncAt, excluded.lastSyncAt),
             updatedAt = excluded.updatedAt",
        params![account_id, last_seq, synced_at, synced_at],
    )?;
    get_in_conn(conn, account_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)
}

pub(super) fn delete_in_conn(conn: &Connection, account_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudSyncStateEntity WHERE accountId = ?1",
        [account_id],
    )?;
    Ok(())
}

fn get_in_conn(conn: &Connection, account_id: &str) -> Result<Option<CloudSyncState>> {
    conn.query_row(
        "SELECT accountId, lastSeq, lastSyncAt, activeKeyId, usedBytes,
                quotaBytes, plan, entitlementEndsAt, updatedAt
         FROM CloudSyncStateEntity
         WHERE accountId = ?1",
        [account_id],
        row_to_state,
    )
    .optional()
}

fn row_to_state(row: &Row<'_>) -> Result<CloudSyncState> {
    Ok(CloudSyncState {
        account_id: row.get(0)?,
        last_seq: row.get(1)?,
        last_sync_at: row.get(2)?,
        active_key_id: row.get(3)?,
        used_bytes: row.get(4)?,
        quota_bytes: row.get(5)?,
        plan: row.get(6)?,
        entitlement_ends_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}
