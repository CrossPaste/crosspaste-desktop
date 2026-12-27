//! Automatic clipboard history cleanup and physical deletion worker.
//!
//! Ports Kotlin `CleanTime`, `CleanScheduler`, `CleanPasteTaskExecutor`, `CleanTaskTaskExecutor`,
//! and physical reclamation of queued `DELETE_PASTE_TASK` rows.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use crosspaste_core::paste::PasteType;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::{DeleteReclaimCache, SqlPasteDao};
use crosspaste_storage::task::{PasteTaskExtraInfo, SqlTaskDao, task_status, task_type};
use tokio::sync::{Mutex, Notify, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use tracing::{error, info, warn};

use crate::config::ConfigManager;

const CLEAN_INTERVAL: Duration = Duration::from_secs(5 * 60);
const ERROR_RETRY_INTERVAL: Duration = Duration::from_secs(60);
const MILLIS_PER_DAY: i64 = 24 * 60 * 60 * 1000;
const TWELVE_HOURS_MILLIS: i64 = 12 * 60 * 60 * 1000;
const THREE_DAYS_MILLIS: i64 = 3 * MILLIS_PER_DAY;
const DELETE_DRAIN_BATCH: i64 = 100;

/// Kotlin `CleanTime`: selectable retention periods for expiration-based cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanTimeOption {
    pub index: i32,
    pub days: i32,
    pub quantity: i32,
    pub unit_key: &'static str,
}

/// Ordered 1:1 with Kotlin `CleanTime.entries` so stored config indexes remain compatible.
pub const CLEAN_TIME_OPTIONS: [CleanTimeOption; 16] = [
    CleanTimeOption {
        index: 0,
        days: 1,
        quantity: 1,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 1,
        days: 2,
        quantity: 2,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 2,
        days: 3,
        quantity: 3,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 3,
        days: 4,
        quantity: 4,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 4,
        days: 5,
        quantity: 5,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 5,
        days: 6,
        quantity: 6,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 6,
        days: 7,
        quantity: 1,
        unit_key: "week",
    },
    CleanTimeOption {
        index: 7,
        days: 14,
        quantity: 2,
        unit_key: "week",
    },
    CleanTimeOption {
        index: 8,
        days: 21,
        quantity: 3,
        unit_key: "week",
    },
    CleanTimeOption {
        index: 9,
        days: 30,
        quantity: 1,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 10,
        days: 60,
        quantity: 2,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 11,
        days: 90,
        quantity: 3,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 12,
        days: 120,
        quantity: 4,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 13,
        days: 150,
        quantity: 5,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 14,
        days: 182,
        quantity: 6,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 15,
        days: 365,
        quantity: 1,
        unit_key: "year",
    },
];

/// Resolves a stored `CleanTime` ordinal index, clamping out-of-range values defensively.
pub fn clean_time_by_index(index: i32) -> CleanTimeOption {
    let clamped = index.clamp(0, (CLEAN_TIME_OPTIONS.len() - 1) as i32) as usize;
    CLEAN_TIME_OPTIONS[clamped]
}

/// Runs one expiration + threshold cleanup pass (Kotlin `CleanPasteTaskExecutor.doExecuteTask`).
pub fn run_paste_cleanup(
    paste_dao: &SqlPasteDao,
    config_manager: &ConfigManager,
    now_ms: i64,
) -> Result<usize, crosspaste_storage::Error> {
    let config = config_manager.current();
    let mut queued = 0usize;

    if config.storage.expiration_cleanup.enabled {
        let image_days = i64::from(
            clean_time_by_index(config.storage.expiration_cleanup.image_clean_time_index).days,
        );
        let image_cutoff = now_ms.saturating_sub(image_days.saturating_mul(MILLIS_PER_DAY));
        queued += paste_dao
            .mark_delete_by_clean_time(image_cutoff, Some(PasteType::IMAGE.code))?
            .len();

        let file_days = i64::from(
            clean_time_by_index(config.storage.expiration_cleanup.file_clean_time_index).days,
        );
        let file_cutoff = now_ms.saturating_sub(file_days.saturating_mul(MILLIS_PER_DAY));
        queued += paste_dao
            .mark_delete_by_clean_time(file_cutoff, Some(PasteType::FILE.code))?
            .len();
    }

    if config.storage.threshold_cleanup.enabled {
        let all_size = paste_dao.get_size(true)?;
        let tagged_size = paste_dao.get_size(false)?;
        let untagged_size = (all_size - tagged_size).max(0);
        let max_bytes = config
            .storage
            .threshold_cleanup
            .max_storage_mib
            .max(0)
            .saturating_mul(1024 * 1024);
        if untagged_size > max_bytes {
            let pct = i64::from(
                config
                    .storage
                    .threshold_cleanup
                    .cleanup_percentage
                    .clamp(1, 100),
            );
            let clean_size = untagged_size.saturating_mul(pct) / 100;
            if clean_size > 0
                && let Some(boundary) =
                    paste_dao.find_clean_boundary_by_cumulative_size(clean_size)?
            {
                queued += paste_dao.mark_delete_up_to_boundary(boundary)?.len();
            }
        }
    }

    Ok(queued)
}

