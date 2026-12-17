//! Port of Kotlin `SqlPasteDao` (`PasteDatabase.sq`), with its `PasteDao` and `SearchPasteData`
//! interfaces, which have no other implementation.
//!
//! Ported so far: reading, creating, and editing rows, the list and search queries, the size
//! and cleanup lookups, the state and time updates, marking rows deleted (`markDelete*`,
//! `cutPasteData`, `markDeleteByCleanTime`), and deleting them with their files
//! (`deletePasteData`). Marking queues delete tasks in the same transaction; Kotlin submits
//! them to the task executor, and until that is ported they return the task ids. Still in
//! Kotlin only:
//! - export and `getPasteResourceInfo`.
//!
//! The `Flow` variants (`getPasteDataFlow`, `searchPasteDataFlow`,
//! `getNoDeletePasteDataFlow`) are plain queries until the UI needs change notifications.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
#[cfg(test)]
use crosspaste_core::paste::PasteType;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, paste_state, reader};
use crosspaste_core::time::now_epoch_millis;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Result, Row, params, params_from_iter};

use super::files::{
    FileReceiveMode, bind_external_receive_paths, bind_file_receive_paths, clear_paste_data_except,
    extract_managed_owner_paste_dir, file_receive_directories, get_file_paths,
    managed_reference_file_paths, rewrite_managed_base_paths_in_paste,
};
use super::{in_list, paste_search_fts_query};
use crate::Database;
use crate::database::immediate;
use crate::path::{
    AppFileType, UserDataPathProvider, create_paste_relative_path, delete_path_under_except,
};
use crate::task::{PasteTaskExtraInfo, TaskBuilder, task_status, task_type};

const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;

/// Kotlin `markDeleteBatchNum`: rows marked deleted per transaction.
const MARK_DELETE_BATCH_NUM: i64 = 50;

/// The `WHERE` filters shared by `simpleSearch`, `simpleSearchAsc`, and `complexSearch`.
const SEARCH_FILTERS: &str = "CASE WHEN :appInstanceId IS NOT NULL
        THEN CASE WHEN :local
            THEN appInstanceId = :appInstanceId
            ELSE appInstanceId != :appInstanceId
        END
        ELSE TRUE
    END AND
    (:filterByPasteType OR (pasteType IN {types}) OR (:matchUnknownPasteType AND pasteType NOT IN (0, 1, 2, 3, 4, 5, 6))) AND
    CASE WHEN :tagId IS NOT NULL
        THEN EXISTS (
            SELECT 1 FROM PasteTagEntity
            WHERE PasteTagEntity.pasteId = PasteDataEntity.id
            AND PasteTagEntity.tagId = :tagId
        )
        ELSE TRUE
    END";

/// Per-drain incremental cache of latest delayed-delete deadlines for `PasteState::DELETED` rows,
/// avoiding repeated full-table scans of `PasteTaskEntity` during bulk reclamation.
///
/// Lazily initializes on the first deletion that actually overlaps a `DELETED` managed file
/// reference (or a `DELETED` original owner), and tracks the highest `taskId` observed so
/// subsequent checks only read newly inserted tasks via `INTEGER PRIMARY KEY (taskId > ?)`.
#[derive(Debug, Default)]
pub struct DeleteReclaimCache {
    initialized: bool,
    max_task_id: i64,
    deadlines: HashMap<i64, i64>,
}

impl DeleteReclaimCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn refresh(&mut self, conn: &Connection) -> Result<()> {
        if !self.initialized {
            let latest_task_id: i64 = conn.query_row(
                "SELECT COALESCE(MAX(taskId), 0) FROM PasteTaskEntity",
                [],
                |row| row.get(0),
            )?;
            let sql = format!(
                "SELECT t.pasteDataId, t.taskType, t.extraInfo
FROM PasteTaskEntity t
CROSS JOIN PasteDataEntity p ON p.id = t.pasteDataId
WHERE p.pasteState = {}
  AND t.taskType IN ({}, {})
ORDER BY t.taskId DESC",
                paste_state::DELETED,
                task_type::DELETE_PASTE_TASK,
                task_type::DELAYED_DELETE_PASTE_TASK,
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i32>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            let mut seen = HashSet::new();
            self.deadlines.clear();
            for row in rows {
                let (paste_data_id, task_kind, extra_info) = row?;
                if !seen.insert(paste_data_id) {
                    continue;
                }
                if task_kind == task_type::DELAYED_DELETE_PASTE_TASK
                    && let Ok(PasteTaskExtraInfo::DelayedDelete(info)) =
                        PasteTaskExtraInfo::from_json(&extra_info)
                {
                    self.deadlines.insert(paste_data_id, info.execute_after);
                }
            }
            self.max_task_id = latest_task_id;
            self.initialized = true;
            return Ok(());
        }

        // Incremental delta using `INTEGER PRIMARY KEY (taskId > ?)` so concurrent Cuts or
        // immediate deletes are reflected immediately without re-scanning `PasteTaskEntity`.
        let sql = format!(
            "SELECT taskId, pasteDataId, taskType, extraInfo
FROM PasteTaskEntity
WHERE taskId > ?1
  AND taskType IN ({}, {})
ORDER BY taskId ASC",
            task_type::DELETE_PASTE_TASK,
            task_type::DELAYED_DELETE_PASTE_TASK,
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([self.max_task_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, i32>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (task_id, paste_data_id, task_kind, extra_info) = row?;
            if task_id > self.max_task_id {
                self.max_task_id = task_id;
            }
            let Some(paste_data_id) = paste_data_id else {
                continue;
            };
            if task_kind == task_type::DELAYED_DELETE_PASTE_TASK {
                if let Ok(PasteTaskExtraInfo::DelayedDelete(info)) =
                    PasteTaskExtraInfo::from_json(&extra_info)
                {
                    self.deadlines.insert(paste_data_id, info.execute_after);
                } else {
                    self.deadlines.remove(&paste_data_id);
                }
            } else {
                self.deadlines.remove(&paste_data_id);
            }
        }
        Ok(())
    }

    fn deadline(&self, paste_id: i64) -> Option<i64> {
        self.deadlines.get(&paste_id).copied()
    }
}

/// The filters of a paste search (Kotlin `searchPasteData` parameters).
#[derive(Debug, Clone)]
pub struct PasteSearch {
    /// Words every result's search content must have a word starting with; empty lists all.
    pub search_terms: Vec<String>,
    /// `Some(true)`: only this device's pastes; `Some(false)`: only other devices'.
    pub local: Option<bool>,
    /// Paste type codes to OR-match; empty (with `include_unknown_paste_type == false`) means every type.
    pub paste_type_list: Vec<i32>,
    /// When `true`, also match rows whose stored `pasteType` is outside the known `PasteType::ALL` codes.
    pub include_unknown_paste_type: bool,
    /// `true`: newest first.
    pub sort: bool,
    pub tag: Option<i64>,
    pub limit: i64,
}

impl PasteSearch {
    /// Kotlin's defaults: every device and type, newest first, no tag.
    pub fn new(search_terms: Vec<String>, limit: i64) -> Self {
        Self {
            search_terms,
            local: None,
            paste_type_list: Vec::new(),
            include_unknown_paste_type: false,
            sort: true,
            tag: None,
            limit,
        }
    }
}

/// Keyset cursor for stable `(created_at_ms, id)` pagination over [`PasteData`] rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteCursor {
    pub created_at_ms: i64,
    pub id: i64,
}

impl PasteCursor {
    pub const fn new(created_at_ms: i64, id: i64) -> Self {
        Self { created_at_ms, id }
    }

    pub fn from_paste(paste: &PasteData) -> Self {
        Self {
            created_at_ms: paste.create_time,
            id: paste.id,
        }
    }
}

/// One bounded page of [`PasteData`] results produced by keyset pagination.
#[derive(Debug, Clone, PartialEq)]
pub struct PastePage {
    pub items: Vec<PasteData>,
    /// Cursor of the last item in [`Self::items`] when more matching rows exist after this page.
    pub next_cursor: Option<PasteCursor>,
}

fn into_page(mut rows: Vec<PasteData>, limit: i64) -> PastePage {
    let limit_usize = usize::try_from(limit).unwrap_or(0);
    let has_more = rows.len() > limit_usize;
    if has_more {
        rows.truncate(limit_usize);
    }
    let next_cursor = if has_more {
        rows.last().map(PasteCursor::from_paste)
    } else {
        None
    };
    PastePage {
        items: rows,
        next_cursor,
    }
}

/// Kotlin `PasteResourceInfo`: aggregate item counts and byte sizes across active pastes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PasteResourceInfo {
    pub paste_count: i64,
    pub paste_size: i64,
    pub text_count: i64,
    pub text_size: i64,
    pub color_count: i64,
    pub color_size: i64,
    pub url_count: i64,
    pub url_size: i64,
    pub html_count: i64,
    pub html_size: i64,
    pub rtf_count: i64,
    pub rtf_size: i64,
    pub image_count: i64,
    pub image_size: i64,
    pub file_count: i64,
    pub file_size: i64,
}

impl PasteResourceInfo {
    fn add_item(&mut self, item: &PasteItem) {
        let size = item.size();
        self.paste_count += 1;
        self.paste_size += size;
        match item {
            PasteItem::Text(_) => {
                self.text_count += 1;
                self.text_size += size;
            }
            PasteItem::Color(_) => {
                self.color_count += 1;
                self.color_size += size;
            }
            PasteItem::Url(_) => {
                self.url_count += 1;
                self.url_size += size;
            }
            PasteItem::Html(_) => {
                self.html_count += 1;
                self.html_size += size;
            }
            PasteItem::Rtf(_) => {
                self.rtf_count += 1;
                self.rtf_size += size;
            }
            PasteItem::Images(_) => {
                self.image_count += 1;
                self.image_size += size;
            }
            PasteItem::Files(_) => {
                self.file_count += 1;
                self.file_size += size;
            }
        }
    }
}

pub struct SqlPasteDao {
    app_info: AppInfo,
    database: Arc<Database>,
    user_data_path_provider: Arc<UserDataPathProvider>,
}

/// Result of handling a live paste against the current persisted receive permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivePasteReceipt {
    Accepted { local_id: Option<i64> },
    UnknownPeer,
    ReceiveDisabled,
}

pub enum FileReceivePrepare {
    Prepared { receipt_bound: bool },
    UnknownPeer,
    ReceiveDisabled,
    AlreadyReceiving,
    NoPendingReceipt,
}

/// A paste row paired with the exact raw `pasteAppearItem` and `pasteCollection` column texts
/// read from SQLite, so optimistic CAS updates match legacy rows whose JSON normalizes upon
/// re-serialization (for example, string-encoded `extraInfo`).
#[derive(Debug, Clone)]
pub struct RawPasteSnapshot {
    pub paste: PasteData,
    pub raw_appear_item: Option<String>,
    pub raw_collection: String,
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

    /// Inserts the row and returns its id. `paste_state` overrides the paste's own state. The
    /// search text is made from the source app and the appear item.
    pub fn create_paste_data(
        &self,
        paste_data: &PasteData,
        paste_state: Option<i32>,
    ) -> Result<i64> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let id = insert_paste_data(
            &tx,
            paste_data,
            paste_state.unwrap_or(paste_data.paste_state),
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// The receipt cursor, rewound to include the oldest unfinished item. Start at zero only
    /// when the peer has no local history. Existing history without a receipt cursor has no
    /// remote ID baseline. An unfinished receipt without an active landing can
    /// still be retried from just before its ID without pulling from zero.
    pub fn pull_after_id(&self, peer: &str) -> Result<Option<i64>> {
        let conn = self.database.connection();
        conn.query_row(
            "SELECT CASE
    WHEN cursor.remotePasteId IS NOT NULL THEN MIN(cursor.remotePasteId, COALESCE(pending.afterId, cursor.remotePasteId))
    WHEN EXISTS (SELECT 1 FROM PasteDataEntity history WHERE history.appInstanceId = device.appInstanceId)
        THEN pending.retryAfterId
    ELSE 0
END
FROM SyncRuntimeInfoEntity device
LEFT JOIN PasteRemoteCursorEntity cursor USING (appInstanceId)
LEFT JOIN (
    SELECT receipt.appInstanceId, MIN(receipt.remotePasteId) - 1 AS afterId,
           MIN(CASE WHEN landing.id IS NULL THEN receipt.remotePasteId END) - 1 AS retryAfterId
    FROM PastePendingReceiveEntity receipt
    LEFT JOIN PasteDataEntity landing ON landing.id = receipt.localPasteId AND landing.pasteState != -1
    WHERE receipt.appInstanceId = ?1 GROUP BY receipt.appInstanceId
) pending USING (appInstanceId)
WHERE device.appInstanceId = ?1 AND device.allowReceive = 1",
            [peer],
            |row| row.get(0),
        )
        .optional()
        .map(Option::flatten)
    }

    /// Reserves the selected batch before any individual record can advance the cursor.
    /// Returns the IDs still needing work, including unfinished receipts below the cursor.
    pub fn reserve_pull_receipts(&self, peer: &str, ids: &[i64]) -> Result<Vec<i64>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        if !may_receive_from(&tx, peer)? {
            return Ok(Vec::new());
        }
        let cursor = remote_paste_cursor(&tx, peer)?;
        let mut selected = Vec::new();
        let mut seen = HashSet::new();
        for &id in ids {
            if id <= 0 || !seen.insert(id) {
                continue;
            }
            match pending_paste_state(&tx, peer, id)? {
                Some(Some(paste_state::LOADED)) => settle_pull_receipt(&tx, peer, id)?,
                Some(Some(_)) => continue,
                None if id <= cursor => continue,
                _ => {
                    tx.execute(
                        "INSERT OR IGNORE INTO PastePendingReceiveEntity(appInstanceId, remotePasteId)
VALUES (?, ?)",
                        params![peer, id],
                    )?;
                    selected.push(id);
                }
            }
        }
        tx.commit()?;
        Ok(selected)
    }

    /// Finishes a reserved pull receipt. A policy discard settles the ID without a history
    /// row. Otherwise the row insert, the retirement of older same-hash rows, and the
    /// receipt settlement commit together.
    pub fn complete_pull_receipt(&self, paste: &PasteData, keep: bool) -> Result<Option<i64>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        let id = paste.id;
        if !may_receive_from(&tx, peer)?
            || !tx.query_row(
                "SELECT EXISTS (
    SELECT 1 FROM PastePendingReceiveEntity receipt
    LEFT JOIN PasteDataEntity paste ON paste.id = receipt.localPasteId AND paste.pasteState != -1
    WHERE receipt.appInstanceId = ? AND receipt.remotePasteId = ? AND paste.id IS NULL
)",
                params![peer, id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(None);
        }
        let local_id = store_and_settle_receipt(&tx, paste, keep)?;
        tx.commit()?;
        Ok(local_id)
    }

    /// ACK a live delivery only after its history and receipt commit together. A live
    /// delivery can arrive behind the cursor, which is a high-water mark for history pulls.
    /// As in Kotlin, a live delivery is not deduplicated by its remote ID: a peer can reuse
    /// an ID for new content, and a repeated copy retires the older same-hash row.
    pub fn receive_live_paste(&self, paste: &PasteData, keep: bool) -> Result<LivePasteReceipt> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        match receive_permission(&tx, peer)? {
            None => return Ok(LivePasteReceipt::UnknownPeer),
            Some(false) => return Ok(LivePasteReceipt::ReceiveDisabled),
            Some(true) => {}
        }

        let local_id = if keep {
            let local_id = insert_paste_data(&tx, paste, paste_state::LOADED)?;
            retire_same_hash(&tx, paste, local_id)?;
            Some(local_id)
        } else {
            None
        };
        if paste.id > 0 {
            // A reused ID can already belong to an unfinished file receive. Keep that
            // receive's claim so it can still finish, or be released by its own cleanup.
            match pending_paste_state(&tx, peer, paste.id)? {
                Some(Some(state)) if state != paste_state::LOADED => {
                    advance_pull_cursor(&tx, peer, paste.id)?;
                }
                _ => settle_pull_receipt(&tx, peer, paste.id)?,
            }
        }
        tx.commit()?;
        Ok(LivePasteReceipt::Accepted { local_id })
    }

    pub fn prepare_file_push(&self, paste: &mut PasteData) -> Result<FileReceivePrepare> {
        self.prepare_file_receive(paste, FileReceiveMode::Push)
    }

    /// Claim an existing receipt. A push may already be receiving the same remote ID or
    /// may have settled it since the history batch was reserved.
    pub fn prepare_file_pull(&self, paste: &mut PasteData) -> Result<bool> {
        self.prepare_file_receive(paste, FileReceiveMode::Pull)
            .map(|result| matches!(result, FileReceivePrepare::Prepared { .. }))
    }

    /// A live notification can request any positive sender ID, even below the history cursor.
    pub fn prepare_live_file_pull(&self, paste: &mut PasteData) -> Result<FileReceivePrepare> {
        self.prepare_file_receive(paste, FileReceiveMode::LivePull)
    }

    /// Bind the receipt to the new loading row before allocating files. The caller validates
    /// the metadata before calling this method.
    fn prepare_file_receive(
        &self,
        paste: &mut PasteData,
        mode: FileReceiveMode,
    ) -> Result<FileReceivePrepare> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let peer = paste.app_instance_id.clone();
        let remote_id = paste.id;
        match receive_permission(&tx, &peer)? {
            None => return Ok(FileReceivePrepare::UnknownPeer),
            Some(false) => return Ok(FileReceivePrepare::ReceiveDisabled),
            Some(true) => {}
        }
        let pending = if remote_id > 0 {
            pending_paste_state(&tx, &peer, remote_id)?
        } else {
            None
        };
        if matches!(pending, Some(Some(_))) {
            return Ok(FileReceivePrepare::AlreadyReceiving);
        }
        let receipt_bound = remote_id > 0
            && (mode == FileReceiveMode::LivePull
                || pending.is_some()
                || remote_id > remote_paste_cursor(&tx, &peer)?);
        if (mode == FileReceiveMode::Pull && pending.is_none())
            || (mode == FileReceiveMode::LivePull && !receipt_bound)
        {
            return Ok(FileReceivePrepare::NoPendingReceipt);
        }
        // Persist a placeholder without sender file paths first: if an earlier step or future
        // refactor fails before `update_file_path` writes the locally bound paths, startup
        // cleanup must never interpret the sender's `relative_path_list` as locally owned.
        let placeholder = PasteData {
            paste_appear_item: None,
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            ..paste.clone()
        };
        paste.id = insert_paste_data(&tx, &placeholder, paste_state::LOADING)?;
        paste.paste_state = paste_state::LOADING;
        bind_file_receive_paths(paste, mode);
        update_file_path(&tx, paste, false)?;
        if receipt_bound {
            tx.execute(
                "INSERT INTO PastePendingReceiveEntity(appInstanceId, remotePasteId, localPasteId)
VALUES (?, ?, ?)
ON CONFLICT(appInstanceId, remotePasteId) DO UPDATE SET localPasteId = excluded.localPasteId",
                params![peer, remote_id, paste.id],
            )?;
        }
        tx.commit()?;
        Ok(FileReceivePrepare::Prepared { receipt_bound })
    }

    /// Publish a fully written file push and settle only its own receipt in one transaction.
    pub fn complete_file_push(&self, paste: &PasteData, receipt: Option<i64>) -> Result<bool> {
        self.complete_file_receive(paste, receipt, FileReceiveMode::Push)
    }

    pub fn complete_file_pull(&self, paste: &PasteData, receipt: i64) -> Result<bool> {
        self.complete_file_receive(paste, Some(receipt), FileReceiveMode::Pull)
    }

    fn complete_file_receive(
        &self,
        paste: &PasteData,
        receipt: Option<i64>,
        mode: FileReceiveMode,
    ) -> Result<bool> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        if mode == FileReceiveMode::Pull && !may_receive_from(&tx, peer)? {
            return Ok(false);
        }
        if let Some(remote_id) = receipt
            && !tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM PastePendingReceiveEntity
