//! Port of Kotlin `SqlPasteDao` (`PasteDatabase.sq`), split into vertical domain submodules:
//! - [`crud`]: row creation, lookups, optimistic CAS updates, and same-hash local deduplication.
//! - [`query`]: simple & FTS5 search, keyset cursor pagination, sources, stats, and size boundaries.
//! - [`sync_repo`]: pull/push cursors, receipt state machine, live delivery, and file receives.
//! - [`reclaim`]: soft-delete marking, Cut delayed deletes, orphaned-task recovery, and decoupled
//!   managed-storage file reclamation.
//! - [`transfer`]: export pagination and offline storage migration `basePath` rewriting.

mod crud;
mod query;
mod reclaim;
mod sync_repo;
mod transfer;

use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, paste_state, reader};
use rusqlite::{Connection, OptionalExtension, Result, Row, params};

use crate::Database;
use crate::paste::in_list;
use crate::path::UserDataPathProvider;
use crate::task::TaskBuilder;

pub use crud::RawPasteSnapshot;
pub use query::{PasteCursor, PastePage, PasteResourceInfo, PasteSearch};
pub use reclaim::DeleteReclaimCache;
pub use sync_repo::{
    CloudFileReceivePrepare, CloudPasteReceipt, CompleteFileReceiveOutcome, FileReceivePrepare,
    InTransactionGuardReject, LivePasteReceipt,
};
pub use transfer::rewrite_managed_base_paths;

pub(super) const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;

/// Kotlin `markDeleteBatchNum`: rows marked deleted per transaction.
pub(super) const MARK_DELETE_BATCH_NUM: i64 = 50;

/// Shared SQL prefilter matching rows whose `pasteAppearItem` or `pasteCollection` mentions
/// `basePath`. Using `%basePath%` (without literal quotes) matches both raw JSON in
/// `pasteAppearItem` (`"basePath"`) and JSON-escaped string elements in `pasteCollection`
/// (`\"basePath\"`); callers always perform exact JSON decoding afterwards.
pub(super) const BASE_PATH_JSON_FILTER: &str =
    "(pasteAppearItem LIKE '%basePath%' OR pasteCollection LIKE '%basePath%')";

pub struct SqlPasteDao {
    pub(super) app_info: AppInfo,
    pub(super) database: Arc<Database>,
    pub(super) user_data_path_provider: Arc<UserDataPathProvider>,
}

impl SqlPasteDao {
    pub fn new(
        app_info: AppInfo,
        database: Arc<Database>,
        user_data_path_provider: Arc<UserDataPathProvider>,
    ) -> Self {
        Self {
            app_info,
            database,
            user_data_path_provider,
        }
    }

    pub fn user_data_path_provider(&self) -> &UserDataPathProvider {
        &self.user_data_path_provider
    }

    pub fn database(&self) -> &Arc<Database> {
        &self.database
    }

    /// Releases unused SQLite page-cache memory after bulk maintenance scans.
    pub fn shrink_memory(&self) {
        self.database.shrink_memory();
    }

    /// Subscribes to committed paste history mutations on the underlying database.
    pub fn subscribe_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.database.subscribe_paste_changes()
    }

    /// Notifies history subscribers of an out-of-band paste asset change (such as a newly
    /// rendered OpenGraph preview image file on disk).
    pub fn notify_paste_changed(&self) {
        self.database.notify_paste_changed();
    }

    pub(super) fn query_paste_data(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<PasteData>> {
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare(sql)?;
        statement.query_map(params, paste_data_from_row)?.collect()
    }

    pub(super) fn query_ids(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<i64>> {
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare(sql)?;
        statement.query_map(params, |row| row.get(0))?.collect()
    }

    pub(super) fn query_i64(&self, sql: &str, params: impl rusqlite::Params) -> Result<i64> {
        self.database
            .read_connection()?
            .query_row(sql, params, |row| row.get(0))
    }

    /// `SUM` is NULL over no rows; Kotlin reads that as 0.
    pub(super) fn query_sum(&self, sql: &str, params: impl rusqlite::Params) -> Result<i64> {
        self.database
            .read_connection()?
            .query_row(sql, params, |row| row.get::<_, Option<i64>>(0))
            .map(Option::unwrap_or_default)
    }
}

/// Resolves the `pasteUuid` to insert into `PasteDataEntity` inside an active SQLite
/// transaction so pre-Phase-2 LAN resends, back-sends, and concurrent duplicate deliveries never
/// fail with `UNIQUE constraint failed` on `IdxPasteDataUuid` (`WHERE pasteState != -1`), while
/// retries after soft-deletion (`pasteState = -1`) retain their original `pasteUuid`.
pub(super) fn resolve_active_insert_paste_uuid(
    conn: &Connection,
    candidate: &str,
    target_state: i32,
) -> Result<String> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed.len() > PasteData::MAX_PASTE_UUID_LENGTH {
        return Ok(PasteData::generate_paste_uuid());
    }
    if target_state == paste_state::DELETED {
        return Ok(trimmed.to_owned());
    }
    let existing_active_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM PasteDataEntity WHERE pasteUuid = ?1 AND pasteState != -1 LIMIT 1",
            [trimmed],
            |row| row.get(0),
        )
        .optional()?;
    if existing_active_id.is_none() {
        Ok(trimmed.to_owned())
    } else if PasteData::is_legacy_synthesized_paste_uuid(trimmed) {
        Ok(PasteData::generate_legacy_lan_paste_uuid())
    } else {
        Ok(PasteData::generate_paste_uuid())
    }
}

