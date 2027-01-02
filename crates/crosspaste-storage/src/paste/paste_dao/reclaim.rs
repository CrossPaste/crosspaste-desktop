//! Soft-delete marking, batch cleanup marking, Cut delayed deletes, orphaned-delete startup
//! reconciliation, and decoupled managed-storage file reclamation.
//!
//! Physical deletion separates three phases so filesystem I/O never runs while holding a SQLite
//! connection lock:
//! 1. **Pre-resolve, SQL read & optimistic validation** ([`SqlPasteDao::plan_managed_file_reclaim`]):
//!    resolves candidate owner paths before locking, reads SQLite reference JSON, owner/task
//!    protection state, and [`crate::Database::paste_change_revision`] while holding the lock,
//!    resolves/canonicalizes protected paths after releasing the lock (reusing already-resolved
//!    rows across retries), and re-plans if `paste_change_revision` advanced in the meantime.
//! 2. **Execute** ([`ManagedFileReclaimPlan::execute`]): removes unprotected managed files and
//!    orphaned owner references from disk with no database handle held.
//! 3. **Commit** ([`delete_paste_row`]): removes `PasteTagEntity` and `PasteDataEntity` rows in
//!    an `IMMEDIATE` transaction if the row is still `DELETED`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, paste_state};
use crosspaste_core::time::now_epoch_millis;
use rusqlite::{Connection, OptionalExtension, Result, params, params_from_iter};

use super::query::PasteCursor;
use super::sync_repo::settle_deleted_receipts;
use super::{
    BASE_PATH_JSON_FILTER, MARK_DELETE_BATCH_NUM, SqlPasteDao, mark_delete_paste_data,
    mark_deleted_and_queue_delete_tasks, paste_data_from_row,
};
use crate::database::immediate;
use crate::paste::files::{
    clear_paste_data_except, extract_managed_owner_paste_dir, file_receive_directories,
    get_file_paths, managed_reference_file_paths,
};
use crate::paste::in_list;
use crate::path::{
    AppFileType, UserDataPathProvider, create_paste_relative_path, delete_path_under_except,
};
use crate::task::{PasteTaskExtraInfo, TaskBuilder, task_status, task_type};

/// Maximum optimistic re-plan attempts when concurrent `PasteDataEntity` commits advance
/// `Database::paste_change_revision()` during off-lock path canonicalization.
const MAX_RECLAIM_PLAN_RETRIES: usize = 16;

/// Protection state derived from the latest delete task (`DELETE_PASTE_TASK` or
/// `DELAYED_DELETE_PASTE_TASK`, ordered by `taskId DESC`) for a `PasteState::DELETED` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DelayedDeleteState {
    task_id: i64,
    execute_after: Option<i64>,
    preparing: bool,
}

impl DelayedDeleteState {
    /// Returns `true` while the Cut row can still be restored by
    /// `SqlTaskDao::cancel_delayed_delete_and_restore_paste` (`status == PREPARING`, even if wall
    /// clock time just crossed `execute_after`) or its delayed-delete deadline has not elapsed.
    fn is_protected(self, now: i64) -> bool {
        self.preparing || self.execute_after.is_some_and(|deadline| deadline > now)
    }
}