WHERE appInstanceId = ? AND remotePasteId = ? AND localPasteId = ?)",
                params![peer, remote_id, paste.id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(false);
        }
        if tx.execute(
            "UPDATE PasteDataEntity SET pasteState = 1 WHERE id = ? AND appInstanceId = ? AND pasteState = 0",
            params![paste.id, peer],
        )? != 1
        {
            return Ok(false);
        }
        retire_same_hash(&tx, paste, paste.id)?;
        if let Some(remote_id) = receipt {
            settle_pull_receipt(&tx, peer, remote_id)?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Release a failed landing row and leave any numbered receipt available for retry.
    pub fn discard_file_receive(&self, id: i64) -> Result<()> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "UPDATE PastePendingReceiveEntity SET localPasteId = NULL WHERE localPasteId = ?1
AND EXISTS (SELECT 1 FROM PasteDataEntity WHERE id = ?1 AND pasteState = 0)",
            [id],
        )?;
        tx.execute(
            "DELETE FROM PasteDataEntity WHERE id = ? AND pasteState = 0",
            [id],
        )?;
        tx.commit()
    }

    /// Kotlin `PastePullCursorManager.removeDevice`: forget what was pulled from a removed
    /// peer (both cursors and its pending receipts), so pairing again starts afresh. Pastes
    /// already received are kept.
    pub fn delete_remote_paste_cursors(&self, app_instance_id: &str) -> Result<()> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        for table in [
            "PasteRemoteCursorEntity",
            "PastePendingReceiveEntity",
            "PastePullCursorEntity",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE appInstanceId = ?"),
                [app_instance_id],
            )?;
        }
        tx.commit()
    }

    /// Kotlin `discardInterruptedReceives`: schedules background reclamation for any rows left
    /// in `PasteState::DELETED` whose delete task did not finish before exit (preserving
    /// unexpired Cut delayed-delete deadlines across restarts), marks interrupted legacy remote
    /// `LOADING` rows deleted and queues file cleanup while leaving their pending receipts
    /// available for retry, and returns the rows whose receive paths were bound by Rust's file
    /// receivers.
    pub fn discard_interrupted_receives(&self) -> Result<Vec<PasteData>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        schedule_orphaned_deleted_reclamation(&tx)?;
        let candidates = tx
            .prepare("SELECT * FROM PasteDataEntity WHERE remote = 1 AND pasteState = ?")?
            .query_map([paste_state::LOADING], paste_data_from_row)?
            .collect::<Result<Vec<_>>>()?;
        let mut rust_receives = Vec::new();
        let mut legacy_ids = Vec::new();
        for paste in candidates {
            if file_receive_directories(&paste, &self.user_data_path_provider).is_empty() {
                legacy_ids.push(paste.id);
            } else {
                rust_receives.push(paste);
            }
        }
        for ids in legacy_ids.chunks(MARK_DELETE_BATCH_NUM as usize) {
            mark_deleted_and_queue_tasks(&tx, ids, false)?;
        }
        tx.commit()?;
        Ok(rust_receives)
    }

    /// Record the external landing before allocating files so startup can reclaim it.
    /// `resolve` picks the name each top-level entry gets in `directory`.
    pub fn bind_external_file_receive(
        &self,
        paste: &mut PasteData,
        directory: &str,
        resolve: &mut dyn FnMut(&str) -> String,
    ) -> Result<bool> {
        bind_external_receive_paths(paste, directory, resolve);
        update_file_path(&self.database.connection(), paste, true)
    }

    /// Kotlin `updateFilePath`: rewrites the items (and so the search text) of a row whose
    /// files moved, by id.
    pub fn update_file_path(&self, paste_data: &PasteData) -> Result<()> {
        update_file_path(&self.database.connection(), paste_data, false).map(|_| ())
    }

    /// Replaces the appear item and the collection of a loaded row in one guarded statement.
    /// `expected_hash` is the content hash the editor started from; `expected_paste_data`
    /// holds the stored values read before the edit, so a write that raced the read is
    /// refused too. `false` on any conflict, a deleted or loading row, or a row without an
    /// appear item.
    pub fn update_paste_content(
        &self,
        expected_paste_data: &PasteData,
        paste_item: &PasteItem,
        paste_collection: &PasteCollection,
        paste_search_content: &str,
        added_size: i64,
        expected_hash: &str,
    ) -> Result<bool> {
        let Some(expected_item) = &expected_paste_data.paste_appear_item else {
            return Ok(false);
        };
        let changed = self.database.connection().execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteCollection = :pasteCollection,
    pasteSearchContent = :pasteSearchContent,
    size = size + :addedSize,
    hash = :hash
WHERE id = :id AND
    pasteState = 1 AND
    hash = :expectedHash AND
    pasteAppearItem = :expectedPasteAppearItem AND
    pasteCollection = :expectedPasteCollection",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_item.to_stored_json(),
                ":pasteCollection": paste_collection.to_stored_json(),
                ":pasteSearchContent": paste_search_content,
                ":addedSize": added_size,
                ":hash": paste_item.hash(),
                ":id": expected_paste_data.id,
                ":expectedHash": expected_hash,
                ":expectedPasteAppearItem": expected_item.to_stored_json(),
                ":expectedPasteCollection": expected_paste_data.paste_collection.to_stored_json(),
            },
        )?;
        Ok(changed > 0)
    }

    /// Like [`Self::update_paste_content`], but compares against the exact raw `pasteAppearItem`
    /// and `pasteCollection` column texts captured when reading [`RawPasteSnapshot`]. This keeps
    /// CAS working on legacy rows whose JSON representation changes when re-serialized (such as
    /// string-encoded `extraInfo`).
    pub fn update_paste_content_raw(
        &self,
        snapshot: &RawPasteSnapshot,
        paste_item: &PasteItem,
        paste_collection: &PasteCollection,
        paste_search_content: &str,
        added_size: i64,
        expected_hash: &str,
    ) -> Result<bool> {
        self.update_paste_content_raw_json(
            snapshot,
            paste_item,
            &paste_collection.to_stored_json(),
            paste_search_content,
            added_size,
            expected_hash,
        )
    }

    /// Like [`Self::update_paste_content_raw`], but writes a caller-built raw `pasteCollection`
    /// JSON array string so callers can preserve unknown/undecodable companion entries verbatim.
    pub fn update_paste_content_raw_json(
        &self,
        snapshot: &RawPasteSnapshot,
        paste_item: &PasteItem,
        paste_collection_json: &str,
        paste_search_content: &str,
        added_size: i64,
        expected_hash: &str,
    ) -> Result<bool> {
        let Some(expected_raw_appear) = snapshot.raw_appear_item.as_deref() else {
            return Ok(false);
        };
        let changed = self.database.connection().execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteCollection = :pasteCollection,
    pasteSearchContent = :pasteSearchContent,
    size = size + :addedSize,
    hash = :hash
WHERE id = :id AND
    pasteState = 1 AND
    hash = :expectedHash AND
    pasteAppearItem = :expectedPasteAppearItem AND
    pasteCollection = :expectedPasteCollection",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_item.to_stored_json(),
                ":pasteCollection": paste_collection_json,
                ":pasteSearchContent": paste_search_content,
                ":addedSize": added_size,
                ":hash": paste_item.hash(),
                ":id": snapshot.paste.id,
                ":expectedHash": expected_hash,
                ":expectedPasteAppearItem": expected_raw_appear,
                ":expectedPasteCollection": snapshot.raw_collection.as_str(),
            },
        )?;
        if changed > 0 {
            self.notify_paste_changed();
        }
        Ok(changed > 0)
    }

    /// Replaces the appear item of a loaded row only while the stored item is still exactly
    /// the one in `expected_paste_data`: stricter than a hash check, since metadata such as a
    /// title or name is not part of every item hash.
    pub fn update_paste_appear_item_if_unchanged(
        &self,
        expected_paste_data: &PasteData,
        paste_item: &PasteItem,
        paste_search_content: &str,
        added_size: i64,
    ) -> Result<bool> {
        let Some(expected_item) = &expected_paste_data.paste_appear_item else {
            return Ok(false);
        };
        let changed = self.database.connection().execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteSearchContent = :pasteSearchContent,
    size = size + :addedSize,
    hash = :hash
WHERE id = :id AND
    pasteState = 1 AND
    hash = :expectedHash AND
    pasteAppearItem = :expectedPasteAppearItem",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_item.to_stored_json(),
                ":pasteSearchContent": paste_search_content,
                ":addedSize": added_size,
                ":hash": paste_item.hash(),
                ":id": expected_paste_data.id,
                ":expectedHash": expected_paste_data.hash,
                ":expectedPasteAppearItem": expected_item.to_stored_json(),
            },
        )?;
        Ok(changed > 0)
    }

    /// Kotlin `getNoDeletePasteData`: a loading or loaded row.
    pub fn get_no_delete_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADING, paste_state::LOADED])
    }

    /// Reads a non-deleted row together with its exact stored `pasteAppearItem` and
    /// `pasteCollection` column texts for raw-JSON CAS updates.
    pub fn get_no_delete_paste_snapshot(&self, id: i64) -> Result<Option<RawPasteSnapshot>> {
        self.database
            .connection()
            .query_row(
                "SELECT * FROM PasteDataEntity WHERE id = ?1 AND pasteState IN (?2, ?3)",
                rusqlite::params![id, paste_state::LOADING, paste_state::LOADED],
                |row| {
                    let paste = paste_data_from_row(row)?;
                    let raw_appear_item: Option<String> = row.get("pasteAppearItem")?;
                    let raw_collection: String = row.get("pasteCollection")?;
                    Ok(RawPasteSnapshot {
                        paste,
                        raw_appear_item,
                        raw_collection,
                    })
                },
            )
            .optional()
    }

    pub fn get_loading_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADING])
    }

    /// Kotlin `getLoadedPasteDataBlock`.
    pub fn get_loaded_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADED])
    }

    /// A row marked deleted and not yet removed.
    pub fn get_delete_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::DELETED])
    }

    fn get_paste_data(&self, id: i64, states: &[i32]) -> Result<Option<PasteData>> {
        let sql = format!(
            "SELECT * FROM PasteDataEntity WHERE id = ?1 AND pasteState IN {}",
            in_list(2, states.len())
        );
        let params: Vec<Value> = std::iter::once(Value::Integer(id))
            .chain(states.iter().map(|s| Value::Integer(i64::from(*s))))
            .collect();
        self.database
            .connection()
            .query_row(&sql, params_from_iter(params), paste_data_from_row)
            .optional()
    }

    /// The ids among `ids` whose rows exist and are not marked deleted.
    pub fn filter_existing_ids(&self, ids: &[i64]) -> Result<Vec<i64>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT id FROM PasteDataEntity\nWHERE id IN {} AND pasteState != -1",
            in_list(1, ids.len())
        );
        self.query_ids(&sql, params_from_iter(ids))
    }

    pub fn get_remote_loading_paste_ids(&self) -> Result<Vec<i64>> {
        self.query_ids(
            "SELECT id FROM PasteDataEntity\nWHERE remote = 1 AND pasteState = 0",
            [],
        )
    }

    /// Kotlin `getDeletedPasteIds`: returns all paste row ids currently in `PasteState::DELETED`.
    pub fn get_deleted_paste_ids(&self) -> Result<Vec<i64>> {
        self.query_ids("SELECT id FROM PasteDataEntity\nWHERE pasteState = -1", [])
    }

    /// Kotlin `getPendingDelayedDeleteDeadlines`: for each paste id in `paste_ids`, inspects its
    /// latest delete task (`DELETE_PASTE_TASK` or `DELAYED_DELETE_PASTE_TASK`, ordered by
    /// `taskId DESC`) and returns `execute_after` when that latest task is a delayed delete.
    pub fn get_pending_delayed_delete_deadlines(
        &self,
        paste_ids: &[i64],
    ) -> Result<HashMap<i64, i64>> {
        pending_delayed_delete_deadlines(&self.database.connection(), paste_ids)
    }

    pub fn get_latest_loaded_paste_data(&self) -> Result<Option<PasteData>> {
        self.database
            .connection()
            .query_row(
                "SELECT * FROM PasteDataEntity WHERE pasteState = 1 ORDER BY createTime DESC, id DESC LIMIT 1",
                [],
                paste_data_from_row,
            )
            .optional()
    }

    /// The legacy pull window, optionally restricted to pastes created after a timestamp.
    /// Excludes local-only MCP-created items (`source = 'MCP'`).
    pub fn get_recent_paste_data(
        &self,
        after_create_time: Option<i64>,
        limit: i64,
    ) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT * FROM PasteDataEntity
