//! Automatic clipboard history cleanup and physical deletion worker.
//!
//! Ports Kotlin `CleanTime`, `CleanScheduler`, `CleanPasteTaskExecutor`, `CleanTaskTaskExecutor`,
//! and physical reclamation of queued `DELETE_PASTE_TASK` rows.

mod delayed_delete;
mod options;
mod scheduler;
#[cfg(test)]
mod tests;

use std::time::Duration;

use crosspaste_core::paste::PasteType;
use crosspaste_storage::paste::{DeleteReclaimCache, SqlPasteDao};
use crosspaste_storage::task::SqlTaskDao;
use tracing::warn;

use crate::config::ConfigManager;

pub use delayed_delete::DelayedDeleteCoordinator;
pub use options::{
    CLEAN_TIME_OPTIONS, CleanTimeOption, MAX_TEXT_RETENTION_MINUTES, MIN_TEXT_RETENTION_MINUTES,
    TEXT_EXPIRATION_PASTE_TYPES, TEXT_RETENTION_OPTIONS, TextRetentionOption,
    clamp_text_retention_minutes, clean_time_by_index, text_retention_option_for_minutes,
    text_retention_options_for_value,
};
pub use scheduler::CleanScheduler;

const MIN_TEXT_EXPIRY_SLEEP: Duration = Duration::from_millis(10);
const MILLIS_PER_MINUTE: i64 = 60 * 1000;
const MILLIS_PER_DAY: i64 = 24 * 60 * 60 * 1000;
const TWELVE_HOURS_MILLIS: i64 = 12 * 60 * 60 * 1000;
const THREE_DAYS_MILLIS: i64 = 3 * MILLIS_PER_DAY;
const DELETE_DRAIN_BATCH: i64 = 100;

/// Detailed outcome of a full expiration + threshold cleanup pass.
#[derive(Debug, Default)]
struct PasteCleanupOutcome {
    queued_count: usize,
    expired_text_paste_ids: Vec<i64>,
    clear_system_clipboard: bool,
    error: Option<crosspaste_storage::Error>,
}

/// Marks untagged loaded text-based items (`TEXT`, `URL`, `HTML`, `RTF`, `COLOR`) whose age has
/// reached `text_retention_minutes` as deleted and queues their physical deletion tasks.
///
/// Returns the marked paste row IDs (empty when expiration cleanup or text retention is disabled).
pub fn run_text_expiration_cleanup(
    paste_dao: &SqlPasteDao,
    config_manager: &ConfigManager,
    now_ms: i64,
) -> Result<Vec<i64>, crosspaste_storage::Error> {
    let config = config_manager.current();
    if !config.storage.expiration_cleanup.enabled {
        return Ok(Vec::new());
    }
    let minutes =
        clamp_text_retention_minutes(config.storage.expiration_cleanup.text_retention_minutes);
    if minutes <= 0 {
        return Ok(Vec::new());
    }
    let retention_ms = i64::from(minutes).saturating_mul(MILLIS_PER_MINUTE);
    let cutoff = now_ms.saturating_sub(retention_ms);
    paste_dao.mark_delete_by_clean_time_for_types(cutoff, &TEXT_EXPIRATION_PASTE_TYPES)
}

/// Computes how long `CleanScheduler` should sleep until the earliest untagged text-based item
/// expires, or `Ok(None)` when text expiration is disabled or no candidate items exist.
pub fn compute_next_text_expiry_delay(
    paste_dao: &SqlPasteDao,
    config_manager: &ConfigManager,
    now_ms: i64,
) -> Result<Option<Duration>, crosspaste_storage::Error> {
    let config = config_manager.current();
    if !config.storage.expiration_cleanup.enabled {
        return Ok(None);
    }
    let minutes =
        clamp_text_retention_minutes(config.storage.expiration_cleanup.text_retention_minutes);
    if minutes <= 0 {
        return Ok(None);
    }
    let Some(earliest) =
        paste_dao.earliest_untagged_loaded_create_time_for_types(&TEXT_EXPIRATION_PASTE_TYPES)?
    else {
        return Ok(None);
    };
    let retention_ms = i64::from(minutes).saturating_mul(MILLIS_PER_MINUTE);
    let deadline_ms = earliest.saturating_add(retention_ms);
    if deadline_ms <= now_ms {
        Ok(Some(Duration::ZERO))
    } else {
        let wait_ms = (deadline_ms - now_ms) as u64;
        Ok(Some(
            Duration::from_millis(wait_ms).max(MIN_TEXT_EXPIRY_SLEEP),
        ))
    }
}