/// Per-drain incremental cache of latest delayed-delete protection state for `PasteState::DELETED`
/// rows, avoiding repeated full-table scans of `PasteTaskEntity` during bulk reclamation.
///
/// Lazily initializes on the first deletion that actually overlaps a `DELETED` managed file
/// reference (or a `DELETED` original owner), tracks the highest `taskId` observed so subsequent
/// checks only read newly inserted tasks via `INTEGER PRIMARY KEY (taskId > ?)`, and refreshes
/// in-place `status` transitions (such as `PREPARING -> EXECUTING` or `SUCCESS`) via O(1)
/// primary-key lookups for currently `PREPARING` entries.
#[derive(Debug, Default)]
pub struct DeleteReclaimCache {
    pub(super) initialized: bool,
    max_task_id: i64,
    entries: HashMap<i64, DelayedDeleteState>,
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
            let mut seen = HashSet::new();
            self.entries.clear();
            for row in rows {
                let (task_id, paste_data_id, task_kind, status, extra_info) = row?;
                if !seen.insert(paste_data_id) {
                    continue;
                }
                if task_kind == task_type::DELAYED_DELETE_PASTE_TASK {
                    let execute_after = match PasteTaskExtraInfo::from_json(&extra_info) {
                        Ok(PasteTaskExtraInfo::DelayedDelete(info)) => Some(info.execute_after),
                        _ => None,
                    };
                    let preparing = status == task_status::PREPARING;
                    if preparing || execute_after.is_some() {
                        self.entries.insert(
                            paste_data_id,
                            DelayedDeleteState {
                                task_id,
                                execute_after,
                                preparing,
                            },
                        );
                    }
                }
            }
            self.max_task_id = latest_task_id;
            self.initialized = true;
            return Ok(());
        }

        // Incremental delta using `INTEGER PRIMARY KEY (taskId > ?)` so concurrent Cuts or
        // immediate deletes are reflected immediately without re-scanning `PasteTaskEntity`.
        let sql = format!(
            "SELECT taskId, pasteDataId, taskType, status, extraInfo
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
                row.get::<_, i32>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        for row in rows {
            let (task_id, paste_data_id, task_kind, status, extra_info) = row?;
            if task_id > self.max_task_id {
                self.max_task_id = task_id;
            }
            let Some(paste_data_id) = paste_data_id else {
                continue;
            };
            if task_kind == task_type::DELAYED_DELETE_PASTE_TASK {
                let execute_after = match PasteTaskExtraInfo::from_json(&extra_info) {
                    Ok(PasteTaskExtraInfo::DelayedDelete(info)) => Some(info.execute_after),
                    _ => None,
                };
                let preparing = status == task_status::PREPARING;
                if preparing || execute_after.is_some() {
                    self.entries.insert(
                        paste_data_id,
                        DelayedDeleteState {
                            task_id,
                            execute_after,
                            preparing,
                        },
                    );
                } else {
                    self.entries.remove(&paste_data_id);
                }
            } else {
                self.entries.remove(&paste_data_id);
            }
        }

        // Re-check in-place status updates (`PREPARING -> EXECUTING` / `SUCCESS`) for currently
        // cancellable delayed-delete tasks via O(1) primary-key lookups so claimed Cuts stop
        // blocking reclamation once expired.
        let preparing_entries: Vec<(i64, i64)> = self
            .entries
            .iter()
            .filter_map(|(&paste_id, state)| state.preparing.then_some((paste_id, state.task_id)))
            .collect();
        if !preparing_entries.is_empty() {
            let mut status_stmt =
                conn.prepare("SELECT status FROM PasteTaskEntity WHERE taskId = ?1")?;
            for (paste_id, task_id) in preparing_entries {
                let status: Option<i32> = status_stmt
                    .query_row([task_id], |row| row.get(0))
                    .optional()?;
                if status != Some(task_status::PREPARING)
                    && let Some(entry) = self.entries.get_mut(&paste_id)
                {
                    entry.preparing = false;
                    if entry.execute_after.is_none() {
                        self.entries.remove(&paste_id);
                    }
                }
            }
        }
        Ok(())
    }

    fn is_protected(&self, paste_id: i64, now: i64) -> bool {
        self.entries
            .get(&paste_id)
            .is_some_and(|state| state.is_protected(now))
    }
}

/// Pure filesystem cleanup plan derived from SQLite state for a single `DELETED` paste row.
#[derive(Debug, Default)]
pub(super) struct ManagedFileReclaimPlan {
    pub(super) protected_paths: Vec<PathBuf>,
    pub(super) orphan_reclaims: Vec<OrphanManagedRef>,
}

#[derive(Debug, Clone)]
pub(super) struct OrphanManagedRef {
    pub(super) root: PathBuf,
    pub(super) ref_path: PathBuf,
    pub(super) owner_dir: PathBuf,
}

