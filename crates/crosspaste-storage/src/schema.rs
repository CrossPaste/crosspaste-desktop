//! Port of the SQLDelight-generated `Database.Schema` (from the six `.sq` files and
//! `migrations/1.sqm` to `7.sqm`). Every statement is copied verbatim from the generated
//! `DatabaseImpl.kt`: SQLite stores the statement text in `sqlite_master`, so the text is part
//! of the schema that must stay identical to Kotlin's (checked against
//! `tests/fixtures/kotlin_schema.json`).

use rusqlite::{Connection, Result};

/// `Database.Schema.version`: one more than the last migration file.
pub const VERSION: i64 = 12;

/// The statements of `Schema.create`, in the generated order. The FTS table comes last, after
/// the triggers that write to it: SQLite resolves trigger bodies only when they fire.
/// Native-only v9+ objects are added exclusively in `MIGRATIONS` (`Database::migrate_if_needed`
/// runs `migrate` right after `create`) so the Kotlin v8 prefix of `sqlite_master` stays
/// identical in statement text and row order.
const CREATE: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS PasteDataEntity (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    appInstanceId TEXT NOT NULL,
    favorite INTEGER NOT NULL,
    pasteAppearItem TEXT,
    pasteCollection TEXT NOT NULL,
    pasteType INTEGER NOT NULL DEFAULT -1,
    source TEXT,
    size INTEGER NOT NULL,
    hash TEXT NOT NULL,
    createTime INTEGER NOT NULL,
    pasteSearchContent TEXT,
    pasteState INTEGER NOT NULL DEFAULT 0,
    remote INTEGER NOT NULL
)",
    "CREATE TABLE IF NOT EXISTS PastePullCursorEntity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    maxCreateTime INTEGER NOT NULL
)",
    "CREATE TABLE IF NOT EXISTS PasteRemoteCursorEntity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    remotePasteId INTEGER NOT NULL
)",
    "CREATE TABLE IF NOT EXISTS PastePendingReceiveEntity (
    appInstanceId TEXT NOT NULL,
    remotePasteId INTEGER NOT NULL,
    localPasteId INTEGER,
    PRIMARY KEY (appInstanceId, remotePasteId)
)",
    "CREATE TABLE IF NOT EXISTS PasteTaskEntity (
    taskId INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    pasteDataId INTEGER,
    taskType INTEGER NOT NULL,
    status INTEGER NOT NULL,
    createTime INTEGER NOT NULL,
    modifyTime INTEGER NOT NULL,
    extraInfo TEXT NOT NULL
)",
    PLUGIN_STATE_TABLE,
    "CREATE TABLE IF NOT EXISTS CryptPublicKey (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    serialized BLOB NOT NULL
)",
    "CREATE TABLE IF NOT EXISTS SyncRuntimeInfoEntity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    appVersion TEXT NOT NULL,
    userName TEXT NOT NULL,
    deviceId TEXT NOT NULL,
    deviceName TEXT NOT NULL,
    platformName TEXT NOT NULL,
    platformArch TEXT NOT NULL,
    platformBitMode INTEGER NOT NULL,
    platformVersion TEXT NOT NULL,
    hostInfo TEXT NOT NULL,
    port INTEGER NOT NULL,
    noteName TEXT,
    connectNetworkPrefixLength INTEGER,
    connectHostAddress TEXT,
    connectState INTEGER NOT NULL,
    allowSend INTEGER NOT NULL DEFAULT 1,
    allowReceive INTEGER NOT NULL DEFAULT 1,
    createTime INTEGER NOT NULL,
    modifyTime INTEGER NOT NULL
)",
    TAG_TABLE,
    PASTE_TAG_TABLE,
    "CREATE TRIGGER IF NOT EXISTS PasteDataEntityAI AFTER INSERT ON PasteDataEntity BEGIN
    INSERT INTO PasteDataEntityFts(rowid, pasteSearchContent)
    VALUES (new.id, new.pasteSearchContent);
