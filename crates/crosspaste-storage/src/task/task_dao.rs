//! Port of Kotlin `SqlTaskDao` (`PasteTaskDatabase.sq`). Kotlin's `createTaskBlock` and the
//! suspending `createTask` are one blocking `create_task` here.

use std::sync::Arc;

use crosspaste_core::time::now_epoch_millis;
use rusqlite::{Connection, OptionalExtension, Result, params};

use super::{PasteTask, PasteTaskExtraInfo, task_status};
use crate::Database;
use crate::database::immediate;

pub struct SqlTaskDao {
    database: Arc<Database>,
}

impl SqlTaskDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    /// Inserts a `PREPARING` task and returns its id. Kotlin's default `extraInfo` is
    /// `BaseExtraInfo()`.
    pub fn create_task(
        &self,
        paste_data_id: Option<i64>,
        task_type: i32,
        extra_info: &PasteTaskExtraInfo,
    ) -> Result<i64> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let id = create_task_in(&tx, paste_data_id, task_type, extra_info)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn executing_task(&self, task_id: i64) -> Result<()> {
        self.database.write_connection().execute(
            "UPDATE PasteTaskEntity SET status = ?, modifyTime = ?\nWHERE taskId = ?",
            params![task_status::EXECUTING, now_epoch_millis(), task_id],
        )?;
        Ok(())
    }

    /// Marks the task `SUCCESS`, replacing its extra info when `new_extra_info` is given.
    pub fn success_task(&self, task_id: i64, new_extra_info: Option<&str>) -> Result<()> {
        self.finish_task(task_id, task_status::SUCCESS, new_extra_info)
    }

    /// Marks the task `FAILURE`, or back to `PREPARING` when it is to be retried, replacing its
    /// extra info when `new_extra_info` is given.
    pub fn failure_task(
        &self,
        task_id: i64,
        need_retry: bool,
        new_extra_info: Option<&str>,
    ) -> Result<()> {
        let status = if need_retry {
            task_status::PREPARING
        } else {
            task_status::FAILURE
        };
        self.finish_task(task_id, status, new_extra_info)
    }

    fn finish_task(&self, task_id: i64, status: i32, new_extra_info: Option<&str>) -> Result<()> {
        let conn = self.database.write_connection();
        match new_extra_info {
            Some(extra_info) => conn.execute(
                "UPDATE PasteTaskEntity SET\n  status = ?,\n  modifyTime = ?,\n  extraInfo = ?\nWHERE taskId = ?",
                params![status, now_epoch_millis(), extra_info, task_id],
            ),
            None => conn.execute(
                "UPDATE PasteTaskEntity SET\n  status = ?,\n  modifyTime = ?\nWHERE taskId = ?",
                params![status, now_epoch_millis(), task_id],
            ),
        }?;
        Ok(())
    }

    pub fn get_task(&self, task_id: i64) -> Result<Option<PasteTask>> {
        self.database
            .read_connection()?
            .query_row(
                "SELECT * FROM PasteTaskEntity WHERE taskId = ?",
                [task_id],
                |row| {
                    Ok(PasteTask {
                        task_id: row.get(0)?,
                        paste_data_id: row.get(1)?,
                        task_type: row.get(2)?,
                        status: row.get(3)?,
                        create_time: row.get(4)?,
                        modify_time: row.get(5)?,
                        extra_info: row.get(6)?,
                    })
                },
            )
            .optional()
    }

    /// Kotlin `cleanSuccessTask`: deletes the `SUCCESS` tasks last modified at or before `time`.
    pub fn clean_success_task(&self, time: i64) -> Result<()> {
        self.database.write_connection().execute(
            "DELETE FROM PasteTaskEntity\nWHERE status = 2 AND\nmodifyTime <= ?",
            [time],
        )?;
        Ok(())
    }

    /// Kotlin `cleanFailureTask`: deletes the `FAILURE` tasks last modified at or before `time`.
    pub fn clean_failure_task(&self, time: i64) -> Result<()> {
        self.database.write_connection().execute(
            "DELETE FROM PasteTaskEntity\nWHERE status = 3 AND\nmodifyTime <= ?",
            [time],
        )?;
        Ok(())
    }

    /// Returns `PREPARING` or interrupted `EXECUTING` `DELETE_PASTE_TASK` rows in FIFO order so
    /// the background cleanup worker can reclaim deleted paste files and rows.
    pub fn get_pending_delete_paste_tasks(&self, limit: i64) -> Result<Vec<PasteTask>> {
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT taskId, pasteDataId, taskType, status, createTime, modifyTime, extraInfo
FROM PasteTaskEntity
WHERE taskType = ?1 AND status IN (?2, ?3)
ORDER BY taskId ASC
LIMIT ?4",
        )?;
        let rows = stmt.query_map(
            params![
                super::task_type::DELETE_PASTE_TASK,
                task_status::PREPARING,
                task_status::EXECUTING,
                limit,
            ],
            |row| {
                Ok(PasteTask {
                    task_id: row.get(0)?,
                    paste_data_id: row.get(1)?,
                    task_type: row.get(2)?,
                    status: row.get(3)?,
                    create_time: row.get(4)?,
                    modify_time: row.get(5)?,
                    extra_info: row.get(6)?,
                })
            },
        )?;
        rows.collect()
    }

    /// Returns all `PREPARING` or interrupted `EXECUTING` `DELAYED_DELETE_PASTE_TASK` rows so
    /// pending cuts can be resumed after an app restart.
    pub fn get_preparing_delayed_delete_tasks(&self) -> Result<Vec<PasteTask>> {
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT taskId, pasteDataId, taskType, status, createTime, modifyTime, extraInfo
FROM PasteTaskEntity
WHERE taskType = ?1 AND status IN (?2, ?3)
ORDER BY taskId ASC",
        )?;
        let rows = stmt.query_map(
            params![
                super::task_type::DELAYED_DELETE_PASTE_TASK,
                task_status::PREPARING,
                task_status::EXECUTING,
            ],
            |row| {
                Ok(PasteTask {
                    task_id: row.get(0)?,
                    paste_data_id: row.get(1)?,
                    task_type: row.get(2)?,
                    status: row.get(3)?,
                    create_time: row.get(4)?,
                    modify_time: row.get(5)?,
                    extra_info: row.get(6)?,
                })
            },
        )?;
        rows.collect()
    }

    /// Atomically claims a `PREPARING` delayed-delete task for execution (`PREPARING -> EXECUTING`)
    /// inside a write transaction, verifying the paste is still in `DELETED` state. Returns `true`
    /// only if this caller now exclusively owns physical cleanup; returns `false` if `cancel_cut`
    /// already cancelled the task or restored the paste.
    pub fn claim_delayed_delete_task(&self, task_id: i64, paste_id: i64) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let paste_is_deleted: bool = tx
            .query_row(
                "SELECT pasteState = ?1 FROM PasteDataEntity WHERE id = ?2",
                params![crosspaste_core::paste::paste_state::DELETED, paste_id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(false);
        if !paste_is_deleted {
            tx.execute(
                "UPDATE PasteTaskEntity SET status = ?1, modifyTime = ?2 WHERE taskId = ?3 AND status = ?4",
                params![
                    task_status::SUCCESS,
                    now_epoch_millis(),
                    task_id,
                    task_status::PREPARING,
                ],
            )?;
            tx.commit()?;
            return Ok(false);
        }
        let claimed = tx.execute(
            "UPDATE PasteTaskEntity
SET status = ?1, modifyTime = ?2
WHERE taskId = ?3 AND pasteDataId = ?4 AND taskType = ?5 AND status = ?6",
            params![
                task_status::EXECUTING,
                now_epoch_millis(),
                task_id,
                paste_id,
                super::task_type::DELAYED_DELETE_PASTE_TASK,
                task_status::PREPARING,
            ],
        )?;
        tx.commit()?;
        Ok(claimed == 1)
    }

    /// Atomically cancels any `PREPARING` delayed-delete task for `paste_id` and restores the
    /// paste from `DELETED` back to `LOADED` inside a single write transaction.
    ///
    /// Returns `true` if cancellation won the race (so cleanup will not delete files), or `false`
    /// if cleanup has already claimed `EXECUTING` or completed.
    pub fn cancel_delayed_delete_and_restore_paste(&self, paste_id: i64) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let has_executing: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM PasteTaskEntity
                WHERE pasteDataId = ?1 AND taskType = ?2 AND status = ?3
            )",
            params![
                paste_id,
                super::task_type::DELAYED_DELETE_PASTE_TASK,
                task_status::EXECUTING,
            ],
            |row| row.get(0),
        )?;
        if has_executing {
            tx.commit()?;
            return Ok(false);
        }
        let cancelled = tx.execute(
            "UPDATE PasteTaskEntity
SET status = ?1, modifyTime = ?2
WHERE pasteDataId = ?3 AND taskType = ?4 AND status = ?5",
            params![
                task_status::SUCCESS,
                now_epoch_millis(),
                paste_id,
                super::task_type::DELAYED_DELETE_PASTE_TASK,
                task_status::PREPARING,
            ],
        )?;
        if cancelled == 0 {
            tx.commit()?;
            return Ok(false);
        }
        let restored = tx.execute(
            "UPDATE PasteDataEntity SET pasteState = ?1 WHERE id = ?2 AND pasteState = ?3",
            params![
                crosspaste_core::paste::paste_state::LOADED,
                paste_id,
                crosspaste_core::paste::paste_state::DELETED,
            ],
        )?;
        tx.commit()?;
        Ok(restored > 0)
    }
}