impl ManagedFileReclaimPlan {
    /// Executes filesystem deletion for `paste_data` and any orphaned managed references with no
    /// SQLite connection held.
    pub(super) fn execute(&self, paste_data: &PasteData, provider: &UserDataPathProvider) {
        clear_paste_data_except(paste_data, provider, &self.protected_paths);
        for orphan in &self.orphan_reclaims {
            delete_path_under_except(&orphan.ref_path, &orphan.root, &self.protected_paths);
            remove_empty_dirs_up_to(orphan.ref_path.parent(), &orphan.owner_dir);
        }
    }
}

impl SqlPasteDao {
    /// Kotlin `getPendingDelayedDeleteDeadlines`: for each paste id in `paste_ids`, inspects its
    /// latest delete task (`DELETE_PASTE_TASK` or `DELAYED_DELETE_PASTE_TASK`, ordered by
    /// `taskId DESC`) and returns `execute_after` when that latest task is a delayed delete.
    pub fn get_pending_delayed_delete_deadlines(
        &self,
        paste_ids: &[i64],
    ) -> Result<HashMap<i64, i64>> {
        let conn = self.database.read_connection()?;
        pending_delayed_delete_deadlines(&conn, paste_ids)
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

    /// Marks deleted, in batches, untagged loaded rows created at or before `clean_time` whose
    /// `pasteType` is in `paste_types`, settling any pending sync receipts and queuing
    /// `DELETE_PASTE_TASK` rows in the same transactions. Returns the marked paste row IDs.
    pub fn mark_delete_by_clean_time_for_types(
        &self,
        clean_time: i64,
        paste_types: &[i32],
    ) -> Result<Vec<i64>> {
        if paste_types.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT id
FROM PasteDataEntity
WHERE createTime <= ?1
  AND pasteState = 1
  AND pasteType IN {}
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
ORDER BY createTime ASC
LIMIT ?{}",
            in_list(2, paste_types.len()),
            2 + paste_types.len()
        );
        let mut query_params: Vec<i64> = Vec::with_capacity(paste_types.len() + 2);
        query_params.push(clean_time);
        query_params.extend(paste_types.iter().copied().map(i64::from));
        query_params.push(MARK_DELETE_BATCH_NUM);

        let mut marked_paste_ids = Vec::new();
        loop {
            let mut conn = self.database.write_connection();
            let tx = immediate(&mut conn)?;
            let ids: Vec<i64> = tx
                .prepare(&sql)?
                .query_map(params_from_iter(&query_params), |row| row.get(0))?
                .collect::<Result<_>>()?;
            if ids.is_empty() {
                return Ok(marked_paste_ids);
            }
            mark_deleted_and_queue_tasks(&tx, &ids, true)?;
            tx.commit()?;
            marked_paste_ids.extend(ids);
        }
    }