END",
    "CREATE TRIGGER IF NOT EXISTS PasteData_AD AFTER DELETE ON PasteDataEntity BEGIN
    INSERT INTO PasteDataEntityFts(PasteDataEntityFts, rowid, pasteSearchContent)
    VALUES('delete', old.id, old.pasteSearchContent);
END",
    PASTE_DATA_AU_TRIGGER,
    INSTANCE_STATE_ID_INDEX,
    "CREATE INDEX IF NOT EXISTS IdxPasteDataStateCreateTime ON PasteDataEntity(pasteState, createTime)",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataFavorite ON PasteDataEntity(favorite) WHERE pasteState != -1",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataHashType ON PasteDataEntity(hash, pasteType) WHERE pasteState != -1",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataInstancePasteId ON PasteDataEntity(appInstanceId) WHERE pasteState != -1",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataType ON PasteDataEntity(pasteType) WHERE pasteState != -1",
    ACTIVE_CREATE_TIME_INDEX,
    PASTE_TAG_TAG_ID_INDEX,
    "CREATE VIRTUAL TABLE IF NOT EXISTS PasteDataEntityFts USING fts5(
    pasteSearchContent,
    content=PasteDataEntity,
    content_rowid=id
)",
];

const TAG_TABLE: &str = "CREATE TABLE IF NOT EXISTS TagEntity (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    name TEXT NOT NULL,
    color INTEGER NOT NULL,
    sortOrder INTEGER NOT NULL DEFAULT 0
)";

const PASTE_TAG_TABLE: &str = "CREATE TABLE IF NOT EXISTS PasteTagEntity (
    pasteId INTEGER NOT NULL,
    tagId INTEGER NOT NULL,
    PRIMARY KEY (pasteId, tagId),
    FOREIGN KEY (pasteId) REFERENCES PasteDataEntity(id) ON DELETE CASCADE,
    FOREIGN KEY (tagId) REFERENCES TagEntity(id) ON DELETE CASCADE
)";

const PASTE_TAG_TAG_ID_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS IdxPasteTagTagId ON PasteTagEntity(tagId)";

const PULL_CURSOR_TABLE: &str = "CREATE TABLE IF NOT EXISTS PastePullCursorEntity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    maxCreateTime INTEGER NOT NULL
)";

const ACTIVE_CREATE_TIME_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxPasteDataActiveCreateTime ON PasteDataEntity(createTime, id) WHERE pasteState != -1";

const PASTE_DATA_AU_TRIGGER: &str = "CREATE TRIGGER IF NOT EXISTS PasteData_AU AFTER UPDATE OF pasteSearchContent ON PasteDataEntity
WHEN old.pasteSearchContent IS NOT new.pasteSearchContent BEGIN
    INSERT INTO PasteDataEntityFts(PasteDataEntityFts, rowid, pasteSearchContent)
    VALUES('delete', old.id, old.pasteSearchContent);
    INSERT INTO PasteDataEntityFts(rowid, pasteSearchContent)
    VALUES (new.id, new.pasteSearchContent);
END";

const PLUGIN_STATE_TABLE: &str = "CREATE TABLE IF NOT EXISTS PluginStateEntity (
    id TEXT PRIMARY KEY NOT NULL,
    version TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    source TEXT NOT NULL,
    installedAt INTEGER NOT NULL
)";

const INSTANCE_STATE_ID_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxPasteDataInstanceStateId ON PasteDataEntity(appInstanceId, pasteState, id)";

const PEER_TRANSPORT_SECURITY_TABLE: &str = "CREATE TABLE IF NOT EXISTS PeerTransportSecurity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    pinnedSpkiSha256 BLOB,
    minTransportVersion INTEGER NOT NULL DEFAULT 3,
    updatedAt INTEGER NOT NULL
)";

const PEER_TRANSPORT_SECURITY_SPKI_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS IdxPeerTransportSpki ON PeerTransportSecurity(pinnedSpkiSha256) WHERE pinnedSpkiSha256 IS NOT NULL";