pub(super) fn insert_paste_data(conn: &Connection, paste: &PasteData, state: i32) -> Result<i64> {
    let paste_uuid = resolve_active_insert_paste_uuid(conn, &paste.paste_uuid, state)?;
    conn.execute(
        "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteAppearItem, pasteCollection, pasteType, source, size, hash, createTime, pasteSearchContent, pasteState, remote, pasteUuid)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            paste.app_instance_id,
            paste.favorite,
            paste.paste_appear_item.as_ref().map(PasteItem::to_stored_json),
            paste.paste_collection.to_stored_json(),
            paste.paste_type,
            paste.source,
            paste.size,
            paste.hash,
            paste.create_time,
            search_content(paste),
            state,
            paste.remote,
            paste_uuid,
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub(super) fn update_file_path(
    conn: &Connection,
    paste: &PasteData,
    loading_only: bool,
) -> Result<bool> {
    let updated = conn.execute(
        "UPDATE PasteDataEntity SET pasteAppearItem = ?1, pasteCollection = ?2,
pasteSearchContent = ?3 WHERE id = ?4 AND (NOT ?5 OR pasteState = 0)",
        params![
            paste
                .paste_appear_item
                .as_ref()
                .map(PasteItem::to_stored_json),
            paste.paste_collection.to_stored_json(),
            search_content(paste),
            paste.id,
            loading_only,
        ],
    )?;
    Ok(updated == 1)
}

/// The search text a new or moved row gets: the source app and the appear item's words.
pub(super) fn search_content(paste_data: &PasteData) -> String {
    let item_content = paste_data
        .paste_appear_item
        .as_ref()
        .and_then(reader::get_search_content);
    create_search_content(paste_data.source.as_deref(), item_content.as_deref())
}

/// Kotlin `PasteData.mapper`, over the columns of `SELECT *` in table order. An appear item
/// that does not decode becomes `None` (logged); a collection keeps the items that decode.
pub(super) fn paste_data_from_row(row: &Row) -> Result<PasteData> {
    let paste_appear_item = row.get::<_, Option<String>>(3)?.and_then(|stored| {
        let item = PasteItem::from_stored_json(&stored);
        if item.is_none() {
            tracing::error!("Unsupported or invalid stored pasteAppearItem; using null");
        }
        item
    });
    Ok(PasteData {
        id: row.get(0)?,
        app_instance_id: row.get(1)?,
        favorite: row.get(2)?,
        paste_appear_item,
        paste_collection: PasteCollection::from_stored_json_tolerant(&row.get::<_, String>(4)?),
        paste_type: row.get(5)?,
        source: row.get(6)?,
        size: row.get(7)?,
        hash: row.get(8)?,
        create_time: row.get(9)?,
        paste_search_content: row.get(10)?,
        paste_state: row.get(11)?,
        remote: row.get(12)?,
        paste_uuid: row.get(13)?,
    })
}

pub(super) fn raw_paste_snapshot_from_row(row: &Row) -> Result<RawPasteSnapshot> {
    let paste = paste_data_from_row(row)?;
    let raw_appear_item: Option<String> = row.get("pasteAppearItem")?;
    let raw_collection: String = row.get("pasteCollection")?;
    Ok(RawPasteSnapshot {
        paste,
        raw_appear_item,
        raw_collection,
    })
}

pub(super) fn mark_delete_paste_data(conn: &Connection, ids: &[i64]) -> Result<()> {
    let sql = format!(
        "UPDATE PasteDataEntity\nSET pasteState = -1\nWHERE id IN {}",
        in_list(1, ids.len())
    );
    conn.execute(&sql, rusqlite::params_from_iter(ids))?;
    Ok(())
}

pub(super) fn mark_deleted_and_queue_delete_tasks(
    conn: &Connection,
    ids: &[i64],
) -> Result<Vec<i64>> {
    mark_delete_paste_data(conn, ids)?;
    let mut builder = TaskBuilder::new(conn);
    builder.add_delete_paste_tasks(ids)?;
    Ok(builder.into_tasks())
}

/// Marks a single paste deleted, settles any pending LAN receive receipts pointing to it, and
/// queues its file-reclaim delete task within an existing SQLite write transaction.
pub(crate) fn mark_deleted_and_settle_paste_in_tx(conn: &Connection, id: i64) -> Result<Vec<i64>> {
    sync_repo::settle_deleted_receipts(conn, &[id])?;
    mark_deleted_and_queue_delete_tasks(conn, &[id])
}

#[cfg(test)]
pub(crate) mod test_support {
    use crosspaste_core::paste::{PasteItem, PasteType, create, paste_state};
    use crosspaste_core::time::now_epoch_millis;

    use super::*;

    /// A loaded text paste from this device, created now.
    pub fn text_paste(text: &str) -> PasteData {
        let item = create::text(vec!["text/plain".into()], text.into(), None);
        PasteData {
            app_instance_id: "test-instance".into(),
            paste_type: PasteType::TEXT.code,
            size: item.size,
            hash: item.hash.clone(),
            paste_appear_item: Some(PasteItem::Text(item)),
            create_time: now_epoch_millis(),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    pub fn insert(database: &Arc<Database>, paste: &PasteData) -> i64 {
        let app_info = AppInfo {
            app_instance_id: "test-instance".into(),
            app_version: "1.0.0".into(),
            app_revision: "abc".into(),
            user_name: "testUser".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        SqlPasteDao::new(app_info, database.clone(), unused_storage())
            .create_paste_data(paste, None)
            .unwrap()
    }

    /// A storage root for daos whose test never touches files.
    pub fn unused_storage() -> Arc<UserDataPathProvider> {
        Arc::new(UserDataPathProvider::new(
            std::env::temp_dir().join("crosspaste-test-unused-storage"),
        ))
    }

    pub fn insert_text(database: &Arc<Database>, text: &str) -> i64 {
        insert(database, &text_paste(text))
    }
}

#[cfg(test)]
mod tests;
