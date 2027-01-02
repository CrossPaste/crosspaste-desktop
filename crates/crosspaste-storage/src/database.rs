//! Port of Kotlin `DesktopDriverFactory` (with `HikariSqliteDriver.getVersion`/`setVersion`)
//! and `createDatabase`: opens `crosspaste.db`, applies the connection pragmas, and creates or
//! migrates the schema.
//!
//! File-backed databases use one dedicated read-write connection (owning migrations,
//! `BEGIN IMMEDIATE` write transactions, and paste-change update/commit/rollback hooks) paired
//! with a lazy, bounded pool of `SQLITE_OPEN_READ_ONLY` (`PRAGMA query_only = ON`) connections
//! so WAL reads (FTS5 search, storage statistics, exports, and reclaim scans) run concurrently
//! without stalling writes. In-memory databases fall back to the single connection with temporary
//! `PRAGMA query_only = ON` while a [`ReadConnection`] is checked out.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use rusqlite::{Connection, OpenFlags, Result, Transaction, TransactionBehavior};
use tokio::sync::watch;

use crate::schema;

/// Kotlin `DriverFactory.dbName`, resolved in the `data` directory.
pub const DB_NAME: &str = "crosspaste.db";

/// Default maximum number of concurrent read-only SQLite connections for file-backed databases.
pub const DEFAULT_READ_POOL_SIZE: usize = 4;

struct PasteChangeHooks {
    dirty: AtomicBool,
    committed_dirty: AtomicBool,
}

impl Default for PasteChangeHooks {
    fn default() -> Self {
        Self {
            dirty: AtomicBool::new(false),
            committed_dirty: AtomicBool::new(false),
        }
    }
}

struct ReadPoolState {
    idle: Vec<Connection>,
    open_count: usize,
    shrink_epoch: u64,
}

struct ReadPool {
    path: PathBuf,
    max_connections: usize,
    state: Mutex<ReadPoolState>,
    available: Condvar,
}

struct OpenSlotGuard<'a> {
    pool: &'a ReadPool,
    armed: bool,
}

impl Drop for OpenSlotGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self.pool.state.lock().unwrap_or_else(|e| e.into_inner());
            state.open_count -= 1;
            self.pool.available.notify_one();
        }
    }
}

impl ReadPool {
    fn new(path: PathBuf, max_connections: usize) -> Self {
        Self {
            path,
            max_connections,
            state: Mutex::new(ReadPoolState {
                idle: Vec::new(),
                open_count: 0,
                shrink_epoch: 0,
            }),
            available: Condvar::new(),
        }
    }

    fn checkout(&self) -> Result<(Connection, u64)> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(conn) = state.idle.pop() {
                return Ok((conn, state.shrink_epoch));
            }
            if state.open_count < self.max_connections {
                state.open_count += 1;
                let epoch = state.shrink_epoch;
                drop(state);
                let mut guard = OpenSlotGuard {
                    pool: self,
                    armed: true,
                };
                let conn = open_read_only_connection(&self.path)?;
                guard.armed = false;
                return Ok((conn, epoch));
            }
            state = self
                .available
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    fn checkin(&self, conn: Connection, checkout_epoch: u64) {
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        let dirty_tx = !conn.is_autocommit();
        let evicted = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if dirty_tx || state.shrink_epoch != checkout_epoch {
                state.open_count -= 1;
                self.available.notify_one();
                Some(conn)
            } else {
                state.idle.push(conn);
                self.available.notify_one();
                None
            }
        };
        drop(evicted);
    }

    fn shrink_memory(&self) {
        let evicted = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shrink_epoch = state.shrink_epoch.wrapping_add(1);
            let idle = std::mem::take(&mut state.idle);
            state.open_count -= idle.len();
            if !idle.is_empty() {
                self.available.notify_all();
            }
            idle
        };
        drop(evicted);
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.open_count, state.idle.len())
    }
}