WHERE appInstanceId = ?1 AND pasteState = 1 AND COALESCE(source, '') != 'MCP' AND (?2 IS NULL OR createTime > ?2)
ORDER BY id DESC LIMIT ?3",
            params![self.app_info.app_instance_id, after_create_time, limit],
        )
    }

    /// The newest local, loaded pastes with an id strictly above the peer's receipt cursor.
    /// Older rows beyond this recent window are outside the reconnect pull.
    /// Excludes local-only MCP-created items (`source = 'MCP'`).
    pub fn get_recent_paste_data_after_id(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT * FROM PasteDataEntity
WHERE appInstanceId = ?1 AND pasteState = 1 AND COALESCE(source, '') != 'MCP' AND id > ?2
ORDER BY id DESC LIMIT ?3",
            params![self.app_info.app_instance_id, after_id, limit],
        )
    }

    /// The query behind Kotlin `getPasteDataFlow`: the newest rows not marked deleted.
    pub fn get_paste_data_list(&self, limit: i64) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT * FROM PasteDataEntity WHERE pasteState != -1 ORDER BY createTime DESC, id DESC LIMIT ?",
            [limit],
        )
    }

    /// Stable `(created_at_ms, id)` cursor-paginated list of rows not marked deleted, newest first.
    pub fn get_paste_data_page(&self, limit: i64, after: Option<PasteCursor>) -> Result<PastePage> {
        if limit <= 0 {
            return Ok(PastePage {
                items: Vec::new(),
                next_cursor: None,
            });
        }
        let fetch_limit = limit.saturating_add(1);
        let rows = match after {
            None => self.query_paste_data(
                "SELECT * FROM PasteDataEntity \
                 WHERE pasteState != -1 \
                 ORDER BY createTime DESC, id DESC \
                 LIMIT ?1",
                [fetch_limit],
            )?,
            Some(cursor) => self.query_paste_data(
                "SELECT * FROM PasteDataEntity \
                 WHERE pasteState != -1 AND (createTime, id) < (?1, ?2) \
                 ORDER BY createTime DESC, id DESC \
                 LIMIT ?3",
                params![cursor.created_at_ms, cursor.id, fetch_limit],
            )?,
        };
        Ok(into_page(rows, limit))
    }

    /// Loaded, untagged rows from the last day with the same content, while `exclude_id` is
    /// itself still loaded: when two copies are released at once, the one retired first must
    /// not retire the other.
    pub fn get_same_hash_paste_data_ids(
        &self,
        hash: &str,
        paste_type: i32,
        exclude_id: i64,
    ) -> Result<Vec<i64>> {
        same_hash_paste_data_ids(&self.database.connection(), hash, paste_type, exclude_id)
    }

    /// A loaded, locally collected row with the same content created inside
    /// (`min_create_time`, `max_create_time`): the keep-first dedup probe.
    pub fn get_recent_same_hash_local_paste_id(
        &self,
        hash: &str,
        paste_type: i32,
        min_create_time: i64,
        max_create_time: i64,
        exclude_id: i64,
    ) -> Result<Option<i64>> {
        self.database
            .connection()
            .query_row(
                "SELECT id FROM PasteDataEntity
WHERE hash = ? AND
    pasteType = ? AND
    pasteState = 1 AND
    remote = 0 AND
    createTime > ? AND
    createTime < ? AND
    id != ?
LIMIT 1",
                params![
                    hash,
                    paste_type,
                    min_create_time,
                    max_create_time,
                    exclude_id
                ],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn get_active_count(&self) -> Result<i64> {
        self.query_i64(
            "SELECT count(*) FROM PasteDataEntity\nWHERE pasteState != -1",
            [],
        )
    }

    /// Total size of the rows not marked deleted: all of them, or only the tagged ones.
    pub fn get_size(&self, all_or_tagged: bool) -> Result<i64> {
        let sql = if all_or_tagged {
            "SELECT SUM(size) FROM PasteDataEntity\nWHERE pasteState != -1"
        } else {
            "SELECT SUM(size) FROM PasteDataEntity
WHERE pasteState != -1
  AND EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )"
        };
        self.query_sum(sql, [])
    }

    pub fn get_min_paste_data_create_time(&self) -> Result<Option<i64>> {
        self.database.connection().query_row(
            "SELECT MIN(createTime) FROM PasteDataEntity\nWHERE pasteState != -1",
            [],
            |row| row.get(0),
        )
    }

    pub fn get_size_by_time_less_than(&self, time: i64) -> Result<i64> {
        self.query_sum(
            "SELECT SUM(size) FROM PasteDataEntity\nWHERE createTime < ? AND pasteState != -1",
            [time],
        )
    }

    /// The `createTime` at which the oldest untagged rows add up to `target_size`, or `None`
    /// when they never do.
    pub fn find_clean_time_by_cumulative_size(&self, target_size: i64) -> Result<Option<i64>> {
        const BATCH_SIZE: i64 = 500;
        let conn = self.database.connection();
        let mut statement = conn.prepare(
            "SELECT id, createTime, size FROM PasteDataEntity
WHERE pasteState != -1
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
  AND (createTime > :afterTime OR (createTime = :afterTime AND id > :afterId))
ORDER BY createTime ASC, id ASC
LIMIT :limit",
        )?;
        let mut cumulative_size = 0;
        let (mut after_time, mut after_id) = (-1_i64, -1_i64);
        loop {
            let batch: Vec<(i64, i64, i64)> = statement
                .query_map(
                    rusqlite::named_params! {
                        ":afterTime": after_time,
                        ":afterId": after_id,
                        ":limit": BATCH_SIZE,
                    },
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?
                .collect::<Result<_>>()?;
            let Some(&(last_id, last_time, _)) = batch.last() else {
                return Ok(None);
            };
            for (_, create_time, size) in batch {
                cumulative_size += size;
                if cumulative_size >= target_size {
                    return Ok(Some(create_time));
                }
            }
            (after_time, after_id) = (last_time, last_id);
        }
    }

    /// The `(createTime, id)` boundary at which the oldest untagged loaded rows add up to
    /// `target_size`, or `None` when they never do. Pair with [`Self::mark_delete_up_to_boundary`]
    /// so the row that crosses `target_size` is included in deletion.
    pub fn find_clean_boundary_by_cumulative_size(
        &self,
        target_size: i64,
    ) -> Result<Option<PasteCursor>> {
        const BATCH_SIZE: i64 = 500;
        let conn = self.database.connection();
        let mut statement = conn.prepare(
            "SELECT id, createTime, size FROM PasteDataEntity
WHERE pasteState = 1
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
  AND (createTime > :afterTime OR (createTime = :afterTime AND id > :afterId))
ORDER BY createTime ASC, id ASC
LIMIT :limit",
        )?;
        let mut cumulative_size = 0;
        let (mut after_time, mut after_id) = (-1_i64, -1_i64);
        loop {
            let batch: Vec<(i64, i64, i64)> = statement
                .query_map(
                    rusqlite::named_params! {
                        ":afterTime": after_time,
                        ":afterId": after_id,
                        ":limit": BATCH_SIZE,
                    },
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?
                .collect::<Result<_>>()?;
            let Some(&(last_id, last_time, _)) = batch.last() else {
                return Ok(None);
            };
            for (id, create_time, size) in batch {
                cumulative_size += size;
                if cumulative_size >= target_size {
                    return Ok(Some(PasteCursor::new(create_time, id)));
                }
            }
            (after_time, after_id) = (last_time, last_id);
        }
    }

    /// Marks deleted, in batches, every untagged loaded row at or before `boundary` in
    /// `(createTime ASC, id ASC)` order. Used by threshold cleanup so the boundary row that
    /// reached the target clean size is included. Returns the queued delete tasks.
    pub fn mark_delete_up_to_boundary(&self, boundary: PasteCursor) -> Result<Vec<i64>> {
        self.batch_mark_delete(
            "SELECT id
FROM PasteDataEntity
WHERE (createTime < ?1 OR (createTime = ?1 AND id <= ?2))
  AND pasteState = 1
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
ORDER BY createTime ASC, id ASC
LIMIT ?3",
            params![boundary.created_at_ms, boundary.id, MARK_DELETE_BATCH_NUM],
        )
    }

    /// Kotlin `updateCreateTime`: moves the row to now, so it lists first.
    pub fn update_create_time(&self, id: i64) -> Result<()> {
        self.database.connection().execute(
            "UPDATE PasteDataEntity\nSET createTime = ?\nWHERE id = ?",
            params![now_epoch_millis(), id],
        )?;
        Ok(())
    }

    pub fn update_paste_state(&self, id: i64, paste_state: i32) -> Result<()> {
        self.database.connection().execute(
            "UPDATE PasteDataEntity\nSET pasteState = ?\nWHERE id = ?",
            params![paste_state, id],
        )?;
        Ok(())
    }

    /// Kotlin `markAllDeleteExceptTagged`: marks every untagged row deleted, in batches.
    /// Returns the queued delete tasks.
    pub fn mark_all_delete_except_tagged(&self) -> Result<Vec<i64>> {
        self.batch_mark_delete(
            "SELECT id FROM PasteDataEntity
WHERE pasteState != -1
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
ORDER BY createTime DESC
LIMIT ?1",
            params![MARK_DELETE_BATCH_NUM],
        )
    }

    /// Kotlin `markDeleteByCleanTime`: marks deleted, in batches, the untagged loaded rows
    /// created before `clean_time` (of `paste_type` only, if given). Rows still loading are
    /// left alone: deleting one mid-receive orphans the files written after it. Returns the
    /// queued delete tasks.
    pub fn mark_delete_by_clean_time(
        &self,
        clean_time: i64,
        paste_type: Option<i32>,
    ) -> Result<Vec<i64>> {
        self.batch_mark_delete(
            "SELECT id
FROM PasteDataEntity
WHERE createTime < ?1
  AND pasteState = 1
  AND (?2 IS NULL OR pasteType = ?2)
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
ORDER BY createTime ASC
LIMIT ?3",
            params![clean_time, paste_type, MARK_DELETE_BATCH_NUM],
        )
    }

    /// Kotlin `batchMarkDelete`: one transaction per batch of ids `query` selects, until it
    /// selects none. The query must not select rows already marked deleted.
    fn batch_mark_delete(
        &self,
        query: &str,
        params: impl rusqlite::Params + Copy,
    ) -> Result<Vec<i64>> {
        let mut task_ids = Vec::new();
        loop {
            let mut conn = self.database.connection();
            let tx = immediate(&mut conn)?;
            let ids: Vec<i64> = tx
                .prepare(query)?
                .query_map(params, |row| row.get(0))?
                .collect::<Result<_>>()?;
            if ids.is_empty() {
                return Ok(task_ids);
            }
            task_ids.extend(mark_deleted_and_queue_tasks(&tx, &ids, true)?);
            tx.commit()?;
        }
    }

    /// Kotlin `updatePasteDataToLoaded` (`PasteReleaseService.writeLoadedRow`): a locally
    /// collected row gets its final items and becomes loaded. `false` when no row has this id.
    #[allow(clippy::too_many_arguments)]
    pub fn update_paste_data_to_loaded(
        &self,
        id: i64,
        paste_appear_item: &PasteItem,
        paste_collection: &PasteCollection,
        paste_type: i32,
        paste_search_content: &str,
        size: i64,
        hash: &str,
    ) -> Result<bool> {
        let changed = self.database.connection().execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteCollection = :pasteCollection,
    pasteState = 1,
    pasteType = :pasteType,
    pasteSearchContent = :pasteSearchContent,
    size = :size,
    hash = :hash
WHERE id = :id",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_appear_item.to_stored_json(),
                ":pasteCollection": paste_collection.to_stored_json(),
                ":pasteType": paste_type,
                ":pasteSearchContent": paste_search_content,
                ":size": size,
                ":hash": hash,
                ":id": id,
            },
        )?;
        Ok(changed > 0)
    }

    /// Kotlin `PasteReleaseService.markDeleteSameHash` without reference files: a new local
    /// paste retires the loaded, untagged rows of the same type and hash from the last day. The
    /// probe and the marks share one write transaction, so a concurrent release of the same
    /// content sees this one's result. Returns the queued delete tasks.
    pub fn mark_delete_same_hash(&self, id: i64, paste_type: i32, hash: &str) -> Result<Vec<i64>> {
        self.mark_delete_same_hash_unless(id, paste_type, hash, |_| false)
    }

    /// [`Self::mark_delete_same_hash`], keeping the rows `keep` selects (Kotlin's `ownsAnyFile`
    /// for a reference to files another row owns). `keep` runs inside the write transaction.
    pub fn mark_delete_same_hash_unless(
        &self,
        id: i64,
        paste_type: i32,
        hash: &str,
        keep: impl Fn(&PasteData) -> bool,
    ) -> Result<Vec<i64>> {
        if hash.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let mut ids = Vec::new();
        for same in same_hash_paste_data_ids(&tx, hash, paste_type, id)? {
            let row = tx
                .query_row(
                    "SELECT * FROM PasteDataEntity WHERE id = ?1 AND pasteState != -1",
                    [same],
                    paste_data_from_row,
                )
                .optional()?;
            if !row.as_ref().is_some_and(&keep) {
                ids.push(same);
            }
        }
        let tasks = if ids.is_empty() {
            Vec::new()
        } else {
            mark_deleted_and_queue_tasks(&tx, &ids, false)?
        };
        tx.commit()?;
        Ok(tasks)
    }

    /// Kotlin's discard of a duplicate local image (`releaseLocalImageDeduped`): the row gets its
    /// final items, so deleting it clears the files just written, and is marked deleted with
    /// its delete task, in one transaction. Returns the queued task.
    #[allow(clippy::too_many_arguments)]
    pub fn discard_loaded_duplicate(
        &self,
        id: i64,
        paste_appear_item: &PasteItem,
        paste_collection: &PasteCollection,
        paste_type: i32,
        size: i64,
        hash: &str,
    ) -> Result<Vec<i64>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteCollection = :pasteCollection,
    pasteState = 1,
    pasteType = :pasteType,
    pasteSearchContent = NULL,
    size = :size,
    hash = :hash
WHERE id = :id",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_appear_item.to_stored_json(),
                ":pasteCollection": paste_collection.to_stored_json(),
                ":pasteType": paste_type,
                ":size": size,
                ":hash": hash,
                ":id": id,
            },
        )?;
        let tasks = mark_deleted_and_queue_tasks(&tx, &[id], false)?;
        tx.commit()?;
        Ok(tasks)
    }

    /// Kotlin `markDeletePasteData`: the user deleted the row. It is marked deleted, a receive
    /// it was the landing row of is settled (so the remote paste is not pulled again), and its
    /// delete task is queued. Returns the queued task.
    pub fn mark_delete_paste_data(&self, id: i64) -> Result<Vec<i64>> {
        self.mark_delete(id, true)
    }

    /// Kotlin `markDeleteFailedReceive`: as `mark_delete_paste_data`, but the pending receive
    /// stays, so a failed receive may be retried.
    pub fn mark_delete_failed_receive(&self, id: i64) -> Result<Vec<i64>> {
        self.mark_delete(id, false)
    }

    fn mark_delete(&self, id: i64, settle_receipt: bool) -> Result<Vec<i64>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let task_ids = mark_deleted_and_queue_tasks(&tx, &[id], settle_receipt)?;
        tx.commit()?;
        Ok(task_ids)
    }

    /// Kotlin `cutPasteData`: as `mark_delete_paste_data`, but the delete runs only after
    /// `delay_millis`. Returns the queued task.
    ///
    /// By product design, CrossPaste only supports a single active cut operation at a time:
    /// if a `PREPARING` or `EXECUTING` delayed-delete task already exists for `id`, this is a
    /// no-op and returns an empty list so duplicate cut tasks can never race with `cancel_cut`.
    pub fn cut_paste_data(&self, id: i64, delay_millis: i64) -> Result<Vec<i64>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let has_active_cut: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM PasteTaskEntity
                WHERE pasteDataId = ?1 AND taskType = ?2 AND status IN (?3, ?4)
            )",
            params![
                id,
                crate::task::task_type::DELAYED_DELETE_PASTE_TASK,
                crate::task::task_status::PREPARING,
                crate::task::task_status::EXECUTING,
            ],
            |row| row.get(0),
        )?;
        if has_active_cut {
            tx.commit()?;
            return Ok(Vec::new());
        }
        settle_deleted_receipts(&tx, &[id])?;
        mark_delete_paste_data(&tx, &[id])?;
        let mut builder = TaskBuilder::new(&tx);
        builder.add_delayed_delete_paste_task(id, delay_millis)?;
        let task_ids = builder.into_tasks();
        tx.commit()?;
        Ok(task_ids)
    }

    /// Kotlin `deletePasteData`: removes a row already marked deleted, with its files in
    /// managed storage and its tag links. A row not marked deleted is left alone.
    ///
    /// Managed files still referenced via `basePath` by another active (`pasteState != -1`) row
    /// or unexpired Cut row are preserved until the last reference is deleted, at which point
    /// orphaned managed files whose original owner row is already gone are reclaimed.
    pub fn delete_paste_data(&self, id: i64) -> Result<()> {
        self.delete_paste_data_inner(id, None)
    }

    /// Like [`Self::delete_paste_data`], reusing a caller-owned [`DeleteReclaimCache`] across a
    /// bulk cleanup pass so overlapping unexpired Cut deadlines are tracked incrementally instead
    /// of re-scanning `PasteTaskEntity` for every row.
    pub fn delete_paste_data_with_cache(
        &self,
        id: i64,
        reclaim_cache: &mut DeleteReclaimCache,
    ) -> Result<()> {
        self.delete_paste_data_inner(id, Some(reclaim_cache))
    }

    fn delete_paste_data_inner(
        &self,
        id: i64,
        mut reclaim_cache: Option<&mut DeleteReclaimCache>,
    ) -> Result<()> {
        let Some(paste_data) = self.get_delete_paste_data(id)? else {
            return Ok(());
        };
        let managed_refs = managed_reference_file_paths(&paste_data, &self.user_data_path_provider);
        let protected_paths = if !managed_refs.is_empty()
            || paste_touches_managed_paths(&paste_data, &self.user_data_path_provider)
        {
            let conn = self.database.connection();
            active_managed_reference_paths(
                &conn,
                paste_data.id,
                &self.user_data_path_provider,
                reclaim_cache.as_deref_mut(),
            )?
        } else {
            Vec::new()
        };
        clear_paste_data_except(&paste_data, &self.user_data_path_provider, &protected_paths);

        // If this row was a reference copy pointing into managed storage and its original owner
        // row is already gone (and not held by an unexpired Cut) with no other active references
        // left, reclaim those orphaned files.
        if !managed_refs.is_empty() {
            let conn = self.database.connection();
            let now = now_epoch_millis();
            for (root_type, ref_path) in managed_refs {
                let root = self.user_data_path_provider.resolve(root_type);
                let Some((owner_id, owner_dir)) = extract_managed_owner_paste_dir(&ref_path, &root)
                else {
                    continue;
                };
                if owner_id == id {
                    continue;
                }
                let owner_state: Option<i32> = conn
                    .query_row(
                        "SELECT pasteState FROM PasteDataEntity WHERE id = ?1",
                        [owner_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let owner_still_holds_files = match owner_state {
                    Some(state) if state != paste_state::DELETED => true,
                    Some(_) => {
                        if let Some(cache) = reclaim_cache.as_deref_mut() {
                            cache.refresh(&conn)?;
                            cache
                                .deadline(owner_id)
                                .is_some_and(|deadline| deadline > now)
                        } else {
                            pending_delayed_delete_deadlines(&conn, &[owner_id])?
                                .get(&owner_id)
                                .is_some_and(|&deadline| deadline > now)
                        }
                    }
                    None => false,
                };
                if owner_still_holds_files {
                    continue;
                }
                delete_path_under_except(&ref_path, &root, &protected_paths);
                remove_empty_dirs_up_to(ref_path.parent(), &owner_dir);
            }
        }

        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        tx.execute("DELETE FROM PasteTagEntity WHERE pasteId IN (?1)", [id])?;
        tx.execute("DELETE FROM PasteDataEntity\nWHERE id IN (?1)", [id])?;
        tx.commit()?;
        if let Some(cache) = reclaim_cache {
            cache.deadlines.remove(&id);
        }
        Ok(())
    }

    /// Kotlin `searchPasteData`. Without search terms the list walks the `createTime` index
    /// (`simpleSearch` / `simpleSearchAsc`); with terms the FTS index drives the query
    /// (`complexSearch`), ordered stably by `(createTime, id)`.
    pub fn search_paste_data(&self, search: &PasteSearch) -> Result<Vec<PasteData>> {
        self.query_search_rows(search, search.limit, None)
    }

    /// Stable `(created_at_ms, id)` cursor-paginated variant of [`Self::search_paste_data`].
    ///
    /// Both the non-FTS and FTS paths order by `(createTime DESC, id DESC)` when `search.sort` is
    /// `true`, and `(createTime ASC, id ASC)` when `search.sort` is `false`.
    pub fn search_paste_data_page(
        &self,
        search: &PasteSearch,
        after: Option<PasteCursor>,
    ) -> Result<PastePage> {
        if search.limit <= 0 {
            return Ok(PastePage {
                items: Vec::new(),
                next_cursor: None,
            });
        }
        let rows = self.query_search_rows(search, search.limit.saturating_add(1), after)?;
        Ok(into_page(rows, search.limit))
    }

    fn query_search_rows(
        &self,
        search: &PasteSearch,
        limit: i64,
        after: Option<PasteCursor>,
    ) -> Result<Vec<PasteData>> {
        // An empty type list with `include_unknown_paste_type == false` skips the type filter.
        // When filtering only unknown types, bind `NULL` in `pasteType IN (:type0)` so the `IN`
        // clause never matches known codes while the `:matchUnknownPasteType` branch matches
        // unrecognized codes.
        let filter_by_paste_type =
            search.paste_type_list.is_empty() && !search.include_unknown_paste_type;
        let type_values: Vec<Value> = if search.paste_type_list.is_empty() {
            vec![Value::Null]
        } else {
            search
                .paste_type_list
                .iter()
                .copied()
                .map(Value::from)
                .collect()
        };
        let type_names: Vec<String> = (0..type_values.len())
            .map(|i| format!(":type{i}"))
            .collect();
        let filters = SEARCH_FILTERS.replace("{types}", &format!("({})", type_names.join(", ")));

        let mut params: Vec<(String, Value)> = vec![
            (
                ":appInstanceId".into(),
                search.local.map_or(Value::Null, |_| {
                    Value::Text(self.app_info.app_instance_id.clone())
                }),
            ),
            (":local".into(), Value::from(search.local == Some(true))),
            (
                ":filterByPasteType".into(),
                Value::from(filter_by_paste_type),
            ),
            (
                ":matchUnknownPasteType".into(),
                Value::from(search.include_unknown_paste_type),
            ),
            (
                ":tagId".into(),
                search.tag.map_or(Value::Null, Value::Integer),
            ),
            (":number".into(), Value::Integer(limit)),
        ];
        params.extend(type_names.into_iter().zip(type_values));

        let direction = if search.sort { "DESC" } else { "ASC" };
        let cursor_clause = if let Some(cursor) = after {
            let op = if search.sort { "<" } else { ">" };
            params.push((
                ":cursorCreateTime".into(),
                Value::Integer(cursor.created_at_ms),
            ));
            params.push((":cursorId".into(), Value::Integer(cursor.id)));
            format!(
                "(PasteDataEntity.createTime, PasteDataEntity.id) {op} (:cursorCreateTime, :cursorId) AND\n    "
            )
        } else {
            String::new()
        };

        let sql = if search.search_terms.is_empty() {
            tracing::info!("Creating paste simpleSearch");
            // Two fixed-direction queries, so the list can use its (createTime, id) index.
            format!(
                "SELECT * FROM PasteDataEntity
WHERE
    pasteState != -1 AND
    {cursor_clause}{filters}
ORDER BY PasteDataEntity.createTime {direction}, PasteDataEntity.id {direction}
LIMIT :number"
            )
        } else {
            let search_query = paste_search_fts_query(&search.search_terms);
            tracing::info!("Creating paste query: {search_query}");
            params.push((":searchQuery".into(), Value::Text(search_query)));
            format!(
                "SELECT PasteDataEntity.*
FROM PasteDataEntity
JOIN PasteDataEntityFts ON PasteDataEntity.id = PasteDataEntityFts.rowid
WHERE
    pasteState != -1 AND
    PasteDataEntityFts MATCH (:searchQuery) AND
    {cursor_clause}{filters}
ORDER BY PasteDataEntity.createTime {direction}, PasteDataEntity.id {direction}
LIMIT :number"
            )
        };
        let named: Vec<(&str, &dyn rusqlite::ToSql)> = params
            .iter()
            .map(|(name, value)| (name.as_str(), value as &dyn rusqlite::ToSql))
            .collect();
        self.query_paste_data(&sql, named.as_slice())
    }

    /// Kotlin `getPasteResourceInfo`: counts and sums item sizes across active (`pasteState != -1`)
    /// rows, optionally filtered to tagged (`Some(true)`) or untagged (`Some(false)`) rows.
    pub fn get_paste_resource_info(&self, tagged: Option<bool>) -> Result<PasteResourceInfo> {
        const BATCH_SIZE: i64 = 500;
        let tag_clause = match tagged {
            None => "",
            Some(true) => {
                " AND EXISTS (SELECT 1 FROM PasteTagEntity WHERE PasteTagEntity.pasteId = PasteDataEntity.id)"
            }
            Some(false) => {
                " AND NOT EXISTS (SELECT 1 FROM PasteTagEntity WHERE PasteTagEntity.pasteId = PasteDataEntity.id)"
            }
        };
        let sql = format!(
            "SELECT * FROM PasteDataEntity\nWHERE id > ?1 AND pasteState != -1{tag_clause}\nORDER BY id ASC\nLIMIT ?2"
        );
        let mut info = PasteResourceInfo::default();
        let mut after_id = -1i64;
        loop {
            let batch = self.query_paste_data(&sql, params![after_id, BATCH_SIZE])?;
            let Some(last) = batch.last() else {
                break;
            };
            after_id = last.id;
            for paste in &batch {
                for item in paste.appear_items() {
                    info.add_item(item);
                }
            }
        }
        Ok(info)
    }

    /// Kotlin `getExportNum`: counts active rows matching `types` and optional `only_tagged`.
    pub fn get_export_count(&self, types: &[i32], only_tagged: bool) -> Result<i64> {
        if types.is_empty() {
            return Ok(0);
        }
        let placeholders = in_list(1, types.len());
        let tag_clause = if only_tagged {
            " AND EXISTS (SELECT 1 FROM PasteTagEntity WHERE PasteTagEntity.pasteId = PasteDataEntity.id)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT COUNT(*) FROM PasteDataEntity\nWHERE pasteState != -1 AND pasteType IN {placeholders}{tag_clause}"
        );
        let params: Vec<Value> = types
            .iter()
            .map(|&t| Value::Integer(i64::from(t)))
            .collect();
        let conn = self.database.connection();
        conn.query_row(&sql, rusqlite::params_from_iter(params), |row| row.get(0))
    }

    /// Kotlin `getExportPasteData`: reads a batch of active rows after `after_id` matching
    /// `types` and optional `only_tagged`, ordered by `id ASC`.
    pub fn get_export_paste_batch(
        &self,
        after_id: i64,
        limit: i64,
        types: &[i32],
        only_tagged: bool,
    ) -> Result<Vec<PasteData>> {
        if types.is_empty() || limit <= 0 {
            return Ok(Vec::new());
        }
        let placeholders = in_list(2, types.len());
        let limit_param = 2 + types.len();
        let tag_clause = if only_tagged {
            " AND EXISTS (SELECT 1 FROM PasteTagEntity WHERE PasteTagEntity.pasteId = PasteDataEntity.id)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT * FROM PasteDataEntity\nWHERE id > ?1 AND pasteState != -1 AND pasteType IN {placeholders}{tag_clause}\nORDER BY id ASC\nLIMIT ?{limit_param}"
        );
        let mut params = Vec::with_capacity(types.len() + 2);
        params.push(Value::Integer(after_id));
        params.extend(types.iter().map(|&t| Value::Integer(i64::from(t))));
        params.push(Value::Integer(limit));
        let conn = self.database.connection();
        let mut statement = conn.prepare(&sql)?;
        statement
            .query_map(rusqlite::params_from_iter(params), paste_data_from_row)?
            .collect()
    }

    /// Rows not marked deleted that were copied from the app `source`.
    pub fn search_by_source(&self, source: &str) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT PasteDataEntity.*\nFROM PasteDataEntity\nWHERE\n    pasteState != -1 AND\n    source = :source",
            [source],
        )
    }

    /// The source apps of this device's rows not marked deleted.
    pub fn get_distinct_sources(&self) -> Result<Vec<String>> {
        let conn = self.database.connection();
        let mut statement = conn.prepare(
            "SELECT DISTINCT source FROM PasteDataEntity WHERE source IS NOT NULL AND pasteState != -1 AND appInstanceId = :appInstanceId",
        )?;
        statement
            .query_map([&self.app_info.app_instance_id], |row| row.get(0))?
            .collect()
    }

    fn query_paste_data(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<PasteData>> {
        let conn = self.database.connection();
        let mut statement = conn.prepare(sql)?;
        statement.query_map(params, paste_data_from_row)?.collect()
    }

    fn query_ids(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<i64>> {
        let conn = self.database.connection();
        let mut statement = conn.prepare(sql)?;
        statement.query_map(params, |row| row.get(0))?.collect()
    }

    fn query_i64(&self, sql: &str, params: impl rusqlite::Params) -> Result<i64> {
        self.database
            .connection()
            .query_row(sql, params, |row| row.get(0))
    }

    /// `SUM` is NULL over no rows; Kotlin reads that as 0.
    fn query_sum(&self, sql: &str, params: impl rusqlite::Params) -> Result<i64> {
        self.database
            .connection()
            .query_row(sql, params, |row| row.get::<_, Option<i64>>(0))
            .map(Option::unwrap_or_default)
    }
}

fn same_hash_paste_data_ids(
    conn: &Connection,
    hash: &str,
    paste_type: i32,
    exclude_id: i64,
) -> Result<Vec<i64>> {
    let mut statement = conn.prepare(
        "SELECT id FROM PasteDataEntity
WHERE hash = :hash AND
    pasteType = :pasteType AND
    pasteState != -1 AND
    pasteState = 1 AND
    createTime > :createTime AND
    id != :id AND
    NOT EXISTS (
        SELECT 1 FROM PasteTagEntity
        WHERE PasteTagEntity.pasteId = PasteDataEntity.id
    ) AND
    EXISTS (
        SELECT 1 FROM PasteDataEntity AS probe
        WHERE probe.id = :id AND probe.pasteState = 1
    )",
    )?;
    statement
        .query_map(
            rusqlite::named_params! {
                ":hash": hash,
                ":pasteType": paste_type,
                ":createTime": now_epoch_millis() - DAY_MILLIS,
                ":id": exclude_id,
            },
            |row| row.get(0),
        )?
        .collect()
}

fn retire_same_hash(conn: &Connection, paste: &PasteData, local_id: i64) -> Result<()> {
    if !paste.hash.is_empty() {
        let matches = same_hash_paste_data_ids(conn, &paste.hash, paste.paste_type, local_id)?;
        if !matches.is_empty() {
            mark_deleted_and_queue_tasks(conn, &matches, false)?;
        }
    }
    Ok(())
}

fn mark_deleted_and_queue_tasks(
    conn: &Connection,
    ids: &[i64],
    settle_receipts: bool,
) -> Result<Vec<i64>> {
    if settle_receipts {
        settle_deleted_receipts(conn, ids)?;
    }
    mark_delete_paste_data(conn, ids)?;
    let mut builder = TaskBuilder::new(conn);
    builder.add_delete_paste_tasks(ids)?;
    Ok(builder.into_tasks())
}

fn pending_delayed_delete_deadlines(
    conn: &Connection,
    paste_ids: &[i64],
) -> Result<HashMap<i64, i64>> {
    if paste_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let target_ids: HashSet<i64> = paste_ids.iter().copied().collect();
    let mut deadlines = HashMap::new();
    let mut seen_paste_ids = HashSet::new();

    // `PasteTaskEntity` has no index on `pasteDataId` (matching Kotlin's schema), so a single
    // reverse primary-key scan avoids repeated full-table scans when `paste_ids` is large.
    let sql = format!(
        "SELECT pasteDataId, taskType, extraInfo
FROM PasteTaskEntity
WHERE taskType IN ({}, {})
ORDER BY taskId DESC",
        task_type::DELETE_PASTE_TASK,
        task_type::DELAYED_DELETE_PASTE_TASK,
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, Option<i64>>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (Some(paste_data_id), task_kind, extra_info) = row? else {
            continue;
        };
        if !target_ids.contains(&paste_data_id) || !seen_paste_ids.insert(paste_data_id) {
            continue;
        }
        if task_kind == task_type::DELAYED_DELETE_PASTE_TASK
            && let Ok(PasteTaskExtraInfo::DelayedDelete(info)) =
                PasteTaskExtraInfo::from_json(&extra_info)
        {
            deadlines.insert(paste_data_id, info.execute_after);
        }
        if seen_paste_ids.len() == target_ids.len() {
            break;
        }
    }
    Ok(deadlines)
}

struct OrphanedDeleteTaskSummary {
    delayed_deadlines: HashMap<i64, i64>,
    active_immediate: HashSet<i64>,
    active_delayed_task_ids: HashMap<i64, Vec<i64>>,
}

/// Inspects delete tasks for all `PasteState::DELETED` rows in a single reverse primary-key scan
/// of `PasteTaskEntity` joined against `PasteDataEntity` by `INTEGER PRIMARY KEY`.
fn scan_deleted_paste_tasks(conn: &Connection) -> Result<OrphanedDeleteTaskSummary> {
    let mut delayed_deadlines = HashMap::new();
    let mut seen_latest = HashSet::new();
    let mut active_immediate = HashSet::new();
    let mut active_delayed_task_ids: HashMap<i64, Vec<i64>> = HashMap::new();

    let sql = format!(
        "SELECT t.taskId, t.pasteDataId, t.taskType, t.status, t.extraInfo
FROM PasteTaskEntity t
CROSS JOIN PasteDataEntity p ON p.id = t.pasteDataId
WHERE p.pasteState = {}
  AND t.taskType IN ({}, {})
ORDER BY t.taskId DESC",
        paste_state::DELETED,
        task_type::DELETE_PASTE_TASK,
        task_type::DELAYED_DELETE_PASTE_TASK,
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i32>(2)?,
            row.get::<_, i32>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let (task_id, paste_data_id, task_kind, status, extra_info) = row?;
        if seen_latest.insert(paste_data_id)
            && task_kind == task_type::DELAYED_DELETE_PASTE_TASK
            && let Ok(PasteTaskExtraInfo::DelayedDelete(info)) =
                PasteTaskExtraInfo::from_json(&extra_info)
        {
            delayed_deadlines.insert(paste_data_id, info.execute_after);
        }
        if status == task_status::PREPARING || status == task_status::EXECUTING {
            if task_kind == task_type::DELETE_PASTE_TASK {
                active_immediate.insert(paste_data_id);
            } else if task_kind == task_type::DELAYED_DELETE_PASTE_TASK {
                active_delayed_task_ids
                    .entry(paste_data_id)
                    .or_default()
                    .push(task_id);
            }
        }
    }

    Ok(OrphanedDeleteTaskSummary {
        delayed_deadlines,
        active_immediate,
        active_delayed_task_ids,
    })
}

fn schedule_orphaned_deleted_reclamation(tx: &Connection) -> Result<()> {
    let orphaned_deleted_ids = tx
        .prepare("SELECT id FROM PasteDataEntity WHERE pasteState = ?")?
        .query_map([paste_state::DELETED], |row| row.get::<_, i64>(0))?
        .collect::<Result<Vec<_>>>()?;
    if orphaned_deleted_ids.is_empty() {
        return Ok(());
    }
    let now = now_epoch_millis();
    let summary = scan_deleted_paste_tasks(tx)?;

    let mut immediate_delete_ids = Vec::new();
    let mut superseded_delayed_task_ids = Vec::new();
    let mut deferred_deletes = Vec::new();
    let mut existing_immediate_count = 0usize;
    let mut existing_delayed_count = 0usize;

    for id in &orphaned_deleted_ids {
        let remaining = summary
            .delayed_deadlines
            .get(id)
            .map(|deadline| deadline - now)
            .unwrap_or(0);
        if remaining > 0 {
            if summary.active_delayed_task_ids.contains_key(id) {
                existing_delayed_count += 1;
            } else {
                deferred_deletes.push((*id, remaining));
            }
        } else {
            if let Some(task_ids) = summary.active_delayed_task_ids.get(id) {
                superseded_delayed_task_ids.extend_from_slice(task_ids);
            }
            if summary.active_immediate.contains(id) {
                existing_immediate_count += 1;
            } else {
                immediate_delete_ids.push(*id);
            }
        }
    }

    tracing::info!(
        total = orphaned_deleted_ids.len(),
        queued_immediate = immediate_delete_ids.len(),
        existing_immediate = existing_immediate_count,
        rescheduled_delayed = deferred_deletes.len(),
        existing_delayed = existing_delayed_count,
        "Scheduling reclamation for orphaned deleted paste(s)"
    );

    if !superseded_delayed_task_ids.is_empty() {
        for chunk in superseded_delayed_task_ids.chunks(500) {
            let sql = format!(
                "UPDATE PasteTaskEntity
SET status = {}, modifyTime = ?1
WHERE taskId IN {}",
                task_status::SUCCESS,
                in_list(2, chunk.len()),
            );
            let mut bound = Vec::with_capacity(chunk.len() + 1);
            bound.push(now);
            bound.extend_from_slice(chunk);
            tx.execute(&sql, params_from_iter(bound))?;
        }
    }

    for chunk in immediate_delete_ids.chunks(MARK_DELETE_BATCH_NUM as usize) {
        let mut builder = TaskBuilder::new(tx);
        builder.add_delete_paste_tasks(chunk)?;
    }

    if !deferred_deletes.is_empty() {
        let mut builder = TaskBuilder::new(tx);
        for (id, remaining) in deferred_deletes {
            builder.add_delayed_delete_paste_task(id, remaining)?;
        }
    }

    Ok(())
}

/// Kotlin `markDeletePasteData` (the query).
fn mark_delete_paste_data(conn: &Connection, ids: &[i64]) -> Result<()> {
    let sql = format!(
        "UPDATE PasteDataEntity\nSET pasteState = -1\nWHERE id IN {}",
        in_list(1, ids.len())
    );
    conn.execute(&sql, params_from_iter(ids))?;
    Ok(())
}

/// Kotlin `settleDeletedReceipts`: a deleted row that was the landing row of a pending receive
/// completes that receive and moves the device's remote cursor past it, so the paste is not
/// pulled again.
fn settle_deleted_receipts(conn: &Connection, ids: &[i64]) -> Result<()> {
    let sql = format!(
        "SELECT appInstanceId, remotePasteId FROM PastePendingReceiveEntity WHERE localPasteId IN {}",
        in_list(1, ids.len())
    );
    let receipts: Vec<(String, i64)> = conn
        .prepare(&sql)?
        .query_map(params_from_iter(ids), |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_>>()?;
    for (app_instance_id, remote_paste_id) in receipts {
        settle_pull_receipt(conn, &app_instance_id, remote_paste_id)?;
    }
    Ok(())
}

fn may_receive_from(conn: &Connection, peer: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM SyncRuntimeInfoEntity WHERE appInstanceId = ? AND allowReceive = 1)",
        [peer],
        |row| row.get(0),
    )
}

