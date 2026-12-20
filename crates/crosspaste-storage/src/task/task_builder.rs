//! Port of Kotlin `DesktopTaskBuilder` (with the `TaskBuilder` interface): queues task rows
//! inside the caller's transaction and collects their ids. Kotlin's `TaskSubmitter.submit` then
//! hands the ids to the `TaskExecutor`; until the executor is ported, the DAO methods that queue
//! tasks return the ids instead (see "Paste deletes return their task ids" in
//! `docs/rewrite/divergences/data-and-storage.md`).
//!
//! Only the delete tasks so far; the sync, pull, icon, and rendering tasks come with sync and
//! need the app config.

use crosspaste_core::time::now_epoch_millis;
use rusqlite::{Connection, Result};

use super::task_dao::create_task_in;
use super::{BaseExtraInfo, DelayedDeleteExtraInfo, PasteTaskExtraInfo, task_type};

pub(crate) struct TaskBuilder<'a> {
    conn: &'a Connection,
    task_ids: Vec<i64>,
}

impl<'a> TaskBuilder<'a> {
    pub(crate) fn new(conn: &'a Connection) -> Self {
        Self {
            conn,
            task_ids: Vec::new(),
        }
    }

    /// A delete that runs once `delay_millis` has passed (a cut paste stays restorable until
    /// then).
    pub fn add_delayed_delete_paste_task(&mut self, id: i64, delay_millis: i64) -> Result<()> {
        let extra_info = PasteTaskExtraInfo::DelayedDelete(DelayedDeleteExtraInfo::new(
            now_epoch_millis() + delay_millis,
        ));
        self.add(id, task_type::DELAYED_DELETE_PASTE_TASK, &extra_info)
    }

    pub fn add_delete_paste_tasks(&mut self, ids: &[i64]) -> Result<()> {
        let extra_info = PasteTaskExtraInfo::Base(BaseExtraInfo::default());
        for &id in ids {
            self.add(id, task_type::DELETE_PASTE_TASK, &extra_info)?;
        }
        Ok(())
    }

    fn add(&mut self, id: i64, task_type: i32, extra_info: &PasteTaskExtraInfo) -> Result<()> {
        self.task_ids
            .push(create_task_in(self.conn, Some(id), task_type, extra_info)?);
        Ok(())
    }

    /// Kotlin `getTasks`.
    pub fn into_tasks(self) -> Vec<i64> {
        self.task_ids
    }
}