/// Guard for the single dedicated read-write SQLite connection.
///
/// Defers broadcasting paste-history change notifications until this guard drops so SQLite has
/// already written the WAL commit frame and updated `-shm` before read-pool subscribers wake.
pub struct WriteConnection<'a> {
    conn: MutexGuard<'a, Connection>,
    hooks: &'a PasteChangeHooks,
    paste_changes: &'a watch::Sender<u64>,
}

impl Deref for WriteConnection<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        &self.conn
    }
}

impl DerefMut for WriteConnection<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.conn
    }
}

impl Drop for WriteConnection<'_> {
    fn drop(&mut self) {
        if !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK;");
        }
        if self.hooks.committed_dirty.swap(false, Ordering::AcqRel) {
            self.paste_changes
                .send_modify(|rev| *rev = rev.wrapping_add(1));
        }
        // `self.conn` drops immediately after `Drop::drop` returns, so the WAL commit is already
        // visible to readers AND no subsequent writer can enter before `paste_changes` advances.
    }
}

enum ReadConnectionInner<'a> {
    Pooled {
        pool: &'a ReadPool,
        conn: Option<Connection>,
        shrink_epoch: u64,
    },
    InMemory {
        conn: MutexGuard<'a, Connection>,
    },
}

/// Guard for a read-only SQLite connection checked out from the read pool (or the single
/// connection with temporary `PRAGMA query_only = ON` for in-memory databases).
///
/// Intentionally implements only [`Deref`] (not [`DerefMut`]) to prevent accidental write
/// transactions; use [`Self::read_transaction`] for consistent multi-statement WAL snapshots.
pub struct ReadConnection<'a> {
    inner: ReadConnectionInner<'a>,
}

impl ReadConnection<'_> {
    /// Begins a `DEFERRED` read-only transaction so multiple queries observe one consistent WAL
    /// snapshot without blocking writers.
    pub fn read_transaction(&mut self) -> Result<Transaction<'_>> {
        let conn = match &mut self.inner {
            ReadConnectionInner::Pooled { conn, .. } => {
                conn.as_mut().expect("read connection present until Drop")
            }
            ReadConnectionInner::InMemory { conn } => conn,
        };
        conn.transaction_with_behavior(TransactionBehavior::Deferred)
    }
}

impl Deref for ReadConnection<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        match &self.inner {
            ReadConnectionInner::Pooled { conn, .. } => {
                conn.as_ref().expect("read connection present until Drop")
            }
            ReadConnectionInner::InMemory { conn } => conn,
        }
    }
}

impl Drop for ReadConnection<'_> {
    fn drop(&mut self) {
        match &mut self.inner {
            ReadConnectionInner::Pooled {
                pool,
                conn,
                shrink_epoch,
            } => {
                if let Some(conn) = conn.take() {
                    pool.checkin(conn, *shrink_epoch);
                }
            }
            ReadConnectionInner::InMemory { conn } => {
                if !conn.is_autocommit() {
                    let _ = conn.execute_batch("ROLLBACK;");
                }
                let _ = conn.pragma_update(None, "query_only", false);
            }
        }
    }
}

pub struct Database {
    /// Declared BEFORE `writer` (and explicitly taken first in `Drop::drop`) so all pooled
    /// read-only connections are closed first. That leaves `writer` as the sole remaining
    /// read-write connection when it closes, allowing SQLite to perform a clean final WAL
    /// checkpoint and unlink `-wal`/`-shm`.
    read_pool: Option<ReadPool>,
    writer: Mutex<Connection>,
    paste_change_hooks: Arc<PasteChangeHooks>,
    paste_changes: watch::Sender<u64>,
}