/// Runs one expiration + threshold cleanup pass (Kotlin `CleanPasteTaskExecutor.doExecuteTask`).
pub fn run_paste_cleanup(
    paste_dao: &SqlPasteDao,
    config_manager: &ConfigManager,
    now_ms: i64,
) -> Result<usize, crosspaste_storage::Error> {
    let outcome = run_paste_cleanup_detailed(paste_dao, config_manager, now_ms);
    if let Some(err) = outcome.error {
        return Err(err);
    }
    Ok(outcome.queued_count)
}

/// Runs one expiration + threshold cleanup pass while preserving any committed
/// `expired_text_paste_ids` even if a subsequent cleanup step fails, so callers never lose
/// track of text items that require system-clipboard clearing.
fn run_paste_cleanup_detailed(
    paste_dao: &SqlPasteDao,
    config_manager: &ConfigManager,
    now_ms: i64,
) -> PasteCleanupOutcome {
    let config = config_manager.current();
    let mut outcome = PasteCleanupOutcome {
        clear_system_clipboard: config.storage.expiration_cleanup.clear_system_clipboard,
        ..PasteCleanupOutcome::default()
    };

    if config.storage.expiration_cleanup.enabled {
        let text_minutes =
            clamp_text_retention_minutes(config.storage.expiration_cleanup.text_retention_minutes);
        if text_minutes > 0 {
            let text_cutoff =
                now_ms.saturating_sub(i64::from(text_minutes).saturating_mul(MILLIS_PER_MINUTE));
            match paste_dao
                .mark_delete_by_clean_time_for_types(text_cutoff, &TEXT_EXPIRATION_PASTE_TYPES)
            {
                Ok(ids) => {
                    outcome.queued_count += ids.len();
                    outcome.expired_text_paste_ids = ids;
                }
                Err(err) => {
                    outcome.error = Some(err);
                    return outcome;
                }
            }
        }

        let image_days = i64::from(
            clean_time_by_index(config.storage.expiration_cleanup.image_clean_time_index).days,
        );
        let image_cutoff = now_ms.saturating_sub(image_days.saturating_mul(MILLIS_PER_DAY));
        match paste_dao.mark_delete_by_clean_time(image_cutoff, Some(PasteType::IMAGE.code)) {
            Ok(ids) => outcome.queued_count += ids.len(),
            Err(err) => {
                outcome.error = Some(err);
                return outcome;
            }
        }

        let file_days = i64::from(
            clean_time_by_index(config.storage.expiration_cleanup.file_clean_time_index).days,
        );
        let file_cutoff = now_ms.saturating_sub(file_days.saturating_mul(MILLIS_PER_DAY));
        match paste_dao.mark_delete_by_clean_time(file_cutoff, Some(PasteType::FILE.code)) {
            Ok(ids) => outcome.queued_count += ids.len(),
            Err(err) => {
                outcome.error = Some(err);
                return outcome;
            }
        }
    }

    if config.storage.threshold_cleanup.enabled {
        let threshold_res = (|| -> Result<usize, crosspaste_storage::Error> {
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
                    return Ok(paste_dao.mark_delete_up_to_boundary(boundary)?.len());
                }
            }
            Ok(0)
        })();
        match threshold_res {
            Ok(count) => outcome.queued_count += count,
            Err(err) => {
                outcome.error = Some(err);
                return outcome;
            }
        }
    }

    outcome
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