fn receive_permission(conn: &Connection, peer: &str) -> Result<Option<bool>> {
    conn.query_row(
        "SELECT allowReceive FROM SyncRuntimeInfoEntity WHERE appInstanceId = ?",
        [peer],
        |row| row.get(0),
    )
    .optional()
}

fn remote_paste_cursor(conn: &Connection, peer: &str) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT remotePasteId FROM PasteRemoteCursorEntity WHERE appInstanceId = ?",
            [peer],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn pending_paste_state(conn: &Connection, peer: &str, id: i64) -> Result<Option<Option<i32>>> {
    conn.query_row(
        "SELECT paste.pasteState FROM PastePendingReceiveEntity receipt
LEFT JOIN PasteDataEntity paste ON paste.id = receipt.localPasteId AND paste.pasteState != -1
WHERE receipt.appInstanceId = ? AND receipt.remotePasteId = ?",
        params![peer, id],
        |row| row.get(0),
    )
    .optional()
}

/// Kotlin `releaseRemoteNonFilePaste`: a kept history paste retires older same-hash rows,
/// as a live delivery does.
fn store_and_settle_receipt(
    conn: &Connection,
    paste: &PasteData,
    keep: bool,
) -> Result<Option<i64>> {
    let local_id = if keep {
        let local_id = insert_paste_data(conn, paste, paste_state::LOADED)?;
        retire_same_hash(conn, paste, local_id)?;
        Some(local_id)
    } else {
        None
    };
    settle_pull_receipt(conn, &paste.app_instance_id, paste.id)?;
    Ok(local_id)
}

fn settle_pull_receipt(conn: &Connection, peer: &str, remote_id: i64) -> Result<()> {
    advance_pull_cursor(conn, peer, remote_id)?;
    conn.execute(
        "DELETE FROM PastePendingReceiveEntity WHERE appInstanceId = ? AND remotePasteId = ?",
        params![peer, remote_id],
    )?;
    Ok(())
}

fn advance_pull_cursor(conn: &Connection, peer: &str, remote_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES (?, ?)
ON CONFLICT(appInstanceId) DO UPDATE SET
    remotePasteId = MAX(PasteRemoteCursorEntity.remotePasteId, excluded.remotePasteId)",
        params![peer, remote_id],
    )?;
    Ok(())
}

fn insert_paste_data(conn: &Connection, paste: &PasteData, state: i32) -> Result<i64> {
    conn.execute(
        "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteAppearItem, pasteCollection, pasteType, source, size, hash, createTime, pasteSearchContent, pasteState, remote)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn update_file_path(conn: &Connection, paste: &PasteData, loading_only: bool) -> Result<bool> {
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
fn search_content(paste_data: &PasteData) -> String {
    let item_content = paste_data
        .paste_appear_item
        .as_ref()
        .and_then(reader::get_search_content);
    create_search_content(paste_data.source.as_deref(), item_content.as_deref())
}

/// Kotlin `PasteData.mapper`, over the columns of `SELECT *` in table order. An appear item
/// that does not decode becomes `None` (logged); a collection keeps the items that decode.
fn paste_data_from_row(row: &Row) -> Result<PasteData> {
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
    })
}

/// Shared SQL prefilter matching rows whose `pasteAppearItem` or `pasteCollection` mentions
/// `basePath`. Using `%basePath%` (without literal quotes) matches both raw JSON in
/// `pasteAppearItem` (`"basePath"`) and JSON-escaped string elements in `pasteCollection`
/// (`\"basePath\"`); callers always perform exact JSON decoding afterwards.
const BASE_PATH_JSON_FILTER: &str =
    "(pasteAppearItem LIKE '%basePath%' OR pasteCollection LIKE '%basePath%')";

/// Returns `true` when deleting `paste_data` may remove any file or directory inside managed
/// storage (`files/`, `images/`, `opengraph/`, or an exported `<temp>/<id>.rtf` preview).
///
/// Plain text rows and external `basePath` file references that have no on-disk managed
/// directories or exported RTF file return `false` so bulk deletion skips reference lookups.
fn paste_touches_managed_paths(paste_data: &PasteData, provider: &UserDataPathProvider) -> bool {
    if paste_data.appear_items().any(|item| {
        matches!(
            item,
            PasteItem::Files(files) | PasteItem::Images(files) if files.base_path.is_none()
        )
    }) {
        return true;
    }
    if paste_data.id <= 0 {
        return false;
    }
    let coordinate_rel = create_paste_relative_path(&paste_data.paste_coordinate(), "_");
    if let Some(coordinate_dir) = Path::new(&coordinate_rel).parent()
        && [
            AppFileType::File,
            AppFileType::Image,
            AppFileType::OpenGraph,
        ]
        .into_iter()
        .any(|root_type| {
            std::fs::symlink_metadata(provider.resolve(root_type).join(coordinate_dir)).is_ok()
        })
    {
        return true;
    }
    let rtf_temp = provider
        .resolve(AppFileType::Temp)
        .join(format!("{}.rtf", paste_data.id));
    std::fs::symlink_metadata(&rtf_temp).is_ok()
}