impl Drop for Database {
    fn drop(&mut self) {
        // Close every pooled read-only connection before closing `writer` so SQLite's final WAL
        // checkpoint can run cleanly when `writer` closes.
        drop(self.read_pool.take());
        // Roll back any dangling transaction and detach hooks before `sqlite3_close()` runs: in
        // `rusqlite 0.44`, boxed hook closures are owned via `sqlite3_set_clientdata`, which
        // SQLite frees during `sqlite3Close` BEFORE `sqlite3RollbackAll` invokes `rollback_hook`,
        // causing a use-after-free SIGSEGV if a connection drops with an open transaction.
        let conn = self.writer.get_mut().unwrap_or_else(|e| e.into_inner());
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        let _ = conn.update_hook(None::<fn(rusqlite::hooks::Action, &str, &str, i64)>);
        let _ = conn.commit_hook(None::<fn() -> bool>);
        let _ = conn.rollback_hook(None::<fn()>);
    }
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_read_pool_size(path, DEFAULT_READ_POOL_SIZE)
    }

    pub fn open_with_read_pool_size(path: &Path, max_readers: usize) -> Result<Self> {
        // Resolve relative paths without `fs::canonicalize` verbatim prefixes (`\\?\` on Windows)
        // so later working-directory changes cannot break lazy read-only opens.
        let abs_path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        tracing::debug!(path = %abs_path.display(), max_readers, "Opening SQLite database");
        let conn = Connection::open_with_flags(
            &abs_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .inspect_err(|err| {
            tracing::error!(path = %abs_path.display(), error = %err, "Failed to open SQLite database");
        })?;
        let db = Self::init(conn, Some(ReadPool::new(abs_path.clone(), max_readers.max(1))))
            .inspect_err(|err| {
                tracing::error!(path = %abs_path.display(), error = %err, "Failed to initialize SQLite database");
            })?;
        tracing::info!(
            path = %abs_path.display(),
            schema_version = schema::VERSION,
            "SQLite database ready"
        );
        Ok(db)
    }

    /// A private in-memory database with the full schema (Kotlin `TestDriverFactory`).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(mut conn: Connection, read_pool: Option<ReadPool>) -> Result<Self> {
        apply_pragmas(&conn)?;
        migrate_if_needed(&mut conn)?;
        let (paste_changes, _) = watch::channel(0u64);
        let paste_change_hooks = Arc::new(PasteChangeHooks::default());
        install_paste_change_hooks(&mut conn, paste_change_hooks.clone())?;
        Ok(Self {
            read_pool,
            writer: Mutex::new(conn),
            paste_change_hooks,
            paste_changes,
        })
    }

    pub fn write_connection(&self) -> WriteConnection<'_> {
        let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        WriteConnection {
            conn,
            hooks: &self.paste_change_hooks,
            paste_changes: &self.paste_changes,
        }
    }

    pub fn connection(&self) -> WriteConnection<'_> {
        self.write_connection()
    }

    pub fn read_connection(&self) -> Result<ReadConnection<'_>> {
        match &self.read_pool {
            Some(pool) => {
                let (conn, shrink_epoch) = pool.checkout()?;
                Ok(ReadConnection {
                    inner: ReadConnectionInner::Pooled {
                        pool,
                        conn: Some(conn),
                        shrink_epoch,
                    },
                })
            }
            None => {
                let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                conn.pragma_update(None, "query_only", true)?;
                Ok(ReadConnection {
                    inner: ReadConnectionInner::InMemory { conn },
                })
            }
        }
    }

    pub fn read_pool_capacity(&self) -> usize {
        self.read_pool
            .as_ref()
            .map_or(1, |pool| pool.max_connections)
    }

    #[cfg(test)]
    pub(crate) fn read_pool_stats(&self) -> (usize, usize) {
        self.read_pool.as_ref().map_or((0, 0), ReadPool::stats)
    }

    /// Subscribes to committed mutations on paste history tables (`PasteDataEntity` and
    /// `PasteTagEntity`). Rapid commits coalesce to the latest monotonic revision.
    ///
    /// Notifications are conservative invalidation signals emitted when the [`WriteConnection`]
    /// carrying a committed paste write drops (after SQLite finishes writing the WAL commit
    /// frame). Full transaction rollbacks suppress notification, while a paste write rolled back to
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

    /// Releases unused SQLite page-cache memory back to the OS allocator by evicting idle
    /// read-only pool connections and issuing `PRAGMA shrink_memory` on the write connection.
    pub fn shrink_memory(&self) {
        // Sequential lock acquisition: never hold `writer` and `read_pool.state` together.
        if let Some(pool) = &self.read_pool {
            pool.shrink_memory();
        }
        let _ = self
            .write_connection()
            .execute_batch("PRAGMA shrink_memory;");
        tracing::debug!("Shrunk SQLite page-cache memory");
    }
}

