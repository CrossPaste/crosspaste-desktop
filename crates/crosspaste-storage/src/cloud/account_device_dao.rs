//! SQLite DAO for `CloudAccountDeviceEntity`: per-account cloud device roster and local
//! `allowReceive` preference.

use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, Result, Row, params, params_from_iter};

use crate::Database;
use crate::database::immediate;
use crate::paste::in_list;

use super::require_non_blank;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAccountDeviceRecord {
    pub account_id: String,
    pub app_instance_id: String,
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub last_seen_at: i64,
    pub is_current: bool,
    pub is_owner: bool,
    pub allow_receive: bool,
    pub updated_at: i64,
}

pub struct SqlCloudAccountDeviceDao {
    database: Arc<Database>,
}

impl SqlCloudAccountDeviceDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    pub fn upsert(&self, record: &CloudAccountDeviceRecord) -> Result<()> {
        validate_record(record)?;
        let conn = self.database.write_connection();
        upsert_in_conn(&conn, record)
    }

    /// Atomically replaces the cached device roster for `account_id`, preserving each retained
    /// device's local `allowReceive` preference across server refreshes.
    pub fn replace_devices_for_account(
        &self,
        account_id: &str,
        devices: &[CloudAccountDeviceRecord],
        updated_at: i64,
    ) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        for device in devices {
            if device.account_id != account_id {
                return Err(rusqlite::Error::InvalidParameterName(format!(
                    "device account_id '{}' does not match '{account_id}'",
                    device.account_id
                )));
            }
            validate_record(device)?;
        }

        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        if devices.is_empty() {
            delete_by_account_in_conn(&tx, account_id)?;
        } else {
            let mut keep_ids: Vec<&str> = Vec::with_capacity(devices.len());
            for device in devices {
                let mut stamped = device.clone();
                stamped.updated_at = updated_at;
                upsert_in_conn(&tx, &stamped)?;
                if !keep_ids.contains(&device.app_instance_id.as_str()) {
                    keep_ids.push(device.app_instance_id.as_str());
                }
            }
            let placeholders = in_list(2, keep_ids.len());
            let sql = format!(
                "DELETE FROM CloudAccountDeviceEntity
WHERE accountId = ?1
  AND appInstanceId NOT IN {placeholders}"
            );
            let mut query_params: Vec<&dyn rusqlite::ToSql> =
                Vec::with_capacity(keep_ids.len() + 1);
            query_params.push(&account_id);
            for id in &keep_ids {
                query_params.push(id);
            }
            tx.execute(&sql, params_from_iter(query_params))?;
        }
        tx.commit()
    }

    pub fn update_allow_receive(
        &self,
        account_id: &str,
        app_instance_id: &str,
        allow_receive: bool,
        updated_at: i64,
    ) -> Result<bool> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(app_instance_id, "app_instance_id")?;
        let changed = self.database.write_connection().execute(
            "UPDATE CloudAccountDeviceEntity
SET allowReceive = ?1,
    updatedAt = ?2
WHERE accountId = ?3
  AND appInstanceId = ?4",
            params![allow_receive, updated_at, account_id, app_instance_id],
        )?;
        Ok(changed > 0)
    }

    pub fn get(
        &self,
        account_id: &str,
        app_instance_id: &str,
    ) -> Result<Option<CloudAccountDeviceRecord>> {
        if account_id.trim().is_empty() || app_instance_id.trim().is_empty() {
            return Ok(None);
        }
        self.database
            .read_connection()?
            .query_row(
                "SELECT accountId, appInstanceId, deviceId, deviceName, platform,
                        lastSeenAt, isCurrent, isOwner, allowReceive, updatedAt
                 FROM CloudAccountDeviceEntity
                 WHERE accountId = ?1
                   AND appInstanceId = ?2",
                params![account_id, app_instance_id],
                row_to_record,
            )
            .optional()
    }

    pub fn find_any_by_app_instance_id(
        &self,
        app_instance_id: &str,
    ) -> Result<Option<CloudAccountDeviceRecord>> {
        if app_instance_id.trim().is_empty() {
            return Ok(None);
        }
        self.database
            .read_connection()?
            .query_row(
                "SELECT accountId, appInstanceId, deviceId, deviceName, platform,
                        lastSeenAt, isCurrent, isOwner, allowReceive, updatedAt
                 FROM CloudAccountDeviceEntity
                 WHERE appInstanceId = ?1
                 ORDER BY updatedAt DESC
                 LIMIT 1",
                [app_instance_id],
                row_to_record,
            )
            .optional()
    }

    pub fn list_by_account(&self, account_id: &str) -> Result<Vec<CloudAccountDeviceRecord>> {
        if account_id.trim().is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT accountId, appInstanceId, deviceId, deviceName, platform,
                    lastSeenAt, isCurrent, isOwner, allowReceive, updatedAt
             FROM CloudAccountDeviceEntity
             WHERE accountId = ?1
             ORDER BY isCurrent DESC, lastSeenAt DESC, appInstanceId ASC",
        )?;
        stmt.query_map([account_id], row_to_record)?.collect()
    }

    pub fn delete_by_app_instance_id(&self, account_id: &str, app_instance_id: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(app_instance_id, "app_instance_id")?;
        self.database.write_connection().execute(
            "DELETE FROM CloudAccountDeviceEntity
             WHERE accountId = ?1
               AND appInstanceId = ?2",
            params![account_id, app_instance_id],
        )?;
        Ok(())
    }

    pub fn delete_by_device_id(&self, account_id: &str, device_id: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        require_non_blank(device_id, "device_id")?;
        self.database.write_connection().execute(
            "DELETE FROM CloudAccountDeviceEntity
             WHERE accountId = ?1
               AND deviceId = ?2",
            params![account_id, device_id],
        )?;
        Ok(())
    }

    pub fn delete_by_account(&self, account_id: &str) -> Result<()> {
        require_non_blank(account_id, "account_id")?;
        delete_by_account_in_conn(&self.database.write_connection(), account_id)
    }
}

