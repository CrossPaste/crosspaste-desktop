//! The schema a new Rust database gets must be the one a new Kotlin database gets, down to the
//! statement text and the order of `sqlite_master` (`tests/fixtures/kotlin_schema.json`, from
//! the Kotlin `DesktopDriverFactory`; see "Golden fixtures" in `docs/rewrite/golden-fixtures.md`).

use crosspaste_storage::{DB_NAME, Database, schema};
use serde_json::{Value, json};

fn sqlite_master(db: &Database) -> Vec<Value> {
    let conn = db.connection();
    let mut statement = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY rowid")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok(json!({
                "type": row.get::<_, String>(0)?,
                "name": row.get::<_, String>(1)?,
                "tblName": row.get::<_, String>(2)?,
                "sql": row.get::<_, Option<String>>(3)?,
            }))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn new_database_matches_kotlin_schema() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/kotlin_schema.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join(DB_NAME)).unwrap();

    let user_version: i64 = db
        .connection()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(user_version, schema::VERSION);
    assert_eq!(
        user_version,
        fixture["userVersion"].as_i64().unwrap() + 4,
        "schema v9 adds PeerTransportSecurity, v10 adds PluginApprovalEntity, v11 adds pasteUuid + Cloud sync tables, and v12 adds RemotePasteRevisionEntity on top of Kotlin v8"
    );

    let expected = fixture["sqliteMaster"].as_array().unwrap();
    let actual = sqlite_master(&db);
    assert!(
        actual.len() >= expected.len(),
        "actual schema has fewer rows than Kotlin v8 fixture"
    );
    // All Kotlin v8 objects remain identical in order and text, with PasteDataEntity carrying the
    // single ALTER TABLE ADD COLUMN pasteUuid appended by migration 10.
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        if index == 0 {
            assert_eq!(actual["type"], expected["type"]);
            assert_eq!(actual["name"], expected["name"]);
            assert_eq!(actual["tblName"], expected["tblName"]);
            let expected_v8_sql = expected["sql"].as_str().unwrap();
            let expected_v11_sql = format!(
                "{}, pasteUuid TEXT NOT NULL DEFAULT '')",
                expected_v8_sql
                    .strip_suffix(')')
                    .expect("CREATE TABLE ends with closing paren")
            );
            assert_eq!(
                actual["sql"].as_str(),
                Some(expected_v11_sql.as_str()),
                "sqlite_master row 0 (PasteDataEntity)"
            );
        } else {
            assert_eq!(actual, expected, "sqlite_master row {index}");
        }
    }
    // Native v9+ additions append strictly after the Kotlin v8 prefix.
    let native_additions: Vec<(&str, &str)> = actual[expected.len()..]
        .iter()
        .map(|row| (row["type"].as_str().unwrap(), row["name"].as_str().unwrap()))
        .collect();
    assert_eq!(
        native_additions,
        vec![
            ("table", "PeerTransportSecurity"),
            ("index", "sqlite_autoindex_PeerTransportSecurity_1"),
            ("index", "IdxPeerTransportSpki"),
            ("table", "PluginApprovalEntity"),
            ("index", "sqlite_autoindex_PluginApprovalEntity_1"),
            ("index", "IdxPasteDataUuid"),
            ("table", "CloudAccountDeviceEntity"),
            ("index", "sqlite_autoindex_CloudAccountDeviceEntity_1"),
            ("index", "IdxCloudAccountDeviceAppInstance"),
            ("index", "IdxCloudAccountDeviceDeviceId"),
            ("table", "CloudOutboxEntity"),
            ("index", "IdxCloudOutboxAccountPasteUuid"),
            ("index", "IdxCloudOutboxDue"),
            ("index", "IdxCloudOutboxLocalPasteId"),
            ("table", "CloudPendingFallbackEntity"),
            ("index", "sqlite_autoindex_CloudPendingFallbackEntity_1"),
            ("index", "IdxCloudPendingFallbackLocalPasteId"),
            ("index", "IdxCloudPendingFallbackAccountCreated"),
            ("table", "CloudTombstoneEntity"),
            ("index", "sqlite_autoindex_CloudTombstoneEntity_1"),
            ("index", "IdxCloudTombstoneAccountDeletedAt"),
            ("table", "CloudSyncStateEntity"),
            ("index", "sqlite_autoindex_CloudSyncStateEntity_1"),
            ("table", "RemotePasteRevisionEntity"),
            ("index", "sqlite_autoindex_RemotePasteRevisionEntity_1"),
        ]
    );
}