/// Runs one stale-task pruning pass (Kotlin `CleanTaskTaskExecutor.doExecuteTask`).
pub fn run_task_cleanup(
    task_dao: &SqlTaskDao,
    now_ms: i64,
) -> Result<(), crosspaste_storage::Error> {
    task_dao.clean_success_task(now_ms.saturating_sub(TWELVE_HOURS_MILLIS))?;
    task_dao.clean_failure_task(now_ms.saturating_sub(THREE_DAYS_MILLIS))?;
    Ok(())
}

/// Physically reclaims queued `DELETE_PASTE_TASK` rows: removes managed files via
/// `clear_paste_data`, deletes the SQLite row and its tag links, and marks each task `SUCCESS`.
pub fn drain_delete_paste_tasks(
    paste_dao: &SqlPasteDao,
    task_dao: &SqlTaskDao,
) -> Result<usize, crosspaste_storage::Error> {
    let mut reclaimed = 0usize;
    let mut reclaim_cache = DeleteReclaimCache::new();
    loop {
        let tasks = task_dao.get_pending_delete_paste_tasks(DELETE_DRAIN_BATCH)?;
        if tasks.is_empty() {
            break;
        }
        for task in tasks {
            let _ = task_dao.executing_task(task.task_id);
            if let Some(paste_id) = task.paste_data_id {
                match paste_dao.get_delete_paste_data(paste_id) {
                    Ok(Some(_)) => {
                        if let Err(err) =
                            paste_dao.delete_paste_data_with_cache(paste_id, &mut reclaim_cache)
                        {
                            warn!(task_id = task.task_id, paste_id, %err, "Failed to delete paste row during cleanup");
                            let _ = task_dao.failure_task(task.task_id, false, None);
                            continue;
                        }
                        reclaimed += 1;
                    }
                    Ok(None) => {
                        // Already deleted or restored before reclamation ran.
                    }
                    Err(err) => {
                        warn!(task_id = task.task_id, paste_id, %err, "Failed to load deleted paste for cleanup");
                        let _ = task_dao.failure_task(task.task_id, false, None);
                        continue;
                    }
                }
            }
            let _ = task_dao.success_task(task.task_id, None);
        }
    }
    Ok(reclaimed)
}

/// Background scheduler that runs expiration/threshold cleanup every 5 minutes, prunes old tasks,
/// and drains queued `DELETE_PASTE_TASK` rows whenever signalled or on each tick.
pub struct CleanScheduler {
    paste_dao: Arc<SqlPasteDao>,
    task_dao: Arc<SqlTaskDao>,
    config_manager: Arc<ConfigManager>,
    clean_lock: Arc<Mutex<()>>,
    drain_notify: Arc<Notify>,
    stop_tx: Option<oneshot::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl CleanScheduler {
    pub fn new(
        paste_dao: Arc<SqlPasteDao>,
        task_dao: Arc<SqlTaskDao>,
        config_manager: Arc<ConfigManager>,
    ) -> Self {
        Self {
            paste_dao,
            task_dao,
            config_manager,
            clean_lock: Arc::new(Mutex::new(())),
            drain_notify: Arc::new(Notify::new()),
            stop_tx: None,
            handle: None,
        }
    }

    /// Wakes the background worker to drain pending `DELETE_PASTE_TASK` rows promptly.
    pub fn trigger_delete_drain(&self) {
        self.drain_notify.notify_one();
    }

    /// Returns a shareable handle to wake the background delete drainer.
    pub fn drain_notifier(&self) -> Arc<Notify> {
        self.drain_notify.clone()
    }

    pub fn start(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let paste_dao = self.paste_dao.clone();
        let task_dao = self.task_dao.clone();
        let config_manager = self.config_manager.clone();
        let clean_lock = self.clean_lock.clone();
        let drain_notify = self.drain_notify.clone();

        let handle = tokio::spawn(async move {
            info!("CleanScheduler started");
            let mut next_tick = tokio::time::Instant::now();
            loop {
                tokio::select! {
                    _ = &mut stop_rx => {
                        break;
                    }
                    _ = drain_notify.notified() => {
                        let _guard = clean_lock.lock().await;
                        let pdao = paste_dao.clone();
                        let tdao = task_dao.clone();
                        match tokio::task::spawn_blocking(move || drain_delete_paste_tasks(&pdao, &tdao)).await {
                            Ok(Ok(count)) if count > 0 => {
                                info!(reclaimed = count, "Reclaimed deleted paste items");
                            }
                            Ok(Err(err)) => {
                                error!(%err, "Error draining delete paste tasks");
                            }
                            Err(err) => {
                                error!(%err, "Delete paste drain task panicked");
                            }
                            _ => {}
                        }
                    }
                    _ = tokio::time::sleep_until(next_tick) => {
                        let _guard = clean_lock.lock().await;
                        let pdao = paste_dao.clone();
                        let tdao = task_dao.clone();
                        let cm = config_manager.clone();
                        let tick_result = tokio::task::spawn_blocking(move || {
                            let now = now_epoch_millis();
                            let cfg = cm.current();
                            let empty_extra = PasteTaskExtraInfo::Base(Default::default());
                            if cfg.storage.expiration_cleanup.enabled
                                || cfg.storage.threshold_cleanup.enabled
                            {
                                let clean_task_id = tdao.create_task(
                                    None,
                                    task_type::CLEAN_PASTE_TASK,
                                    &empty_extra,
                                )?;
                                let _ = tdao.executing_task(clean_task_id);
                                match run_paste_cleanup(&pdao, &cm, now) {
                                    Ok(queued) => {
                                        let _ = tdao.success_task(clean_task_id, None);
                                        if queued > 0 {
                                            info!(queued, "Automatic paste cleanup queued deletions");
                                        }
                                    }
                                    Err(err) => {
                                        let _ = tdao.failure_task(clean_task_id, false, None);
                                        return Err(err);
                                    }
                                }
                            }
                            let reclaimed = drain_delete_paste_tasks(&pdao, &tdao)?;
                            if reclaimed > 0 {
                                info!(reclaimed, "Automatic cleanup reclaimed deleted paste items");
                            }
                            let task_clean_id = tdao.create_task(
                                None,
                                task_type::CLEAN_TASK_TASK,
                                &empty_extra,
                            )?;
                            let _ = tdao.executing_task(task_clean_id);
                            match run_task_cleanup(&tdao, now) {
                                Ok(()) => {
                                    let _ = tdao.success_task(task_clean_id, None);
                                }
                                Err(err) => {
                                    let _ = tdao.failure_task(task_clean_id, false, None);
                                    return Err(err);
                                }
                            }
                            pdao.shrink_memory();
                            Ok::<(), crosspaste_storage::Error>(())
                        }).await;

                        next_tick = match tick_result {
                            Ok(Ok(())) => tokio::time::Instant::now() + CLEAN_INTERVAL,
                            Ok(Err(err)) => {
                                error!(%err, "Unexpected error in clean scheduler cycle");
                                tokio::time::Instant::now() + ERROR_RETRY_INTERVAL
                            }
                            Err(err) => {
                                error!(%err, "Clean scheduler worker panicked");
                                tokio::time::Instant::now() + ERROR_RETRY_INTERVAL
                            }
                        };
                    }
                }
            }
            info!("CleanScheduler stopped");
        });

        self.stop_tx = Some(stop_tx);
        self.handle = Some(handle);
    }

    pub async fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.await;
        }
    }

    /// Marks every untagged paste as deleted, immediately drains queued physical deletions,
    /// and notifies the background worker. Returns the number of items queued.
    pub fn clear_untagged_pastes(&self) -> Result<u64, crosspaste_storage::Error> {
        let queued = self.paste_dao.mark_all_delete_except_tagged()?;
        let _ = drain_delete_paste_tasks(&self.paste_dao, &self.task_dao);
        self.drain_notify.notify_one();
        Ok(queued.len() as u64)
    }
}