fn install_paste_change_hooks(conn: &mut Connection, hooks: Arc<PasteChangeHooks>) -> Result<()> {
    let hooks_update = hooks.clone();
    conn.update_hook(Some(move |_action, _db: &str, table: &str, _rowid: i64| {
        if table == "PasteDataEntity" || table == "PasteTagEntity" {
            hooks_update.dirty.store(true, Ordering::Release);
        }
    }))?;
    let hooks_commit = hooks.clone();
    conn.commit_hook(Some(move || {
        // `sqlite3_commit_hook` fires before the WAL commit frame is finalized; mark
        // `committed_dirty` and broadcast in `WriteConnection::drop` once readers can see it.
        if hooks_commit.dirty.swap(false, Ordering::AcqRel) {
            hooks_commit.committed_dirty.store(true, Ordering::Release);
        }
        false
    }))?;
    conn.rollback_hook(Some(move || {
        // Only clear the in-flight transaction flag; an earlier transaction on the same
        // `WriteConnection` may already have committed and still owe a notification on drop.
        hooks.dirty.store(false, Ordering::Release);
    }))?;
    Ok(())
}

fn open_read_only_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    apply_read_pragmas(&conn)?;
    Ok(conn)
}

fn apply_read_pragmas(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "busy_timeout", 10_000)?;
    // Cap each pooled reader's page cache at 1 MiB to match the write connection.
    conn.pragma_update(None, "cache_size", -1024)?;
    conn.pragma_update(None, "query_only", true)?;
    conn.pragma_update(None, "foreign_keys", false)
}

