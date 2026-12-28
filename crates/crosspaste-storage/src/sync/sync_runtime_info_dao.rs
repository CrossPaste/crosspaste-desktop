//! Port of Kotlin `SqlSyncRuntimeInfoDao` (`SyncRuntimeInfoDatabase.sq`). Kotlin serializes
//! writes with a `Mutex` around each transaction; here the write connection's lock does that
//! while reads run concurrently on the bounded read-only pool.
//! `getAllSyncRuntimeInfosFlow` is [`SqlSyncRuntimeInfoDao::subscribe`] (which says when the
//! table changed, as SQLDelight's query flow re-runs on a change) plus a re-read with
//! `get_all_sync_runtime_infos`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_core::platform::Platform;
use crosspaste_core::time::now_epoch_millis;
use rusqlite::{Connection, OptionalExtension, Result, Row, params};
use tokio::sync::watch;

use super::sync_runtime_info::host_info_list_equal;
use super::{ConnectInfo, SyncRuntimeInfo, sync_state};
use crate::Database;
use crate::database::immediate;

pub struct SqlSyncRuntimeInfoDao {
    database: Arc<Database>,
    /// Devices whose corrupted `hostInfo` was already logged (Kotlin
    /// `warnedCorruptedHostInfo`), so a bad row warns once per process, not on every read.
    warned_corrupted_host_info: Mutex<HashSet<String>>,
    /// Bumped after every committed write that changed a row.
    changes: watch::Sender<u64>,
}

impl SqlSyncRuntimeInfoDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self {
            database,
            warned_corrupted_host_info: Mutex::new(HashSet::new()),
            changes: watch::Sender::new(0),
        }
    }

    /// The database the devices are stored in, shared with the other DAOs.
    pub fn database(&self) -> &Arc<Database> {
        &self.database
    }

    /// Notified after every write that changed a row (the trigger of Kotlin's
    /// `getAllSyncRuntimeInfosFlow`): re-read the list when it fires.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn notify_changed(&self) {
        self.changes.send_modify(|version| *version += 1);
    }

    /// Every known device, newest first.
    pub fn get_all_sync_runtime_infos(&self) -> Result<Vec<SyncRuntimeInfo>> {
        let conn = self.database.read_connection()?;
        let mut statement =
            conn.prepare("SELECT * FROM SyncRuntimeInfoEntity ORDER BY createTime DESC")?;
        statement.query_map([], |row| self.mapper(row))?.collect()
    }

    pub fn get_sync_runtime_info(&self, app_instance_id: &str) -> Result<Option<SyncRuntimeInfo>> {
        let conn = self.database.read_connection()?;
        get_in(&conn, app_instance_id, |row| self.mapper(row))
    }

    /// Returns the `appInstanceId`s of all LAN peers with `allowSend = 0` without hydrating full
    /// `SyncRuntimeInfo` rows.
    pub fn get_disallowed_send_peer_ids(&self) -> Result<HashSet<String>> {
        let conn = self.database.read_connection()?;
        let mut statement =
            conn.prepare("SELECT appInstanceId FROM SyncRuntimeInfoEntity WHERE allowSend = 0")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut disallowed = HashSet::new();
        for row in rows {
            disallowed.insert(row?);
        }
        Ok(disallowed)
    }

    /// Saves the connect address and state (and the port). Returns whether a row changed
    /// (Kotlin returns its `appInstanceId`, or null).
    pub fn update_connect_info(&self, info: &SyncRuntimeInfo) -> Result<bool> {
        self.update(
            "UPDATE SyncRuntimeInfoEntity SET
  port = ?,
  connectNetworkPrefixLength = ?,
  connectHostAddress = ?,
  connectState = ?,
  modifyTime = ?
WHERE appInstanceId = ?",
            params![
                info.port,
                info.connect_network_prefix_length,
                info.connect_host_address,
                info.connect_state,
                now_epoch_millis(),
                info.app_instance_id,
            ],
        )
    }

    /// Apply a verified endpoint to the same device record and connection that were probed.
    /// Discovery can race an authenticated heartbeat or device removal.
    pub fn update_discovered_endpoint(
        &self,
        previous: &SyncRuntimeInfo,
        host: &HostInfo,
        port: u16,
    ) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let Some(current) = get_in(&tx, &previous.app_instance_id, |row| self.mapper(row))? else {
            return Ok(false);
        };
        if current.create_time != previous.create_time
            || current.port != previous.port
            || current.connect_state != previous.connect_state
            || current.connect_host_address != previous.connect_host_address
            || current.connect_network_prefix_length != previous.connect_network_prefix_length
        {
            return Ok(false);
        }
        let now = now_epoch_millis();
        let hosts = HostInfo::merge_recent(
            &current.host_info_list,
            std::slice::from_ref(host),
            now,
            HostInfo::MAX_RECENT,
        );
        tx.execute(
            "UPDATE SyncRuntimeInfoEntity SET hostInfo = ?, port = ?, connectHostAddress = ?,
             connectNetworkPrefixLength = ?, connectState = ?, modifyTime = ? WHERE appInstanceId = ?",
            params![host_info_json(&hosts), port, host.host_address, host.network_prefix_length,
                sync_state::CONNECTED, now, previous.app_instance_id],
        )?;
        tx.commit()?;
        drop(conn);
        self.notify_changed();
        Ok(true)
    }

    pub fn update_allow_receive(&self, info: &SyncRuntimeInfo) -> Result<bool> {
        self.update(
            "UPDATE SyncRuntimeInfoEntity SET
  allowReceive = ?,
  modifyTime = ?
WHERE appInstanceId = ?",
            params![info.allow_receive, now_epoch_millis(), info.app_instance_id],
        )
    }

    pub fn update_allow_send(&self, info: &SyncRuntimeInfo) -> Result<bool> {
        self.update(
            "UPDATE SyncRuntimeInfoEntity SET
  allowSend = ?,
  modifyTime = ?
WHERE appInstanceId = ?",
            params![info.allow_send, now_epoch_millis(), info.app_instance_id],
        )
    }

    pub fn update_note_name(&self, info: &SyncRuntimeInfo) -> Result<bool> {
        self.update(
            "UPDATE SyncRuntimeInfoEntity SET
  noteName = ?,
  modifyTime = ?
WHERE appInstanceId = ?",
            params![info.note_name, now_epoch_millis(), info.app_instance_id],
        )
    }

    /// Kotlin `updateTemplate`.
    fn update(&self, sql: &str, params: impl rusqlite::Params) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let changed = tx.execute(sql, params)? > 0;
        tx.commit()?;
        if changed {
            self.notify_changed();
        }
        Ok(changed)
    }

    pub fn delete_sync_runtime_info(&self, app_instance_id: &str) -> Result<()> {
        // One statement: no transaction needed (Kotlin wraps it in one)
        let deleted = self.database.write_connection().execute(
            "DELETE FROM SyncRuntimeInfoEntity WHERE appInstanceId = ?",
            [app_instance_id],
        )?;
        if deleted > 0 {
            self.notify_changed();
        }
        Ok(())
    }

    /// Records what `sync_info` says about a device, inserting it if new. Host lists are
    /// merged newest first and capped (`HostInfo.mergeRecent`), so addresses a device no
    /// longer uses age out. Without `connect_info` (an mDNS re-advertisement) the stored
    /// connect address and state are kept; with it the device is marked connected on that
    /// address. Nothing is written when nothing changed.
    ///
    /// Kotlin: only for `GeneralSyncManager`; others go through `SyncManager.updateSyncInfo`,
    /// which also refreshes the connect state.
    pub fn insert_or_update_sync_info(
        &self,
        sync_info: &SyncInfo,
        connect_info: Option<&ConnectInfo>,
    ) -> Result<()> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let now = now_epoch_millis();
        let app_info = &sync_info.app_info;
        let endpoint_info = &sync_info.endpoint_info;
        let platform = &endpoint_info.platform;
        let existing = get_in(&tx, &app_info.app_instance_id, |row| self.mapper(row))?;

        if let Some(existing) = existing {
            // Recency-ordered, capacity-capped merge (LRU) instead of an unbounded union
            let host_info_list = HostInfo::merge_recent(
                &existing.host_info_list,
                &endpoint_info.host_info_list,
                now,
                HostInfo::MAX_RECENT,
            );
            // Without connect info, keep the connect address: a peer's IP-change broadcast
            // must not wipe it and force a visible disconnect. The state is kept by the -1
            // sentinel in the UPDATE.
            let connect_network_prefix_length = connect_info
                .map(|c| c.network_prefix_length)
                .or(existing.connect_network_prefix_length);
            let connect_host_address = connect_info
                .map(|c| c.host_address.clone())
                .or_else(|| existing.connect_host_address.clone());
            let connect_state = if connect_info.is_some() {
                sync_state::CONNECTED
            } else {
                -1
            };

            let host_info_changed =
                !host_info_list_equal(&existing.host_info_list, &host_info_list);
            let sync_info_changed = existing.diff_sync_info(sync_info);
            let connect_changed = connect_info.is_some()
                && (existing.connect_host_address != connect_host_address
                    || existing.connect_network_prefix_length != connect_network_prefix_length
                    || existing.connect_state != connect_state);
            if !host_info_changed && !sync_info_changed && !connect_changed {
                // Nothing written: the transaction drops and rolls back
                return Ok(());
            }

            tx.execute(
                "UPDATE SyncRuntimeInfoEntity SET
  appVersion = ?1,
  userName = ?2,
  deviceId = ?3,
  deviceName = ?4,
  platformName = ?5,
  platformArch = ?6,
  platformBitMode = ?7,
  platformVersion = ?8,
  hostInfo = ?9,
  port = CASE WHEN ?10 != 0 THEN ?10 ELSE port END,
  connectNetworkPrefixLength = ?11,
  connectHostAddress = ?12,
  connectState = CASE WHEN ?13 >= 0 THEN ?13 ELSE connectState END,
  modifyTime = ?14
WHERE appInstanceId = ?15",
                params![
                    app_info.app_version,
                    app_info.user_name,
                    endpoint_info.device_id,
                    endpoint_info.device_name,
                    platform.name,
                    platform.arch,
                    platform.bit_mode,
                    platform.version,
                    host_info_json(&host_info_list),
                    endpoint_info.port,
                    connect_network_prefix_length,
                    connect_host_address,
                    connect_state,
                    now,
                    app_info.app_instance_id,
                ],
            )?;
        } else {
            let connect_state = if connect_info.is_some() {
                sync_state::CONNECTED
            } else {
                sync_state::DISCONNECTED
            };
            // Stamp and cap on first insert too, so a peer can't seed an unbounded list
            let host_info_list = HostInfo::merge_recent(
                &[],
                &endpoint_info.host_info_list,
                now,
                HostInfo::MAX_RECENT,
            );
            tx.execute(
                "INSERT INTO SyncRuntimeInfoEntity(
  appInstanceId,
  appVersion,
  userName,
  deviceId,
  deviceName,
  platformName,
  platformArch,
  platformBitMode,
  platformVersion,
  hostInfo,
  port,
  connectNetworkPrefixLength,
  connectHostAddress,
  connectState,
  createTime,
  modifyTime
)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    app_info.app_instance_id,
                    app_info.app_version,
                    app_info.user_name,
                    endpoint_info.device_id,
                    endpoint_info.device_name,
                    platform.name,
                    platform.arch,
                    platform.bit_mode,
                    platform.version,
                    host_info_json(&host_info_list),
                    endpoint_info.port,
                    connect_info.map(|c| c.network_prefix_length),
                    connect_info.map(|c| c.host_address.as_str()),
                    connect_state,
                    now,
                    now,
                ],
            )?;
        }
        tx.commit()?;
        self.notify_changed();
        Ok(())
    }

    /// Atomically inserts a new unpaired peer or updates an existing unpaired peer's endpoint
    /// in place within a single transaction, clearing cached `connectHostAddress` /
    /// `connectNetworkPrefixLength` while preserving local user settings (`noteName`,
    /// `allowSend`, `allowReceive`).
    ///
    /// Returns `Ok(true)` if an existing row was updated in place, `Ok(false)` if a new row
    /// was inserted.
    pub fn replace_unpaired_sync_info(&self, sync_info: &SyncInfo) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let now = now_epoch_millis();
        let app_info = &sync_info.app_info;
        let endpoint_info = &sync_info.endpoint_info;
        let platform = &endpoint_info.platform;
        let host_info_list = HostInfo::merge_recent(
            &[],
            &endpoint_info.host_info_list,
            now,
            HostInfo::MAX_RECENT,
        );

        let updated = tx.execute(
            "UPDATE SyncRuntimeInfoEntity SET
  appVersion = ?1,
  userName = ?2,
  deviceId = ?3,
  deviceName = ?4,
  platformName = ?5,
  platformArch = ?6,
  platformBitMode = ?7,
  platformVersion = ?8,
  hostInfo = ?9,
  port = CASE WHEN ?10 != 0 THEN ?10 ELSE port END,
  connectNetworkPrefixLength = NULL,
  connectHostAddress = NULL,
  connectState = ?11,
  modifyTime = ?12
WHERE appInstanceId = ?13",
            params![
                app_info.app_version,
                app_info.user_name,
                endpoint_info.device_id,
                endpoint_info.device_name,
                platform.name,
                platform.arch,
                platform.bit_mode,
                platform.version,
                host_info_json(&host_info_list),
                endpoint_info.port,
                sync_state::DISCONNECTED,
                now,
                app_info.app_instance_id,
            ],
        )?;

        if updated == 0 {
            tx.execute(
                "INSERT INTO SyncRuntimeInfoEntity(
  appInstanceId,
  appVersion,
  userName,
  deviceId,
  deviceName,
  platformName,
  platformArch,
  platformBitMode,
  platformVersion,
  hostInfo,
  port,
  connectNetworkPrefixLength,
  connectHostAddress,
  connectState,
  createTime,
  modifyTime
)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?, ?)",
                params![
                    app_info.app_instance_id,
                    app_info.app_version,
                    app_info.user_name,
                    endpoint_info.device_id,
                    endpoint_info.device_name,
                    platform.name,
                    platform.arch,
                    platform.bit_mode,
                    platform.version,
                    host_info_json(&host_info_list),
                    endpoint_info.port,
                    sync_state::DISCONNECTED,
                    now,
                    now,
                ],
            )?;
        }

        tx.commit()?;
        self.notify_changed();
        Ok(updated > 0)
    }

    /// Kotlin `SyncRuntimeInfo.mapper`, over the columns of `SELECT *` in table order. The
    /// integer columns narrow as Kotlin's `toInt`/`toShort` do.
    fn mapper(&self, row: &Row) -> Result<SyncRuntimeInfo> {
        let app_instance_id: String = row.get(0)?;
        let host_info_list =
            self.decode_host_info_list(&app_instance_id, &row.get::<_, String>(9)?);
        Ok(SyncRuntimeInfo {
            app_version: row.get(1)?,
            user_name: row.get(2)?,
            device_id: row.get(3)?,
            device_name: row.get(4)?,
            platform: Platform {
                name: row.get(5)?,
                arch: row.get(6)?,
                bit_mode: row.get::<_, i64>(7)? as i32,
                version: row.get(8)?,
            },
            host_info_list,
            port: row.get::<_, i64>(10)? as i32,
            note_name: row.get(11)?,
            connect_network_prefix_length: row.get::<_, Option<i64>>(12)?.map(|p| p as i16),
            connect_host_address: row.get(13)?,
            connect_state: row.get::<_, i64>(14)? as i32,
            allow_send: row.get(15)?,
            allow_receive: row.get(16)?,
            create_time: row.get(17)?,
            modify_time: row.get(18)?,
            app_instance_id,
        })
    }

    /// One undecodable `hostInfo` must not fail the whole device list: the row keeps its
    /// record and trust with no addresses, and the next discovery or sync write restores
    /// them. The log names only a prefix of the id, never the stored addresses.
    fn decode_host_info_list(&self, app_instance_id: &str, host_info: &str) -> Vec<HostInfo> {
        serde_json::from_str(host_info).unwrap_or_else(|e| {
            let first_warning = self
                .warned_corrupted_host_info
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(app_instance_id.to_string());
            if first_warning {
                let short_id: String = app_instance_id.chars().take(8).collect();
                tracing::warn!(
                    "Corrupted hostInfo JSON ({:?}) for appInstanceId={short_id}..., degrading to empty host list",
                    e.classify()
                );
            }
            Vec::new()
        })
    }
}