type PendingDeleteHandles = HashMap<i64, Vec<(u64, AbortHandle)>>;

/// Manages delayed cut-paste deletions (`DELAYED_DELETE_PASTE_TASK`), including restart recovery,
/// undo cancellation, and clean shutdown aborting.
pub struct DelayedDeleteCoordinator {
    paste_dao: Arc<SqlPasteDao>,
    task_dao: Arc<SqlTaskDao>,
    cloud_bridge: Arc<std::sync::OnceLock<Arc<dyn crate::sync::cloud::CloudSyncOutboundBridge>>>,
    next_token: std::sync::atomic::AtomicU64,
    pending: Arc<StdMutex<PendingDeleteHandles>>,
}

impl DelayedDeleteCoordinator {
    pub fn new(paste_dao: Arc<SqlPasteDao>, task_dao: Arc<SqlTaskDao>) -> Self {
        Self {
            paste_dao,
            task_dao,
            cloud_bridge: Arc::new(std::sync::OnceLock::new()),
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

    fn spawn_task(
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use crate::app_info_factory::create_app_info;
    use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, paste_state};
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
    use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
    use crosspaste_storage::task::{SqlTaskDao, task_status, task_type};
    use indexmap::IndexMap;

    use crate::config::{AppConfig, ConfigManager};

    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        provider: Arc<UserDataPathProvider>,
        paste_dao: Arc<SqlPasteDao>,
        tag_dao: Arc<SqlPasteTagDao>,
        task_dao: Arc<SqlTaskDao>,
        config_manager: Arc<ConfigManager>,
    }

    impl Fixture {
        fn new(config: AppConfig) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db = Arc::new(Database::open_in_memory().unwrap());
            let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
            let paste_dao = Arc::new(SqlPasteDao::new(
                create_app_info("local".into()),
                db.clone(),
                provider.clone(),
            ));
            let tag_dao = Arc::new(SqlPasteTagDao::new(db.clone()));
            let task_dao = Arc::new(SqlTaskDao::new(db));
            let config_manager = Arc::new(ConfigManager::for_user_dir(dir.path(), config));
            Self {
                _dir: dir,
                provider,
                paste_dao,
                tag_dao,
                task_dao,
                config_manager,
            }
        }

        fn insert_item(&self, paste_type: PasteType, size: i64, create_time: i64) -> i64 {
            let item = match paste_type {
                PasteType::IMAGE => {
                    let mut f = create::files(
                        Vec::new(),
                        None,
                        vec!["local/2026-01-01/1/img.png".into()],
                        IndexMap::new(),
                        None,
                    );
                    f.size = size;
                    PasteItem::Images(f)
                }
                PasteType::FILE => {
                    let mut f = create::files(
                        Vec::new(),
                        None,
                        vec!["local/2026-01-01/1/doc.bin".into()],
                        IndexMap::new(),
                        None,
                    );
                    f.size = size;
                    PasteItem::Files(f)
                }
                _ => {
                    let mut t = create::text(Vec::new(), "hello".into(), None);
                    t.size = size;
                    PasteItem::Text(t)
                }
            };
            let paste = PasteData {
                app_instance_id: "local".into(),
                paste_type: paste_type.code,
                paste_appear_item: Some(item),
                size,
                hash: format!("h-{create_time}-{size}"),
                create_time,
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            };
            self.paste_dao
                .create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap()
        }
    }