    /// Returns the earliest `createTime` among untagged `LOADED` rows whose `pasteType` is in
    /// `paste_types`, or `None` when no matching rows exist. Used by `CleanScheduler` to arm an
    /// exact deadline timer for short-lived text expiration without idle polling.
    pub fn earliest_untagged_loaded_create_time_for_types(
        &self,
        paste_types: &[i32],
    ) -> Result<Option<i64>> {
        if paste_types.is_empty() {
            return Ok(None);
        }
        let sql = format!(
            "SELECT createTime
FROM PasteDataEntity
WHERE pasteState = 1
  AND pasteType IN {}
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
ORDER BY createTime ASC
LIMIT 1",
            in_list(1, paste_types.len())
        );
        let conn = self.database.read_connection()?;
        conn.query_row(&sql, params_from_iter(paste_types), |row| row.get(0))
            .optional()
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
            let mut conn = self.database.write_connection();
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

    /// Kotlin `markDeletePasteData`: the user deleted the row. It is marked deleted, a receive
    /// it was the landing row of is settled (so the remote paste is not pulled again), and its
    /// delete task is queued. Returns the queued task.
    pub fn mark_delete_paste_data(&self, id: i64) -> Result<Vec<i64>> {
        self.mark_delete(id, true)
    }

    /// Atomically marks an active (`LOADING` or `LOADED`) paste as `DELETED` and queues its
    /// delete task inside a single `BEGIN IMMEDIATE` transaction. Returns `false` if the row
    /// does not exist or is already marked `DELETED`.
    pub fn mark_delete_active_paste_data(&self, id: i64) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM PasteDataEntity WHERE id = ?1 AND pasteState != ?2)",
            params![id, paste_state::DELETED],
            |row| row.get(0),
        )?;
        if !active {
            return Ok(false);
        }
        mark_deleted_and_queue_tasks(&tx, &[id], true)?;
        tx.commit()?;
        Ok(true)
    }

    /// Kotlin `markDeleteFailedReceive`: as `mark_delete_paste_data`, but the pending receive
    /// stays, so a failed receive may be retried.
    pub fn mark_delete_failed_receive(&self, id: i64) -> Result<Vec<i64>> {
        self.mark_delete(id, false)
    }

    fn mark_delete(&self, id: i64, settle_receipt: bool) -> Result<Vec<i64>> {
        let mut conn = self.database.write_connection();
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
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let has_active_cut: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM PasteTaskEntity
                WHERE pasteDataId = ?1 AND taskType = ?2 AND status IN (?3, ?4)
            )",
            params![
                id,
                task_type::DELAYED_DELETE_PASTE_TASK,
                task_status::PREPARING,
                task_status::EXECUTING,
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

    /// Kotlin `discardInterruptedReceives`: schedules background reclamation for any rows left
    /// in `PasteState::DELETED` whose delete task did not finish before exit (preserving
    /// unexpired Cut delayed-delete deadlines across restarts), marks interrupted legacy remote
    /// `LOADING` rows deleted and queues file cleanup while leaving their pending receipts
    /// available for retry, and returns the rows whose receive paths were bound by Rust's file
    /// receivers.
    pub fn discard_interrupted_receives(&self) -> Result<Vec<PasteData>> {
        let mut conn = self.database.write_connection();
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

    pub(super) fn plan_managed_file_reclaim(
        &self,
        paste_data: &PasteData,
        reclaim_cache: Option<&mut DeleteReclaimCache>,
    ) -> Result<Option<ManagedFileReclaimPlan>> {
        self.plan_managed_file_reclaim_inner(paste_data, reclaim_cache, |_| {})
    }

    #[cfg(test)]
    pub(super) fn plan_managed_file_reclaim_with_hook(
        &self,
        paste_data: &PasteData,
        reclaim_cache: Option<&mut DeleteReclaimCache>,
        on_after_snapshot: impl FnMut(usize),
    ) -> Result<Option<ManagedFileReclaimPlan>> {
        self.plan_managed_file_reclaim_inner(paste_data, reclaim_cache, on_after_snapshot)
    }

    fn plan_managed_file_reclaim_inner(
        &self,
        paste_data: &PasteData,
        mut reclaim_cache: Option<&mut DeleteReclaimCache>,
        mut on_after_snapshot: impl FnMut(usize),
    ) -> Result<Option<ManagedFileReclaimPlan>> {
        // Resolve filesystem-dependent candidate paths before acquiring the SQLite connection lock.
        let managed_refs = managed_reference_file_paths(paste_data, &self.user_data_path_provider);
        let touches_managed = !managed_refs.is_empty()
            || paste_touches_managed_paths(paste_data, &self.user_data_path_provider);
        if !touches_managed {
            return Ok(Some(ManagedFileReclaimPlan::default()));
        }

        let mut candidate_orphans: Vec<(i64, OrphanManagedRef)> = Vec::new();
        for (root_type, ref_path) in managed_refs {
            let root = self.user_data_path_provider.resolve(root_type);
            let Some((owner_id, owner_dir)) = extract_managed_owner_paste_dir(&ref_path, &root)
            else {
                continue;
            };
            if owner_id == paste_data.id {
                continue;
            }
            candidate_orphans.push((
                owner_id,
                OrphanManagedRef {
                    root,
                    ref_path,
                    owner_dir,
                },
            ));
        }

        // Reuse canonicalized paths for unchanged `(appear_json, collection_json)` rows across
        // retries so re-planning after a concurrent write only canonicalizes newly added/changed
        // rows while keeping all filesystem I/O outside the database connection lock.
        let mut resolved_row_cache: HashMap<(Option<String>, String), Vec<PathBuf>> =
            HashMap::new();

        for attempt in 0..MAX_RECLAIM_PLAN_RETRIES {
            // Hold the database connection lock strictly for SQL reads and in-memory task
            // filtering with zero filesystem syscalls (`canonicalize` / `symlink_metadata`).
            let (snapshot_revision, raw_protected_rows, orphan_reclaims) = {
                // Capture `snapshot_revision` before opening the read transaction: because
                // `WriteConnection::drop` advances `paste_changes` only after the WAL commit
                // frame is visible, the snapshot started below is guaranteed to be at least as
                // new as `snapshot_revision`.
                let snapshot_revision = self.database.paste_change_revision();
                let mut conn = self.database.read_connection()?;
                let tx = conn.read_transaction()?;
                if attempt > 0 {
                    let still_deleted: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM PasteDataEntity WHERE id = ?1 AND pasteState = ?2)",
                        params![paste_data.id, paste_state::DELETED],
                        |row| row.get(0),
                    )?;
                    if !still_deleted {
                        return Ok(None);
                    }
                }
                let raw_protected_rows = collect_protected_reference_rows(
                    &tx,
                    paste_data.id,
                    reclaim_cache.as_deref_mut(),
                )?;

                let mut orphan_reclaims = Vec::new();
                if !candidate_orphans.is_empty() {
                    let mut owner_states: HashMap<i64, Option<i32>> = HashMap::new();
                    let mut deleted_owner_ids = Vec::new();
                    for &(owner_id, _) in &candidate_orphans {
                        if let std::collections::hash_map::Entry::Vacant(entry) =
                            owner_states.entry(owner_id)
                        {
                            let state: Option<i32> = tx
                                .query_row(
                                    "SELECT pasteState FROM PasteDataEntity WHERE id = ?1",
                                    [owner_id],
                                    |row| row.get(0),
                                )
                                .optional()?;
                            if state == Some(paste_state::DELETED) {
                                deleted_owner_ids.push(owner_id);
                            }
                            entry.insert(state);
                        }
                    }

                    let now = now_epoch_millis();
                    let uncached_owner_states = if !deleted_owner_ids.is_empty() {
                        if let Some(cache) = reclaim_cache.as_deref_mut() {
                            cache.refresh(&tx)?;
                            None
                        } else {
                            Some(pending_delayed_delete_states(&tx, &deleted_owner_ids)?)
                        }
                    } else {
                        None
                    };

                    for (owner_id, orphan) in &candidate_orphans {
                        let owner_still_holds_files =
                            match owner_states.get(owner_id).copied().flatten() {
                                Some(state) if state != paste_state::DELETED => true,
                                Some(_) => {
                                    if let Some(cache) = reclaim_cache.as_deref() {
                                        cache.is_protected(*owner_id, now)
                                    } else {
                                        uncached_owner_states
                                            .as_ref()
                                            .and_then(|states| states.get(owner_id))
                                            .is_some_and(|state| state.is_protected(now))
                                    }
                                }
                                None => false,
                            };
                        if !owner_still_holds_files {
                            orphan_reclaims.push(orphan.clone());
                        }
                    }
                }

                (snapshot_revision, raw_protected_rows, orphan_reclaims)
            };

            on_after_snapshot(attempt);

            // Decode candidate JSON and canonicalize paths after releasing the database lock.
            let mut protected_paths = Vec::new();
            for row_key in raw_protected_rows {
                let paths = resolved_row_cache.entry(row_key).or_insert_with_key(
                    |(appear_json, collection_json)| {
                        let mut resolved = Vec::new();
                        collect_managed_reference_paths(
                            appear_json.as_deref(),
                            collection_json,
                            &self.user_data_path_provider,
                            &mut resolved,
                        );
                        resolved
                    },
                );
                protected_paths.extend(paths.iter().cloned());
            }

            // Briefly acquire the write lock only to wait for any in-flight write transaction
            // (which publishes `paste_changes` in `WriteConnection::drop`). Release it before
            // retrying or performing filesystem I/O.
            let revision_unchanged = {
                let _write_guard = self.database.write_connection();
                self.database.paste_change_revision() == snapshot_revision
            };
            if revision_unchanged {
                return Ok(Some(ManagedFileReclaimPlan {
                    protected_paths,
                    orphan_reclaims,
                }));
            }
        }

        Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            Some("paste history changed concurrently during managed file reclaim planning".into()),
        ))
    }

    fn delete_paste_data_inner(
        &self,
        id: i64,
        mut reclaim_cache: Option<&mut DeleteReclaimCache>,
    ) -> Result<()> {
        let Some(paste_data) = self.get_delete_paste_data(id)? else {
            return Ok(());
        };
        let Some(plan) =
            self.plan_managed_file_reclaim(&paste_data, reclaim_cache.as_deref_mut())?
        else {
            return Ok(());
        };
        plan.execute(&paste_data, &self.user_data_path_provider);
        delete_paste_row(
            &mut self.database.write_connection(),
            id,
            paste_data.is_cloud_original_pending(),
        )?;
        if let Some(cache) = reclaim_cache {
            cache.entries.remove(&id);
        }
        Ok(())
    }
}

