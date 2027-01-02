//! Delayed cut-paste deletion coordinator (`DELAYED_DELETE_PASTE_TASK`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::task::{PasteTaskExtraInfo, SqlTaskDao, task_status};
use tokio::task::AbortHandle;

type PendingDeleteHandles = HashMap<i64, Vec<(u64, AbortHandle)>>;

/// Manages delayed cut-paste deletions (`DELAYED_DELETE_PASTE_TASK`), including restart recovery,
/// undo cancellation, and clean shutdown aborting.
pub struct DelayedDeleteCoordinator {
    paste_dao: Arc<SqlPasteDao>,
    task_dao: Arc<SqlTaskDao>,
    cloud_bridge: Arc<OnceLock<Arc<dyn crate::sync::cloud::CloudSyncOutboundBridge>>>,
    next_token: std::sync::atomic::AtomicU64,
    pub(super) pending: Arc<StdMutex<PendingDeleteHandles>>,
}

impl DelayedDeleteCoordinator {
    pub fn new(paste_dao: Arc<SqlPasteDao>, task_dao: Arc<SqlTaskDao>) -> Self {
        Self {
            paste_dao,
            task_dao,
            cloud_bridge: Arc::new(OnceLock::new()),
            next_token: std::sync::atomic::AtomicU64::new(1),
            pending: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub fn attach_cloud_bridge(
        &self,
        cloud_bridge: Arc<dyn crate::sync::cloud::CloudSyncOutboundBridge>,
    ) {
        let _ = self.cloud_bridge.set(cloud_bridge);
    }

    /// Resumes any pending delayed-delete tasks left in `PREPARING`/`EXECUTING` across restarts.
    /// Always honors persisted `execute_after` even for `EXECUTING` tasks: Kotlin's
    /// `DelayedDeletePasteTaskExecutor` transitions the task row to `EXECUTING` before
    /// sleeping until `executeAfter`, so an interrupted Kotlin Cut may still be unexpired.
    pub fn resume_pending(&self, runtime: &tokio::runtime::Handle) {
        let Ok(tasks) = self.task_dao.get_preparing_delayed_delete_tasks() else {
            return;
        };
        let now = now_epoch_millis();
        for task in tasks {
            let Some(paste_id) = task.paste_data_id else {
                continue;
            };
            let already_executing = task.status == task_status::EXECUTING;
            let delay_ms = match PasteTaskExtraInfo::from_json(&task.extra_info) {
                Ok(PasteTaskExtraInfo::DelayedDelete(info)) => {
                    (info.execute_after - now).max(0) as u64
                }
                _ => 0,
            };
            self.spawn_task(
                runtime,
                paste_id,
                task.task_id,
                Duration::from_millis(delay_ms),
                already_executing,
            );
        }
    }

    /// Marks `paste_id` as cut with a delayed physical deletion after `delay_ms`.
    pub fn schedule_cut(
        &self,
        paste_id: i64,
        delay_ms: i64,
        runtime: &tokio::runtime::Handle,
    ) -> Result<(), crosspaste_storage::Error> {
        let task_ids = self.paste_dao.cut_paste_data(paste_id, delay_ms)?;
        let delay = Duration::from_millis(delay_ms.max(0) as u64);
        for task_id in task_ids {
            self.spawn_task(runtime, paste_id, task_id, delay, false);
        }
        Ok(())
    }

    /// Cancels a pending cut by aborting its timer and atomically restoring the paste to `LOADED`.
    /// Returns `Ok(false)` when the undo window has already expired and cleanup claimed execution.
    pub fn cancel_cut(&self, paste_id: i64) -> Result<bool, crosspaste_storage::Error> {
        if let Some(handles) = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&paste_id)
        {
            for (_, handle) in handles {
                handle.abort();
            }
        }
        self.task_dao
            .cancel_delayed_delete_and_restore_paste(paste_id)
    }

    /// Aborts all in-flight timer handles on application shutdown (persisted rows remain in SQLite
    /// so the next launch resumes them).
    pub fn abort_all(&self) {
        let pending = std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for handles in pending.into_values() {
            for (_, handle) in handles {
                handle.abort();
            }
        }
    }

    pub(super) fn spawn_task(
        &self,
        runtime: &tokio::runtime::Handle,
        paste_id: i64,
        task_id: i64,
        delay: Duration,
        already_executing: bool,
    ) {
        let token = self
            .next_token
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pending_map = self.pending.clone();
        let paste_dao = self.paste_dao.clone();
        let task_dao = self.task_dao.clone();
        let cloud_bridge = self.cloud_bridge.clone();
        // Hold `self.pending` while spawning + inserting so a zero-delay task cannot complete and
        // run its cleanup before its `(token, AbortHandle)` entry is recorded.
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let handle = runtime.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let _ = tokio::task::spawn_blocking(move || {
                // Atomically claim the PREPARING task (unless resuming an interrupted EXECUTING
                // task from a prior run). If cancel_cut already won the transaction, do nothing.
                let owns_cleanup = already_executing
                    || task_dao
                        .claim_delayed_delete_task(task_id, paste_id)
                        .unwrap_or(false);
                if owns_cleanup {
                    if let Ok(Some(paste)) = paste_dao.get_delete_paste_data(paste_id) {
                        if let Some(bridge) = cloud_bridge.get() {
                            bridge.on_user_delete_paste(&paste);
                        }
                        let _ = paste_dao.delete_paste_data(paste_id);
                    }
                    let _ = task_dao.success_task(task_id, None);
                }
            })
            .await;
            let mut map = pending_map
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entries) = map.get_mut(&paste_id) {
                entries.retain(|(entry_token, _)| *entry_token != token);
                if entries.is_empty() {
                    map.remove(&paste_id);
                }
            }
        });
        pending
            .entry(paste_id)
            .or_default()
            .push((token, handle.abort_handle()));
    }
}