const PLUGIN_APPROVAL_TABLE: &str = "CREATE TABLE IF NOT EXISTS PluginApprovalEntity (
    id TEXT PRIMARY KEY NOT NULL,
    version TEXT NOT NULL,
    runtime TEXT NOT NULL,
    capabilities TEXT NOT NULL
)";

const PASTE_DATA_UUID_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS IdxPasteDataUuid ON PasteDataEntity(pasteUuid) WHERE pasteState != -1";

const CLOUD_ACCOUNT_DEVICE_TABLE: &str = "CREATE TABLE IF NOT EXISTS CloudAccountDeviceEntity (
    accountId TEXT NOT NULL,
    appInstanceId TEXT NOT NULL,
    deviceId TEXT NOT NULL,
    deviceName TEXT NOT NULL,
    platform TEXT NOT NULL,
    lastSeenAt INTEGER NOT NULL DEFAULT 0,
    isCurrent INTEGER NOT NULL DEFAULT 0,
    isOwner INTEGER NOT NULL DEFAULT 0,
    allowReceive INTEGER NOT NULL DEFAULT 1,
    updatedAt INTEGER NOT NULL,
    PRIMARY KEY (accountId, appInstanceId)
)";

const CLOUD_ACCOUNT_DEVICE_APP_INSTANCE_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxCloudAccountDeviceAppInstance ON CloudAccountDeviceEntity(appInstanceId)";

const CLOUD_ACCOUNT_DEVICE_DEVICE_ID_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxCloudAccountDeviceDeviceId ON CloudAccountDeviceEntity(accountId, deviceId)";

const CLOUD_OUTBOX_TABLE: &str = "CREATE TABLE IF NOT EXISTS CloudOutboxEntity (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    accountId TEXT NOT NULL,
    pasteUuid TEXT NOT NULL,
    localPasteId INTEGER,
    operation TEXT NOT NULL,
    targetScope TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'PENDING',
    attemptCount INTEGER NOT NULL DEFAULT 0,
    nextAttemptAt INTEGER NOT NULL DEFAULT 0,
    lastError TEXT,
    version INTEGER NOT NULL DEFAULT 0,
    createdAt INTEGER NOT NULL,
    updatedAt INTEGER NOT NULL
)";

const CLOUD_OUTBOX_ACCOUNT_PASTE_UUID_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS IdxCloudOutboxAccountPasteUuid ON CloudOutboxEntity(accountId, pasteUuid)";

const CLOUD_OUTBOX_DUE_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxCloudOutboxDue ON CloudOutboxEntity(accountId, status, nextAttemptAt, id)";

const CLOUD_OUTBOX_LOCAL_PASTE_ID_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxCloudOutboxLocalPasteId ON CloudOutboxEntity(localPasteId) WHERE localPasteId IS NOT NULL";

const CLOUD_PENDING_FALLBACK_TABLE: &str = "CREATE TABLE IF NOT EXISTS CloudPendingFallbackEntity (
    accountId TEXT NOT NULL,
    pasteUuid TEXT NOT NULL,
    localPasteId INTEGER,
    cloudItemId TEXT NOT NULL,
    seq INTEGER NOT NULL,
    keyId TEXT NOT NULL,
    originAppInstanceId TEXT NOT NULL,
    manifestJson TEXT NOT NULL,
    blobsJson TEXT NOT NULL,
    createdAt INTEGER NOT NULL,
    updatedAt INTEGER NOT NULL,
    PRIMARY KEY (accountId, pasteUuid)
)";

const CLOUD_PENDING_FALLBACK_LOCAL_PASTE_ID_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxCloudPendingFallbackLocalPasteId ON CloudPendingFallbackEntity(localPasteId) WHERE localPasteId IS NOT NULL";