/// Collects every resolved managed-storage file path referenced via explicit `basePath` by any
/// other row that still holds its files: either active (`pasteState != -1`), or `DELETED` with an
/// unexpired delayed-delete deadline (such as a Cut whose undo/clipboard window has not elapsed).
///
/// `DELETED` candidates are filtered by delayed-delete deadline *before* decoding JSON or touching
/// the filesystem, so bulk deletions with many queued `DELETED` reference rows never repeatedly
/// decode or canonicalize non-Cut paths. When `reclaim_cache` is supplied, deadline checks reuse
/// its incremental `taskId > max_task_id` primary-key range scan across the drain.
fn active_managed_reference_paths(
    conn: &Connection,
    excluding_paste_id: i64,
    provider: &UserDataPathProvider,
    reclaim_cache: Option<&mut DeleteReclaimCache>,
) -> Result<Vec<PathBuf>> {
    let sql = format!(
        "SELECT id, pasteState, pasteAppearItem, pasteCollection
FROM PasteDataEntity
WHERE id != ?1
  AND {BASE_PATH_JSON_FILTER}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([excluding_paste_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut protected = Vec::new();
    let mut deleted_candidates: Vec<(i64, Option<String>, String)> = Vec::new();
    for row in rows {
        let (row_id, state, appear_json, collection_json) = row?;
        if state == paste_state::DELETED {
            deleted_candidates.push((row_id, appear_json, collection_json));
            continue;
        }
        collect_managed_reference_paths(
            appear_json.as_deref(),
            &collection_json,
            provider,
            &mut protected,
        );
    }
    if !deleted_candidates.is_empty() {
        let now = now_epoch_millis();
        if let Some(cache) = reclaim_cache {
            cache.refresh(conn)?;
            for (row_id, appear_json, collection_json) in deleted_candidates {
                if cache
                    .deadline(row_id)
                    .is_some_and(|deadline| deadline > now)
                {
                    collect_managed_reference_paths(
                        appear_json.as_deref(),
                        &collection_json,
                        provider,
                        &mut protected,
                    );
                }
            }
        } else {
            let candidate_ids: Vec<i64> = deleted_candidates.iter().map(|(id, _, _)| *id).collect();
            let deadlines = pending_delayed_delete_deadlines(conn, &candidate_ids)?;
            for (row_id, appear_json, collection_json) in deleted_candidates {
                if deadlines
                    .get(&row_id)
                    .is_some_and(|&deadline| deadline > now)
                {
                    collect_managed_reference_paths(
                        appear_json.as_deref(),
                        &collection_json,
                        provider,
                        &mut protected,
                    );
                }
            }
        }
    }
    Ok(protected)
}

fn collect_managed_reference_paths(
    appear_json: Option<&str>,
    collection_json: &str,
    provider: &UserDataPathProvider,
    out: &mut Vec<PathBuf>,
) {
    let appear_item = appear_json.and_then(PasteItem::from_stored_json);
    let collection = PasteCollection::from_stored_json_tolerant(collection_json);
    for item in appear_item.iter().chain(&collection.paste_items) {
        if let PasteItem::Files(files) | PasteItem::Images(files) = item
            && files.base_path.is_some()
        {
            for path in get_file_paths(item, provider) {
                if provider.contains(&path) {
                    out.push(path);
                }
            }
        }
    }
}

/// Removes empty directories walking upward from `start` up to and including `stop_at`.
/// Stops immediately as soon as any directory is non-empty or outside `stop_at`.
fn remove_empty_dirs_up_to(start: Option<&Path>, stop_at: &Path) {
    let mut current = start;
    while let Some(dir) = current {
        if !dir.starts_with(stop_at) {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        if dir == stop_at {
            break;
        }
        current = dir.parent();
    }
}

/// Rewrites absolute `basePath` references pointing inside any migrated `(origin_dir, target_dir)`
/// mapping in an offline SQLite database copy (`crosspaste.db`) during storage directory
/// migration, preserving all unmigrated and external `basePath` values untouched. Returns the
/// number of updated rows.
pub fn rewrite_managed_base_paths(
    db_path: &Path,
    migrated_dirs: &[(PathBuf, PathBuf)],
) -> Result<usize> {
    if migrated_dirs.is_empty() {
        return Ok(0);
    }
    let mut conn = Connection::open(db_path)?;
    conn.pragma_update(None, "busy_timeout", 10_000)?;
    let dir_mappings: Vec<(PathBuf, Option<PathBuf>, PathBuf)> = migrated_dirs
        .iter()
        .map(|(from_dir, to_dir)| {
            (
                from_dir.clone(),
                std::fs::canonicalize(from_dir).ok(),
                to_dir.clone(),
            )
        })
        .collect();

    let tx = immediate(&mut conn)?;
    let candidates: Vec<(i64, Option<String>, String)> = {
        let sql = format!(
            "SELECT id, pasteAppearItem, pasteCollection
FROM PasteDataEntity
WHERE {BASE_PATH_JSON_FILTER}"
        );
        let mut stmt = tx.prepare(&sql)?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_>>()?
    };

    let mut updated = 0usize;
    {
        let mut update_stmt = tx.prepare(
            "UPDATE PasteDataEntity
SET pasteAppearItem = ?1,
    pasteCollection = ?2
WHERE id = ?3",
        )?;
        for (id, appear_json, collection_json) in candidates {
            if let Some((new_appear, new_collection)) = rewrite_managed_base_paths_in_paste(
                appear_json.as_deref(),
                &collection_json,
                &dir_mappings,
            ) {
                update_stmt.execute(params![new_appear, new_collection, id])?;
                updated += 1;
            }
        }
    }
    tx.commit()?;
    // Fold any replayed `-wal` frames into the migrated database file before closing.
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(updated)
}

#[cfg(test)]
pub(crate) mod test_support {
    use crosspaste_core::paste::{PasteItem, create};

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

/// Ports of the read, search, size, and lookup cases of Kotlin `PasteDaoTest`.
#[cfg(test)]
mod tests {
    use crosspaste_core::paste::{PasteItem, create};

    use super::test_support::{insert, insert_text, text_paste};
    use super::*;
    use crate::paste::SqlPasteTagDao;
    use crate::task::{PasteTask, PasteTaskExtraInfo, SqlTaskDao, task_status, task_type};

    struct Fixture {
        database: Arc<Database>,
        dao: SqlPasteDao,
        tags: SqlPasteTagDao,
        storage: tempfile::TempDir,
    }

    fn fixture() -> Fixture {
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "test-instance".into(),
            app_version: "1.0.0".into(),
            app_revision: "abc".into(),
            user_name: "testUser".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let storage = tempfile::tempdir().unwrap();
        let provider = Arc::new(UserDataPathProvider::new(storage.path().to_path_buf()));
        Fixture {
            dao: SqlPasteDao::new(app_info, database.clone(), provider),
            tags: SqlPasteTagDao::new(database.clone()),
            database,
            storage,
        }
    }

    impl Fixture {
        fn insert(&self, paste: PasteData) -> i64 {
            insert(&self.database, &paste)
        }

        fn insert_text(&self, text: &str) -> i64 {
            insert_text(&self.database, text)
        }

        fn insert_at(&self, text: &str, create_time: i64) -> i64 {
            self.insert(PasteData {
                create_time,
                ..text_paste(text)
            })
        }

        fn insert_with_state(&self, text: &str, paste_state: i32) -> i64 {
            self.insert(PasteData {
                paste_state,
                ..text_paste(text)
            })
        }

        fn search(&self, search: PasteSearch) -> Vec<i64> {
            let results = self.dao.search_paste_data(&search).unwrap();
            results.iter().map(|p| p.id).collect()
        }

        fn total_changes(&self) -> u64 {
            self.database.connection().total_changes()
        }
    }

    fn all(limit: i64) -> PasteSearch {
        PasteSearch::new(Vec::new(), limit)
    }

    fn terms(terms: &[&str]) -> PasteSearch {
        PasteSearch::new(terms.iter().map(|t| t.to_string()).collect(), 100)
    }

    #[test]
    fn reads_a_row_back_by_state() {
        let f = fixture();
        let paste = text_paste("test retrieval");
        let id = f.insert(paste.clone());

        let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        assert_eq!(read.id, id);
        assert_eq!(read.paste_appear_item, paste.paste_appear_item);
        assert_eq!(
            (read.paste_type, &read.hash),
            (paste.paste_type, &paste.hash)
        );
        assert_eq!(read.paste_state, paste_state::LOADED);
        assert!(f.dao.get_loaded_paste_data(id).unwrap().is_some());
        assert!(f.dao.get_loading_paste_data(id).unwrap().is_none());
        assert!(f.dao.get_delete_paste_data(id).unwrap().is_none());
        assert!(f.dao.get_no_delete_paste_data(99999).unwrap().is_none());

        let loading = f.insert_with_state("loading", paste_state::LOADING);
        assert_eq!(
            f.dao
                .get_loading_paste_data(loading)
                .unwrap()
                .unwrap()
                .paste_state,
            paste_state::LOADING
        );
    }

    #[test]
    fn state_updates_move_rows_between_lookups() {
        let f = fixture();
        let id = f.insert_with_state("hello", paste_state::LOADING);
        f.dao.update_paste_state(id, paste_state::LOADED).unwrap();
        assert!(f.dao.get_loaded_paste_data(id).unwrap().is_some());

        f.dao.update_paste_state(id, paste_state::DELETED).unwrap();
        assert!(f.dao.get_no_delete_paste_data(id).unwrap().is_none());
        assert_eq!(
            f.dao
                .get_delete_paste_data(id)
                .unwrap()
                .unwrap()
                .paste_state,
            paste_state::DELETED
        );
        assert!(f.dao.filter_existing_ids(&[id]).unwrap().is_empty());
    }

    #[test]
    fn update_create_time_moves_to_now() {
        let f = fixture();
        let id = f.insert_at("old", 1_000);
        f.dao.update_create_time(id).unwrap();
        assert!(
            f.dao
                .get_no_delete_paste_data(id)
                .unwrap()
                .unwrap()
                .create_time
                > 1_000
        );
    }

    #[test]
    fn unreadable_appear_item_reads_as_none() {
        let f = fixture();
        let id = f.insert_text("hello");
        f.database
            .connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteAppearItem = '{\"type\":\"nope\"}' WHERE id = ?",
                [id],
            )
            .unwrap();
        assert_eq!(
            f.dao
                .get_no_delete_paste_data(id)
                .unwrap()
                .unwrap()
                .paste_appear_item,
            None
        );
    }

    #[test]
    fn search_without_terms_lists_everything() {
        let f = fixture();
        for text in ["apple", "banana", "cherry"] {
            f.insert_text(text);
        }
        assert_eq!(f.search(all(100)).len(), 3);
        assert_eq!(f.search(all(2)).len(), 2);
        assert_eq!(f.dao.get_paste_data_list(2).unwrap().len(), 2);
        assert_eq!(f.dao.get_active_count().unwrap(), 3);
    }

    #[test]
    fn search_orders_by_create_time_in_the_requested_direction() {
        let f = fixture();
        let older = f.insert_at("older", 1_000);
        let middle1 = f.insert_at("middle1", 2_000);
        let middle2 = f.insert_at("middle2", 2_000);
        let newest = f.insert_at("newest", 3_000);
        let deleted = f.insert_at("deleted", 4_000);
        f.dao
            .update_paste_state(deleted, paste_state::DELETED)
            .unwrap();

        // Newest first, with the larger id breaking ties
        assert_eq!(f.search(all(2)), [newest, middle2]);
        assert_eq!(f.search(all(10)), [newest, middle2, middle1, older]);
        // Oldest first, with the smaller id breaking ties
        let asc = |limit| PasteSearch {
            sort: false,
            ..all(limit)
        };
        assert_eq!(f.search(asc(2)), [older, middle1]);
        assert_eq!(f.search(asc(10)), [older, middle1, middle2, newest]);
        assert_eq!(f.dao.get_paste_data_list(10).unwrap()[0].id, newest);
    }

    #[test]
    fn search_with_terms_orders_both_ways() {
        let f = fixture();
        let old = f.insert_at("common old", 1_000);
        let new = f.insert_at("common new", 2_000);
        assert_eq!(f.search(terms(&["common"])), [new, old]);
        assert_eq!(
            f.search(PasteSearch {
                sort: false,
                ..terms(&["common"])
            }),
            [old, new]
        );
        // Terms match word prefixes, and all of them must match.
        assert_eq!(f.search(terms(&["comm", "ne"])), [new]);
    }

    #[test]
    fn search_treats_punctuation_in_terms_as_literals() {
        let f = fixture();
        let id = f.insert_text("mail foo@bar.com today");
        f.insert_text("unrelated note");

        for term in [
            "bar.com", "don't", "c++", "foo@bar", "3.14", "a-b", "say\"hi",
        ] {
            f.dao.search_paste_data(&terms(&[term])).unwrap();
        }
        assert_eq!(f.search(terms(&["bar.com"])), [id]);
    }

    #[test]
    fn search_filters_by_tag_type_and_device() {
        let f = fixture();
        // Distinct times: a term search orders by createTime alone, as in Kotlin.
        let tagged = f.insert_at("tagged item", 1_000);
        let text = f.insert_at("normal item", 2_000);
        let url_item = create::url(Vec::new(), "https://example.com", None);
        let url = f.insert(PasteData {
            paste_type: PasteType::URL.code,
            size: url_item.size,
            hash: url_item.hash.clone(),
            paste_appear_item: Some(PasteItem::Url(url_item)),
            ..text_paste("")
        });
        let remote = f.insert(PasteData {
            app_instance_id: "other-device".into(),
            remote: true,
            ..text_paste("remote item")
        });
        let tag = f.tags.create_paste_tag("Favorite", 0xFF007AFF).unwrap();
        f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

        assert_eq!(
            f.search(PasteSearch {
                tag: Some(tag),
                ..all(100)
            }),
            [tagged]
        );
        assert_eq!(
            f.search(PasteSearch {
                paste_type_list: vec![PasteType::URL.code],
                ..all(100)
            }),
            [url]
        );
        assert_eq!(
            f.search(PasteSearch {
                paste_type_list: vec![PasteType::URL.code, PasteType::TEXT.code],
                ..all(100)
            })
            .len(),
            4
        );
        assert_eq!(
            f.search(PasteSearch {
                local: Some(false),
                ..all(100)
            }),
            [remote]
        );
        assert_eq!(
            f.search(PasteSearch {
                local: Some(true),
                tag: Some(tag),
                ..terms(&["item"])
            }),
            [tagged]
        );
        assert_eq!(
            f.search(PasteSearch {
                local: Some(true),
                ..terms(&["item"])
            }),
            [text, tagged]
        );
    }

    #[test]
    fn sizes_and_times() {
        let f = fixture();
        assert_eq!(f.dao.get_size(true).unwrap(), 0);
        assert_eq!(f.dao.get_min_paste_data_create_time().unwrap(), None);

        let old = text_paste("old");
        let new = text_paste("newer");
        let old_id = f.insert(PasteData {
            create_time: 1_000,
            ..old.clone()
        });
        f.insert(PasteData {
            create_time: 5_000,
            ..new.clone()
        });
        let tag = f.tags.create_paste_tag("Favorite", 0xFF007AFF).unwrap();
        f.tags.switch_pin_paste_tag(old_id, tag).unwrap();

        assert_eq!(f.dao.get_size(true).unwrap(), old.size + new.size);
        assert_eq!(f.dao.get_size(false).unwrap(), old.size);
        assert_eq!(f.dao.get_min_paste_data_create_time().unwrap(), Some(1_000));
        assert_eq!(f.dao.get_size_by_time_less_than(3_000).unwrap(), old.size);
    }

    #[test]
    fn deleting_a_tag_unlinks_its_pastes_so_cleanup_can_reclaim_them() {
        let f = fixture();
        let paste = text_paste("hello world");
        let id = f.insert(paste.clone());
        let tag = f.tags.create_paste_tag("to_delete", 0xFF0000).unwrap();
        f.tags.switch_pin_paste_tag(id, tag).unwrap();
        f.tags.delete_paste_tag(tag).unwrap();
        assert_eq!(f.dao.get_size(false).unwrap(), 0);

        f.dao
            .mark_delete_by_clean_time(paste.create_time + 1, None)
            .unwrap();
        assert_eq!(f.dao.get_no_delete_paste_data(id).unwrap(), None);
    }

    #[test]
    fn clean_time_is_where_untagged_sizes_add_up() {
        let f = fixture();
        assert_eq!(f.dao.find_clean_time_by_cumulative_size(1).unwrap(), None);
        // Each "abcd" is 4 bytes.
        let tagged = f.insert_at("abcd", 500);
        f.insert_at("abcd", 1_000);
        f.insert_at("abcd", 2_000);
        f.insert_at("abcd", 2_000);
        let tag = f.tags.create_paste_tag("keep", 0).unwrap();
        f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

        assert_eq!(
            f.dao.find_clean_time_by_cumulative_size(4).unwrap(),
            Some(1_000)
        );
        assert_eq!(
            f.dao.find_clean_time_by_cumulative_size(5).unwrap(),
            Some(2_000)
        );
        assert_eq!(f.dao.find_clean_time_by_cumulative_size(13).unwrap(), None);
    }

    #[test]
    fn same_hash_lookup_ignores_rows_that_are_still_loading() {
        let f = fixture();
        let paste = text_paste("same");
        let loaded = f.insert(paste.clone());
        f.insert(PasteData {
            paste_state: paste_state::LOADING,
            ..paste.clone()
        });
        let new = f.insert(paste.clone());

        assert_eq!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
                .unwrap(),
            [loaded]
        );
    }

    /// Only rows from the last day are retired as duplicates.
    #[test]
    fn same_hash_lookup_ignores_rows_older_than_a_day() {
        let f = fixture();
        let paste = text_paste("same");
        f.insert(PasteData {
            create_time: now_epoch_millis() - 2 * DAY_MILLIS,
            ..paste.clone()
        });
        let new = f.insert(paste.clone());

        assert!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
                .unwrap()
                .is_empty()
        );
    }

    /// A tagged copy is kept: the user chose to keep that row.
    #[test]
    fn same_hash_lookup_ignores_tagged_rows() {
        let f = fixture();
        let paste = text_paste("same");
        let tagged = f.insert(paste.clone());
        let tag = f.tags.create_paste_tag("keep", 0).unwrap();
        f.tags.switch_pin_paste_tag(tagged, tag).unwrap();
        let new = f.insert(paste.clone());

        assert!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn same_hash_lookup_from_a_row_already_retired_finds_nothing() {
        let f = fixture();
        let paste = text_paste("same");
        // Two concurrent releases of the same content: both rows land first
        let first = f.insert(paste.clone());
        let second = f.insert(paste.clone());

        // The first release retires the second row ...
        assert_eq!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, first)
                .unwrap(),
            [second]
        );
        f.dao
            .update_paste_state(second, paste_state::DELETED)
            .unwrap();

        // ... so the second release must not retire the first one in turn
        assert!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, second)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn recent_same_hash_local_lookup_is_bounded_on_both_sides() {
        let f = fixture();
        let paste = text_paste("shot");
        let kept = f.insert(PasteData {
            create_time: 1_000,
            ..paste.clone()
        });
        f.insert(PasteData {
            create_time: 1_100,
            remote: true,
            ..paste.clone()
        });
        let probe = |min, max, exclude| {
            f.dao
                .get_recent_same_hash_local_paste_id(
                    &paste.hash,
                    paste.paste_type,
                    min,
                    max,
                    exclude,
                )
                .unwrap()
        };
        assert_eq!(probe(900, 1_200, -1), Some(kept));
        assert_eq!(probe(1_000, 1_200, -1), None);
        assert_eq!(probe(900, 1_200, kept), None);
    }

    #[test]
    fn remote_loading_ids_exclude_local_and_finished_rows() {
        let f = fixture();
        let remote_loading = f.insert(PasteData {
            app_instance_id: "remote".into(),
            remote: true,
            paste_state: paste_state::LOADING,
            ..text_paste("a")
        });
        f.insert(PasteData {
            app_instance_id: "remote".into(),
            remote: true,
            ..text_paste("b")
        });
        f.insert_with_state("c", paste_state::LOADING);

        assert_eq!(
            f.dao.get_remote_loading_paste_ids().unwrap(),
            [remote_loading]
        );
    }

    #[test]
    fn latest_loaded_skips_loading_rows() {
        let f = fixture();
        assert!(f.dao.get_latest_loaded_paste_data().unwrap().is_none());
        let loaded = f.insert_at("loaded", 1_000);
        f.insert(PasteData {
            create_time: 2_000,
            paste_state: paste_state::LOADING,
            ..text_paste("loading")
        });
        assert_eq!(
            f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id,
            loaded
        );
    }

    #[test]
    fn sources() {
        let f = fixture();
        let chrome = f.insert(PasteData {
            source: Some("Chrome".into()),
            ..text_paste("a")
        });
        f.insert(PasteData {
            source: Some("Remote App".into()),
            app_instance_id: "other".into(),
            ..text_paste("b")
        });
        f.insert_text("c");

        let ids: Vec<i64> = f
            .dao
            .search_by_source("Chrome")
            .unwrap()
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, [chrome]);
        assert!(f.dao.search_by_source("Nope").unwrap().is_empty());
        assert_eq!(f.dao.get_distinct_sources().unwrap(), ["Chrome"]);
    }

    /// Kotlin `PasteDaoTest`: "FTS is rebuilt only when the search content changes".
    #[test]
    fn fts_is_rebuilt_only_when_the_search_content_changes() {
        let f = fixture();
        let id = f.insert_text("original words");
        let changes_of = |run: &dyn Fn()| {
            let before = f.total_changes();
            run();
            f.total_changes() - before
        };
        let set_search_content = |content: &str| {
            f.database
                .connection()
                .execute(
                    "UPDATE PasteDataEntity SET pasteSearchContent = ? WHERE id = ?",
                    params![content, id],
                )
                .unwrap();
        };

        assert_eq!(changes_of(&|| f.dao.update_create_time(id).unwrap()), 1);
        assert_eq!(
            changes_of(&|| f.dao.update_paste_state(id, paste_state::LOADED).unwrap()),
            1
        );
        assert_eq!(f.search(terms(&["original"])), [id]);

        assert!(changes_of(&|| set_search_content("replaced words")) > 1);
        assert!(f.search(terms(&["original"])).is_empty());
        assert_eq!(f.search(terms(&["replaced"])), [id]);

        // Updating with the identical content does not rebuild the FTS row
        assert_eq!(changes_of(&|| set_search_content("replaced words")), 1);
        assert_eq!(f.search(terms(&["replaced"])), [id]);
    }

    #[test]
    fn create_returns_new_ids_and_applies_the_state_override() {
        let f = fixture();
        let paste = text_paste("first");
        let first = f.dao.create_paste_data(&paste, None).unwrap();
        let second = f
            .dao
            .create_paste_data(&paste, Some(paste_state::LOADING))
            .unwrap();
        assert!(first > 0 && second > first);
        assert!(f.dao.get_loaded_paste_data(first).unwrap().is_some());
        assert!(f.dao.get_loading_paste_data(second).unwrap().is_some());
    }

    #[test]
    fn create_indexes_the_source_and_the_item_words() {
        let f = fixture();
        let id = f
            .dao
            .create_paste_data(
                &PasteData {
                    source: Some("Safari".into()),
                    ..text_paste("Hello, World")
                },
                None,
            )
            .unwrap();
        assert_eq!(
            f.dao
                .get_no_delete_paste_data(id)
                .unwrap()
                .unwrap()
                .paste_search_content
                .as_deref(),
            Some("Safari hello world")
        );
    }

    #[test]
    fn update_file_path_rewrites_items_and_search_text() {
        let f = fixture();
        let id = f.insert_text("before");
        let moved = PasteData {
            id,
            ..text_paste("after")
        };
        f.dao.update_file_path(&moved).unwrap();
        let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        assert_eq!(read.paste_appear_item, moved.paste_appear_item);
        assert_eq!(f.search(terms(&["after"])), [id]);
        assert!(f.search(terms(&["before"])).is_empty());
    }

    fn text_item(text: &str) -> PasteItem {
        PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None))
    }

    #[test]
    fn appear_item_update_changes_the_item_and_hash() {
        let f = fixture();
        let id = f.insert_text("original");
        let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        let new_item = text_item("updated");

        assert!(
            f.dao
                .update_paste_appear_item_if_unchanged(
                    &expected,
                    &new_item,
                    "updated",
                    new_item.size() - expected.size
                )
                .unwrap()
        );
        let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        assert_eq!(read.hash, new_item.hash());
        assert_eq!(read.size, new_item.size());
        assert_eq!(f.search(terms(&["updated"])), [id]);
    }

    #[test]
    fn content_update_replaces_item_and_collection_when_the_hash_matches() {
        let f = fixture();
        let paste = text_paste("original");
        let id = f.insert(paste.clone());
        let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        let new_item = text_item("edited");

        assert!(
            f.dao
                .update_paste_content(
                    &expected,
                    &new_item,
                    &PasteCollection {
                        paste_items: vec![text_item("edited-flavor")],
                    },
                    "edited",
                    new_item.size() - paste.size,
                    &paste.hash,
                )
                .unwrap()
        );
        let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        assert_eq!(read.hash, new_item.hash());
        assert_eq!(read.paste_collection.paste_items.len(), 1);
    }

    #[test]
    fn content_update_refuses_a_stale_hash_and_leaves_the_row_untouched() {
        let f = fixture();
        let paste = text_paste("original");
        let id = f.insert(paste.clone());
        let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();

        assert!(
            !f.dao
                .update_paste_content(
                    &expected,
                    &text_item("edited"),
                    &PasteCollection::default(),
                    "edited",
                    0,
                    "stale-hash",
                )
                .unwrap()
        );
        assert_eq!(
            f.dao.get_no_delete_paste_data(id).unwrap().unwrap().hash,
            paste.hash
        );
    }

    #[test]
    fn content_update_refuses_rows_that_are_deleted_or_still_loading() {
        let f = fixture();
        let deleted = text_paste("gone");
        let deleted_id = f.insert(deleted.clone());
        f.dao
            .update_paste_state(deleted_id, paste_state::DELETED)
            .unwrap();
        let loading = PasteData {
            paste_state: paste_state::LOADING,
            ..text_paste("loading")
        };
        let loading_id = f.insert(loading.clone());

        for expected in [
            PasteData {
                id: deleted_id,
                ..deleted
            },
            PasteData {
                id: loading_id,
                ..loading
            },
        ] {
            assert!(
                !f.dao
                    .update_paste_content(
                        &expected,
                        &text_item("edited"),
                        &PasteCollection::default(),
                        "edited",
                        0,
                        &expected.hash,
                    )
                    .unwrap()
            );
        }
    }

    #[test]
    fn metadata_cas_rejects_a_stale_item_even_when_its_hash_is_unchanged() {
        let f = fixture();
        let url = "https://example.com";
        let url_item = |title: Option<&str>| {
            let extra_info = title.map(|t| {
                let mut info = crosspaste_core::paste::ExtraInfo::new();
                info.insert("title".into(), serde_json::Value::from(t));
                info
            });
            PasteItem::Url(create::url(Vec::new(), url, extra_info))
        };
        let item = url_item(None);
        let id = f.insert(PasteData {
            paste_type: PasteType::URL.code,
            size: item.size(),
            hash: item.hash().to_owned(),
            paste_appear_item: Some(item),
            ..text_paste("")
        });
        let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();

        let first = url_item(Some("first"));
        assert!(
            f.dao
                .update_paste_appear_item_if_unchanged(&expected, &first, "first", 0)
                .unwrap()
        );
        let second = url_item(Some("second"));
        assert_eq!(first.hash(), second.hash());
        assert!(
            !f.dao
                .update_paste_appear_item_if_unchanged(&expected, &second, "second", 0)
                .unwrap()
        );
    }

    #[test]
    fn content_cas_rejects_a_stale_collection_when_item_and_hash_are_unchanged() {
        let f = fixture();
        let id = f.insert_text("original");
        let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        let item = expected.paste_appear_item.clone().unwrap();
        let update = |flavor: &str| {
            f.dao
                .update_paste_content(
                    &expected,
                    &item,
                    &PasteCollection {
                        paste_items: vec![text_item(flavor)],
                    },
                    "original",
                    0,
                    &expected.hash,
                )
                .unwrap()
        };
        assert!(update("first flavor"));
        assert!(!update("second flavor"));
    }

    #[test]
    fn guarded_updates_refuse_a_row_without_an_appear_item() {
        let f = fixture();
        let id = f.insert(PasteData {
            paste_appear_item: None,
            ..text_paste("")
        });
        let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        let item = text_item("x");
        assert!(
            !f.dao
                .update_paste_appear_item_if_unchanged(&expected, &item, "x", 0)
                .unwrap()
        );
        assert!(
            !f.dao
                .update_paste_content(
                    &expected,
                    &item,
                    &PasteCollection::default(),
                    "x",
                    0,
                    &expected.hash
                )
                .unwrap()
        );
    }

    // --- Marking rows deleted ---

    fn task(f: &Fixture, task_id: i64) -> PasteTask {
        SqlTaskDao::new(f.database.clone())
            .get_task(task_id)
            .unwrap()
            .unwrap()
    }

    fn reserve_receive(f: &Fixture, app_instance_id: &str, remote_id: i64, local_id: i64) {
        f.database
            .connection()
            .execute(
                "INSERT INTO PastePendingReceiveEntity(appInstanceId, remotePasteId, localPasteId) VALUES (?, ?, ?)",
                params![app_instance_id, remote_id, local_id],
            )
            .unwrap();
    }

    fn pending_receives(f: &Fixture) -> Vec<(String, i64)> {
        let conn = f.database.connection();
        let mut statement = conn
            .prepare("SELECT appInstanceId, remotePasteId FROM PastePendingReceiveEntity ORDER BY remotePasteId")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    }

    fn remote_cursor(f: &Fixture, app_instance_id: &str) -> Option<i64> {
        f.database
            .connection()
            .query_row(
                "SELECT remotePasteId FROM PasteRemoteCursorEntity WHERE appInstanceId = ?",
                [app_instance_id],
                |row| row.get(0),
            )
            .optional()
            .unwrap()
    }

    #[test]
    fn mark_delete_marks_the_row_and_queues_its_delete_task() {
        let f = fixture();
        let id = f.insert_text("hello world");
        assert!(f.dao.get_no_delete_paste_data(id).unwrap().is_some());

        let task_ids = f.dao.mark_delete_paste_data(id).unwrap();

        assert_eq!(f.dao.get_no_delete_paste_data(id).unwrap(), None);
        let deleted = f.dao.get_delete_paste_data(id).unwrap().unwrap();
        assert_eq!(deleted.paste_state, paste_state::DELETED);
        let [task_id] = task_ids[..] else {
            panic!("one task expected: {task_ids:?}");
        };
        let task = task(&f, task_id);
        assert_eq!(task.paste_data_id, Some(id));
        assert_eq!(task.task_type, task_type::DELETE_PASTE_TASK);
        assert_eq!(task.status, task_status::PREPARING);
        assert_eq!(
            task.extra_info,
            r#"{"type":"base","executionHistories":[]}"#
        );
    }

    #[test]
    fn mark_delete_settles_the_receive_the_row_landed_but_a_failed_receive_does_not() {
        let f = fixture();
        let deleted = f.insert_text("deleted by the user");
        let failed = f.insert_text("failed receive");
        reserve_receive(&f, "remote", 7, deleted);
        reserve_receive(&f, "remote", 9, failed);

        let task_ids = f.dao.mark_delete_failed_receive(failed).unwrap();
        let [task_id] = task_ids[..] else {
            panic!("one task expected: {task_ids:?}");
        };
        let task = task(&f, task_id);
        assert_eq!(task.paste_data_id, Some(failed));
        assert_eq!(task.task_type, task_type::DELETE_PASTE_TASK);
        assert_eq!(remote_cursor(&f, "remote"), None);
        assert_eq!(pending_receives(&f).len(), 2);

        f.dao.mark_delete_paste_data(deleted).unwrap();
        assert_eq!(remote_cursor(&f, "remote"), Some(7));
        assert_eq!(pending_receives(&f), [("remote".to_string(), 9)]);
        assert!(f.dao.get_delete_paste_data(failed).unwrap().is_some());
    }

    #[test]
    fn settling_never_moves_a_remote_cursor_backwards() {
        let f = fixture();
        f.database
            .connection()
            .execute(
                "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES ('remote', 20)",
                [],
            )
            .unwrap();
        let id = f.insert_text("old receive");
        reserve_receive(&f, "remote", 5, id);

        f.dao.mark_delete_paste_data(id).unwrap();

        assert_eq!(remote_cursor(&f, "remote"), Some(20));
        assert!(pending_receives(&f).is_empty());
    }

    #[test]
    fn cut_queues_a_delayed_delete() {
        let f = fixture();
        let id = f.insert_text("cut me");
        let before = now_epoch_millis();

        let task_ids = f.dao.cut_paste_data(id, 60_000).unwrap();

        assert!(f.dao.get_delete_paste_data(id).unwrap().is_some());
        let [task_id] = task_ids[..] else {
            panic!("one task expected: {task_ids:?}");
        };
        let task = task(&f, task_id);
        assert_eq!(task.paste_data_id, Some(id));
        assert_eq!(task.task_type, task_type::DELAYED_DELETE_PASTE_TASK);
        let PasteTaskExtraInfo::DelayedDelete(info) =
            PasteTaskExtraInfo::from_json(&task.extra_info).unwrap()
        else {
            panic!("delayed delete expected: {}", task.extra_info);
        };
        assert!(info.execute_after >= before + 60_000);
        assert!(info.execute_after <= now_epoch_millis() + 60_000);
    }

    #[test]
    fn mark_all_except_tagged_spans_batches_and_keeps_tagged_rows() {
        let f = fixture();
        let ids: Vec<i64> = (0..MARK_DELETE_BATCH_NUM + 3)
            .map(|i| f.insert_text(&format!("paste {i}")))
            .collect();
        let tagged = ids[10];
        let tag = f.tags.create_paste_tag("keep", 0).unwrap();
        f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

        let task_ids = f.dao.mark_all_delete_except_tagged().unwrap();

        assert_eq!(task_ids.len(), ids.len() - 1);
        assert_eq!(f.dao.get_active_count().unwrap(), 1);
        assert!(f.dao.get_no_delete_paste_data(tagged).unwrap().is_some());
        let mut task_paste_ids: Vec<i64> = task_ids
            .iter()
            .map(|&t| task(&f, t).paste_data_id.unwrap())
            .collect();
        task_paste_ids.sort_unstable();
        let mut expected: Vec<i64> = ids.iter().copied().filter(|&id| id != tagged).collect();
        expected.sort_unstable();
        assert_eq!(task_paste_ids, expected);
    }

    #[test]
    fn removing_a_peer_forgets_only_its_cursors_and_receipts() {
        let f = fixture();
        let local = f.insert_text("kept");
        reserve_receive(&f, "removed", 7, local);
        reserve_receive(&f, "other", 8, local);
        {
            let conn = f.database.connection();
            for peer in ["removed", "other"] {
                conn.execute(
                    "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES (?, 5)",
                    [peer],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO PastePullCursorEntity(appInstanceId, maxCreateTime) VALUES (?, 5)",
                    [peer],
                )
                .unwrap();
            }
        }

        f.dao.delete_remote_paste_cursors("removed").unwrap();

        assert_eq!(remote_cursor(&f, "removed"), None);
        assert_eq!(remote_cursor(&f, "other"), Some(5));
        assert_eq!(pending_receives(&f), [("other".to_string(), 8)]);
        let pull_cursors: Vec<String> = f
            .database
            .connection()
            .prepare("SELECT appInstanceId FROM PastePullCursorEntity")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(pull_cursors, ["other"]);
        assert!(f.dao.get_no_delete_paste_data(local).unwrap().is_some());
    }

    /// Clearing the history ends the downloads of the rows it deletes (Kotlin
    /// `PastePullCursorManagerTest`, "clear history terminates pending downloads").
    #[test]
    fn mark_all_except_tagged_settles_the_receives_of_every_batch() {
        let f = fixture();
        let ids: Vec<i64> = (0..MARK_DELETE_BATCH_NUM + 3)
            .map(|i| f.insert_text(&format!("paste {i}")))
            .collect();
        // 53 rows take two batches; receives sit on the first and last rows inserted.
        reserve_receive(&f, "remote", 100, ids[0]);
        reserve_receive(&f, "remote", 300, ids[ids.len() - 1]);
        reserve_receive(&f, "other", 5, ids[1]);
        let tagged = ids[2];
        reserve_receive(&f, "remote", 400, tagged);
        let tag = f.tags.create_paste_tag("keep", 0).unwrap();
        f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

        f.dao.mark_all_delete_except_tagged().unwrap();

        assert_eq!(remote_cursor(&f, "remote"), Some(300));
        assert_eq!(remote_cursor(&f, "other"), Some(5));
        assert_eq!(pending_receives(&f), [("remote".to_string(), 400)]);
    }

    #[test]
    fn cleanup_by_time_leaves_rows_that_are_still_loading() {
        let f = fixture();
        let loaded = f.insert_text("loaded");
        let loading = f.insert_with_state("loading", paste_state::LOADING);

        f.dao
            .mark_delete_by_clean_time(now_epoch_millis() + 1_000, None)
            .unwrap();

        assert_eq!(f.dao.get_no_delete_paste_data(loaded).unwrap(), None);
        assert!(f.dao.get_loading_paste_data(loading).unwrap().is_some());
    }

    #[test]
    fn cleanup_by_time_respects_the_time_the_type_and_tags() {
        let f = fixture();
        let old = f.insert_at("old", 1_000);
        let new = f.insert_at("new", 3_000);
        let old_url = f.insert(PasteData {
            paste_type: PasteType::URL.code,
            create_time: 1_000,
            ..text_paste("old url")
        });
        let old_tagged = f.insert_at("old tagged", 1_000);
        let tag = f.tags.create_paste_tag("keep", 0).unwrap();
        f.tags.switch_pin_paste_tag(old_tagged, tag).unwrap();

        let task_ids = f
            .dao
            .mark_delete_by_clean_time(2_000, Some(PasteType::TEXT.code))
            .unwrap();
        assert_eq!(task_ids.len(), 1);
        assert_eq!(f.dao.get_no_delete_paste_data(old).unwrap(), None);
        for kept in [new, old_url, old_tagged] {
            assert!(f.dao.get_no_delete_paste_data(kept).unwrap().is_some());
        }

        f.dao.mark_delete_by_clean_time(2_000, None).unwrap();
        assert_eq!(f.dao.get_no_delete_paste_data(old_url).unwrap(), None);
        assert!(f.dao.get_no_delete_paste_data(new).unwrap().is_some());
    }

    // --- Deleting rows ---

    #[test]
    fn delete_removes_a_deleted_row_with_its_tag_links_and_search_entry() {
        let f = fixture();
        let id = f.insert_text("hello world");
        let tag = f.tags.create_paste_tag("kept", 0xFF0000).unwrap();
        f.tags.switch_pin_paste_tag(id, tag).unwrap();
        f.dao.mark_delete_paste_data(id).unwrap();

        f.dao.delete_paste_data(id).unwrap();

        assert!(f.tags.get_paste_tags(id).unwrap().is_empty());
        assert_eq!(f.dao.get_delete_paste_data(id).unwrap(), None);
        assert!(f.search(terms(&["hello"])).is_empty());
        let fts_rows: i64 = f
            .database
            .connection()
            .query_row("SELECT COUNT(*) FROM PasteDataEntityFts", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(fts_rows, 0);
    }

    #[test]
    fn delete_leaves_a_row_not_marked_deleted() {
        let f = fixture();
        let id = f.insert_text("still listed");

        f.dao.delete_paste_data(id).unwrap();
        f.dao.delete_paste_data(id + 1).unwrap();

        assert!(f.dao.get_no_delete_paste_data(id).unwrap().is_some());
    }

    #[test]
    fn delete_clears_the_files_in_managed_storage() {
        let f = fixture();
        let mut paste = text_paste("");
        let id = f.insert(paste.clone());
        paste.id = id;
        let relative_path =
            crate::path::create_paste_relative_path(&paste.paste_coordinate(), "a.png");
        let file = f.storage.path().join("images").join(&relative_path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "x").unwrap();
        let tree = [(
            "a.png".to_string(),
            crosspaste_core::paste::FileInfoTree::File {
                size: 1,
                hash: "h".into(),
            },
        )]
        .into_iter()
        .collect();
        let item = PasteItem::Images(create::files(
            Vec::new(),
            None,
            vec![relative_path],
            tree,
            None,
        ));
        f.dao
            .update_file_path(&PasteData {
                paste_appear_item: Some(item),
                ..paste
            })
            .unwrap();
        f.dao.mark_delete_paste_data(id).unwrap();

        f.dao.delete_paste_data(id).unwrap();

        assert!(!file.exists());
        assert!(!file.parent().unwrap().exists());
    }

    // --- Stable (created_at_ms, id) cursor pagination & FTS tie-breaker ---

    fn insert_text_at(f: &Fixture, text: &str, create_time: i64, local: bool) -> i64 {
        let mut paste = text_paste(text);
        paste.create_time = create_time;
        if !local {
            paste.app_instance_id = "peer-device".into();
            paste.remote = true;
        }
        f.insert(paste)
    }

    fn collect_list_pages(dao: &SqlPasteDao, page_size: i64) -> Vec<i64> {
        let mut collected = Vec::new();
        let mut cursor = None;
        loop {
            let page = dao.get_paste_data_page(page_size, cursor).unwrap();
            assert!(page.items.len() <= page_size as usize);
            for item in &page.items {
                collected.push(item.id);
            }
            match page.next_cursor {
                Some(next) => {
                    assert_eq!(
                        next,
                        PasteCursor::from_paste(page.items.last().unwrap()),
                        "next_cursor must match the last item of the page"
                    );
                    cursor = Some(next);
                }
                None => break,
            }
        }
        collected
    }

    fn collect_search_pages(dao: &SqlPasteDao, base: &PasteSearch, page_size: i64) -> Vec<i64> {
        let mut collected = Vec::new();
        let mut cursor = None;
        let query = PasteSearch {
            limit: page_size,
            ..base.clone()
        };
        loop {
            let page = dao.search_paste_data_page(&query, cursor).unwrap();
            assert!(page.items.len() <= page_size as usize);
            for item in &page.items {
                collected.push(item.id);
            }
            match page.next_cursor {
                Some(next) => {
                    assert_eq!(
                        next,
                        PasteCursor::from_paste(page.items.last().unwrap()),
                        "next_cursor must match the last item of the page"
                    );
                    cursor = Some(next);
                }
                None => break,
            }
        }
        collected
    }

    #[test]
    fn list_page_breaks_same_timestamp_ties_and_paginates_without_gaps_or_duplicates() {
        let f = fixture();
        let a1 = insert_text_at(&f, "t1000 a", 1_000, true);
        let a2 = insert_text_at(&f, "t1000 b", 1_000, true);
        let a3 = insert_text_at(&f, "t1000 c", 1_000, true);
        let a4 = insert_text_at(&f, "t1000 d", 1_000, true);
        let b1 = insert_text_at(&f, "t2000 a", 2_000, true);
        let b2 = insert_text_at(&f, "t2000 b", 2_000, true);
        let b3 = insert_text_at(&f, "t2000 c", 2_000, true);
        let c1 = insert_text_at(&f, "t3000 a", 3_000, true);
        let c2 = insert_text_at(&f, "t3000 b", 3_000, true);
        let deleted = insert_text_at(&f, "deleted", 2_000, true);
        f.dao.mark_delete_paste_data(deleted).unwrap();

        let expected = vec![c2, c1, b3, b2, b1, a4, a3, a2, a1];
        let full_ids: Vec<i64> = f
            .dao
            .get_paste_data_list(i64::MAX)
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(full_ids, expected);

        for page_size in [1, 2, 3, 4, 9, 20] {
            let paged = collect_list_pages(&f.dao, page_size);
            assert_eq!(paged, expected, "page_size={page_size}");
            let unique: HashSet<i64> = paged.iter().copied().collect();
            assert_eq!(unique.len(), expected.len(), "no duplicates");
        }

        // Exact multiple (9 rows, page_size=3): 3rd page must have next_cursor == None.
        let p1 = f.dao.get_paste_data_page(3, None).unwrap();
        let p2 = f.dao.get_paste_data_page(3, p1.next_cursor).unwrap();
        let p3 = f.dao.get_paste_data_page(3, p2.next_cursor).unwrap();
        assert_eq!(p3.items.len(), 3);
        assert_eq!(p3.next_cursor, None);

        // Non-positive limit returns an empty page without error.
        for limit in [0, -1] {
            let empty = f.dao.get_paste_data_page(limit, None).unwrap();
            assert!(empty.items.is_empty());
            assert_eq!(empty.next_cursor, None);
        }
    }

    #[test]
    fn fts_search_breaks_same_timestamp_ties_by_id_in_both_directions() {
        let f = fixture();
        let id1 = insert_text_at(&f, "cursor alpha one", 5_000, true);
        let id2 = insert_text_at(&f, "cursor alpha two", 5_000, true);
        let id3 = insert_text_at(&f, "cursor alpha three", 5_000, true);
        let id4 = insert_text_at(&f, "cursor alpha four", 5_000, true);
        let deleted = insert_text_at(&f, "cursor alpha deleted", 5_000, true);
        f.dao.mark_delete_paste_data(deleted).unwrap();
        insert_text_at(&f, "unrelated beta", 5_000, true);

        let desc: Vec<i64> = f
            .dao
            .search_paste_data(&PasteSearch {
                limit: 10,
                ..terms(&["cursor", "alpha"])
            })
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(desc, vec![id4, id3, id2, id1]);

        let asc: Vec<i64> = f
            .dao
            .search_paste_data(&PasteSearch {
                sort: false,
                limit: 10,
                ..terms(&["cursor", "alpha"])
            })
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(asc, vec![id1, id2, id3, id4]);
    }

    #[test]
    fn search_page_paginates_simple_and_fts_in_both_directions_with_filters() {
        let f = fixture();
        let tag = f.tags.create_paste_tag("pinned", 0x00AAFF).unwrap();

        let l1 = insert_text_at(&f, "needle local one", 1_000, true);
        let l2 = insert_text_at(&f, "needle local two", 1_000, true);
        let r1 = insert_text_at(&f, "needle remote one", 1_000, false);
        let l3 = insert_text_at(&f, "needle local three", 2_000, true);
        let l4 = insert_text_at(&f, "needle local four", 2_000, true);
        let r2 = insert_text_at(&f, "needle remote two", 2_000, false);
        let l5 = insert_text_at(&f, "other local five", 3_000, true);
        // Non-TEXT row that is also local, tagged, and matches "needle" so type filtering is
        // genuinely exercised on both simple and FTS pagination.
        let u1 = {
            let mut url_paste = text_paste("needle local url");
            url_paste.paste_type = PasteType::URL.code;
            url_paste.create_time = 2_000;
            f.insert(url_paste)
        };
        for id in [l1, l2, l4, r1, u1] {
            f.tags.switch_pin_paste_tag(id, tag).unwrap();
        }
        let _ = (l3, l5);

        let local_tagged_all_types = PasteSearch {
            local: Some(true),
            tag: Some(tag),
            ..PasteSearch::new(Vec::new(), i64::MAX)
        };
        let local_tagged_text_simple = PasteSearch {
            local: Some(true),
            paste_type_list: vec![PasteType::TEXT.code],
            tag: Some(tag),
            ..PasteSearch::new(Vec::new(), i64::MAX)
        };
        let local_tagged_text_fts_desc = PasteSearch {
            local: Some(true),
            paste_type_list: vec![PasteType::TEXT.code],
            tag: Some(tag),
            limit: i64::MAX,
            ..terms(&["needle"])
        };
        let local_tagged_text_fts_asc = PasteSearch {
            sort: false,
            ..local_tagged_text_fts_desc.clone()
        };
        let remote_only_desc = PasteSearch {
            local: Some(false),
            ..PasteSearch::new(Vec::new(), i64::MAX)
        };
        let remote_only_fts_asc = PasteSearch {
            local: Some(false),
            sort: false,
            limit: i64::MAX,
            ..terms(&["needle"])
        };

        let cases = [
            PasteSearch::new(Vec::new(), i64::MAX),
            PasteSearch {
                sort: false,
                ..PasteSearch::new(Vec::new(), i64::MAX)
            },
            local_tagged_all_types.clone(),
            local_tagged_text_simple.clone(),
            PasteSearch {
                limit: i64::MAX,
                ..terms(&["needle"])
            },
            PasteSearch {
                sort: false,
                limit: i64::MAX,
                ..terms(&["needle"])
            },
            local_tagged_text_fts_desc.clone(),
            local_tagged_text_fts_asc.clone(),
            remote_only_desc.clone(),
            remote_only_fts_asc.clone(),
        ];

        for (case_idx, base) in cases.iter().enumerate() {
            let expected: Vec<i64> = f
                .dao
                .search_paste_data(base)
                .unwrap()
                .into_iter()
                .map(|p| p.id)
                .collect();
            assert!(!expected.is_empty(), "case {case_idx} should match rows");
            for page_size in [1, 2, 3, 10] {
                let paged = collect_search_pages(&f.dao, base, page_size);
                assert_eq!(
                    paged, expected,
                    "case={case_idx} page_size={page_size} sort={}",
                    base.sort
                );
                let unique: HashSet<i64> = paged.iter().copied().collect();
                assert_eq!(unique.len(), expected.len());
            }
        }

        // Without type filter, the tagged URL row `u1` is included; with `TEXT` filter it is
        // excluded on both simple and FTS pagination.
        assert_eq!(
            collect_search_pages(&f.dao, &local_tagged_all_types, 1),
            vec![u1, l4, l2, l1]
        );
        assert_eq!(
            collect_search_pages(&f.dao, &local_tagged_text_simple, 1),
            vec![l4, l2, l1]
        );
        assert_eq!(
            collect_search_pages(&f.dao, &local_tagged_text_fts_desc, 1),
            vec![l4, l2, l1]
        );
        assert_eq!(
            collect_search_pages(&f.dao, &local_tagged_text_fts_asc, 1),
            vec![l1, l2, l4]
        );
        // Remote-only (`local: Some(false)`) excludes all local rows in both simple and FTS paths.
        assert_eq!(
            collect_search_pages(&f.dao, &remote_only_desc, 1),
            vec![r2, r1]
        );
        assert_eq!(
            collect_search_pages(&f.dao, &remote_only_fts_asc, 1),
            vec![r1, r2]
        );

        let empty = f
            .dao
            .search_paste_data_page(
                &PasteSearch {
                    limit: 0,
                    ..terms(&["needle"])
                },
                None,
            )
            .unwrap();
        assert!(empty.items.is_empty());
        assert_eq!(empty.next_cursor, None);
    }

    #[test]
    fn cursor_list_query_uses_active_create_time_index() {
        let f = fixture();
        let conn = f.database.connection();
        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN \
                 SELECT * FROM PasteDataEntity \
                 WHERE pasteState != -1 AND (createTime, id) < (?1, ?2) \
                 ORDER BY createTime DESC, id DESC LIMIT ?3",
                params![10_000_i64, 50_i64, 21_i64],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            plan.contains("IdxPasteDataActiveCreateTime"),
            "expected IdxPasteDataActiveCreateTime in plan: {plan}"
        );
        assert!(
            !plan.contains("TEMP B-TREE"),
            "cursor list query should not require a temp B-tree sort: {plan}"
        );
    }

    #[test]
    fn deleted_paste_ids_return_only_rows_in_deleted_state() {
        let f = fixture();
        let deleted = f.insert_text("gone");
        f.dao.mark_delete_paste_data(deleted).unwrap();
        f.insert_with_state("loaded", paste_state::LOADED);
        f.insert_with_state("loading", paste_state::LOADING);

        assert_eq!(f.dao.get_deleted_paste_ids().unwrap(), vec![deleted]);
    }

    #[test]
    fn pending_delayed_delete_deadlines_return_execute_after_only_when_latest_delete_task_is_delayed()
     {
        let f = fixture();
        let task_dao = SqlTaskDao::new(f.database.clone());
        let cut_id = f.insert_with_state("cut", paste_state::DELETED);
        let cancelled_then_deleted_id =
            f.insert_with_state("cancel-then-delete", paste_state::DELETED);
        let plain_deleted_id = f.insert_with_state("deleted", paste_state::DELETED);

        let deadline = now_epoch_millis() + 60_000;
        let delayed_extra =
            PasteTaskExtraInfo::DelayedDelete(crate::task::DelayedDeleteExtraInfo::new(deadline));
        let base_extra = PasteTaskExtraInfo::Base(Default::default());

        task_dao
            .create_task(
                Some(cut_id),
                task_type::DELAYED_DELETE_PASTE_TASK,
                &delayed_extra,
            )
            .unwrap();

        task_dao
            .create_task(
                Some(cancelled_then_deleted_id),
                task_type::DELAYED_DELETE_PASTE_TASK,
                &delayed_extra,
            )
            .unwrap();
        task_dao
            .create_task(
                Some(cancelled_then_deleted_id),
                task_type::DELETE_PASTE_TASK,
                &base_extra,
            )
            .unwrap();

        task_dao
            .create_task(
                Some(plain_deleted_id),
                task_type::DELETE_PASTE_TASK,
                &base_extra,
            )
            .unwrap();

        let deadlines = f
            .dao
            .get_pending_delayed_delete_deadlines(&[
                cut_id,
                cancelled_then_deleted_id,
                plain_deleted_id,
            ])
            .unwrap();

        assert_eq!(deadlines.len(), 1);
        assert_eq!(deadlines.get(&cut_id), Some(&deadline));
    }

    #[test]
    fn discard_interrupted_receives_queues_orphaned_deleted_and_preserves_unexpired_cut_deadlines()
    {
        let f = fixture();
        let task_dao = SqlTaskDao::new(f.database.clone());
        let now = now_epoch_millis();

        // 1. Unexpired Cut whose DELAYED_DELETE_PASTE_TASK is still PREPARING -> kept, not duplicated.
        let active_cut_id = f.insert_with_state("active-cut", paste_state::DELETED);
        let active_cut_task = task_dao
            .create_task(
                Some(active_cut_id),
                task_type::DELAYED_DELETE_PASTE_TASK,
                &PasteTaskExtraInfo::DelayedDelete(crate::task::DelayedDeleteExtraInfo::new(
                    now + 30_000,
                )),
            )
            .unwrap();

        // 2. Unexpired Cut whose DELAYED_DELETE_PASTE_TASK is FAILED (e.g., from legacy Kotlin) -> rescheduled.
        let failed_cut_id = f.insert_with_state("failed-cut", paste_state::DELETED);
        let failed_cut_task = task_dao
            .create_task(
                Some(failed_cut_id),
                task_type::DELAYED_DELETE_PASTE_TASK,
                &PasteTaskExtraInfo::DelayedDelete(crate::task::DelayedDeleteExtraInfo::new(
                    now + 30_000,
                )),
            )
            .unwrap();
        task_dao.failure_task(failed_cut_task, false, None).unwrap();

        // 3. Expired Cut still in PREPARING -> superseded to SUCCESS and queued as DELETE_PASTE_TASK.
        let expired_cut_id = f.insert_with_state("expired-cut", paste_state::DELETED);
        let expired_cut_task = task_dao
            .create_task(
                Some(expired_cut_id),
                task_type::DELAYED_DELETE_PASTE_TASK,
                &PasteTaskExtraInfo::DelayedDelete(crate::task::DelayedDeleteExtraInfo::new(
                    now - 1_000,
                )),
            )
            .unwrap();

        // 4. Orphaned DELETED row with no tasks at all -> queued as DELETE_PASTE_TASK (not deleted sync).
        let orphan_id = f.insert_with_state("orphan", paste_state::DELETED);

        // 5. Already-pending DELETE_PASTE_TASK -> kept without duplicating.
        let pending_delete_id = f.insert_text("pending-delete");
        f.dao.mark_delete_paste_data(pending_delete_id).unwrap();

        let rust_receives = f.dao.discard_interrupted_receives().unwrap();
        assert!(rust_receives.is_empty());

        // None of the DELETED rows were deleted synchronously during startup.
        for id in [
            active_cut_id,
            failed_cut_id,
            expired_cut_id,
            orphan_id,
            pending_delete_id,
        ] {
            assert!(
                f.dao.get_delete_paste_data(id).unwrap().is_some(),
                "startup sweep must not synchronously delete row {id}"
            );
        }

        // Pending DELETE_PASTE_TASKs: expired_cut_id, orphan_id, and pending_delete_id (1 each).
        let pending_deletes = task_dao.get_pending_delete_paste_tasks(50).unwrap();
        let mut pending_delete_ids: Vec<i64> = pending_deletes
            .iter()
            .filter_map(|t| t.paste_data_id)
            .collect();
        pending_delete_ids.sort();
        let mut expected_immediate = vec![expired_cut_id, orphan_id, pending_delete_id];
        expected_immediate.sort();
        assert_eq!(pending_delete_ids, expected_immediate);

        // Pending DELAYED_DELETE_PASTE_TASKs: active_cut_id (unchanged) + failed_cut_id (rescheduled).
        let pending_delayed = task_dao.get_preparing_delayed_delete_tasks().unwrap();
        assert_eq!(pending_delayed.len(), 2);
        assert_eq!(pending_delayed[0].task_id, active_cut_task);
        assert_eq!(pending_delayed[0].paste_data_id, Some(active_cut_id));
        assert_eq!(pending_delayed[1].paste_data_id, Some(failed_cut_id));
        assert_ne!(pending_delayed[1].task_id, failed_cut_task);
        let PasteTaskExtraInfo::DelayedDelete(rescheduled_info) =
            PasteTaskExtraInfo::from_json(&pending_delayed[1].extra_info).unwrap()
        else {
            panic!("expected DelayedDelete extra info");
        };
        let rescheduled_remaining = rescheduled_info.execute_after - now_epoch_millis();
        assert!(
            rescheduled_remaining > 0 && rescheduled_remaining <= 30_000,
            "expected rescheduled delay in (0, 30_000], got {rescheduled_remaining}"
        );

        // Expired delayed-delete task was marked SUCCESS so AppHost will not duplicate work.
        assert_eq!(
            task_dao.get_task(expired_cut_task).unwrap().unwrap().status,
            task_status::SUCCESS
        );
    }

    #[test]
    fn reclaiming_legacy_deleted_receive_row_preserves_active_history_file_with_colliding_sender_path()
     {
        let f = fixture();
        let task_dao = SqlTaskDao::new(f.database.clone());
        let day = 1_700_000_000_000_i64;
        let active_rel_path = crate::path::create_paste_relative_path(
            &crosspaste_core::paste::PasteCoordinate {
                id: 1,
                app_instance_id: "remote-device".into(),
                create_time: day,
            },
            "doc.pdf",
        );
        let active_file = f
            .dao
            .user_data_path_provider
            .resolve(crate::path::AppFileType::File)
            .join(&active_rel_path);
        std::fs::create_dir_all(active_file.parent().unwrap()).unwrap();
        std::fs::write(&active_file, b"keep-me").unwrap();

        let tree = [(
            "doc.pdf".into(),
            crosspaste_core::paste::FileInfoTree::File {
                size: 7,
                hash: "h-doc".into(),
            },
        )]
        .into_iter()
        .collect();
        let active_item = PasteItem::Files(crosspaste_core::paste::create::files(
            Vec::new(),
            None,
            vec![active_rel_path],
            tree,
            None,
        ));
        let active_id = f
            .dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "remote-device".into(),
                    paste_appear_item: Some(active_item.clone()),
                    paste_collection: PasteCollection::default(),
                    paste_type: PasteType::FILE.code,
                    size: 7,
                    hash: active_item.hash().to_owned(),
                    create_time: day,
                    remote: true,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        assert_eq!(active_id, 1);

        // Simulate a pre-upgrade remote receive whose bind failed before updateFilePath and
        // exited while still in DELETED state, leaving the sender's colliding path persisted.
        let legacy_deleted_id = f
            .dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "remote-device".into(),
                    paste_appear_item: Some(active_item.clone()),
                    paste_collection: PasteCollection::default(),
                    paste_type: PasteType::FILE.code,
                    size: 7,
                    hash: active_item.hash().to_owned(),
                    create_time: day,
                    remote: true,
                    ..PasteData::default()
                },
                Some(paste_state::DELETED),
            )
            .unwrap();
        assert_eq!(legacy_deleted_id, 2);

        f.dao.discard_interrupted_receives().unwrap();

        let pending = task_dao.get_pending_delete_paste_tasks(10).unwrap();
        let queued_ids: Vec<i64> = pending.iter().filter_map(|t| t.paste_data_id).collect();
        assert_eq!(queued_ids, vec![legacy_deleted_id]);

        for id in queued_ids {
            f.dao.delete_paste_data(id).unwrap();
        }

        assert!(f.dao.get_deleted_paste_ids().unwrap().is_empty());
        assert!(
            f.dao
                .get_delete_paste_data(legacy_deleted_id)
                .unwrap()
                .is_none()
        );
        assert!(f.dao.get_loaded_paste_data(active_id).unwrap().is_some());
        assert!(
            active_file.exists(),
            "Active history file must not be deleted by legacy DELETED row sweep"
        );
        assert_eq!(std::fs::read(&active_file).unwrap(), b"keep-me");
    }

    #[test]
    fn prepare_file_receive_inserts_placeholder_without_sender_paths_before_binding() {
        let f = fixture();
        // Register a trusted peer that is allowed to receive.
        f.database
            .connection()
            .execute(
                "INSERT INTO SyncRuntimeInfoEntity(
                     appInstanceId, appVersion, userName, deviceId, deviceName,
                     platformName, platformArch, platformBitMode, platformVersion,
                     hostInfo, port, connectState, allowSend, allowReceive, createTime, modifyTime
                 ) VALUES (
                     'remote-device', '3.0.0', 'user', 'dev-1', 'Phone',
                     'Android', 'aarch64', 64, '15',
                     '[]', 13129, 1, 1, 1, 1, 1
                 )",
                [],
            )
            .unwrap();
        // Capture the initial INSERT payload before update_file_path runs.
        f.database
            .connection()
            .execute_batch(
                "CREATE TABLE InsertCapture(appear TEXT, collection TEXT);
                 CREATE TRIGGER capture_loading_insert AFTER INSERT ON PasteDataEntity
                 WHEN NEW.pasteState = 0
                 BEGIN
                     INSERT INTO InsertCapture(appear, collection)
                     VALUES (NEW.pasteAppearItem, NEW.pasteCollection);
                 END;",
            )
            .unwrap();

        let tree = [(
            "doc.pdf".into(),
            crosspaste_core::paste::FileInfoTree::File {
                size: 128,
                hash: "h-doc".into(),
            },
        )]
        .into_iter()
        .collect();
        let sender_files = PasteItem::Files(crosspaste_core::paste::create::files(
            Vec::new(),
            None,
            vec!["remote-device/2026-12-08/1/doc.pdf".into()],
            tree,
            None,
        ));
        let mut remote_paste = PasteData {
            id: 1,
            app_instance_id: "remote-device".into(),
            paste_appear_item: Some(sender_files.clone()),
            paste_collection: PasteCollection::default(),
            paste_type: PasteType::FILE.code,
            size: 128,
            hash: sender_files.hash().to_owned(),
            create_time: 1_700_000_000_000,
            remote: true,
            ..PasteData::default()
        };

        let prepared = f.dao.prepare_file_push(&mut remote_paste).unwrap();
        assert!(matches!(prepared, FileReceivePrepare::Prepared { .. }));

        let (captured_appear, captured_collection): (Option<String>, String) = f
            .database
            .connection()
            .query_row("SELECT appear, collection FROM InsertCapture", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert!(
            captured_appear.is_none(),
            "Initial LOADING insert must not persist sender file paths"
        );
        assert!(
            PasteCollection::from_stored_json_tolerant(&captured_collection)
                .paste_items
                .is_empty(),
            "Initial LOADING insert must not persist collection items: {captured_collection}"
        );

        // Final committed row has the locally bound receive path.
        let stored = f
            .dao
            .get_loading_paste_data(remote_paste.id)
            .unwrap()
            .unwrap();
        let Some(PasteItem::Files(bound_files)) = stored.paste_appear_item else {
            panic!("expected bound FilesPasteItem");
        };
        assert_eq!(bound_files.relative_path_list.len(), 1);
        assert!(bound_files.relative_path_list[0].contains(".crosspaste-push"));
    }

    #[test]
    fn reclaiming_owner_preserves_managed_file_referenced_by_unexpired_cut_and_reclaims_when_cut_expires()
     {
        let f = fixture();
        let task_dao = SqlTaskDao::new(f.database.clone());
        let day = 1_700_000_000_000_i64;

        // 1. Create file owner row (`id = 1`) with a managed file on disk.
        let mut owner = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 7,
            hash: "h-owner".into(),
            create_time: day,
            ..PasteData::default()
        };
        let owner_id = f
            .dao
            .create_paste_data(&owner, Some(paste_state::DELETED))
            .unwrap();
        owner.id = owner_id;
        let owner_rel =
            crate::path::create_paste_relative_path(&owner.paste_coordinate(), "shared.pdf");
        let owner_file = f
            .dao
            .user_data_path_provider
            .resolve(crate::path::AppFileType::File)
            .join(&owner_rel);
        let owner_dir = owner_file.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&owner_dir).unwrap();
        std::fs::write(&owner_file, b"payload").unwrap();
        let tree = [(
            "shared.pdf".into(),
            crosspaste_core::paste::FileInfoTree::File {
                size: 7,
                hash: "h-owner".into(),
            },
        )]
        .into_iter()
        .collect();
        owner.paste_appear_item = Some(PasteItem::Files(crosspaste_core::paste::create::files(
            Vec::new(),
            None,
            vec![owner_rel],
            tree,
            None,
        )));
        f.dao.update_file_path(&owner).unwrap();

        // 2. Create a reference copy (`id = 2`) pointing into owner's managed directory via `basePath`,
        //    then Cut it with a 60s deadline so it is in `DELETED` state with an unexpired Cut task.
        let ref_tree = [(
            "shared.pdf".into(),
            crosspaste_core::paste::FileInfoTree::File {
                size: 7,
                hash: "h-owner".into(),
            },
        )]
        .into_iter()
        .collect();
        let ref_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 7,
            hash: "h-ref".into(),
            create_time: day + 1_000,
            paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
                Vec::new(),
                Some(owner_dir.to_string_lossy().into_owned()),
                vec!["shared.pdf".into()],
                ref_tree,
                None,
            ))),
            ..PasteData::default()
        };
        let ref_id = f
            .dao
            .create_paste_data(&ref_paste, Some(paste_state::LOADED))
            .unwrap();
        f.dao.cut_paste_data(ref_id, 60_000).unwrap();

        // 3. Startup reconciliation queues orphaned owner_id for immediate deletion while keeping ref_id deferred.
        f.dao.discard_interrupted_receives().unwrap();
        let pending = task_dao.get_pending_delete_paste_tasks(10).unwrap();
        assert_eq!(
            pending
                .iter()
                .filter_map(|t| t.paste_data_id)
                .collect::<Vec<_>>(),
            vec![owner_id]
        );

        // 4. Reclaim owner_id: owner row disappears, but shared managed file MUST survive for the unexpired Cut.
        f.dao.delete_paste_data(owner_id).unwrap();
        assert!(f.dao.get_delete_paste_data(owner_id).unwrap().is_none());
        assert!(
            owner_file.exists(),
            "managed file referenced by unexpired Cut must survive owner reclamation"
        );
        assert_eq!(std::fs::read(&owner_file).unwrap(), b"payload");

        // 5. Cancelling Cut restores ref_id with the file intact.
        assert!(
            task_dao
                .cancel_delayed_delete_and_restore_paste(ref_id)
                .unwrap()
        );
        assert!(f.dao.get_loaded_paste_data(ref_id).unwrap().is_some());
        assert!(owner_file.exists());

        // 6. Once ref_id itself is finally deleted (and owner is already gone), the shared file is reclaimed.
        f.dao.mark_delete_paste_data(ref_id).unwrap();
        f.dao.delete_paste_data(ref_id).unwrap();
        assert!(!owner_file.exists());
        assert!(!owner_dir.exists());
    }

    #[test]
    fn deleting_reference_copy_preserves_file_owned_by_unexpired_cut_owner() {
        let f = fixture();
        let day = 1_700_000_000_000_i64;

        let mut owner = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 5,
            hash: "h-cut-owner".into(),
            create_time: day,
            ..PasteData::default()
        };
        let owner_id = f
            .dao
            .create_paste_data(&owner, Some(paste_state::LOADED))
            .unwrap();
        owner.id = owner_id;
        let owner_rel =
            crate::path::create_paste_relative_path(&owner.paste_coordinate(), "owner.bin");
        let owner_file = f
            .dao
            .user_data_path_provider
            .resolve(crate::path::AppFileType::File)
            .join(&owner_rel);
        let owner_dir = owner_file.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&owner_dir).unwrap();
        std::fs::write(&owner_file, b"hello").unwrap();
        owner.paste_appear_item = Some(PasteItem::Files(crosspaste_core::paste::create::files(
            Vec::new(),
            None,
            vec![owner_rel],
            Default::default(),
            None,
        )));
        f.dao.update_file_path(&owner).unwrap();

        let ref_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 5,
            hash: "h-ref-copy".into(),
            create_time: day + 1_000,
            paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
                Vec::new(),
                Some(owner_dir.to_string_lossy().into_owned()),
                vec!["owner.bin".into()],
                Default::default(),
                None,
            ))),
            ..PasteData::default()
        };
        let ref_id = f
            .dao
            .create_paste_data(&ref_paste, Some(paste_state::LOADED))
            .unwrap();

        // Cut the owner (unexpired), then immediately delete the reference copy.
        f.dao.cut_paste_data(owner_id, 60_000).unwrap();
        f.dao.mark_delete_paste_data(ref_id).unwrap();
        f.dao.delete_paste_data(ref_id).unwrap();

        assert!(
            owner_file.exists(),
            "file owned by an unexpired Cut row must not be deleted when a reference copy is deleted"
        );
    }

    #[test]
    fn startup_reconciliation_uses_single_pass_plan_and_handles_over_one_thousand_deleted_rows() {
        let f = fixture();
        let task_dao = SqlTaskDao::new(f.database.clone());
        let now = now_epoch_millis();

        // Verify EXPLAIN QUERY PLAN performs a single reverse-PK scan of PasteTaskEntity with
        // primary-key lookup into PasteDataEntity and no temp B-tree sort.
        let plan_sql = format!(
            "EXPLAIN QUERY PLAN
             SELECT t.taskId, t.pasteDataId, t.taskType, t.status, t.extraInfo
             FROM PasteTaskEntity t
             CROSS JOIN PasteDataEntity p ON p.id = t.pasteDataId
             WHERE p.pasteState = {}
               AND t.taskType IN ({}, {})
             ORDER BY t.taskId DESC",
            paste_state::DELETED,
            task_type::DELETE_PASTE_TASK,
            task_type::DELAYED_DELETE_PASTE_TASK,
        );
        let plan_lines: Vec<String> = {
            let conn = f.database.connection();
            let mut stmt = conn.prepare(&plan_sql).unwrap();
            stmt.query_map([], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<Result<_>>()
                .unwrap()
        };
        let plan = plan_lines.join(" | ");
        assert!(
            plan.contains("SCAN t"),
            "expected outer scan on PasteTaskEntity t: {plan}"
        );
        assert!(
            plan.contains("SEARCH p USING INTEGER PRIMARY KEY"),
            "expected PK lookup on PasteDataEntity p: {plan}"
        );
        assert!(
            !plan.contains("TEMP B-TREE"),
            "startup reconciliation query should not require a temp B-tree sort: {plan}"
        );

        // Seed 1,200 DELETED rows (> 2x old 500-item chunk size):
        // - 600 already have PREPARING DELETE_PASTE_TASK (must not duplicate)
        // - 599 have no tasks (must each get 1 DELETE_PASTE_TASK)
        // - 1 has an expired PREPARING DELAYED_DELETE_PASTE_TASK (must be superseded by taskId PK)
        {
            let mut conn = f.database.connection();
            let tx = immediate(&mut conn).unwrap();
            let base_json = PasteTaskExtraInfo::Base(Default::default()).to_json();
            let expired_json = PasteTaskExtraInfo::DelayedDelete(
                crate::task::DelayedDeleteExtraInfo::new(now - 5_000),
            )
            .to_json();
            for i in 0..1_200_i64 {
                tx.execute(
                    "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteAppearItem, pasteCollection, pasteType, source, size, hash, createTime, pasteSearchContent, pasteState, remote)
                     VALUES ('local', 0, NULL, '[]', 0, NULL, 1, ?1, ?2, '', -1, 0)",
                    params![format!("h-{i}"), now - i],
                )
                .unwrap();
                let paste_id = tx.last_insert_rowid();
                if i < 600 {
                    tx.execute(
                        "INSERT INTO PasteTaskEntity(pasteDataId, taskType, status, createTime, modifyTime, extraInfo)
                         VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                        params![
                            paste_id,
                            task_type::DELETE_PASTE_TASK,
                            task_status::PREPARING,
                            now,
                            base_json,
                        ],
                    )
                    .unwrap();
                } else if i == 1_199 {
                    tx.execute(
                        "INSERT INTO PasteTaskEntity(pasteDataId, taskType, status, createTime, modifyTime, extraInfo)
                         VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                        params![
                            paste_id,
                            task_type::DELAYED_DELETE_PASTE_TASK,
                            task_status::PREPARING,
                            now,
                            expired_json,
                        ],
                    )
                    .unwrap();
                }
            }
            tx.commit().unwrap();
        }

        f.dao.discard_interrupted_receives().unwrap();

        let pending_deletes = task_dao.get_pending_delete_paste_tasks(2_000).unwrap();
        assert_eq!(pending_deletes.len(), 1_200);
        assert!(
            task_dao
                .get_preparing_delayed_delete_tasks()
                .unwrap()
                .is_empty(),
            "expired delayed delete task must be marked SUCCESS"
        );
    }

    #[test]
    fn reclaim_cache_skips_unrelated_pastes_uses_pk_delta_scan_and_tracks_concurrent_cut_changes() {
        let f = fixture();
        let day = 1_700_000_000_000_i64;

        // Verify incremental delta query uses INTEGER PRIMARY KEY range lookup with no temp sort.
        let delta_plan_sql = format!(
            "EXPLAIN QUERY PLAN
             SELECT taskId, pasteDataId, taskType, extraInfo
             FROM PasteTaskEntity
             WHERE taskId > ?1
               AND taskType IN ({}, {})
             ORDER BY taskId ASC",
            task_type::DELETE_PASTE_TASK,
            task_type::DELAYED_DELETE_PASTE_TASK,
        );
        let delta_plan: String = f
            .database
            .connection()
            .query_row(&delta_plan_sql, [10_i64], |row| row.get(3))
            .unwrap();
        assert!(
            delta_plan.contains("USING INTEGER PRIMARY KEY"),
            "expected primary-key range search for reclaim cache delta: {delta_plan}"
        );
        assert!(
            !delta_plan.contains("TEMP B-TREE"),
            "reclaim cache delta should not require a temp B-tree: {delta_plan}"
        );

        // 1. Seed file owner + unexpired Cut reference copy pointing into owner's managed dir.
        let mut owner = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 4,
            hash: "h-shared-owner".into(),
            create_time: day,
            ..PasteData::default()
        };
        let owner_id = f
            .dao
            .create_paste_data(&owner, Some(paste_state::DELETED))
            .unwrap();
        owner.id = owner_id;
        let owner_rel =
            crate::path::create_paste_relative_path(&owner.paste_coordinate(), "shared.bin");
        let owner_file = f
            .dao
            .user_data_path_provider
            .resolve(crate::path::AppFileType::File)
            .join(&owner_rel);
        let owner_dir = owner_file.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&owner_dir).unwrap();
        std::fs::write(&owner_file, b"keep").unwrap();
        owner.paste_appear_item = Some(PasteItem::Files(crosspaste_core::paste::create::files(
            Vec::new(),
            None,
            vec![owner_rel],
            Default::default(),
            None,
        )));
        f.dao.update_file_path(&owner).unwrap();

        let make_ref = |hash: &str| PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 4,
            hash: hash.into(),
            create_time: day + 1_000,
            paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
                Vec::new(),
                Some(owner_dir.to_string_lossy().into_owned()),
                vec!["shared.bin".into()],
                Default::default(),
                None,
            ))),
            ..PasteData::default()
        };
        let cut_ref_id = f
            .dao
            .create_paste_data(&make_ref("h-cut-ref"), Some(paste_state::LOADED))
            .unwrap();
        f.dao.cut_paste_data(cut_ref_id, 60_000).unwrap();

        // 2. Delete 100 text rows and 50 external file reference rows with the cache:
        //    PasteTaskEntity must never even be scanned (`cache.initialized == false`).
        let external_dir = tempfile::tempdir().unwrap();
        let external_file = external_dir.path().join("external.bin");
        std::fs::write(&external_file, b"ext").unwrap();
        let mut cache = DeleteReclaimCache::new();
        for i in 0..100 {
            let tid = f.insert_with_state(&format!("txt-{i}"), paste_state::DELETED);
            f.dao.delete_paste_data_with_cache(tid, &mut cache).unwrap();
        }
        for i in 0..50 {
            let ext_paste = PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                size: 3,
                hash: format!("h-ext-{i}"),
                create_time: day + i,
                paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
                    Vec::new(),
                    Some(external_dir.path().to_string_lossy().into_owned()),
                    vec!["external.bin".into()],
                    Default::default(),
                    None,
                ))),
                ..PasteData::default()
            };
            let eid = f
                .dao
                .create_paste_data(&ext_paste, Some(paste_state::DELETED))
                .unwrap();
            f.dao.delete_paste_data_with_cache(eid, &mut cache).unwrap();
        }
        assert!(external_file.exists(), "external file must stay intact");
        assert!(
            !cache.initialized,
            "plain text and external file reference deletions must not scan PasteTaskEntity"
        );

        // 3. Deleting the overlapping owner initializes the cache once and preserves the file.
        f.dao
            .delete_paste_data_with_cache(owner_id, &mut cache)
            .unwrap();
        assert!(cache.initialized);
        assert!(owner_file.exists());

        // 4. Add a new sibling Cut mid-drain and verify the incremental `taskId > max_task_id`
        //    delta discovers it; then supersede both Cuts with immediate deletes and verify the
        //    last sibling reclamation removes the shared file cleanly.
        let sibling_a = f
            .dao
            .create_paste_data(&make_ref("h-sib-a"), Some(paste_state::DELETED))
            .unwrap();
        let sibling_b = f
            .dao
            .create_paste_data(&make_ref("h-sib-b"), Some(paste_state::LOADED))
            .unwrap();
        f.dao.cut_paste_data(sibling_b, 60_000).unwrap();

        // Cancel/supersede original cut_ref_id with an immediate delete; sibling_b is still an
        // unexpired Cut, so deleting sibling_a + cut_ref_id must still preserve owner_file.
        f.dao.mark_delete_paste_data(cut_ref_id).unwrap();
        f.dao
            .delete_paste_data_with_cache(sibling_a, &mut cache)
            .unwrap();
        f.dao
            .delete_paste_data_with_cache(cut_ref_id, &mut cache)
            .unwrap();
        assert!(
            owner_file.exists(),
            "mid-drain Cut on sibling_b must be observed via incremental delta and keep owner_file"
        );

        // Once sibling_b itself is deleted, owner_file and owner_dir are reclaimed.
        f.dao.mark_delete_paste_data(sibling_b).unwrap();
        f.dao
            .delete_paste_data_with_cache(sibling_b, &mut cache)
            .unwrap();
        assert!(!owner_file.exists());
        assert!(!owner_dir.exists());
    }

    #[test]
    fn deleting_rtf_paste_preserves_exported_temp_file_referenced_by_active_or_unexpired_cut_paste()
    {
        let f = fixture();
        let temp_root = f.dao.user_data_path_provider.resolve(AppFileType::Temp);
        std::fs::create_dir_all(&temp_root).unwrap();

        let make_rtf_with_temp = |body: &str, hash: &str| {
            let paste = PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::RTF.code,
                paste_appear_item: Some(PasteItem::Rtf(crosspaste_core::paste::create::rtf(
                    vec!["text/rtf".into()],
                    body.into(),
                    None,
                ))),
                size: body.len() as i64,
                hash: hash.into(),
                create_time: 1_700_000_000_000,
                ..PasteData::default()
            };
            let id = f
                .dao
                .create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap();
            let rtf_path = temp_root.join(format!("{id}.rtf"));
            std::fs::write(&rtf_path, body).unwrap();
            (id, rtf_path)
        };

        let make_temp_ref = |file_name: String, hash: &str| {
            let ref_paste = PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
                    Vec::new(),
                    Some(temp_root.to_string_lossy().into_owned()),
                    vec![file_name],
                    Default::default(),
                    None,
                ))),
                size: 16,
                hash: hash.into(),
                create_time: 1_700_000_001_000,
                ..PasteData::default()
            };
            f.dao
                .create_paste_data(&ref_paste, Some(paste_state::LOADED))
                .unwrap()
        };

        // 1. Exported RTF temp file referenced by an active history file entry must survive.
        let (active_rtf_id, active_rtf_path) =
            make_rtf_with_temp(r"{\rtf1 active}", "h-rtf-active");
        let _active_ref_id = make_temp_ref(format!("{active_rtf_id}.rtf"), "h-ref-rtf-active");
        f.dao.mark_delete_paste_data(active_rtf_id).unwrap();
        f.dao.delete_paste_data(active_rtf_id).unwrap();
        assert!(
            active_rtf_path.exists(),
            "exported RTF temp file referenced by an active file entry must not be deleted"
        );

        // 2. Exported RTF temp file referenced by an unexpired Cut file entry must also survive.
        let (cut_rtf_id, cut_rtf_path) = make_rtf_with_temp(r"{\rtf1 cut}", "h-rtf-cut");
        let cut_ref_id = make_temp_ref(format!("{cut_rtf_id}.rtf"), "h-ref-rtf-cut");
        f.dao.cut_paste_data(cut_ref_id, 60_000).unwrap();
        f.dao.mark_delete_paste_data(cut_rtf_id).unwrap();
        f.dao.delete_paste_data(cut_rtf_id).unwrap();
        assert!(
            cut_rtf_path.exists(),
            "exported RTF temp file referenced by an unexpired Cut entry must not be deleted"
        );

        // 3. Unreferenced exported RTF temp file is still removed cleanly.
        let (unreferenced_rtf_id, unreferenced_rtf_path) =
            make_rtf_with_temp(r"{\rtf1 unref}", "h-rtf-unref");
        f.dao.mark_delete_paste_data(unreferenced_rtf_id).unwrap();
        f.dao.delete_paste_data(unreferenced_rtf_id).unwrap();
        assert!(
            !unreferenced_rtf_path.exists(),
            "unreferenced exported RTF temp file must still be deleted"
        );
    }
}