    #[test]
    fn clean_time_entries_match_kotlin() {
        assert_eq!(CLEAN_TIME_OPTIONS.len(), 16);
        assert_eq!(clean_time_by_index(0).days, 1);
        assert_eq!(clean_time_by_index(6).days, 7);
        assert_eq!(clean_time_by_index(6).unit_key, "week");
        assert_eq!(clean_time_by_index(9).days, 30);
        assert_eq!(clean_time_by_index(14).days, 182);
        assert_eq!(clean_time_by_index(15).days, 365);
        assert_eq!(clean_time_by_index(-5).index, 0);
        assert_eq!(clean_time_by_index(99).index, 15);
    }

    #[test]
    fn expiration_cleanup_deletes_old_untagged_images_and_files_only() {
        let now = 1_700_000_000_000i64;
        let mut cfg = AppConfig::default();
        cfg.storage.expiration_cleanup.enabled = true;
        cfg.storage.threshold_cleanup.enabled = false;
        cfg.storage.expiration_cleanup.image_clean_time_index = 6; // 7 days
        cfg.storage.expiration_cleanup.file_clean_time_index = 9; // 30 days
        let f = Fixture::new(cfg);
        let old_img = f.insert_item(PasteType::IMAGE, 100, now - 10 * MILLIS_PER_DAY);
        let tagged_old_img = f.insert_item(PasteType::IMAGE, 100, now - 10 * MILLIS_PER_DAY);
        let fresh_img = f.insert_item(PasteType::IMAGE, 100, now - 2 * MILLIS_PER_DAY);
        let old_file = f.insert_item(PasteType::FILE, 200, now - 35 * MILLIS_PER_DAY);
        let mid_file = f.insert_item(PasteType::FILE, 200, now - 15 * MILLIS_PER_DAY);
        let old_text = f.insert_item(PasteType::TEXT, 50, now - 100 * MILLIS_PER_DAY);

        let tag_id = f.tag_dao.create_paste_tag("keep", 0x00FF00).unwrap();
        f.tag_dao
            .switch_pin_paste_tag(tagged_old_img, tag_id)
            .unwrap();

        let queued = run_paste_cleanup(&f.paste_dao, &f.config_manager, now).unwrap();
        assert_eq!(queued, 2);
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(old_img)
                .unwrap()
                .is_none()
        );
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(old_file)
                .unwrap()
                .is_none()
        );
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(tagged_old_img)
                .unwrap()
                .is_some()
        );
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(fresh_img)
                .unwrap()
                .is_some()
        );
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(mid_file)
                .unwrap()
                .is_some()
        );
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(old_text)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn threshold_cleanup_reclaims_oldest_untagged_items_and_drains_files() {
        let now = 1_700_000_000_000i64;
        let mb = 1024 * 1024;
        let mut cfg = AppConfig::default();
        cfg.storage.expiration_cleanup.enabled = false;
        cfg.storage.threshold_cleanup.enabled = true;
        cfg.storage.threshold_cleanup.max_storage_mib = 1; // 1 MiB
        cfg.storage.threshold_cleanup.cleanup_percentage = 50;
        let f = Fixture::new(cfg);
        // Seed a managed file on disk for the oldest item to confirm physical reclamation.
        let oldest_path = f
            .provider
            .resolve(AppFileType::File)
            .join("local/2026-01-01/1/doc.bin");
        fs::create_dir_all(oldest_path.parent().unwrap()).unwrap();
        fs::write(&oldest_path, b"payload").unwrap();

        let oldest = f.insert_item(PasteType::FILE, 800 * 1024, now - 3000);
        let middle = f.insert_item(PasteType::TEXT, 800 * 1024, now - 2000);
        let newest = f.insert_item(PasteType::TEXT, 800 * 1024, now - 1000);
        assert!(3 * 800 * 1024 > mb);

        let queued = run_paste_cleanup(&f.paste_dao, &f.config_manager, now).unwrap();
        assert!(queued >= 1);
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(oldest)
                .unwrap()
                .is_none()
        );
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(newest)
                .unwrap()
                .is_some()
        );
        let _ = middle;

        let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
        assert_eq!(reclaimed, queued);
        assert!(
            !oldest_path.exists(),
            "managed file must be removed on drain"
        );
        assert!(f.paste_dao.get_delete_paste_data(oldest).unwrap().is_none());
    }

    #[test]
    fn task_cleanup_prunes_old_success_and_failure_tasks() {
        let now = now_epoch_millis();
        let f = Fixture::new(AppConfig::default());
        let empty = PasteTaskExtraInfo::Base(Default::default());
        let old_ok = f
            .task_dao
            .create_task(None, task_type::CLEAN_PASTE_TASK, &empty)
            .unwrap();
        f.task_dao.success_task(old_ok, None).unwrap();
        // Run task cleanup with a simulated clock 10 days ahead of the task's modifyTime.
        run_task_cleanup(&f.task_dao, now + 10 * MILLIS_PER_DAY).unwrap();
        assert!(f.task_dao.get_task(old_ok).unwrap().is_none());

        let recent_fail = f
            .task_dao
            .create_task(None, task_type::CLEAN_PASTE_TASK, &empty)
            .unwrap();
        f.task_dao.failure_task(recent_fail, false, None).unwrap();
        run_task_cleanup(&f.task_dao, now_epoch_millis()).unwrap();
        let kept = f.task_dao.get_task(recent_fail).unwrap().unwrap();
        assert_eq!(kept.status, task_status::FAILURE);
    }

    #[test]
    fn threshold_cleanup_deletes_single_oldest_row_exceeding_target_size() {
        let now = 1_700_000_000_000i64;
        let mb = 1024 * 1024;
        let mut cfg = AppConfig::default();
        cfg.storage.expiration_cleanup.enabled = false;
        cfg.storage.threshold_cleanup.enabled = true;
        cfg.storage.threshold_cleanup.max_storage_mib = 256; // 256 MiB
        cfg.storage.threshold_cleanup.cleanup_percentage = 20;
        let f = Fixture::new(cfg);
        // A single 300 MiB untagged row exceeds max_storage (256 MiB) and alone exceeds the
        // 20% target clean_size (60 MiB). Threshold cleanup must include this boundary row.
        let huge = f.insert_item(PasteType::FILE, 300 * mb, now - 10_000);

        let queued = run_paste_cleanup(&f.paste_dao, &f.config_manager, now).unwrap();
        assert_eq!(queued, 1);
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(huge)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn drain_preserves_managed_files_referenced_by_tagged_paste_and_reclaims_when_last_ref_deleted()
    {
        let now = 1_700_000_000_000i64;
        let f = Fixture::new(AppConfig::default());

        // Row 1 (untagged) owns managed file `files/local/2026-01-01/1/doc.bin`.
        let owner_id = f.insert_item(PasteType::FILE, 1024, now - 5_000);
        let owner_dir = f
            .provider
            .resolve(AppFileType::File)
            .join(format!("local/2026-01-01/{owner_id}"));
        let managed_file = owner_dir.join("doc.bin");
        fs::create_dir_all(&owner_dir).unwrap();
        fs::write(&managed_file, b"important-file").unwrap();

        // Update owner row's relative path to match its assigned id.
        let mut owner = f
            .paste_dao
            .get_no_delete_paste_data(owner_id)
            .unwrap()
            .unwrap();
        owner.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![format!("local/2026-01-01/{owner_id}/doc.bin")],
            IndexMap::new(),
            None,
        )));
        f.paste_dao.update_file_path(&owner).unwrap();

        // Row 2 (tagged) references Row 1's managed file via absolute `basePath`, matching
        // `DesktopFilesTypePlugin` when re-copying a file from CrossPaste's managed storage.
        let ref_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(create::files(
                Vec::new(),
                Some(owner_dir.to_string_lossy().into_owned()),
                vec!["doc.bin".into()],
                IndexMap::new(),
                None,
            ))),
            size: 1024,
            hash: "h-ref-tagged".into(),
            create_time: now - 1_000,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let tagged_ref_id = f
            .paste_dao
            .create_paste_data(&ref_paste, Some(paste_state::LOADED))
            .unwrap();
        let tag_id = f.tag_dao.create_paste_tag("keep", 0x00FF00).unwrap();
        f.tag_dao
            .switch_pin_paste_tag(tagged_ref_id, tag_id)
            .unwrap();

        // Clearing untagged pastes removes Row 1, but MUST keep `doc.bin` on disk for tagged Row 2.
        let queued = f.paste_dao.mark_all_delete_except_tagged().unwrap();
        assert_eq!(queued.len(), 1);
        let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
        assert_eq!(reclaimed, 1);
        assert!(
            f.paste_dao
                .get_delete_paste_data(owner_id)
                .unwrap()
                .is_none()
        );
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(tagged_ref_id)
                .unwrap()
                .is_some()
        );
        assert!(
            managed_file.exists(),
            "managed file still referenced by tagged paste must NOT be deleted"
        );

        // Once the last referencing row (Row 2) is deleted, the orphaned managed file and empty
        // owner directory must be reclaimed.
        f.paste_dao.mark_delete_paste_data(tagged_ref_id).unwrap();
        let reclaimed_ref = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
        assert_eq!(reclaimed_ref, 1);
        assert!(
            !managed_file.exists(),
            "orphaned managed file must be reclaimed after last reference is deleted"
        );
        assert!(
            !owner_dir.exists(),
            "empty owner directory must be removed once orphaned file is reclaimed"
        );
    }

    #[test]
    fn drain_protects_collection_only_managed_reference_and_prunes_unprotected_siblings() {
        use crosspaste_core::paste::PasteCollection;

        let now = 1_700_000_000_000i64;
        let f = Fixture::new(AppConfig::default());

        // 1. Collection-only reference: Row 1 owns an image; Row 2 (tagged) has HTML as appear
        // item and references Row 1's managed image ONLY inside `pasteCollection`.
        let img_owner_id = f.insert_item(PasteType::IMAGE, 512, now - 6_000);
        let img_owner_dir = f
            .provider
            .resolve(AppFileType::Image)
            .join(format!("local/2026-01-01/{img_owner_id}"));
        let managed_img = img_owner_dir.join("pic.png");
        fs::create_dir_all(&img_owner_dir).unwrap();
        fs::write(&managed_img, b"png-data").unwrap();

        let mut img_owner = f
            .paste_dao
            .get_no_delete_paste_data(img_owner_id)
            .unwrap()
            .unwrap();
        img_owner.paste_appear_item = Some(PasteItem::Images(create::files(
            Vec::new(),
            None,
            vec![format!("local/2026-01-01/{img_owner_id}/pic.png")],
            IndexMap::new(),
            None,
        )));
        f.paste_dao.update_file_path(&img_owner).unwrap();

        let composite_tagged = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::HTML.code,
            paste_appear_item: Some(PasteItem::Html(create::html(
                Vec::new(),
                "<img src='pic.png'>".into(),
                None,
            ))),
            paste_collection: PasteCollection {
                paste_items: vec![PasteItem::Images(create::files(
                    Vec::new(),
                    Some(img_owner_dir.to_string_lossy().into_owned()),
                    vec!["pic.png".into()],
                    IndexMap::new(),
                    None,
                ))],
            },
            size: 512,
            hash: "h-composite-tagged".into(),
            create_time: now - 3_000,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let composite_id = f
            .paste_dao
            .create_paste_data(&composite_tagged, Some(paste_state::LOADED))
            .unwrap();
        let tag_id = f.tag_dao.create_paste_tag("fav", 0x00FF00).unwrap();
        f.tag_dao
            .switch_pin_paste_tag(composite_id, tag_id)
            .unwrap();

        // 2. Partially protected directory: Row 3 owns a directory `bundle/` containing
        // `keep.txt`, `sibling.txt`, and `unused_sub/extra.txt`; Row 4 (tagged) references ONLY
        // `bundle/keep.txt`.
        let dir_owner_id = f.insert_item(PasteType::FILE, 2048, now - 5_000);
        let dir_owner_root = f
            .provider
            .resolve(AppFileType::File)
            .join(format!("local/2026-01-01/{dir_owner_id}"));
        let bundle_dir = dir_owner_root.join("bundle");
        let keep_file = bundle_dir.join("keep.txt");
        let sibling_file = bundle_dir.join("sibling.txt");
        let unused_sub = bundle_dir.join("unused_sub");
        fs::create_dir_all(&unused_sub).unwrap();
        fs::write(&keep_file, b"keep").unwrap();
        fs::write(&sibling_file, b"sibling").unwrap();
        fs::write(unused_sub.join("extra.txt"), b"extra").unwrap();

        let mut dir_owner = f
            .paste_dao
            .get_no_delete_paste_data(dir_owner_id)
            .unwrap()
            .unwrap();
        dir_owner.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![format!("local/2026-01-01/{dir_owner_id}/bundle")],
            IndexMap::new(),
            None,
        )));
        f.paste_dao.update_file_path(&dir_owner).unwrap();

        let partial_ref = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(create::files(
                Vec::new(),
                Some(bundle_dir.to_string_lossy().into_owned()),
                vec!["keep.txt".into()],
                IndexMap::new(),
                None,
            ))),
            size: 4,
            hash: "h-partial-ref".into(),
            create_time: now - 2_000,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let partial_ref_id = f
            .paste_dao
            .create_paste_data(&partial_ref, Some(paste_state::LOADED))
            .unwrap();
        f.tag_dao
            .switch_pin_paste_tag(partial_ref_id, tag_id)
            .unwrap();

        // Clear all untagged rows and drain.
        let queued = f.paste_dao.mark_all_delete_except_tagged().unwrap();
        assert_eq!(queued.len(), 2);
        let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
        assert_eq!(reclaimed, 2);

        // Collection-only referenced image must survive; unprotected siblings in `bundle/` must
        // be pruned immediately while `keep.txt` survives.
        assert!(
            managed_img.exists(),
            "image referenced only inside pasteCollection must be preserved"
        );
        assert!(keep_file.exists(), "referenced file in bundle must survive");
        assert!(
            !sibling_file.exists(),
            "unprotected sibling file must be pruned immediately"
        );
        assert!(
            !unused_sub.exists(),
            "unprotected sibling subdirectory must be pruned immediately"
        );

        // Delete the remaining tagged references and verify complete disk reclamation.
        f.paste_dao.mark_delete_paste_data(composite_id).unwrap();
        f.paste_dao.mark_delete_paste_data(partial_ref_id).unwrap();
        let reclaimed_refs = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
        assert_eq!(reclaimed_refs, 2);
        assert!(!managed_img.exists());
        assert!(!img_owner_dir.exists());
        assert!(!keep_file.exists());
        assert!(!bundle_dir.exists());
        assert!(!dir_owner_root.exists());
    }

    #[test]
    fn startup_sweep_reclaims_orphaned_deleted_rows_via_background_drain_while_preserving_unexpired_cut()
     {
        let f = Fixture::new(AppConfig::default());
        let now = now_epoch_millis();

        // 1. Orphaned DELETED row with managed file and no pending delete task.
        let orphan_id = f
            .paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "local".into(),
                    paste_type: PasteType::FILE.code,
                    size: 5,
                    hash: "h-orphan".into(),
                    create_time: now - 10_000,
                    paste_state: paste_state::DELETED,
                    ..PasteData::default()
                },
                Some(paste_state::DELETED),
            )
            .unwrap();
        let orphan_coord = crosspaste_core::paste::PasteCoordinate {
            id: orphan_id,
            app_instance_id: "local".into(),
            create_time: now - 10_000,
        };
        let orphan_rel =
            crosspaste_storage::path::create_paste_relative_path(&orphan_coord, "a.bin");
        let orphan_file = f.provider.resolve(AppFileType::File).join(&orphan_rel);
        fs::create_dir_all(orphan_file.parent().unwrap()).unwrap();
        fs::write(&orphan_file, b"stale").unwrap();
        let mut orphan_row = f
            .paste_dao
            .get_delete_paste_data(orphan_id)
            .unwrap()
            .unwrap();
        orphan_row.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![orphan_rel],
            IndexMap::new(),
            None,
        )));
        f.paste_dao.update_file_path(&orphan_row).unwrap();

        // 2. Unexpired Cut row whose file must remain readable until its deadline passes.
        let cut_id = f
            .paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "local".into(),
                    paste_type: PasteType::FILE.code,
                    size: 4,
                    hash: "h-cut".into(),
                    create_time: now - 1_000,
                    paste_state: paste_state::LOADED,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        let cut_coord = crosspaste_core::paste::PasteCoordinate {
            id: cut_id,
            app_instance_id: "local".into(),
            create_time: now - 1_000,
        };
        let cut_rel = crosspaste_storage::path::create_paste_relative_path(&cut_coord, "cut.bin");
        let cut_file = f.provider.resolve(AppFileType::File).join(&cut_rel);
        fs::create_dir_all(cut_file.parent().unwrap()).unwrap();
        fs::write(&cut_file, b"live").unwrap();
        let mut cut_row = f.paste_dao.get_loaded_paste_data(cut_id).unwrap().unwrap();
        cut_row.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![cut_rel],
            IndexMap::new(),
            None,
        )));
        f.paste_dao.update_file_path(&cut_row).unwrap();
        f.paste_dao.cut_paste_data(cut_id, 60_000).unwrap();

        // Startup sweep queues orphan_id without deleting synchronously and leaves cut_id deferred.
        f.paste_dao.discard_interrupted_receives().unwrap();
        assert!(orphan_file.exists());
        assert!(cut_file.exists());

        // Background CleanScheduler drain reclaims orphan_id and preserves unexpired cut_id.
        let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
        assert_eq!(reclaimed, 1);
        assert!(!orphan_file.exists());
        assert!(
            f.paste_dao
                .get_delete_paste_data(orphan_id)
                .unwrap()
                .is_none()
        );
        assert!(cut_file.exists(), "unexpired Cut file must stay readable");
        assert!(f.paste_dao.get_delete_paste_data(cut_id).unwrap().is_some());
        assert_eq!(
            f.task_dao
                .get_preparing_delayed_delete_tasks()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn bulk_drain_preserves_unexpired_managed_file_cut_while_reclaiming_owner_and_many_rows() {
        let f = Fixture::new(AppConfig::default());
        let now = now_epoch_millis();

        // Seed a file owner + an unexpired Cut reference copy sharing that managed file.
        let owner_id = f
            .paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "local".into(),
                    paste_type: PasteType::FILE.code,
                    size: 6,
                    hash: "h-bulk-owner".into(),
                    create_time: now - 50_000,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        let owner_coord = crosspaste_core::paste::PasteCoordinate {
            id: owner_id,
            app_instance_id: "local".into(),
            create_time: now - 50_000,
        };
        let owner_rel =
            crosspaste_storage::path::create_paste_relative_path(&owner_coord, "bulk.pdf");
        let owner_file = f.provider.resolve(AppFileType::File).join(&owner_rel);
        let owner_dir = owner_file.parent().unwrap().to_path_buf();
        fs::create_dir_all(&owner_dir).unwrap();
        fs::write(&owner_file, b"shared").unwrap();
        let mut owner_row = f
            .paste_dao
            .get_loaded_paste_data(owner_id)
            .unwrap()
            .unwrap();
        owner_row.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![owner_rel],
            IndexMap::new(),
            None,
        )));
        f.paste_dao.update_file_path(&owner_row).unwrap();

        let make_ref = |hash: &str, ts: i64| PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 6,
            hash: hash.into(),
            create_time: ts,
            paste_appear_item: Some(PasteItem::Files(create::files(
                Vec::new(),
                Some(owner_dir.to_string_lossy().into_owned()),
                vec!["bulk.pdf".into()],
                IndexMap::new(),
                None,
            ))),
            ..PasteData::default()
        };
        let cut_ref_id = f
            .paste_dao
            .create_paste_data(
                &make_ref("h-bulk-cut-ref", now - 40_000),
                Some(paste_state::LOADED),
            )
            .unwrap();
        f.paste_dao.cut_paste_data(cut_ref_id, 60_000).unwrap();

        // Queue owner + 10 sibling reference copies + 500 text rows for bulk reclamation.
        f.paste_dao.mark_delete_paste_data(owner_id).unwrap();
        for i in 0..10_i64 {
            let sid = f
                .paste_dao
                .create_paste_data(
                    &make_ref(&format!("h-bulk-sib-{i}"), now - 30_000 + i),
                    Some(paste_state::LOADED),
                )
                .unwrap();
            f.paste_dao.mark_delete_paste_data(sid).unwrap();
        }
        for i in 0..500_i64 {
            let tid = f
                .paste_dao
                .create_paste_data(
                    &PasteData {
                        app_instance_id: "local".into(),
                        paste_type: PasteType::TEXT.code,
                        paste_appear_item: Some(PasteItem::Text(create::text(
                            Vec::new(),
                            format!("text-{i}"),
                            None,
                        ))),
                        size: 8,
                        hash: format!("h-bulk-txt-{i}"),
                        create_time: now - 20_000 + i,
                        ..PasteData::default()
                    },
                    Some(paste_state::LOADED),
                )
                .unwrap();
            f.paste_dao.mark_delete_paste_data(tid).unwrap();
        }

        let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
        assert_eq!(reclaimed, 511);
        assert!(
            owner_file.exists(),
            "unexpired Cut managed file must survive bulk drain"
        );
        assert!(
            f.paste_dao
                .get_delete_paste_data(owner_id)
                .unwrap()
                .is_none()
        );
        assert!(
            f.paste_dao
                .get_delete_paste_data(cut_ref_id)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn bulk_drain_of_external_file_references_reclaims_all_rows_without_touching_external_files() {
        let f = Fixture::new(AppConfig::default());
        let now = now_epoch_millis();
        let external_dir = tempfile::tempdir().unwrap();
        let external_file = external_dir.path().join("big-archive.zip");
        fs::write(&external_file, b"external-bytes").unwrap();

        for i in 0..1_000_i64 {
            let ext_paste = PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                paste_appear_item: Some(PasteItem::Files(create::files(
                    Vec::new(),
                    Some(external_dir.path().to_string_lossy().into_owned()),
                    vec!["big-archive.zip".into()],
                    IndexMap::new(),
                    None,
                ))),
                size: 14,
                hash: format!("h-ext-bulk-{i}"),
                create_time: now - 10_000 + i,
                ..PasteData::default()
            };
            let id = f
                .paste_dao
                .create_paste_data(&ext_paste, Some(paste_state::LOADED))
                .unwrap();
            f.paste_dao.mark_delete_paste_data(id).unwrap();
        }

        let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
        assert_eq!(reclaimed, 1_000);
        assert!(external_file.exists());
        assert!(f.paste_dao.get_deleted_paste_ids().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delayed_delete_coordinator_handles_zero_delay_and_preserves_newer_token() {
        let f = Fixture::new(AppConfig::default());
        let paste_id = f
            .paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "local".into(),
                    paste_type: PasteType::TEXT.code,
                    paste_appear_item: Some(PasteItem::Text(create::text(
                        Vec::new(),
                        "delayed".into(),
                        None,
                    ))),
                    size: 7,
                    hash: "h-delayed-coord".into(),
                    create_time: now_epoch_millis(),
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        let coord = DelayedDeleteCoordinator::new(f.paste_dao.clone(), f.task_dao.clone());
        let handle = tokio::runtime::Handle::current();

        // Schedule a long-lived task, then a zero-delay task for the same paste_id.
        let long_task = f
            .task_dao
            .create_task(
                Some(paste_id),
                task_type::DELAYED_DELETE_PASTE_TASK,
                &PasteTaskExtraInfo::Base(Default::default()),
            )
            .unwrap();
        let fast_task = f
            .task_dao
            .create_task(
                Some(paste_id),
                task_type::DELAYED_DELETE_PASTE_TASK,
                &PasteTaskExtraInfo::Base(Default::default()),
            )
            .unwrap();
        coord.spawn_task(&handle, paste_id, long_task, Duration::from_secs(60), false);
        coord.spawn_task(&handle, paste_id, fast_task, Duration::ZERO, false);

        // Wait until the zero-delay task finishes and removes only its own token.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let count = coord
                .pending
                .lock()
                .unwrap()
                .get(&paste_id)
                .map_or(0, Vec::len);
            if count == 1 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected fast task to clean up only its own entry, remaining={count}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // The long task's handle must still be tracked and abortable.
        assert_eq!(
            coord.pending.lock().unwrap().get(&paste_id).unwrap().len(),
            1
        );
        coord.abort_all();
        assert!(coord.pending.lock().unwrap().is_empty());
    }
}