pub(super) fn delete_by_account_in_conn(conn: &Connection, account_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudAccountDeviceEntity WHERE accountId = ?1",
        [account_id],
    )?;
    Ok(())
}

fn upsert_in_conn(conn: &Connection, record: &CloudAccountDeviceRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO CloudAccountDeviceEntity(
            accountId, appInstanceId, deviceId, deviceName, platform,
            lastSeenAt, isCurrent, isOwner, allowReceive, updatedAt
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
        ON CONFLICT(accountId, appInstanceId) DO UPDATE SET
            deviceId = excluded.deviceId,
            deviceName = excluded.deviceName,
            platform = excluded.platform,
            lastSeenAt = excluded.lastSeenAt,
            isCurrent = excluded.isCurrent,
            isOwner = excluded.isOwner,
            updatedAt = excluded.updatedAt",
        params![
            record.account_id,
            record.app_instance_id,
            record.device_id,
            record.device_name,
            record.platform,
            record.last_seen_at,
            record.is_current,
            record.is_owner,
            record.allow_receive,
            record.updated_at,
        ],
    )?;
    Ok(())
}

fn validate_record(record: &CloudAccountDeviceRecord) -> Result<()> {
    require_non_blank(&record.account_id, "account_id")?;
    require_non_blank(&record.app_instance_id, "app_instance_id")?;
    require_non_blank(&record.device_id, "device_id")?;
    require_non_blank(&record.platform, "platform")
}

fn row_to_record(row: &Row<'_>) -> Result<CloudAccountDeviceRecord> {
    Ok(CloudAccountDeviceRecord {
        account_id: row.get(0)?,
        app_instance_id: row.get(1)?,
        device_id: row.get(2)?,
        device_name: row.get(3)?,
        platform: row.get(4)?,
        last_seen_at: row.get(5)?,
        is_current: row.get(6)?,
        is_owner: row.get(7)?,
        allow_receive: row.get(8)?,
        updated_at: row.get(9)?,
    })
}