const CLOUD_PENDING_FALLBACK_ACCOUNT_CREATED_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxCloudPendingFallbackAccountCreated ON CloudPendingFallbackEntity(accountId, createdAt)";

const CLOUD_TOMBSTONE_TABLE: &str = "CREATE TABLE IF NOT EXISTS CloudTombstoneEntity (
    accountId TEXT NOT NULL,
    pasteUuid TEXT NOT NULL,
    deletedAt INTEGER NOT NULL,
    PRIMARY KEY (accountId, pasteUuid)
)";

const CLOUD_TOMBSTONE_ACCOUNT_DELETED_AT_INDEX: &str = "CREATE INDEX IF NOT EXISTS IdxCloudTombstoneAccountDeletedAt ON CloudTombstoneEntity(accountId, deletedAt)";

const CLOUD_SYNC_STATE_TABLE: &str = "CREATE TABLE IF NOT EXISTS CloudSyncStateEntity (
    accountId TEXT PRIMARY KEY NOT NULL,
    lastSeq INTEGER NOT NULL DEFAULT 0,
    lastSyncAt INTEGER NOT NULL DEFAULT 0,
    activeKeyId TEXT,
    usedBytes INTEGER NOT NULL DEFAULT 0,
    quotaBytes INTEGER NOT NULL DEFAULT 0,
    plan TEXT NOT NULL DEFAULT 'none',
    entitlementEndsAt INTEGER,
    updatedAt INTEGER NOT NULL DEFAULT 0
)";

const REMOTE_PASTE_REVISION_TABLE: &str = "CREATE TABLE IF NOT EXISTS RemotePasteRevisionEntity (
    appInstanceId TEXT NOT NULL,
    pasteUuid TEXT NOT NULL,
    maxRevision INTEGER NOT NULL,
    updatedAt INTEGER NOT NULL,
    PRIMARY KEY (appInstanceId, pasteUuid)
)";