fn delete_paste_row(conn: &mut Connection, id: i64, is_cloud_original_pending: bool) -> Result<()> {
    let tx = immediate(conn)?;
    let still_deleted: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM PasteDataEntity WHERE id = ?1 AND pasteState = ?2)",
        params![id, paste_state::DELETED],
        |row| row.get(0),
    )?;
    if still_deleted {
        if is_cloud_original_pending {
            // Reclaiming a cut/expired cloud thumbnail preview also drops its pending fallback.
            tx.execute(
                "DELETE FROM CloudPendingFallbackEntity WHERE localPasteId = ?1",
                [id],
            )?;
        } else {
            // User-deleted rows already removed their fallback in `mark_deleted_and_queue_tasks`.
            // If `CleanService` reclaims a startup-interrupted legacy LAN `LOADING` row before
            // cloud recovery runs, detach `localPasteId` so cloud takeover remains intact.
            tx.execute(
                "UPDATE CloudPendingFallbackEntity SET localPasteId = NULL WHERE localPasteId = ?1",
                [id],
            )?;
        }
        tx.execute("DELETE FROM PasteTagEntity WHERE pasteId IN (?1)", [id])?;
        tx.execute("DELETE FROM PasteDataEntity\nWHERE id IN (?1)", [id])?;
    }
    tx.commit()
}