/// The pragmas Kotlin sets through sqlite-jdbc's connection properties.
fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "busy_timeout", 10_000)?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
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
        tracing::info!("Creating initial SQLite database schema");
        schema::create(&tx)?;
    }
    if version < schema::VERSION {
        tracing::info!(
            from_version = version,
            to_version = schema::VERSION,
            "Migrating SQLite database schema"
        );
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
             createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'h', 0, 'hello world', 0, 'u-fts')",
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
            let conn = Connection::open(&path).unwrap();
            apply_pragmas(&conn).unwrap();
            schema::create(&conn).unwrap();
            schema::migrate(&conn, 0, 6).unwrap();
            conn.execute_batch(
                "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('kept', 1, 2);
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
                 createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'h1', 1, 'x', 0, 'u-rb1')",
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
                 createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'h2', 2, 'y', 0, 'u-ok1')",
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

    #[test]
    fn read_pool_allows_concurrent_reads_and_writes_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        let db = Database::open_with_read_pool_size(&path, 2).unwrap();

        db.write_connection()
            .execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                 createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'h1', 1, 'hello world', 0, 'u-p1')",
                [],
            )
            .unwrap();

        // While an uncommitted IMMEDIATE write transaction holds the writer lock, both pooled
        // readers run SELECT and FTS5 queries concurrently without blocking and do not see the
        // uncommitted row.
        let mut writer = db.write_connection();
        let tx = immediate(&mut writer).unwrap();
        tx.execute(
            "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
             createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'h2', 2, 'pending row', 0, 'u-p2')",
            [],
        )
        .unwrap();

        let r1 = db.read_connection().unwrap();
        let r2 = db.read_connection().unwrap();
        let count_r1: i64 = r1
            .query_row("SELECT COUNT(*) FROM PasteDataEntity", [], |row| row.get(0))
            .unwrap();
        let fts_id: i64 = r2
            .query_row(
                "SELECT rowid FROM PasteDataEntityFts WHERE PasteDataEntityFts MATCH 'hello'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count_r1, 1);
        assert_eq!(fts_id, 1);
        drop(r1);
        drop(r2);

        tx.commit().unwrap();
        drop(writer);

        // While a reader holds a DEFERRED snapshot transaction, a writer can still commit; the
        // held snapshot stays pinned to 2 rows while a fresh read sees all 3 immediately.
        let mut snap_reader = db.read_connection().unwrap();
        let snap_tx = snap_reader.read_transaction().unwrap();
        let before: i64 = snap_tx
            .query_row("SELECT COUNT(*) FROM PasteDataEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(before, 2);

        db.write_connection()
            .execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                 createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'h3', 3, 'third row', 0, 'u-p3')",
                [],
            )
            .unwrap();

        let during: i64 = snap_tx
            .query_row("SELECT COUNT(*) FROM PasteDataEntity", [], |row| row.get(0))
            .unwrap();
        let fresh: i64 = db
            .read_connection()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM PasteDataEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(during, 2);
        assert_eq!(fresh, 3);
    }

    #[test]
    fn read_pool_enforces_bound_and_wakes_waiters_on_release() {
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        let db = Arc::new(Database::open_with_read_pool_size(&path, 2).unwrap());

        let r1 = db.read_connection().unwrap();
        let r2 = db.read_connection().unwrap();
        assert_eq!(db.read_pool_stats(), (2, 0));

        let (started_tx, started_rx) = mpsc::channel();
        let (acquired_tx, acquired_rx) = mpsc::channel();
        let db_waiter = db.clone();
        let waiter = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let reader = db_waiter.read_connection().unwrap();
            let one: i64 = reader.query_row("SELECT 1", [], |row| row.get(0)).unwrap();
            acquired_tx.send(one).unwrap();
        });

        started_rx.recv().unwrap();
        assert!(
            acquired_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "third reader must block while pool of 2 is saturated"
        );

        drop(r1);
        assert_eq!(
            acquired_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("releasing a reader must wake the waiting thread"),
            1
        );
        waiter.join().unwrap();
        drop(r2);

        // Both connections are returned idle and reused without opening extra handles.
        assert_eq!(db.read_pool_stats(), (2, 2));
        let _reused = db.read_connection().unwrap();
        assert_eq!(db.read_pool_stats(), (2, 1));
    }

    #[test]
    fn read_connections_enforce_read_only_and_matching_pragmas() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        let db = Database::open(&path).unwrap();
        assert_eq!(db.read_pool_capacity(), DEFAULT_READ_POOL_SIZE);
        {
            let conn = db.read_connection().unwrap();
            assert_eq!(pragma(&conn, "busy_timeout"), "10000");
            assert_eq!(pragma(&conn, "cache_size"), "-1024");
            assert_eq!(pragma(&conn, "query_only"), "1");
            assert_eq!(pragma(&conn, "foreign_keys"), "0");
            assert!(
                conn.execute(
                    "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('nope', 0, 0)",
                    [],
                )
                .is_err(),
                "file-backed read connection must reject writes"
            );
        }

        let mem = Database::open_in_memory().unwrap();
        assert_eq!(mem.read_pool_capacity(), 1);
        {
            let mut conn = mem.read_connection().unwrap();
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 0);
            let tx = conn.read_transaction().unwrap();
            assert!(
                tx.execute(
                    "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('nope', 0, 0)",
                    [],
                )
                .is_err(),
                "in-memory read connection must reject writes"
            );
        }
        // `query_only` must be cleared on Drop so subsequent writes succeed.
        mem.write_connection()
            .execute(
                "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('ok', 0, 0)",
                [],
            )
            .unwrap();
    }

    #[test]
    fn paste_change_hooks_notify_only_after_commit_is_visible_to_read_pool() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        let db = Database::open(&path).unwrap();
        let rx = db.subscribe_paste_changes();

        // Rolled-back-only WriteConnection does not notify.
        {
            let mut writer = db.write_connection();
            let tx = immediate(&mut writer).unwrap();
            tx.execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                 createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'rb', 1, 'x', 0, 'u-wrb')",
                [],
            )
            .unwrap();
            tx.rollback().unwrap();
        }
        assert_eq!(db.paste_change_revision(), 0);
        assert!(!rx.has_changed().unwrap());

        // Committed write followed by a rolled-back write on the same WriteConnection defers
        // notification until Drop, and the committed row is immediately visible to the read pool.
        {
            let mut writer = db.write_connection();
            let tx1 = immediate(&mut writer).unwrap();
            tx1.execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                 createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'ok', 2, 'y', 0, 'u-wok')",
                [],
            )
            .unwrap();
            tx1.commit().unwrap();
            assert_eq!(db.paste_change_revision(), 0);
            assert!(!rx.has_changed().unwrap());

            let tx2 = immediate(&mut writer).unwrap();
            tx2.execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, size, hash, \
                 createTime, pasteSearchContent, remote, pasteUuid) VALUES ('a', 0, '', 0, 'rb2', 3, 'z', 0, 'u-wrb2')",
                [],
            )
            .unwrap();
            tx2.rollback().unwrap();
            assert_eq!(db.paste_change_revision(), 0);
        }

        assert!(rx.has_changed().unwrap());
        assert_eq!(db.paste_change_revision(), 1);
        let visible_count: i64 = db
            .read_connection()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM PasteDataEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(visible_count, 1);
    }

    #[test]
    fn shrink_memory_evicts_idle_and_in_flight_readers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        let db = Database::open_with_read_pool_size(&path, 2).unwrap();

        let r1 = db.read_connection().unwrap();
        let r2 = db.read_connection().unwrap();
        drop(r1);
        assert_eq!(db.read_pool_stats(), (2, 1));

        db.shrink_memory();
        assert_eq!(db.read_pool_stats(), (1, 0));

        drop(r2);
        assert_eq!(db.read_pool_stats(), (0, 0));

        let reopened = db.read_connection().unwrap();
        assert_eq!(db.read_pool_stats(), (1, 0));
        let count: i64 = reopened
            .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn dropping_database_checkpoints_wal_after_closing_read_pool() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        let wal_path = path.with_file_name(format!("{DB_NAME}-wal"));

        {
            let db = Database::open(&path).unwrap();
            db.write_connection()
                .execute(
                    "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('persisted', 1, 2)",
                    [],
                )
                .unwrap();
            let tag: String = db
                .read_connection()
                .unwrap()
                .query_row("SELECT name FROM TagEntity", [], |row| row.get(0))
                .unwrap();
            assert_eq!(tag, "persisted");
            assert_eq!(db.read_pool_stats(), (1, 1));
        }

        let wal_len = std::fs::metadata(&wal_path).map_or(0, |meta| meta.len());
        assert_eq!(wal_len, 0, "WAL must be checkpointed when Database drops");

        let reopened = Database::open(&path).unwrap();
        let tag: String = reopened
            .read_connection()
            .unwrap()
            .query_row("SELECT name FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tag, "persisted");
    }

    #[test]
    fn dropping_database_with_uncommitted_transaction_rolls_back_without_crashing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_NAME);
        {
            let db = Database::open(&path).unwrap();
            let writer = db.write_connection();
            writer.execute_batch("BEGIN IMMEDIATE;").unwrap();
            writer
                .execute(
                    "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('uncommitted', 1, 1)",
                    [],
                )
                .unwrap();
            // Drop `writer` and `db` without committing: must roll back cleanly without
            // triggering a `rusqlite 0.44` rollback_hook use-after-free during `sqlite3_close`.
        }
        let reopened = Database::open(&path).unwrap();
        let count: i64 = reopened
            .read_connection()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}