/// Migration `n.sqm` upgrades version `n` to `n + 1`.
const MIGRATIONS: &[&[&str]] = &[
    // 1.sqm
    &[TAG_TABLE, PASTE_TAG_TABLE, PASTE_TAG_TAG_ID_INDEX],
    // 2.sqm: favorite flags become links to a "Favorite" tag.
    &[
        "INSERT INTO TagEntity (name, color, sortOrder)
SELECT 'Favorite', 4278218495, COALESCE((SELECT MAX(sortOrder) FROM TagEntity), 0) + 1
WHERE NOT EXISTS (SELECT 1 FROM TagEntity WHERE name = 'Favorite')
AND EXISTS (SELECT 1 FROM PasteDataEntity WHERE favorite = 1 AND pasteState != -1)",
        "INSERT OR IGNORE INTO PasteTagEntity (pasteId, tagId)
SELECT pd.id, (SELECT id FROM TagEntity WHERE name = 'Favorite' LIMIT 1)
FROM PasteDataEntity pd
WHERE pd.favorite = 1 AND pd.pasteState != -1
AND (SELECT id FROM TagEntity WHERE name = 'Favorite') IS NOT NULL",
    ],
    // 3.sqm
    &[PULL_CURSOR_TABLE],
    // 4.sqm: drop tag links left behind while foreign keys were off.
    &["DELETE FROM PasteTagEntity
WHERE tagId NOT IN (SELECT id FROM TagEntity)
   OR pasteId NOT IN (SELECT id FROM PasteDataEntity)"],
    // 5.sqm
    &[
        ACTIVE_CREATE_TIME_INDEX,
        "DROP TRIGGER IF EXISTS PasteData_AU",
        PASTE_DATA_AU_TRIGGER,
    ],
    // 6.sqm
    &[PLUGIN_STATE_TABLE],
    // 7.sqm
    &[
        "CREATE TABLE IF NOT EXISTS PasteRemoteCursorEntity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    remotePasteId INTEGER NOT NULL
)",
        "CREATE TABLE IF NOT EXISTS PastePendingReceiveEntity (
    appInstanceId TEXT NOT NULL,
    remotePasteId INTEGER NOT NULL,
    localPasteId INTEGER,
    PRIMARY KEY (appInstanceId, remotePasteId)
)",
        INSTANCE_STATE_ID_INDEX,
    ],
    // 8.sqm: Protocol v4 per-peer pinned TLS SPKI fingerprint and anti-downgrade ratchet.
    &[
        PEER_TRANSPORT_SECURITY_TABLE,
        PEER_TRANSPORT_SECURITY_SPKI_INDEX,
    ],
    // 9.sqm: Persist approved runtime and capabilities for enabled plugins across reloads.
    &[PLUGIN_APPROVAL_TABLE],
    // 10.sqm: Stable PasteDataEntity.pasteUuid identity + CrossPaste Cloud sync tables.
    &[
        "ALTER TABLE PasteDataEntity ADD COLUMN pasteUuid TEXT NOT NULL DEFAULT ''",
        "UPDATE PasteDataEntity
SET pasteUuid = lower(
    hex(randomblob(4)) || '-' ||
    hex(randomblob(2)) || '-' ||
    '4' || substr(hex(randomblob(2)), 2) || '-' ||
    substr('89ab', (random() & 3) + 1, 1) || substr(hex(randomblob(2)), 2) || '-' ||
    hex(randomblob(6))
)
WHERE pasteUuid = ''",
        PASTE_DATA_UUID_INDEX,
        CLOUD_ACCOUNT_DEVICE_TABLE,
        CLOUD_ACCOUNT_DEVICE_APP_INSTANCE_INDEX,
        CLOUD_ACCOUNT_DEVICE_DEVICE_ID_INDEX,
        CLOUD_OUTBOX_TABLE,
        CLOUD_OUTBOX_ACCOUNT_PASTE_UUID_INDEX,
        CLOUD_OUTBOX_DUE_INDEX,
        CLOUD_OUTBOX_LOCAL_PASTE_ID_INDEX,
        CLOUD_PENDING_FALLBACK_TABLE,
        CLOUD_PENDING_FALLBACK_LOCAL_PASTE_ID_INDEX,
        CLOUD_PENDING_FALLBACK_ACCOUNT_CREATED_INDEX,
        CLOUD_TOMBSTONE_TABLE,
        CLOUD_TOMBSTONE_ACCOUNT_DELETED_AT_INDEX,
        CLOUD_SYNC_STATE_TABLE,
    ],
    // 11.sqm: Retain highest received sender revision when receiver forks a remote paste via
    // local edit, preventing stale cross-channel deliveries from re-inserting superseded versions.
    &[REMOTE_PASTE_REVISION_TABLE],
];

/// `Schema.create`.
pub fn create(conn: &Connection) -> Result<()> {
    CREATE.iter().try_for_each(|sql| conn.execute_batch(sql))
}