fn mark_deleted_and_queue_tasks(
    conn: &Connection,
    ids: &[i64],
    settle_receipts: bool,
) -> Result<Vec<i64>> {
    if settle_receipts {
        settle_deleted_receipts(conn, ids)?;
        clear_cloud_fallbacks_for_deleted_rows(conn, ids)?;
    }
    mark_deleted_and_queue_delete_tasks(conn, ids)
}

/// Removes `CloudPendingFallbackEntity` entries owned by user-deleted/expired rows so toggling
/// cloud sync off, deleting a thumbnail preview, and re-enabling cloud sync can never resurrect it.
fn clear_cloud_fallbacks_for_deleted_rows(conn: &Connection, ids: &[i64]) -> Result<()> {
    for &id in ids {
        let uuid: Option<String> = conn
            .query_row(
                "SELECT pasteUuid FROM PasteDataEntity WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        conn.execute(
            "DELETE FROM CloudPendingFallbackEntity WHERE localPasteId = ?1",
            [id],
        )?;
        if let Some(uuid) = uuid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !PasteData::is_legacy_synthesized_paste_uuid(s))
        {
            conn.execute(
                "DELETE FROM CloudPendingFallbackEntity WHERE pasteUuid = ?1",
                [uuid],
            )?;
        }
    }
    Ok(())
}

