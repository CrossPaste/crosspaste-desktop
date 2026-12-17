//! Port of Kotlin `DesktopDriverFactory` (with `HikariSqliteDriver.getVersion`/`setVersion`)
//! and `createDatabase`: opens `crosspaste.db`, applies the connection pragmas, and creates or
//! migrates the schema.
//!
//! Kotlin keeps a pool of up to ten connections; here one connection is shared behind a mutex.
//! Every query is short, so the pool only matters once a long read competes with writes.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{Connection, Result, Transaction, TransactionBehavior};
use tokio::sync::watch;

use crate::schema;

/// Kotlin `DriverFactory.dbName`, resolved in the `data` directory.
pub const DB_NAME: &str = "crosspaste.db";

pub struct Database {
    conn: Mutex<Connection>,
    paste_changes: watch::Sender<u64>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    /// A private in-memory database with the full schema (Kotlin `TestDriverFactory`).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        apply_pragmas(&conn)?;
        migrate_if_needed(&mut conn)?;
        let (paste_changes, _) = watch::channel(0u64);
        install_paste_change_hooks(&mut conn, paste_changes.clone())?;
        Ok(Self {
            conn: Mutex::new(conn),
            paste_changes,
        })
    }

    pub fn connection(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Subscribes to committed mutations on paste history tables (`PasteDataEntity` and
    /// `PasteTagEntity`). Rapid commits coalesce to the latest monotonic revision.
    ///
    /// Notifications are conservative invalidation signals: committed paste writes always advance
    /// the revision and full transaction rollbacks suppress it, while a paste write rolled back to
    /// an inner `SAVEPOINT` inside an otherwise-committed outer transaction may still emit a
    /// harmless redundant invalidation because SQLite does not expose a savepoint-rollback hook.
    pub fn subscribe_paste_changes(&self) -> watch::Receiver<u64> {
        self.paste_changes.subscribe()
    }

    /// Current committed paste history revision counter.
    pub fn paste_change_revision(&self) -> u64 {
        *self.paste_changes.borrow()
    }

    /// Manually advances the paste history revision counter (for example, after writing a
    /// rendered OpenGraph preview image to disk without modifying SQLite rows).
    pub fn notify_paste_changed(&self) {
        self.paste_changes
            .send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    /// Releases unused SQLite page-cache memory back to the OS allocator (`PRAGMA shrink_memory`).
    pub fn shrink_memory(&self) {
        let _ = self.connection().execute_batch("PRAGMA shrink_memory;");
    }
}

fn install_paste_change_hooks(
    conn: &mut Connection,
    paste_changes: watch::Sender<u64>,
) -> Result<()> {
    let dirty = Arc::new(AtomicBool::new(false));
    let dirty_update = dirty.clone();
    conn.update_hook(Some(move |_action, _db: &str, table: &str, _rowid: i64| {
        if table == "PasteDataEntity" || table == "PasteTagEntity" {
            dirty_update.store(true, Ordering::Release);
        }
    }))?;
    let dirty_commit = dirty.clone();
    conn.commit_hook(Some(move || {
        if dirty_commit.swap(false, Ordering::AcqRel) {
            paste_changes.send_modify(|rev| *rev = rev.wrapping_add(1));
        }
        false
    }))?;
    conn.rollback_hook(Some(move || {
        dirty.store(false, Ordering::Release);
    }))?;
    Ok(())
}

/// The pragmas Kotlin sets through sqlite-jdbc's connection properties.
fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "busy_timeout", 10_000)?;
    // Cap SQLite's page cache at 1 MiB (down from the 2 MiB default) so background cleanup scans
    // do not retain multi-megabyte idle heap buffers in the desktop resident footprint.
    conn.pragma_update(None, "cache_size", -1024)?;
    // The bundled SQLite turns foreign keys on by default; sqlite-jdbc leaves them off, and
    // the DAOs rely on that: they delete tag links themselves, and the schema's
    // `ON DELETE CASCADE` has never fired on a Kotlin database.
    conn.pragma_update(None, "foreign_keys", false)
}

/// Kotlin `begin IMMEDIATE`: every transaction here writes, so it takes the write lock up
/// front and waits on `busy_timeout` instead of failing with `SQLITE_BUSY_SNAPSHOT` when
/// another connection commits between its read and its write.
pub fn immediate(conn: &mut Connection) -> Result<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
}