/// `Schema.migrate(driver, oldVersion, newVersion)`: runs every migration file `n.sqm` with
/// `old_version <= n < new_version`. Version 0 counts as 1, as in the generated code.
pub fn migrate(conn: &Connection, old_version: i64, new_version: i64) -> Result<()> {
    for (index, statements) in MIGRATIONS.iter().enumerate() {
        let from = index as i64 + 1;
        if old_version <= from && new_version > from {
            statements
                .iter()
                .try_for_each(|sql| conn.execute_batch(sql))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::*;
    use crate::Database;

    fn insert_paste(conn: &Connection, id: i64, favorite: bool, paste_state: i64) {
        conn.execute(
            "INSERT INTO PasteDataEntity(id, appInstanceId, favorite, pasteCollection, size, hash, \
             createTime, pasteSearchContent, pasteState, remote, pasteUuid) \
             VALUES (?, 'a', ?, '', 0, 'h', 0, 'kept words', ?, 0, ?)",
            params![id, favorite, paste_state, format!("test-paste-uuid-{id}")],
        )
        .unwrap();
    }

    fn tag_links(conn: &Connection) -> Vec<(i64, i64)> {
        let mut statement = conn
            .prepare("SELECT pasteId, tagId FROM PasteTagEntity ORDER BY pasteId, tagId")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    }

    #[test]
    fn version_is_one_past_the_last_migration() {
        assert_eq!(VERSION, MIGRATIONS.len() as i64 + 1);
    }

    #[test]
    fn migration_2_links_active_favorites_to_a_new_favorite_tag() {
        let db = Database::open_in_memory().unwrap();
        let conn = db.connection();
        conn.execute(
            "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('work', 1, 4)",
            [],
        )
        .unwrap();
        insert_paste(&conn, 1, true, 1);
        insert_paste(&conn, 2, false, 1);
        // Marked deleted: not migrated.
        insert_paste(&conn, 3, true, -1);

        migrate(&conn, 2, 3).unwrap();

        let (id, color, sort_order): (i64, i64, i64) = conn
            .query_row(
                "SELECT id, color, sortOrder FROM TagEntity WHERE name = 'Favorite'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((color, sort_order), (4278218495, 5));
        assert_eq!(tag_links(&conn), vec![(1, id)]);

        // Running it again changes nothing.
        migrate(&conn, 2, 3).unwrap();
        let tags: i64 = conn
            .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tags, 2);
        assert_eq!(tag_links(&conn), vec![(1, id)]);
    }

    #[test]
    fn migration_2_without_favorites_creates_no_tag() {
        let db = Database::open_in_memory().unwrap();
        let conn = db.connection();
        insert_paste(&conn, 1, false, 1);
        migrate(&conn, 2, 3).unwrap();
        let tags: i64 = conn
            .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tags, 0);
    }

    /// Kotlin `PasteDaoTest`: "migration 4 removes tag links whose tag or paste no longer
    /// exists".
    #[test]
    fn migration_4_removes_dangling_tag_links() {
        let db = Database::open_in_memory().unwrap();
        let conn = db.connection();
        conn.execute(
            "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('live', 0, 0)",
            [],
        )
        .unwrap();
        let live_tag_id = conn.last_insert_rowid();
        insert_paste(&conn, 1, false, 0);
        // Foreign keys are off, as on every Kotlin database, so dangling links can be written.
        for (paste_id, tag_id) in [(1, live_tag_id), (1, live_tag_id + 100), (2, live_tag_id)] {
            conn.execute(
                "INSERT INTO PasteTagEntity(pasteId, tagId) VALUES (?, ?)",
                [paste_id, tag_id],
            )
            .unwrap();
        }

        migrate(&conn, 4, 5).unwrap();

        assert_eq!(tag_links(&conn), vec![(1, live_tag_id)]);
    }

    /// Kotlin `PasteDaoTest`: "migration 5 adds the list index and guards the FTS update
    /// trigger".
    #[test]
    fn migration_5_adds_the_list_index_and_guards_the_fts_update_trigger() {
        let db = Database::open_in_memory().unwrap();
        let conn = db.connection();
        // Roll the v5 objects back to their v4 shape
        conn.execute_batch(
            "DROP INDEX IdxPasteDataActiveCreateTime;
             DROP TRIGGER PasteData_AU;
             CREATE TRIGGER PasteData_AU AFTER UPDATE ON PasteDataEntity BEGIN
                 INSERT INTO PasteDataEntityFts(PasteDataEntityFts, rowid, pasteSearchContent)
                 VALUES('delete', old.id, old.pasteSearchContent);
                 INSERT INTO PasteDataEntityFts(rowid, pasteSearchContent)
                 VALUES (new.id, new.pasteSearchContent);
             END;",
        )
        .unwrap();
        insert_paste(&conn, 1, false, 1);

        migrate(&conn, 5, 6).unwrap();

        let mut statement = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT id FROM PasteDataEntity WHERE pasteState != -1 \
                 ORDER BY createTime DESC, id DESC LIMIT 1",
            )
            .unwrap();
        let plan: Vec<String> = statement
            .query_map([], |row| row.get(3))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|d| d.contains("IdxPasteDataActiveCreateTime")),
            "{plan:?}"
        );
        assert!(!plan.iter().any(|d| d.contains("TEMP B-TREE")), "{plan:?}");

        let before = conn.total_changes();
        conn.execute("UPDATE PasteDataEntity SET createTime = 5 WHERE id = 1", [])
            .unwrap();
        assert_eq!(conn.total_changes() - before, 1);
        let ids: i64 = conn
            .query_row(
                "SELECT rowid FROM PasteDataEntityFts WHERE PasteDataEntityFts MATCH 'kept'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(ids, 1);
    }

    /// Kotlin `PluginStateDaoTest`: "migration 6 creates the plugin state table".
    #[test]
    fn migration_6_creates_the_plugin_state_table() {
        let db = Database::open_in_memory().unwrap();
        let conn = db.connection();
        conn.execute("DROP TABLE PluginStateEntity", []).unwrap();
        migrate(&conn, 6, 7).unwrap();
        conn.execute(
            "INSERT INTO PluginStateEntity(id, version, enabled, source, installedAt) \
             VALUES ('com.example.p', '1.0.0', 1, 'local', 1)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn migration_8_creates_peer_transport_security_table_and_unique_spki_index() {
        let db = Database::open_in_memory().unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "DROP INDEX IdxPeerTransportSpki;
             DROP TABLE PeerTransportSecurity;",
        )
        .unwrap();

        migrate(&conn, 8, 9).unwrap();

        let spki = [0xABu8; 32];
        conn.execute(
            "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt) \
             VALUES ('peer-a', ?, 4, 100)",
            params![&spki[..]],
        )
        .unwrap();
        // Two different peers cannot claim the same non-NULL SPKI fingerprint.
        assert!(
            conn.execute(
                "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt) \
                 VALUES ('peer-b', ?, 4, 101)",
                params![&spki[..]],
            )
            .is_err()
        );
        // Multiple peers with NULL SPKI remain permitted by the partial unique index.
        conn.execute(
            "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt) \
             VALUES ('peer-c', NULL, 3, 102)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt) \
             VALUES ('peer-d', NULL, 3, 103)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn migration_9_creates_plugin_approval_table() {
        let db = Database::open_in_memory().unwrap();
        let conn = db.connection();
        conn.execute("DROP TABLE PluginApprovalEntity", []).unwrap();

        migrate(&conn, 9, 10).unwrap();

        conn.execute(
            "INSERT INTO PluginApprovalEntity(id, version, runtime, capabilities) \
             VALUES ('com.crosspaste.mouse', '1.0.0', 'service', '[\"devices.read\"]')",
            [],
        )
        .unwrap();
    }

    fn is_rfc4122_uuid_v4(value: &str) -> bool {
        let bytes = value.as_bytes();
        if bytes.len() != 36 {
            return false;
        }
        if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
            return false;
        }
        if bytes[14] != b'4' || !matches!(bytes[19], b'8' | b'9' | b'a' | b'b') {
            return false;
        }
        bytes.iter().enumerate().all(|(idx, b)| {
            matches!(idx, 8 | 13 | 18 | 23) || matches!(b, b'0'..=b'9' | b'a'..=b'f')
        })
    }

    fn sqlite_master_rows(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
        let mut stmt = conn
            .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY rowid")
            .unwrap();
        stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_>>()
        .unwrap()
    }

    #[test]
    fn upgrades_from_v8_v9_and_v10_to_v11_backfill_uuids_and_preserve_existing_rows() {
        for from_version in [8_i64, 9_i64, 10_i64] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(crate::DB_NAME);
            {
                let conn = Connection::open(&path).unwrap();
                create(&conn).unwrap();
                migrate(&conn, 0, from_version).unwrap();
                conn.pragma_update(None, "user_version", from_version)
                    .unwrap();

                // Seed pre-v11 PasteDataEntity rows (active + soft-deleted) without pasteUuid.
                for (id, hash, state) in [(1_i64, "h1", 1_i64), (2, "h2", 0), (3, "h3", -1)] {
                    conn.execute(
                        "INSERT INTO PasteDataEntity(id, appInstanceId, favorite, pasteCollection, size, hash, \
                         createTime, pasteSearchContent, pasteState, remote) \
                         VALUES (?1, 'inst-1', 0, '[]', 10, ?2, ?3, 'word', ?4, 0)",
                        params![id, hash, id * 1000, state],
                    )
                    .unwrap();
                }
                if from_version >= 9 {
                    let spki = [0x33u8; 32];
                    conn.execute(
                        "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt) \
                         VALUES ('peer-1', ?1, 4, 100)",
                        params![&spki[..]],
                    )
                    .unwrap();
                }
                if from_version >= 10 {
                    conn.execute(
                        "INSERT INTO PluginApprovalEntity(id, version, runtime, capabilities) \
                         VALUES ('com.crosspaste.mouse', '1.0.0', 'service', '[\"devices.read\"]')",
                        [],
                    )
                    .unwrap();
                }
            }

            let db = Database::open(&path).unwrap();
            let conn = db.connection();
            let version: i64 = conn
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .unwrap();
            assert_eq!(version, VERSION, "upgrade from v{from_version}");

            let mut stmt = conn
                .prepare("SELECT id, hash, pasteState, pasteUuid FROM PasteDataEntity ORDER BY id")
                .unwrap();
            let rows: Vec<(i64, String, i64, String)> = stmt
                .query_map([], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .unwrap()
                .collect::<Result<_>>()
                .unwrap();
            assert_eq!(rows.len(), 3, "upgrade from v{from_version}");

            let mut uuids = std::collections::HashSet::new();
            for (id, _hash, _state, uuid) in &rows {
                assert!(
                    is_rfc4122_uuid_v4(uuid),
                    "from v{from_version} row {id} backfilled invalid uuid: {uuid}"
                );
                assert!(
                    uuids.insert(uuid.clone()),
                    "from v{from_version} duplicate backfilled uuid: {uuid}"
                );
            }

            // Active rows enforce uniqueness on IdxPasteDataUuid; soft-deleted rows may collide.
            let active_uuid = rows[0].3.clone();
            assert!(
                conn.execute(
                    "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                     createTime, pasteSearchContent, pasteState, remote, pasteUuid) \
                     VALUES ('inst-1', 0, '[]', 1, 'dup', 5000, '', 1, 0, ?1)",
                    [&active_uuid],
                )
                .is_err(),
                "duplicate active pasteUuid must violate IdxPasteDataUuid"
            );
            conn.execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                 createTime, pasteSearchContent, pasteState, remote, pasteUuid) \
                 VALUES ('inst-1', 0, '[]', 1, 'deleted-dup', 5001, '', -1, 0, ?1)",
                [&active_uuid],
            )
            .unwrap();

            if from_version >= 9 {
                let peer_count: i64 = conn
                    .query_row("SELECT COUNT(*) FROM PeerTransportSecurity", [], |r| {
                        r.get(0)
                    })
                    .unwrap();
                assert_eq!(peer_count, 1);
            }
            if from_version >= 10 {
                let plugin_count: i64 = conn
                    .query_row("SELECT COUNT(*) FROM PluginApprovalEntity", [], |r| {
                        r.get(0)
                    })
                    .unwrap();
                assert_eq!(plugin_count, 1);
            }

            // Upgraded sqlite_master matches a freshly created v11 database identically.
            let fresh = Database::open_in_memory().unwrap();
            assert_eq!(
                sqlite_master_rows(&conn),
                sqlite_master_rows(&fresh.connection()),
                "upgraded v{from_version} sqlite_master must match fresh v11 schema"
            );
        }
    }
}