fn pending_delayed_delete_deadlines(
    conn: &Connection,
    paste_ids: &[i64],
) -> Result<HashMap<i64, i64>> {
    Ok(pending_delayed_delete_states(conn, paste_ids)?
        .into_iter()
        .filter_map(|(id, state)| state.execute_after.map(|deadline| (id, deadline)))
        .collect())
}

fn pending_delayed_delete_states(
    conn: &Connection,
    paste_ids: &[i64],
) -> Result<HashMap<i64, DelayedDeleteState>> {
    if paste_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let target_ids: HashSet<i64> = paste_ids.iter().copied().collect();
    let mut states = HashMap::new();
    let mut seen_paste_ids = HashSet::new();

    // `PasteTaskEntity` has no index on `pasteDataId` (matching Kotlin's schema), so a single
    // reverse primary-key scan avoids repeated full-table scans when `paste_ids` is large.
    let sql = format!(
        "SELECT taskId, pasteDataId, taskType, status, extraInfo
FROM PasteTaskEntity
WHERE taskType IN ({}, {})
ORDER BY taskId DESC",
        task_type::DELETE_PASTE_TASK,
        task_type::DELAYED_DELETE_PASTE_TASK,
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<i64>>(1)?,
            row.get::<_, i32>(2)?,
            row.get::<_, i32>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let (task_id, Some(paste_data_id), task_kind, status, extra_info) = row? else {
            continue;
        };
        if !target_ids.contains(&paste_data_id) || !seen_paste_ids.insert(paste_data_id) {
            continue;
        }
        if task_kind == task_type::DELAYED_DELETE_PASTE_TASK {
            let execute_after = match PasteTaskExtraInfo::from_json(&extra_info) {
                Ok(PasteTaskExtraInfo::DelayedDelete(info)) => Some(info.execute_after),
                _ => None,
            };
            let preparing = status == task_status::PREPARING;
            if preparing || execute_after.is_some() {
                states.insert(
                    paste_data_id,
                    DelayedDeleteState {
                        task_id,
                        execute_after,
                        preparing,
                    },
                );
            }
        }
        if seen_paste_ids.len() == target_ids.len() {
            break;
        }
    }
    Ok(states)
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

/// Collects raw `(pasteAppearItem, pasteCollection)` JSON strings for every other row that still
/// holds managed file references: either active (`pasteState != -1`), or `DELETED` whose latest
/// delete task is a still-cancellable (`PREPARING`) or unexpired delayed-delete Cut.
///
/// Performs **zero** JSON decoding or filesystem canonicalization while holding `conn`; callers
/// decode and canonicalize the returned rows after releasing the database lock.
fn collect_protected_reference_rows(
    conn: &Connection,
    excluding_paste_id: i64,
    reclaim_cache: Option<&mut DeleteReclaimCache>,
) -> Result<Vec<(Option<String>, String)>> {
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
    let mut protected_rows = Vec::new();
    let mut deleted_candidates: Vec<(i64, Option<String>, String)> = Vec::new();
    for row in rows {
        let (row_id, state, appear_json, collection_json) = row?;
        if state == paste_state::DELETED {
            deleted_candidates.push((row_id, appear_json, collection_json));
            continue;
        }
        protected_rows.push((appear_json, collection_json));
    }
    if !deleted_candidates.is_empty() {
        let now = now_epoch_millis();
        if let Some(cache) = reclaim_cache {
            cache.refresh(conn)?;
            for (row_id, appear_json, collection_json) in deleted_candidates {
                if cache.is_protected(row_id, now) {
                    protected_rows.push((appear_json, collection_json));
                }
            }
        } else {
            let candidate_ids: Vec<i64> = deleted_candidates.iter().map(|(id, _, _)| *id).collect();
            let states = pending_delayed_delete_states(conn, &candidate_ids)?;
            for (row_id, appear_json, collection_json) in deleted_candidates {
                if states
                    .get(&row_id)
                    .is_some_and(|state| state.is_protected(now))
                {
                    protected_rows.push((appear_json, collection_json));
                }
            }
        }
    }
    Ok(protected_rows)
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