/// Inserts a `PREPARING` task on `conn`, which may be inside a caller's transaction (Kotlin's
/// `createTaskBlock` joins the enclosing SQLDelight transaction the same way).
pub(crate) fn create_task_in(
    conn: &Connection,
    paste_data_id: Option<i64>,
    task_type: i32,
    extra_info: &PasteTaskExtraInfo,
) -> Result<i64> {
    let now = now_epoch_millis();
    conn.execute(
        "INSERT INTO PasteTaskEntity (pasteDataId, taskType, status, createTime, modifyTime, extraInfo)\nVALUES (?, ?, ?, ?, ?, ?)",
        params![
            paste_data_id,
            task_type,
            task_status::PREPARING,
            now,
            now,
            extra_info.to_json(),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Ports of Kotlin `TaskDaoTest`.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::task::{BaseExtraInfo, SyncExtraInfo, task_type};

    fn dao() -> SqlTaskDao {
        SqlTaskDao::new(Arc::new(Database::open_in_memory().unwrap()))
    }

    fn base() -> PasteTaskExtraInfo {
        PasteTaskExtraInfo::Base(BaseExtraInfo::default())
    }

    fn create(dao: &SqlTaskDao, paste_data_id: Option<i64>, task_type: i32) -> i64 {
        dao.create_task(paste_data_id, task_type, &base()).unwrap()
    }

    fn status(dao: &SqlTaskDao, task_id: i64) -> i32 {
        dao.get_task(task_id).unwrap().unwrap().status
    }

    #[test]
    fn create_task_returns_unique_positive_ids() {
        let dao = dao();
        let id1 = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        let id2 = create(&dao, Some(2), task_type::SYNC_PASTE_TASK);
        let id3 = create(&dao, Some(3), task_type::DELETE_PASTE_TASK);
        assert!(id1 > 0);
        assert!(id1 != id2 && id2 != id3);
    }

    #[test]
    fn create_task_with_no_paste_data_id() {
        let dao = dao();
        let id = create(&dao, None, task_type::CLEAN_TASK_TASK);
        assert_eq!(dao.get_task(id).unwrap().unwrap().paste_data_id, None);
    }

    #[test]
    fn create_task_stores_the_type_preparing_and_the_extra_info() {
        let dao = dao();
        let extra_info = PasteTaskExtraInfo::Sync(SyncExtraInfo {
            app_instance_id: "test-app-1".into(),
            target_app_instance_ids: None,
            seen_app_instance_ids: Vec::new(),
            execution_histories: Vec::new(),
            sync_fails: Vec::new(),
        });
        let id = dao
            .create_task(Some(42), task_type::PULL_ICON_TASK, &extra_info)
            .unwrap();

        let task = dao.get_task(id).unwrap().unwrap();
        assert_eq!(task.task_id, id);
        assert_eq!(task.paste_data_id, Some(42));
        assert_eq!(task.task_type, task_type::PULL_ICON_TASK);
        assert_eq!(task.status, task_status::PREPARING);
        assert!(task.create_time > 0);
        assert_eq!(task.modify_time, task.create_time);
        assert_eq!(task.extra_info, extra_info.to_json());
        assert!(task.extra_info.contains("test-app-1"));
    }

    #[test]
    fn get_task_returns_none_for_a_missing_id() {
        assert_eq!(dao().get_task(99_999).unwrap(), None);
    }

    #[test]
    fn executing_task_sets_executing_and_keeps_modify_time_monotonic() {
        let dao = dao();
        let id = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        let before = dao.get_task(id).unwrap().unwrap();
        dao.executing_task(id).unwrap();
        let after = dao.get_task(id).unwrap().unwrap();
        assert_eq!(after.status, task_status::EXECUTING);
        assert!(after.modify_time >= before.modify_time);
    }

    #[test]
    fn success_task_sets_success_and_optionally_replaces_the_extra_info() {
        let dao = dao();
        let kept = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        dao.executing_task(kept).unwrap();
        dao.success_task(kept, None).unwrap();
        let task = dao.get_task(kept).unwrap().unwrap();
        assert_eq!(task.status, task_status::SUCCESS);
        assert_eq!(task.extra_info, base().to_json());

        let replaced = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        let new_extra_info = r#"{"type":"base","executionHistories":[]}"#;
        dao.success_task(replaced, Some(new_extra_info)).unwrap();
        let task = dao.get_task(replaced).unwrap().unwrap();
        assert_eq!(task.status, task_status::SUCCESS);
        assert_eq!(task.extra_info, new_extra_info);
    }

    #[test]
    fn failure_task_retries_as_preparing_or_fails() {
        let dao = dao();
        let id = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        dao.executing_task(id).unwrap();
        dao.failure_task(id, true, None).unwrap();
        assert_eq!(status(&dao, id), task_status::PREPARING);

        dao.executing_task(id).unwrap();
        let new_extra_info =
            r#"{"type":"sync","appInstanceId":"x","executionHistories":[],"syncFails":["a"]}"#;
        dao.failure_task(id, false, Some(new_extra_info)).unwrap();
        let task = dao.get_task(id).unwrap().unwrap();
        assert_eq!(task.status, task_status::FAILURE);
        assert_eq!(task.extra_info, new_extra_info);
    }

    #[test]
    fn full_lifecycle_preparing_executing_success() {
        let dao = dao();
        let id = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        assert_eq!(status(&dao, id), task_status::PREPARING);
        dao.executing_task(id).unwrap();
        assert_eq!(status(&dao, id), task_status::EXECUTING);
        dao.success_task(id, None).unwrap();
        assert_eq!(status(&dao, id), task_status::SUCCESS);
    }

    #[test]
    fn clean_success_task_removes_only_old_success_tasks() {
        let dao = dao();
        let success = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        dao.success_task(success, None).unwrap();
        let failure = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        dao.failure_task(failure, false, None).unwrap();

        dao.clean_success_task(1).unwrap();
        assert!(dao.get_task(success).unwrap().is_some());

        dao.clean_success_task(now_epoch_millis() + 10_000).unwrap();
        assert!(dao.get_task(success).unwrap().is_none());
        assert!(dao.get_task(failure).unwrap().is_some());
    }

    #[test]
    fn clean_failure_task_removes_only_old_failure_tasks() {
        let dao = dao();
        let success = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        dao.success_task(success, None).unwrap();
        let failure = create(&dao, Some(1), task_type::SYNC_PASTE_TASK);
        dao.failure_task(failure, false, None).unwrap();

        dao.clean_failure_task(1).unwrap();
        assert!(dao.get_task(failure).unwrap().is_some());

        dao.clean_failure_task(now_epoch_millis() + 10_000).unwrap();
        assert!(dao.get_task(failure).unwrap().is_none());
        assert!(dao.get_task(success).unwrap().is_some());
    }
}