/// `DesktopDriverFactory.migrateIfNeeded`. A new database is created and then also runs every
/// migration from version 0, as in Kotlin; they are all idempotent on the created schema, and
/// running them keeps `sqlite_master` in Kotlin's order.
fn migrate_if_needed(conn: &mut Connection) -> Result<()> {
    let tx = immediate(conn)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == 0 {
        schema::create(&tx)?;
    }
    if version < schema::VERSION {
        schema::migrate(&tx, version, schema::VERSION)?;
        tx.pragma_update(None, "user_version", schema::VERSION)?;
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use rusqlite::types::Value;

    use super::*;

    fn pragma(conn: &Connection, name: &str) -> String {
        match conn
            .pragma_query_value(None, name, |row| row.get::<_, Value>(0))
            .unwrap()
        {
            Value::Text(text) => text,
            Value::Integer(value) => value.to_string(),
            other => panic!("unexpected {name}: {other:?}"),
        }
    }

    #[test]
    fn pragmas_match_the_kotlin_driver() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join(DB_NAME)).unwrap();
        let conn = db.connection();
        assert_eq!(pragma(&conn, "journal_mode"), "wal");
        // 1 = NORMAL
        assert_eq!(pragma(&conn, "synchronous"), "1");
        assert_eq!(pragma(&conn, "busy_timeout"), "10000");
        assert_eq!(pragma(&conn, "foreign_keys"), "0");
        assert_eq!(pragma(&conn, "user_version"), schema::VERSION.to_string());
    }

    #[test]
    fn fts5_is_available() {
        let db = Database::open_in_memory().unwrap();
        let conn = db.connection();
        conn.execute(
            "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
             createTime, pasteSearchContent, remote) VALUES ('a', 0, '', 0, 'h', 0, 'hello world', 0)",
            [],
        )
        .unwrap();
        let id: i64 = conn
            .query_row(
                "SELECT rowid FROM PasteDataEntityFts WHERE PasteDataEntityFts MATCH 'hello'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(id, 1);
    }

    #[test]
    fn reopening_keeps_the_data_and_does_not_migrate_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        Database::open(&path)
            .unwrap()
            .connection()
            .execute(
                "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('t', 0, 0)",
                [],
            )
            .unwrap();
        let db = Database::open(&path).unwrap();
        let count: i64 = db
            .connection()
            .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    /// A database left by an older Kotlin build (version 6 here, so `6.sqm` and `7.sqm` are
    /// pending) is migrated on open, and the rows it already holds survive.
    #[test]
    fn opening_an_older_database_runs_the_pending_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        {
            let db = Database::open(&path).unwrap();
            db.connection()
                .execute_batch(
                    "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('kept', 1, 2);
                     DROP INDEX IdxPeerTransportSpki;
                     DROP TABLE PeerTransportSecurity;
                     DROP INDEX IdxPasteDataInstanceStateId;
                     DROP TABLE PastePendingReceiveEntity;
                     DROP TABLE PasteRemoteCursorEntity;
                     DROP TABLE PluginStateEntity;
                     PRAGMA user_version = 6;",
                )
                .unwrap();
        }

        let db = Database::open(&path).unwrap();
        let conn = db.connection();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, schema::VERSION);
        let tag: String = conn
            .query_row("SELECT name FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tag, "kept");
        // The objects of 6.sqm and 7.sqm exist again.
        conn.execute(
            "INSERT INTO PluginStateEntity(id, version, enabled, source, installedAt) \
             VALUES ('p', '1', 0, 'local', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES ('a', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO PastePendingReceiveEntity(appInstanceId, remotePasteId, localPasteId) \
             VALUES ('a', 1, NULL)",
            [],
        )
        .unwrap();
        let _: String = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE name = 'IdxPasteDataInstanceStateId'",
                [],
                |row| row.get(0),
            )
            .unwrap();
    }

    /// A read-then-write transaction must take the write lock up front: with SQLite's default
    /// DEFERRED begin, a commit from another connection between the read and the write fails
    /// the write with `SQLITE_BUSY_SNAPSHOT`, which `busy_timeout` does not retry.
    #[test]
    fn read_then_write_transaction_survives_a_concurrent_commit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        let db = Database::open(&path).unwrap();
        let mut conn = db.connection();
        let tx = immediate(&mut conn).unwrap();
        tx.query_row("SELECT COUNT(*) FROM TagEntity", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();

        let writer_path = path.clone();
        let writer = std::thread::spawn(move || {
            let other = Database::open(&writer_path).unwrap();
            other
                .connection()
                .execute(
                    "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('b', 0, 0)",
                    [],
                )
                .unwrap();
        });
        // DEFERRED: the other write commits here. IMMEDIATE: it waits on our lock.
        std::thread::sleep(std::time::Duration::from_millis(200));
        tx.execute(
            "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('a', 0, 0)",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
        writer.join().unwrap();

        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn paste_change_hooks_notify_only_committed_paste_mutations() {
        let db = Database::open_in_memory().unwrap();
        let mut rx = db.subscribe_paste_changes();
        assert_eq!(*rx.borrow(), 0);

        // Unrelated table write does not bump the paste change revision.
        db.connection()
            .execute(
                "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('work', 0, 0)",
                [],
            )
            .unwrap();
        assert_eq!(db.paste_change_revision(), 0);
        assert!(!rx.has_changed().unwrap());

        // Rolled-back paste write does not bump the paste change revision.
        {
            let mut conn = db.connection();
            let tx = immediate(&mut conn).unwrap();
            tx.execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                 createTime, pasteSearchContent, remote) VALUES ('a', 0, '', 0, 'h1', 1, 'x', 0)",
                [],
            )
            .unwrap();
            tx.rollback().unwrap();
        }
        assert_eq!(db.paste_change_revision(), 0);
        assert!(!rx.has_changed().unwrap());

        // Committed paste write bumps the revision.
        db.connection()
            .execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                 createTime, pasteSearchContent, remote) VALUES ('a', 0, '', 0, 'h2', 2, 'y', 0)",
                [],
            )
            .unwrap();
        assert_eq!(db.paste_change_revision(), 1);
        assert!(rx.has_changed().unwrap());
        assert_eq!(*rx.borrow_and_update(), 1);
    }

    #[test]
    fn database_caps_cache_size_and_supports_shrink_memory() {
        let db = Database::open_in_memory().unwrap();
        let cache_size: i64 = db
            .connection()
            .pragma_query_value(None, "cache_size", |row| row.get(0))
            .unwrap();
        assert_eq!(cache_size, -1024);
        db.shrink_memory();
    }
}