fn get_in(
    conn: &Connection,
    app_instance_id: &str,
    from_row: impl FnOnce(&Row) -> Result<SyncRuntimeInfo>,
) -> Result<Option<SyncRuntimeInfo>> {
    conn.query_row(
        "SELECT * FROM SyncRuntimeInfoEntity WHERE appInstanceId = ?",
        [app_instance_id],
        from_row,
    )
    .optional()
}

/// The `hostInfo` column: the host list as the wire JSON of `HostInfo`.
fn host_info_json(host_info_list: &[HostInfo]) -> String {
    serde_json::to_string(host_info_list).expect("host info serializes")
}

/// Ports of Kotlin `SyncRuntimeInfoDaoTest`. Its `Flow` cases become plain reads after each
/// write; "no emission" becomes an unchanged `modifyTime`.
#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::EndpointInfo;

    use super::*;

    const ID: &str = "test-instance-1";

    fn host(prefix: i16, address: &str) -> HostInfo {
        HostInfo {
            network_prefix_length: prefix,
            host_address: address.into(),
            last_seen: 0,
        }
    }

    fn sync_info() -> SyncInfo {
        SyncInfo {
            app_info: AppInfo {
                app_instance_id: ID.into(),
                app_version: "1.0.0".into(),
                app_revision: "12345".into(),
                user_name: "testUser".into(),
                pairing_version: None,
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: "device-123".into(),
                device_name: "TestDevice".into(),
                platform: Platform {
                    name: "TestOS".into(),
                    arch: "x64".into(),
                    bit_mode: 64,
                    version: "1.0".into(),
                },
                host_info_list: vec![host(32, "192.168.1.100")],
                port: 8080,
            },
        }
    }

    fn with_hosts(hosts: Vec<HostInfo>) -> SyncInfo {
        let mut info = sync_info();
        info.endpoint_info.host_info_list = hosts;
        info
    }

    fn numbered_hosts(prefix: &str) -> Vec<HostInfo> {
        (1..=HostInfo::MAX_RECENT)
            .map(|i| host(24, &format!("{prefix}{i}")))
            .collect()
    }

    fn dao() -> SqlSyncRuntimeInfoDao {
        SqlSyncRuntimeInfoDao::new(Arc::new(Database::open_in_memory().unwrap()))
    }

    fn stored(dao: &SqlSyncRuntimeInfoDao) -> SyncRuntimeInfo {
        dao.get_sync_runtime_info(ID).unwrap().unwrap()
    }

    fn stored_without_note(dao: &SqlSyncRuntimeInfoDao) -> SyncRuntimeInfo {
        SyncRuntimeInfo {
            note_name: None,
            ..stored(dao)
        }
    }

    fn connect(dao: &SqlSyncRuntimeInfoDao) {
        let connected = SyncRuntimeInfo {
            connect_state: sync_state::CONNECTED,
            connect_host_address: Some("192.168.1.100".into()),
            connect_network_prefix_length: Some(32),
            ..stored(dao)
        };
        assert!(dao.update_connect_info(&connected).unwrap());
    }

    /// Ages the row's stamp so a rewrite cannot hide inside the same millisecond: any write
    /// restamps `modifyTime` with the current clock, which is never 1.
    fn age_modify_time(dao: &SqlSyncRuntimeInfoDao) {
        dao.database
            .connection()
            .execute(
                "UPDATE SyncRuntimeInfoEntity SET modifyTime = 1 WHERE appInstanceId = ?",
                [ID],
            )
            .unwrap();
    }

    /// Writes a row whose hostInfo is not JSON, as on-disk corruption would.
    fn insert_corrupted_host_info_row(dao: &SqlSyncRuntimeInfoDao, app_instance_id: &str) {
        dao.database
            .connection()
            .execute(
                "INSERT INTO SyncRuntimeInfoEntity(appInstanceId, appVersion, userName, deviceId, deviceName, platformName, platformArch, platformBitMode, platformVersion, hostInfo, port, connectNetworkPrefixLength, connectHostAddress, connectState, createTime, modifyTime)
VALUES (?, '1.0.0', 'testUser', 'device-corrupt', 'CorruptDevice', 'TestOS', 'x64', 64, '1.0', '[{ corrupted json', 8080, NULL, NULL, 2, 1, 1)",
                [app_instance_id],
            )
            .unwrap();
    }

    #[test]
    fn insert_creates_a_disconnected_record_and_update_connect_info_changes_it() {
        let dao = dao();
        assert!(dao.get_all_sync_runtime_infos().unwrap().is_empty());

        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        let inserted = stored(&dao);
        let expected = SyncRuntimeInfo::from_sync_info(&sync_info());
        assert_eq!(inserted.connect_state, sync_state::DISCONNECTED);
        assert_eq!(inserted.platform, expected.platform);
        assert_eq!(inserted.port, 8080);
        assert!(inserted.allow_send && inserted.allow_receive);
        assert_eq!(inserted.host_info_list.len(), 1);
        assert!(
            inserted.host_info_list[0].last_seen > 0,
            "stamped on insert"
        );

        let updated = SyncRuntimeInfo {
            connect_state: sync_state::CONNECTING,
            ..inserted
        };
        assert!(dao.update_connect_info(&updated).unwrap());
        let all = dao.get_all_sync_runtime_infos().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].connect_state, sync_state::CONNECTING);
    }

    #[test]
    fn reinserting_the_same_info_writes_nothing_and_a_new_version_writes() {
        let dao = dao();
        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        age_modify_time(&dao);
        let before = stored(&dao);

        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        assert_eq!(stored(&dao), before);
        assert_eq!(before.modify_time, 1);

        let mut changed = sync_info();
        changed.app_info.app_version = "2.0.0".into();
        dao.insert_or_update_sync_info(&changed, None).unwrap();
        assert_eq!(stored(&dao).app_version, "2.0.0");
    }

    #[test]
    fn subscribers_hear_of_writes_that_change_a_row() {
        let dao = dao();
        let mut changes = dao.subscribe();
        let missing = SyncRuntimeInfo::from_sync_info(&sync_info());
        dao.update_connect_info(&missing).unwrap();
        assert!(!changes.has_changed().unwrap(), "no row, no change");

        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();

        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        assert!(
            !changes.has_changed().unwrap(),
            "the same info writes nothing"
        );

        dao.update_connect_info(&stored(&dao)).unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();

        dao.delete_sync_runtime_info(ID).unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();
        dao.delete_sync_runtime_info(ID).unwrap();
        assert!(!changes.has_changed().unwrap());
    }

    #[test]
    fn updates_report_whether_a_row_changed_and_delete_removes_it() {
        let dao = dao();
        let missing = SyncRuntimeInfo::from_sync_info(&sync_info());
        assert!(!dao.update_allow_send(&missing).unwrap());

        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        let info = SyncRuntimeInfo {
            allow_send: false,
            allow_receive: false,
            note_name: Some("Desk".into()),
            ..stored(&dao)
        };
        assert!(dao.update_allow_send(&info).unwrap());
        assert!(dao.update_allow_receive(&info).unwrap());
        assert!(dao.update_note_name(&info).unwrap());
        let after = stored(&dao);
        assert!(!after.allow_send && !after.allow_receive);
        assert_eq!(after.note_name.as_deref(), Some("Desk"));
        assert_eq!(after.display_name(), "Desk");
        assert_eq!(stored_without_note(&dao).display_name(), "TestDevice");

        dao.delete_sync_runtime_info(ID).unwrap();
        assert!(dao.get_all_sync_runtime_infos().unwrap().is_empty());
    }

    #[test]
    fn connect_info_marks_the_device_connected_on_that_address() {
        let dao = dao();
        let connect = ConnectInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.100".into(),
        };
        dao.insert_or_update_sync_info(&sync_info(), Some(&connect))
            .unwrap();
        let inserted = stored(&dao);
        assert_eq!(inserted.connect_state, sync_state::CONNECTED);
        assert_eq!(inserted.connect_network_prefix_length, Some(24));

        let other = ConnectInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.101".into(),
        };
        dao.insert_or_update_sync_info(&sync_info(), Some(&other))
            .unwrap();
        assert_eq!(
            stored(&dao).connect_host_address.as_deref(),
            Some("192.168.1.101")
        );
    }

    /// Only the state differs (CONNECTING to CONNECTED): that alone must write.
    #[test]
    fn connect_info_on_the_same_address_marks_the_device_connected() {
        let dao = dao();
        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        let connecting = SyncRuntimeInfo {
            connect_state: sync_state::CONNECTING,
            connect_host_address: Some("192.168.1.100".into()),
            connect_network_prefix_length: Some(24),
            ..stored(&dao)
        };
        assert!(dao.update_connect_info(&connecting).unwrap());

        let connect = ConnectInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.100".into(),
        };
        dao.insert_or_update_sync_info(&sync_info(), Some(&connect))
            .unwrap();

        assert_eq!(stored(&dao).connect_state, sync_state::CONNECTED);
    }

    #[test]
    fn insert_caps_the_host_list() {
        let dao = dao();
        let many: Vec<HostInfo> = (1..=HostInfo::MAX_RECENT + 4)
            .map(|i| host(24, &format!("10.0.0.{i}")))
            .collect();
        dao.insert_or_update_sync_info(&with_hosts(many), None)
            .unwrap();
        assert_eq!(stored(&dao).host_info_list.len(), HostInfo::MAX_RECENT);
    }

    #[test]
    fn re_advertising_the_same_addresses_does_not_write() {
        let dao = dao();
        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        age_modify_time(&dao);

        let mut re_advertised = host(32, "192.168.1.100");
        re_advertised.last_seen = 999_999;
        dao.insert_or_update_sync_info(&with_hosts(vec![re_advertised]), None)
            .unwrap();

        assert_eq!(stored(&dao).modify_time, 1);
    }

    #[test]
    fn the_same_address_with_a_new_prefix_writes() {
        let dao = dao();
        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();

        dao.insert_or_update_sync_info(&with_hosts(vec![host(24, "192.168.1.100")]), None)
            .unwrap();

        let after = stored(&dao);
        let stored_host = after
            .host_info_list
            .iter()
            .find(|h| h.host_address == "192.168.1.100")
            .unwrap();
        assert_eq!(stored_host.network_prefix_length, 24);
    }

    #[test]
    fn an_evicted_connect_address_stays_in_its_column() {
        let dao = dao();
        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        connect(&dao);

        dao.insert_or_update_sync_info(&with_hosts(numbered_hosts("10.0.0.")), None)
            .unwrap();

        let after = stored(&dao);
        assert_eq!(after.host_info_list.len(), HostInfo::MAX_RECENT);
        assert!(
            after
                .host_info_list
                .iter()
                .all(|h| h.host_address != "192.168.1.100")
        );
        assert_eq!(after.connect_host_address.as_deref(), Some("192.168.1.100"));
        assert_eq!(after.connect_state, sync_state::CONNECTED);
    }

    #[test]
    fn an_mdns_style_update_keeps_the_connect_address() {
        let dao = dao();
        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        connect(&dao);

        dao.insert_or_update_sync_info(&with_hosts(vec![host(24, "192.168.1.200")]), None)
            .unwrap();

        let after = stored(&dao);
        assert_eq!(after.connect_state, sync_state::CONNECTED);
        assert_eq!(after.connect_host_address.as_deref(), Some("192.168.1.100"));
        assert_eq!(after.connect_network_prefix_length, Some(32));
        assert!(
            after
                .host_info_list
                .iter()
                .any(|h| h.host_address == "192.168.1.200")
        );
    }

    #[test]
    fn a_corrupted_host_info_row_degrades_to_no_addresses() {
        let dao = dao();
        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();
        insert_corrupted_host_info_row(&dao, "corrupt-instance");

        let all = dao.get_all_sync_runtime_infos().unwrap();
        assert_eq!(all.len(), 2);
        let healthy = all.iter().find(|i| i.app_instance_id == ID).unwrap();
        assert_eq!(healthy.host_info_list[0].host_address, "192.168.1.100");
        let corrupted = all
            .iter()
            .find(|i| i.app_instance_id == "corrupt-instance")
            .unwrap();
        assert!(corrupted.host_info_list.is_empty());
    }

    #[test]
    fn a_corrupted_host_info_row_recovers_on_the_next_write() {
        let dao = dao();
        insert_corrupted_host_info_row(&dao, ID);
        assert!(stored(&dao).host_info_list.is_empty());

        dao.insert_or_update_sync_info(&sync_info(), None).unwrap();

        let recovered = stored(&dao);
        assert_eq!(recovered.host_info_list.len(), 1);
        assert_eq!(recovered.host_info_list[0].host_address, "192.168.1.100");
    }

    #[test]
    fn new_addresses_evict_old_ghost_addresses() {
        let dao = dao();
        dao.insert_or_update_sync_info(&with_hosts(numbered_hosts("10.0.0.")), None)
            .unwrap();

        dao.insert_or_update_sync_info(&with_hosts(numbered_hosts("10.1.1.")), None)
            .unwrap();

        let after = stored(&dao);
        assert_eq!(after.host_info_list.len(), HostInfo::MAX_RECENT);
        assert!(
            after
                .host_info_list
                .iter()
                .all(|h| h.host_address.starts_with("10.1.1."))
        );
    }
}
