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
use crate::paste::pasteboard_service::{ClearClipboardAttempt, PasteboardService};

const CLEAN_INTERVAL: Duration = Duration::from_secs(5 * 60);
const ERROR_RETRY_INTERVAL: Duration = Duration::from_secs(60);
const MIN_TEXT_EXPIRY_SLEEP: Duration = Duration::from_millis(10);
/// Bounded exponential backoff schedule when clearing the OS system clipboard fails transiently
/// (for example, Windows `OpenClipboard` lock contention held by another app).
const CLIPBOARD_CLEAR_RETRY_BACKOFFS: &[Duration] = &[
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
const MILLIS_PER_MINUTE: i64 = 60 * 1000;
const MILLIS_PER_DAY: i64 = 24 * 60 * 60 * 1000;
const TWELVE_HOURS_MILLIS: i64 = 12 * 60 * 60 * 1000;
const THREE_DAYS_MILLIS: i64 = 3 * MILLIS_PER_DAY;
const DELETE_DRAIN_BATCH: i64 = 100;

/// Minimum persisted text retention period in minutes (`0` = disabled / keep forever).
pub const MIN_TEXT_RETENTION_MINUTES: i32 = 0;
/// Maximum persisted text retention period in minutes (365 days = 1 year).
pub const MAX_TEXT_RETENTION_MINUTES: i32 = 365 * 24 * 60;

/// All non-media, text-derived paste types governed by text expiration cleanup.
///
/// Includes `COLOR` because 6- and 8-digit TOTP/2FA codes (e.g. `482910`) are parsed as hex colors
/// by `TextToColorPlugin` and sorted ahead of plain `TEXT` by `SortPlugin`, as well as `HTML`/`RTF`
/// copied from browsers, mail clients, or editors, and `URL` magic links.
pub const TEXT_EXPIRATION_PASTE_TYPES: [i32; 5] = [
    PasteType::TEXT.code,
    PasteType::URL.code,
    PasteType::HTML.code,
    PasteType::RTF.code,
    PasteType::COLOR.code,
];

/// One selectable retention preset for text expiration cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRetentionOption {
    /// Retention period in minutes (`0` means Forever / disabled).
    pub minutes: i32,
    pub quantity: i32,
    pub unit_key: &'static str,
}

/// Ordered preset durations for the "Keep text for" setting (covering 1–30 minute 2FA windows
/// plus longer intervals, defaulting to `0` / Forever).
pub const TEXT_RETENTION_OPTIONS: [TextRetentionOption; 12] = [
    TextRetentionOption {
        minutes: 0,
        quantity: 0,
        unit_key: "forever",
    },
    TextRetentionOption {
        minutes: 1,
        quantity: 1,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 2,
        quantity: 2,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 5,
        quantity: 5,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 10,
        quantity: 10,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 15,
        quantity: 15,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 30,
        quantity: 30,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 60,
        quantity: 1,
        unit_key: "hour",
    },
    TextRetentionOption {
        minutes: 24 * 60,
        quantity: 1,
        unit_key: "day",
    },
    TextRetentionOption {
        minutes: 7 * 24 * 60,
        quantity: 1,
        unit_key: "week",
    },
    TextRetentionOption {
        minutes: 30 * 24 * 60,
        quantity: 1,
        unit_key: "month",
    },
    TextRetentionOption {
        minutes: 365 * 24 * 60,
        quantity: 1,
        unit_key: "year",
    },
];

/// Clamps a persisted text retention value defensively to `0..=MAX_TEXT_RETENTION_MINUTES`.
pub const fn clamp_text_retention_minutes(minutes: i32) -> i32 {
    if minutes < MIN_TEXT_RETENTION_MINUTES {
        MIN_TEXT_RETENTION_MINUTES
    } else if minutes > MAX_TEXT_RETENTION_MINUTES {
        MAX_TEXT_RETENTION_MINUTES
    } else {
        minutes
    }
}

/// Resolves a text retention duration (in minutes) into a display option, reducing custom
/// CLI-configured values to their largest clean unit (`year` / `month` / `week` / `day` / `hour` /
/// `minute`).
pub fn text_retention_option_for_minutes(minutes: i32) -> TextRetentionOption {
    let clamped = clamp_text_retention_minutes(minutes);
    if let Some(&preset) = TEXT_RETENTION_OPTIONS
        .iter()
        .find(|opt| opt.minutes == clamped)
    {
        return preset;
    }
    const MINUTES_PER_YEAR: i32 = 365 * 24 * 60;
    const MINUTES_PER_MONTH: i32 = 30 * 24 * 60;
    const MINUTES_PER_WEEK: i32 = 7 * 24 * 60;
    const MINUTES_PER_DAY: i32 = 24 * 60;
    const MINUTES_PER_HOUR: i32 = 60;

    if clamped % MINUTES_PER_YEAR == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_YEAR,
            unit_key: "year",
        }
    } else if clamped % MINUTES_PER_MONTH == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_MONTH,
            unit_key: "month",
        }
    } else if clamped % MINUTES_PER_WEEK == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_WEEK,
            unit_key: "week",
        }
    } else if clamped % MINUTES_PER_DAY == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_DAY,
            unit_key: "day",
        }
    } else if clamped % MINUTES_PER_HOUR == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_HOUR,
            unit_key: "hour",
        }
    } else {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped,
            unit_key: "minute",
        }
    }
}

/// Returns [`TEXT_RETENTION_OPTIONS`] plus a sorted custom entry if `selected_minutes` is a valid
/// positive custom value not already present in the standard presets.
pub fn text_retention_options_for_value(selected_minutes: i32) -> Vec<TextRetentionOption> {
    let clamped = clamp_text_retention_minutes(selected_minutes);
    let mut options = TEXT_RETENTION_OPTIONS.to_vec();
    if clamped > 0 && !options.iter().any(|opt| opt.minutes == clamped) {
        let custom = text_retention_option_for_minutes(clamped);
        let pos = options
            .iter()
            .position(|opt| opt.minutes > clamped)
            .unwrap_or(options.len());
        options.insert(pos, custom);
    }
    options
}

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

/// Detailed outcome of a full expiration + threshold cleanup pass.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct PasteCleanupOutcome {
    queued_count: usize,
    expired_text_paste_ids: Vec<i64>,
    clear_system_clipboard: bool,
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
    Ok(run_paste_cleanup_detailed(paste_dao, config_manager, now_ms)?.queued_count)
}

fn run_paste_cleanup_detailed(
    paste_dao: &SqlPasteDao,
    config_manager: &ConfigManager,
    now_ms: i64,
) -> Result<PasteCleanupOutcome, crosspaste_storage::Error> {
    let config = config_manager.current();
    let mut queued = 0usize;
    let mut expired_text_paste_ids = Vec::new();
    let clear_system_clipboard = config.storage.expiration_cleanup.clear_system_clipboard;

    if config.storage.expiration_cleanup.enabled {
        let text_minutes =
            clamp_text_retention_minutes(config.storage.expiration_cleanup.text_retention_minutes);
        if text_minutes > 0 {
            let text_cutoff =
                now_ms.saturating_sub(i64::from(text_minutes).saturating_mul(MILLIS_PER_MINUTE));
            expired_text_paste_ids = paste_dao
                .mark_delete_by_clean_time_for_types(text_cutoff, &TEXT_EXPIRATION_PASTE_TYPES)?;
            queued += expired_text_paste_ids.len();
        }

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

    Ok(PasteCleanupOutcome {
        queued_count: queued,
        expired_text_paste_ids,
        clear_system_clipboard,
    })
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

#[cfg(test)]
type ClockOffset = Arc<std::sync::atomic::AtomicI64>;

#[cfg(test)]
fn current_scheduler_time_ms(offset: &ClockOffset) -> i64 {
    now_epoch_millis().saturating_add(offset.load(std::sync::atomic::Ordering::SeqCst))
}

#[cfg(not(test))]
fn current_scheduler_time_ms() -> i64 {
    now_epoch_millis()
}

/// Bounded retry state for an expired text item whose OS system clipboard clear failed
/// transiently (such as Windows `OpenClipboard` lock contention).
#[derive(Debug, Clone, Copy)]
struct PendingClipboardClear {
    paste_id: i64,
    expected_change_count: i64,
    attempts: usize,
    next_attempt_at: tokio::time::Instant,
}

/// Background scheduler that runs expiration/threshold cleanup every 5 minutes, arms an
/// event-driven exact deadline timer for minute-level text expiration (zero wakeups when idle or
/// disabled), re-evaluates deadlines immediately on OS wake from sleep, retries transient OS
/// clipboard clears with bounded backoff, prunes old tasks, and drains queued `DELETE_PASTE_TASK`
/// rows whenever signalled.
pub struct CleanScheduler {
    paste_dao: Arc<SqlPasteDao>,
    task_dao: Arc<SqlTaskDao>,
    config_manager: Arc<ConfigManager>,
    pasteboard_service: Option<Arc<PasteboardService>>,
    clipboard_retry_backoffs: &'static [Duration],
    #[cfg(test)]
    now_offset_ms: ClockOffset,
    clean_lock: Arc<Mutex<()>>,
    drain_notify: Arc<Notify>,
    wake_notify: Arc<Notify>,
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
            pasteboard_service: None,
            clipboard_retry_backoffs: CLIPBOARD_CLEAR_RETRY_BACKOFFS,
            #[cfg(test)]
            now_offset_ms: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            clean_lock: Arc::new(Mutex::new(())),
            drain_notify: Arc::new(Notify::new()),
            wake_notify: Arc::new(Notify::new()),
            stop_tx: None,
            handle: None,
        }
    }

    #[cfg(test)]
    fn with_clipboard_retry_backoffs(mut self, backoffs: &'static [Duration]) -> Self {
        self.clipboard_retry_backoffs = backoffs;
        self
    }

    #[cfg(test)]
    fn with_clock_offset(mut self, now_offset_ms: ClockOffset) -> Self {
        self.now_offset_ms = now_offset_ms;
        self
    }

    /// Attaches the platform [`PasteboardService`] so text expiration can optionally clear the OS
    /// system clipboard when the expired item is still the active unmodified clipboard content.
    pub fn with_pasteboard_service(
        mut self,
        pasteboard_service: Option<Arc<PasteboardService>>,
    ) -> Self {
        self.pasteboard_service = pasteboard_service;
        self
    }

    /// Wakes the background worker to drain pending `DELETE_PASTE_TASK` rows promptly.
    pub fn trigger_delete_drain(&self) {
        self.drain_notify.notify_one();
    }

    /// Signals that the host machine woke from sleep/suspend so wall-clock expiration deadlines
    /// are re-evaluated immediately without waiting for paused monotonic timers to finish.
    pub fn notify_system_wake(&self) {
        self.wake_notify.notify_one();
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
        let pasteboard_service = self.pasteboard_service.clone();
        let clipboard_retry_backoffs = self.clipboard_retry_backoffs;
        #[cfg(test)]
        let now_offset_ms = self.now_offset_ms.clone();
        let clean_lock = self.clean_lock.clone();
        let drain_notify = self.drain_notify.clone();
        let wake_notify = self.wake_notify.clone();

        let handle = tokio::spawn(async move {
            info!("CleanScheduler started");
            let mut config_rx = config_manager.subscribe();
            let mut paste_changes_rx = paste_dao.subscribe_changes();
            let mut config_open = true;
            let mut paste_changes_open = true;
            let mut text_expiration_active = is_text_expiration_active(&config_manager);
            let mut next_tick = tokio::time::Instant::now();
            let mut next_text_expiry: Option<tokio::time::Instant> = None;
            let mut pending_clipboard_clear: Option<PendingClipboardClear> = None;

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
                    _ = wake_notify.notified() => {
                        text_expiration_active = is_text_expiration_active(&config_manager);
                        if !is_clear_system_clipboard_active(&config_manager) {
                            pending_clipboard_clear = None;
                        } else {
                            // Re-check any pre-sleep deferred clipboard clear immediately on wake.
                            retry_pending_clipboard_clear(
                                &config_manager,
                                pasteboard_service.as_ref(),
                                &mut pending_clipboard_clear,
                                clipboard_retry_backoffs,
                            ).await;
                        }
                        if !text_expiration_active {
                            next_text_expiry = None;
                            continue;
                        }
                        next_text_expiry = run_text_expiry_cycle(
                            &clean_lock,
                            &paste_dao,
                            &task_dao,
                            &config_manager,
                            pasteboard_service.as_ref(),
                            &mut paste_changes_rx,
                            &mut pending_clipboard_clear,
                            clipboard_retry_backoffs,
                            #[cfg(test)]
                            &now_offset_ms,
                        ).await;
                    }
                    changed = wait_config_change(config_open, &mut config_rx) => {
                        if !changed {
                            config_open = false;
                            continue;
                        }
                        text_expiration_active = is_text_expiration_active(&config_manager);
                        if !is_clear_system_clipboard_active(&config_manager) {
                            pending_clipboard_clear = None;
                        }
                        if !text_expiration_active {
                            next_text_expiry = None;
                            continue;
                        }
                        next_text_expiry = run_text_expiry_cycle(
                            &clean_lock,
                            &paste_dao,
                            &task_dao,
                            &config_manager,
                            pasteboard_service.as_ref(),
                            &mut paste_changes_rx,
                            &mut pending_clipboard_clear,
                            clipboard_retry_backoffs,
                            #[cfg(test)]
                            &now_offset_ms,
                        ).await;
                    }
                    changed = wait_paste_change(
                        text_expiration_active && paste_changes_open,
                        &mut paste_changes_rx,
                    ) => {
                        if !changed {
                            paste_changes_open = false;
                            continue;
                        }
                        next_text_expiry = run_text_expiry_cycle(
                            &clean_lock,
                            &paste_dao,
                            &task_dao,
                            &config_manager,
                            pasteboard_service.as_ref(),
                            &mut paste_changes_rx,
                            &mut pending_clipboard_clear,
                            clipboard_retry_backoffs,
                            #[cfg(test)]
                            &now_offset_ms,
                        ).await;
                    }
                    _ = sleep_until_optional(next_text_expiry) => {
                        next_text_expiry = run_text_expiry_cycle(
                            &clean_lock,
                            &paste_dao,
                            &task_dao,
                            &config_manager,
                            pasteboard_service.as_ref(),
                            &mut paste_changes_rx,
                            &mut pending_clipboard_clear,
                            clipboard_retry_backoffs,
                            #[cfg(test)]
                            &now_offset_ms,
                        ).await;
                    }
                    _ = sleep_until_optional(pending_clipboard_clear.map(|p| p.next_attempt_at)) => {
                        retry_pending_clipboard_clear(
                            &config_manager,
                            pasteboard_service.as_ref(),
                            &mut pending_clipboard_clear,
                            clipboard_retry_backoffs,
                        ).await;
                    }
                    _ = tokio::time::sleep_until(next_tick) => {
                        let _guard = clean_lock.lock().await;
                        let pdao = paste_dao.clone();
                        let tdao = task_dao.clone();
                        let cm = config_manager.clone();
                        #[cfg(test)]
                        let tick_offset = now_offset_ms.clone();
                        let tick_result = tokio::task::spawn_blocking(move || {
                            #[cfg(test)]
                            let now = current_scheduler_time_ms(&tick_offset);
                            #[cfg(not(test))]
                            let now = current_scheduler_time_ms();
                            let cfg = cm.current();
                            let empty_extra = PasteTaskExtraInfo::Base(Default::default());
                            let mut expired_text_ids = Vec::new();
                            let mut clear_clipboard = false;
                            if cfg.storage.expiration_cleanup.enabled
                                || cfg.storage.threshold_cleanup.enabled
                            {
                                let clean_task_id = tdao.create_task(
                                    None,
                                    task_type::CLEAN_PASTE_TASK,
                                    &empty_extra,
                                )?;
                                let _ = tdao.executing_task(clean_task_id);
                                match run_paste_cleanup_detailed(&pdao, &cm, now) {
                                    Ok(outcome) => {
                                        let _ = tdao.success_task(clean_task_id, None);
                                        if outcome.queued_count > 0 {
                                            info!(
                                                queued = outcome.queued_count,
                                                "Automatic paste cleanup queued deletions"
                                            );
                                        }
                                        expired_text_ids = outcome.expired_text_paste_ids;
                                        clear_clipboard = outcome.clear_system_clipboard;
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
                            let observed_rev = pdao.database().paste_change_revision();
                            #[cfg(test)]
                            let after_now = current_scheduler_time_ms(&tick_offset);
                            #[cfg(not(test))]
                            let after_now = current_scheduler_time_ms();
                            let next_delay =
                                compute_next_text_expiry_delay(&pdao, &cm, after_now)?;
                            Ok::<(Vec<i64>, bool, Option<Duration>, u64), crosspaste_storage::Error>((
                                expired_text_ids,
                                clear_clipboard,
                                next_delay,
                                observed_rev,
                            ))
                        }).await;

                        text_expiration_active = is_text_expiration_active(&config_manager);
                        if !is_clear_system_clipboard_active(&config_manager) {
                            pending_clipboard_clear = None;
                        }
                        match tick_result {
                            Ok(Ok((expired_text_ids, clear_clipboard, next_delay, observed_rev))) => {
                                if *paste_changes_rx.borrow() == observed_rev {
                                    paste_changes_rx.borrow_and_update();
                                }
                                handle_expired_clipboard_clear(
                                    clear_clipboard,
                                    &expired_text_ids,
                                    pasteboard_service.as_ref(),
                                    &mut pending_clipboard_clear,
                                    clipboard_retry_backoffs,
                                )
                                .await;
                                next_text_expiry =
                                    next_delay.and_then(|wait| tokio::time::Instant::now().checked_add(wait));
                                next_tick = tokio::time::Instant::now() + CLEAN_INTERVAL;
                            }
                            Ok(Err(err)) => {
                                error!(%err, "Unexpected error in clean scheduler cycle");
                                next_tick = tokio::time::Instant::now() + ERROR_RETRY_INTERVAL;
                            }
                            Err(err) => {
                                error!(%err, "Clean scheduler worker panicked");
                                next_tick = tokio::time::Instant::now() + ERROR_RETRY_INTERVAL;
                            }
                        }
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

fn is_text_expiration_active(config_manager: &ConfigManager) -> bool {
    let cfg = config_manager.current();
    cfg.storage.expiration_cleanup.enabled
        && clamp_text_retention_minutes(cfg.storage.expiration_cleanup.text_retention_minutes) > 0
}

fn is_clear_system_clipboard_active(config_manager: &ConfigManager) -> bool {
    let cfg = config_manager.current();
    cfg.storage.expiration_cleanup.enabled
        && clamp_text_retention_minutes(cfg.storage.expiration_cleanup.text_retention_minutes) > 0
        && cfg.storage.expiration_cleanup.clear_system_clipboard
}

async fn handle_expired_clipboard_clear(
    clear_clipboard: bool,
    expired_ids: &[i64],
    pasteboard_service: Option<&Arc<PasteboardService>>,
    pending_clipboard_clear: &mut Option<PendingClipboardClear>,
    retry_backoffs: &'static [Duration],
) {
    if !clear_clipboard || expired_ids.is_empty() {
        return;
    }
    let Some(pb) = pasteboard_service else {
        return;
    };
    match pb.clear_if_matches_paste_ids(expired_ids).await {
        ClearClipboardAttempt::Cleared | ClearClipboardAttempt::NotMatchedOrChanged => {
            if pending_clipboard_clear.is_some_and(|p| expired_ids.contains(&p.paste_id)) {
                *pending_clipboard_clear = None;
            }
        }
        ClearClipboardAttempt::RetryableFailure {
            paste_id,
            expected_change_count,
        } => {
            if let Some(&delay) = retry_backoffs.first() {
                *pending_clipboard_clear = Some(PendingClipboardClear {
                    paste_id,
                    expected_change_count,
                    attempts: 1,
                    next_attempt_at: tokio::time::Instant::now() + delay,
                });
            }
        }
    }
}

async fn retry_pending_clipboard_clear(
    config_manager: &ConfigManager,
    pasteboard_service: Option<&Arc<PasteboardService>>,
    pending_clipboard_clear: &mut Option<PendingClipboardClear>,
    retry_backoffs: &'static [Duration],
) {
    let Some(pending) = pending_clipboard_clear.take() else {
        return;
    };
    if !is_clear_system_clipboard_active(config_manager) {
        return;
    }
    let Some(pb) = pasteboard_service else {
        return;
    };
    match pb
        .retry_clear_if_matches(pending.paste_id, pending.expected_change_count)
        .await
    {
        ClearClipboardAttempt::Cleared | ClearClipboardAttempt::NotMatchedOrChanged => {}
        ClearClipboardAttempt::RetryableFailure {
            paste_id,
            expected_change_count,
        } => {
            if let Some(&delay) = retry_backoffs.get(pending.attempts) {
                *pending_clipboard_clear = Some(PendingClipboardClear {
                    paste_id,
                    expected_change_count,
                    attempts: pending.attempts + 1,
                    next_attempt_at: tokio::time::Instant::now() + delay,
                });
            } else {
                warn!(
                    paste_id,
                    attempts = pending.attempts,
                    "Exhausted bounded retries clearing expired system clipboard item"
                );
            }
        }
    }
}

async fn sleep_until_optional(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(instant) => tokio::time::sleep_until(instant).await,
        None => std::future::pending().await,
    }
}

async fn wait_config_change(
    enabled: bool,
    rx: &mut tokio::sync::watch::Receiver<(u64, crate::config::AppConfig)>,
) -> bool {
    if !enabled {
        return std::future::pending().await;
    }
    rx.changed().await.is_ok()
}

async fn wait_paste_change(enabled: bool, rx: &mut tokio::sync::watch::Receiver<u64>) -> bool {
    if !enabled {
        return std::future::pending().await;
    }
    rx.changed().await.is_ok()
}

/// Runs one short-lived text expiration pass (soft-delete + immediate physical deletion + optional
/// system clipboard clear) and returns the next exact deadline instant, or `None` when idle.
#[allow(clippy::too_many_arguments)]
async fn run_text_expiry_cycle(
    clean_lock: &Arc<Mutex<()>>,
    paste_dao: &Arc<SqlPasteDao>,
    task_dao: &Arc<SqlTaskDao>,
    config_manager: &Arc<ConfigManager>,
    pasteboard_service: Option<&Arc<PasteboardService>>,
    paste_changes_rx: &mut tokio::sync::watch::Receiver<u64>,
    pending_clipboard_clear: &mut Option<PendingClipboardClear>,
    retry_backoffs: &'static [Duration],
    #[cfg(test)] now_offset_ms: &ClockOffset,
) -> Option<tokio::time::Instant> {
    let _guard = clean_lock.lock().await;
    let pdao = paste_dao.clone();
    let tdao = task_dao.clone();
    let cm = config_manager.clone();
    #[cfg(test)]
    let cycle_offset = now_offset_ms.clone();
    let result = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        let now = current_scheduler_time_ms(&cycle_offset);
        #[cfg(not(test))]
        let now = current_scheduler_time_ms();
        let clear_clipboard = cm
            .current()
            .storage
            .expiration_cleanup
            .clear_system_clipboard;
        let expired_ids = run_text_expiration_cleanup(&pdao, &cm, now)?;
        if !expired_ids.is_empty() {
            let reclaimed = drain_delete_paste_tasks(&pdao, &tdao)?;
            info!(
                expired = expired_ids.len(),
                reclaimed, "Text expiration cleanup removed expired items"
            );
        }
        let observed_rev = pdao.database().paste_change_revision();
        #[cfg(test)]
        let after_now = current_scheduler_time_ms(&cycle_offset);
        #[cfg(not(test))]
        let after_now = current_scheduler_time_ms();
        let next_delay = compute_next_text_expiry_delay(&pdao, &cm, after_now)?;
        Ok::<(Vec<i64>, bool, Option<Duration>, u64), crosspaste_storage::Error>((
            expired_ids,
            clear_clipboard,
            next_delay,
            observed_rev,
        ))
    })
    .await;

    match result {
        Ok(Ok((expired_ids, clear_clipboard, next_delay, observed_rev))) => {
            // Only mark our observed revision as seen so any concurrent insert after
            // `observed_rev` still wakes the scheduler on the next select iteration.
            if *paste_changes_rx.borrow() == observed_rev {
                paste_changes_rx.borrow_and_update();
            }
            handle_expired_clipboard_clear(
                clear_clipboard,
                &expired_ids,
                pasteboard_service,
                pending_clipboard_clear,
                retry_backoffs,
            )
            .await;
            next_delay.and_then(|wait| tokio::time::Instant::now().checked_add(wait))
        }
        Ok(Err(err)) => {
            error!(%err, "Error in text expiration cleanup cycle");
            Some(tokio::time::Instant::now() + ERROR_RETRY_INTERVAL)
        }
        Err(err) => {
            error!(%err, "Text expiration cleanup task panicked");
            Some(tokio::time::Instant::now() + ERROR_RETRY_INTERVAL)
        }
    }
}

type PendingDeleteHandles = HashMap<i64, Vec<(u64, AbortHandle)>>;

/// Manages delayed cut-paste deletions (`DELAYED_DELETE_PASTE_TASK`), including restart recovery,
/// undo cancellation, and clean shutdown aborting.
pub struct DelayedDeleteCoordinator {
    paste_dao: Arc<SqlPasteDao>,
    task_dao: Arc<SqlTaskDao>,
    next_token: std::sync::atomic::AtomicU64,
    pending: Arc<StdMutex<PendingDeleteHandles>>,
}

impl DelayedDeleteCoordinator {
    pub fn new(paste_dao: Arc<SqlPasteDao>, task_dao: Arc<SqlTaskDao>) -> Self {
        Self {
            paste_dao,
            task_dao,
            next_token: std::sync::atomic::AtomicU64::new(1),
            pending: Arc::new(StdMutex::new(HashMap::new())),
        }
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
                    if let Ok(Some(_)) = paste_dao.get_delete_paste_data(paste_id) {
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

    #[test]
    fn text_retention_options_include_short_presets_and_reduce_custom_minutes() {
        assert_eq!(TEXT_RETENTION_OPTIONS[0].minutes, 0);
        assert_eq!(TEXT_RETENTION_OPTIONS[0].unit_key, "forever");
        assert!(TEXT_RETENTION_OPTIONS.iter().any(|o| o.minutes == 1));
        assert!(TEXT_RETENTION_OPTIONS.iter().any(|o| o.minutes == 5));
        assert!(TEXT_RETENTION_OPTIONS.iter().any(|o| o.minutes == 30));

        assert_eq!(
            text_retention_option_for_minutes(-10),
            TEXT_RETENTION_OPTIONS[0]
        );
        assert_eq!(
            text_retention_option_for_minutes(999_999),
            TextRetentionOption {
                minutes: MAX_TEXT_RETENTION_MINUTES,
                quantity: 1,
                unit_key: "year",
            }
        );
        assert_eq!(
            text_retention_option_for_minutes(7),
            TextRetentionOption {
                minutes: 7,
                quantity: 7,
                unit_key: "minute",
            }
        );
        assert_eq!(
            text_retention_option_for_minutes(120),
            TextRetentionOption {
                minutes: 120,
                quantity: 2,
                unit_key: "hour",
            }
        );
        assert_eq!(
            text_retention_option_for_minutes(2_880),
            TextRetentionOption {
                minutes: 2_880,
                quantity: 2,
                unit_key: "day",
            }
        );

        let with_custom = text_retention_options_for_value(7);
        assert_eq!(with_custom.len(), TEXT_RETENTION_OPTIONS.len() + 1);
        assert!(
            with_custom
                .windows(2)
                .all(|pair| pair[0].minutes < pair[1].minutes)
        );
        assert!(with_custom.iter().any(|o| o.minutes == 7));
        assert_eq!(
            text_retention_options_for_value(5).len(),
            TEXT_RETENTION_OPTIONS.len()
        );
    }

    #[test]
    fn text_expiration_respects_minute_boundaries_types_and_tag_protection() {
        let now = 1_700_000_000_000i64;
        let mut cfg = AppConfig::default();
        cfg.storage.expiration_cleanup.enabled = true;
        cfg.storage.expiration_cleanup.text_retention_minutes = 5;
        cfg.storage.threshold_cleanup.enabled = false;
        let f = Fixture::new(cfg);

        // Exact boundary: age == 5 minutes -> expires; age == 5 minutes - 1 ms -> kept.
        let exact_expired_text = f.insert_item(PasteType::TEXT, 6, now - 5 * MILLIS_PER_MINUTE);
        let just_under_text = f.insert_item(PasteType::TEXT, 6, now - 5 * MILLIS_PER_MINUTE + 1);
        // 6-digit 2FA codes become PasteType::COLOR; browser/mail text becomes HTML/RTF; magic links become URL.
        let expired_color_2fa = f.insert_item(PasteType::COLOR, 6, now - 6 * MILLIS_PER_MINUTE);
        let expired_html = f.insert_item(PasteType::HTML, 12, now - 6 * MILLIS_PER_MINUTE);
        let expired_rtf = f.insert_item(PasteType::RTF, 12, now - 6 * MILLIS_PER_MINUTE);
        let expired_url = f.insert_item(PasteType::URL, 24, now - 6 * MILLIS_PER_MINUTE);
        // Tagged text is strictly protected even when older than retention.
        let tagged_old_text = f.insert_item(PasteType::TEXT, 6, now - 60 * MILLIS_PER_MINUTE);
        let tag_id = f.tag_dao.create_paste_tag("Favorite", 0xFF00AA).unwrap();
        f.tag_dao
            .switch_pin_paste_tag(tagged_old_text, tag_id)
            .unwrap();
        // Images & files are governed only by their own day-based retention, never by text retention.
        let fresh_img = f.insert_item(PasteType::IMAGE, 100, now - 60 * MILLIS_PER_MINUTE);
        let fresh_file = f.insert_item(PasteType::FILE, 200, now - 60 * MILLIS_PER_MINUTE);
        // Loading text row must not be prematurely expired.
        let loading_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "loading".into(),
                None,
            ))),
            size: 7,
            hash: "h-loading-text".into(),
            create_time: now - 60 * MILLIS_PER_MINUTE,
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };
        let loading_id = f
            .paste_dao
            .create_paste_data(&loading_paste, Some(paste_state::LOADING))
            .unwrap();

        let expired_ids =
            run_text_expiration_cleanup(&f.paste_dao, &f.config_manager, now).unwrap();
        assert_eq!(expired_ids.len(), 5);
        for id in [
            exact_expired_text,
            expired_color_2fa,
            expired_html,
            expired_rtf,
            expired_url,
        ] {
            assert!(expired_ids.contains(&id), "expected paste {id} to expire");
            assert!(f.paste_dao.get_no_delete_paste_data(id).unwrap().is_none());
        }
        for kept in [
            just_under_text,
            tagged_old_text,
            fresh_img,
            fresh_file,
            loading_id,
        ] {
            assert!(
                f.paste_dao
                    .get_no_delete_paste_data(kept)
                    .unwrap()
                    .is_some(),
                "expected paste {kept} to be preserved"
            );
        }

        // Next deadline points cleanly to `just_under_text` (1ms remaining, clamped to MIN_TEXT_EXPIRY_SLEEP).
        let delay = compute_next_text_expiry_delay(&f.paste_dao, &f.config_manager, now).unwrap();
        assert_eq!(delay, Some(MIN_TEXT_EXPIRY_SLEEP));
    }

    #[test]
    fn text_expiration_is_noop_when_disabled_or_zero_and_idle_delay_is_none() {
        let now = 1_700_000_000_000i64;
        let mut cfg = AppConfig::default();
        cfg.storage.expiration_cleanup.enabled = true;
        cfg.storage.expiration_cleanup.text_retention_minutes = 0;
        let f = Fixture::new(cfg);
        let old_text = f.insert_item(PasteType::TEXT, 10, now - 30 * MILLIS_PER_DAY);

        assert!(
            run_text_expiration_cleanup(&f.paste_dao, &f.config_manager, now)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            compute_next_text_expiry_delay(&f.paste_dao, &f.config_manager, now).unwrap(),
            None
        );
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(old_text)
                .unwrap()
                .is_some()
        );

        // Master switch off disables text expiration even if textRetentionMinutes > 0.
        f.config_manager
            .update(|c| {
                c.storage.expiration_cleanup.enabled = false;
                c.storage.expiration_cleanup.text_retention_minutes = 1;
            })
            .unwrap();
        assert!(
            run_text_expiration_cleanup(&f.paste_dao, &f.config_manager, now)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            compute_next_text_expiry_delay(&f.paste_dao, &f.config_manager, now).unwrap(),
            None
        );

        // When enabled with no untagged text candidates (only tagged), next delay is None (zero polling).
        let tag_id = f.tag_dao.create_paste_tag("Keep", 0x112233).unwrap();
        f.tag_dao.switch_pin_paste_tag(old_text, tag_id).unwrap();
        f.config_manager
            .update(|c| {
                c.storage.expiration_cleanup.enabled = true;
                c.storage.expiration_cleanup.text_retention_minutes = 1;
            })
            .unwrap();
        assert_eq!(
            compute_next_text_expiry_delay(&f.paste_dao, &f.config_manager, now).unwrap(),
            None
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clean_scheduler_wakes_on_config_change_purges_fts_and_clears_matching_clipboard_only()
    {
        use crate::paste::paste_release_service::PasteReleaseService;
        use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
        use crate::paste::plugin::type_plugin::PasteWriteScope;
        use crate::paste::source_exclusion::DesktopSourceExclusionService;
        use crate::paste::transferable_consumer::TransferableConsumer;
        use crate::paste::transferable_producer::TransferableProducer;
        use crosspaste_platform::pasteboard::{
            ActiveApp, ClearClipboardOutcome, Pasteboard, PasteboardChange, PasteboardContents,
            RemoteSource, Representation,
        };
        use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

        struct MockPasteboard {
            count: AtomicI64,
            cleared_calls: AtomicUsize,
            contents: StdMutex<Option<PasteboardContents>>,
        }

        impl MockPasteboard {
            fn new() -> Self {
                Self {
                    count: AtomicI64::new(10),
                    cleared_calls: AtomicUsize::new(0),
                    contents: StdMutex::new(None),
                }
            }

            fn simulate_external_copy(&self, text: &str) -> i64 {
                *self.contents.lock().unwrap() = Some(PasteboardContents {
                    representations: vec![Representation::Text(text.to_owned())],
                });
                self.count.fetch_add(1, Ordering::SeqCst) + 1
            }
        }

        impl Pasteboard for MockPasteboard {
            fn change_count(&self) -> i64 {
                self.count.load(Ordering::SeqCst)
            }

            fn change(&self, _known: i64) -> PasteboardChange {
                PasteboardChange {
                    change_count: self.change_count(),
                    remote: RemoteSource::Local,
                    from_crosspaste: false,
                    concealed: false,
                    types: Vec::new(),
                }
            }

            fn read(&self) -> Option<PasteboardContents> {
                self.contents.lock().unwrap().clone()
            }

            fn active_app(&self) -> Option<ActiveApp> {
                None
            }

            fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
                *self.contents.lock().unwrap() = Some(contents.clone());
                Some(self.count.fetch_add(1, Ordering::SeqCst) + 1)
            }

            fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
                if self
                    .count
                    .compare_exchange(
                        expected_change_count,
                        expected_change_count + 1,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_ok()
                {
                    self.cleared_calls.fetch_add(1, Ordering::SeqCst);
                    *self.contents.lock().unwrap() = None;
                    ClearClipboardOutcome::Cleared(expected_change_count + 1)
                } else {
                    ClearClipboardOutcome::Changed
                }
            }
        }

        let mut cfg = AppConfig::default();
        cfg.storage.expiration_cleanup.enabled = true;
        cfg.storage.expiration_cleanup.text_retention_minutes = 0; // start disabled
        cfg.storage.expiration_cleanup.clear_system_clipboard = true;
        cfg.storage.threshold_cleanup.enabled = false;
        let f = Fixture::new(cfg);

        let mock_pb = Arc::new(MockPasteboard::new());
        let release = Arc::new(PasteReleaseService::new(
            f.paste_dao.clone(),
            f.provider.clone(),
            Vec::new(),
        ));
        let consumer = Arc::new(TransferableConsumer::new(
            "local".into(),
            f.paste_dao.clone(),
            release,
            Vec::new(),
        ));
        let producer = Arc::new(TransferableProducer::new(vec![Arc::new(
            crate::paste::plugin::type_plugin::DesktopTextTypePlugin,
        )]));
        let pb_service = Arc::new(PasteboardService::new(
            mock_pb.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::default(),
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 10,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
                content_types: Default::default(),
            },
        ));

        let now = now_epoch_millis();
        let secret_item = PasteItem::Text(create::text(Vec::new(), "otp994821".into(), None));
        let secret_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: Some(secret_item.clone()),
            size: 9,
            hash: "h-otp994821".into(),
            create_time: now - 2 * MILLIS_PER_MINUTE,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let secret_id = f
            .paste_dao
            .create_paste_data(&secret_paste, Some(paste_state::LOADED))
            .unwrap();
        assert!(
            pb_service
                .try_write_pasteboard_item_with_id(Some(secret_id), &secret_item, true)
                .await
        );
        assert!(mock_pb.read().is_some());

        let mut scheduler = CleanScheduler::new(
            f.paste_dao.clone(),
            f.task_dao.clone(),
            f.config_manager.clone(),
        )
        .with_pasteboard_service(Some(pb_service.clone()));
        scheduler.start();

        // Enable 1-minute text expiration dynamically; scheduler wakes immediately via config watch.
        f.config_manager
            .update(|c| {
                c.storage.expiration_cleanup.text_retention_minutes = 1;
            })
            .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let gone_active = f
                .paste_dao
                .get_no_delete_paste_data(secret_id)
                .unwrap()
                .is_none();
            let gone_deleted = f
                .paste_dao
                .get_delete_paste_data(secret_id)
                .unwrap()
                .is_none();
            let cleared = mock_pb.cleared_calls.load(Ordering::SeqCst) == 1;
            if gone_active && gone_deleted && cleared {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected expired text to be physically purged and clipboard cleared"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(mock_pb.read().is_none());
        // Verify FTS5 index was also purged.
        let fts_hits = f
            .paste_dao
            .search_paste_data(&crosspaste_storage::paste::PasteSearch::new(
                vec!["otp994821".into()],
                10,
            ))
            .unwrap();
        assert!(fts_hits.is_empty());

        // Now insert another expired item, write it to clipboard, then simulate user copying new
        // content externally: history must expire, but the newer OS clipboard MUST NOT be cleared.
        let second_item = PasteItem::Text(create::text(Vec::new(), "otp111222".into(), None));
        let second_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: Some(second_item.clone()),
            size: 9,
            hash: "h-otp111222".into(),
            create_time: now_epoch_millis() - 2 * MILLIS_PER_MINUTE,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let second_id = f
            .paste_dao
            .create_paste_data(&second_paste, Some(paste_state::LOADED))
            .unwrap();
        assert!(
            pb_service
                .try_write_pasteboard_item_with_id(Some(second_id), &second_item, true)
                .await
        );
        mock_pb.simulate_external_copy("brand-new-user-copy");

        let deadline2 = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if f.paste_dao
                .get_no_delete_paste_data(second_id)
                .unwrap()
                .is_none()
                && f.paste_dao
                    .get_delete_paste_data(second_id)
                    .unwrap()
                    .is_none()
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline2,
                "expected second expired text to be purged via paste_changes wakeup"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(mock_pb.cleared_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            mock_pb.read().unwrap().representations,
            vec![Representation::Text("brand-new-user-copy".into())]
        );

        scheduler.stop().await;
    }

    #[tokio::test]
    async fn clean_scheduler_system_wake_immediately_expires_items_past_wall_clock() {
        use crate::paste::paste_release_service::PasteReleaseService;
        use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
        use crate::paste::plugin::type_plugin::PasteWriteScope;
        use crate::paste::source_exclusion::DesktopSourceExclusionService;
        use crate::paste::transferable_consumer::TransferableConsumer;
        use crate::paste::transferable_producer::TransferableProducer;
        use crosspaste_platform::pasteboard::{
            ActiveApp, ClearClipboardOutcome, Pasteboard, PasteboardChange, PasteboardContents,
            RemoteSource,
        };
        use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

        struct WakeMockPasteboard {
            count: AtomicI64,
            cleared_calls: AtomicUsize,
            contents: StdMutex<Option<PasteboardContents>>,
        }

        impl Pasteboard for WakeMockPasteboard {
            fn change_count(&self) -> i64 {
                self.count.load(Ordering::SeqCst)
            }
            fn change(&self, _known: i64) -> PasteboardChange {
                PasteboardChange {
                    change_count: self.change_count(),
                    remote: RemoteSource::Local,
                    from_crosspaste: false,
                    concealed: false,
                    types: Vec::new(),
                }
            }
            fn read(&self) -> Option<PasteboardContents> {
                self.contents.lock().unwrap().clone()
            }
            fn active_app(&self) -> Option<ActiveApp> {
                None
            }
            fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
                *self.contents.lock().unwrap() = Some(contents.clone());
                Some(self.count.fetch_add(1, Ordering::SeqCst) + 1)
            }
            fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
                if self
                    .count
                    .compare_exchange(
                        expected_change_count,
                        expected_change_count + 1,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_ok()
                {
                    self.cleared_calls.fetch_add(1, Ordering::SeqCst);
                    *self.contents.lock().unwrap() = None;
                    ClearClipboardOutcome::Cleared(expected_change_count + 1)
                } else {
                    ClearClipboardOutcome::Changed
                }
            }
        }

        let mut cfg = AppConfig::default();
        cfg.storage.expiration_cleanup.enabled = true;
        cfg.storage.expiration_cleanup.text_retention_minutes = 1;
        cfg.storage.expiration_cleanup.clear_system_clipboard = true;
        cfg.storage.threshold_cleanup.enabled = false;
        let f = Fixture::new(cfg);

        let mock_pb = Arc::new(WakeMockPasteboard {
            count: AtomicI64::new(10),
            cleared_calls: AtomicUsize::new(0),
            contents: StdMutex::new(None),
        });
        let release = Arc::new(PasteReleaseService::new(
            f.paste_dao.clone(),
            f.provider.clone(),
            Vec::new(),
        ));
        let consumer = Arc::new(TransferableConsumer::new(
            "local".into(),
            f.paste_dao.clone(),
            release,
            Vec::new(),
        ));
        let producer = Arc::new(TransferableProducer::new(vec![Arc::new(
            crate::paste::plugin::type_plugin::DesktopTextTypePlugin,
        )]));
        let pb_service = Arc::new(PasteboardService::new(
            mock_pb.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::default(),
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 10,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
                content_types: Default::default(),
            },
        ));

        // Create a fresh item (~50s remaining before expiry) so the scheduler arms a long
        // monotonic timer.
        let now = now_epoch_millis();
        let item = PasteItem::Text(create::text(Vec::new(), "wake-otp-778899".into(), None));
        let paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: Some(item.clone()),
            size: 15,
            hash: "h-wake-otp".into(),
            create_time: now - 10_000,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let paste_id = f
            .paste_dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap();
        assert!(
            pb_service
                .try_write_pasteboard_item_with_id(Some(paste_id), &item, true)
                .await
        );

        let clock_offset = Arc::new(AtomicI64::new(0));
        let mut scheduler = CleanScheduler::new(
            f.paste_dao.clone(),
            f.task_dao.clone(),
            f.config_manager.clone(),
        )
        .with_pasteboard_service(Some(pb_service))
        .with_clock_offset(clock_offset.clone());
        scheduler.start();
        // Give the initial tick a moment to arm the ~50s monotonic deadline.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(paste_id)
                .unwrap()
                .is_some()
        );

        // Simulate OS suspend/resume where wall clock advanced by 5 minutes while the paused
        // monotonic timer still has ~50s left and no DB/config events occur.
        clock_offset.store(5 * MILLIS_PER_MINUTE, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(paste_id)
                .unwrap()
                .is_some(),
            "monotonic timer alone should still be sleeping before wake notification"
        );

        scheduler.notify_system_wake();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let gone = f
                .paste_dao
                .get_no_delete_paste_data(paste_id)
                .unwrap()
                .is_none()
                && f.paste_dao
                    .get_delete_paste_data(paste_id)
                    .unwrap()
                    .is_none();
            if gone && mock_pb.cleared_calls.load(Ordering::SeqCst) == 1 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "notify_system_wake should immediately purge wall-clock expired text and clear clipboard"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(mock_pb.read().is_none());
        scheduler.stop().await;
    }

    #[tokio::test]
    async fn clean_scheduler_retries_transient_clipboard_clear_and_aborts_if_superseded() {
        use crate::paste::paste_release_service::PasteReleaseService;
        use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
        use crate::paste::plugin::type_plugin::PasteWriteScope;
        use crate::paste::source_exclusion::DesktopSourceExclusionService;
        use crate::paste::transferable_consumer::TransferableConsumer;
        use crate::paste::transferable_producer::TransferableProducer;
        use crosspaste_platform::pasteboard::{
            ActiveApp, ClearClipboardOutcome, Pasteboard, PasteboardChange, PasteboardContents,
            RemoteSource, Representation,
        };
        use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

        static FAST_BACKOFFS: &[Duration] = &[
            Duration::from_millis(20),
            Duration::from_millis(20),
            Duration::from_millis(20),
        ];

        struct FlakyPasteboard {
            count: AtomicI64,
            transient_failures_left: AtomicUsize,
            clear_attempts: AtomicUsize,
            cleared_calls: AtomicUsize,
            contents: StdMutex<Option<PasteboardContents>>,
        }

        impl FlakyPasteboard {
            fn simulate_external_copy(&self, text: &str) -> i64 {
                *self.contents.lock().unwrap() = Some(PasteboardContents {
                    representations: vec![Representation::Text(text.to_owned())],
                });
                self.count.fetch_add(1, Ordering::SeqCst) + 1
            }
        }

        impl Pasteboard for FlakyPasteboard {
            fn change_count(&self) -> i64 {
                self.count.load(Ordering::SeqCst)
            }
            fn change(&self, _known: i64) -> PasteboardChange {
                PasteboardChange {
                    change_count: self.change_count(),
                    remote: RemoteSource::Local,
                    from_crosspaste: false,
                    concealed: false,
                    types: Vec::new(),
                }
            }
            fn read(&self) -> Option<PasteboardContents> {
                self.contents.lock().unwrap().clone()
            }
            fn active_app(&self) -> Option<ActiveApp> {
                None
            }
            fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
                *self.contents.lock().unwrap() = Some(contents.clone());
                Some(self.count.fetch_add(1, Ordering::SeqCst) + 1)
            }
            fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
                self.clear_attempts.fetch_add(1, Ordering::SeqCst);
                if self.count.load(Ordering::SeqCst) != expected_change_count {
                    return ClearClipboardOutcome::Changed;
                }
                let mut remaining = self.transient_failures_left.load(Ordering::SeqCst);
                while remaining > 0 {
                    match self.transient_failures_left.compare_exchange(
                        remaining,
                        remaining - 1,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    ) {
                        Ok(_) => return ClearClipboardOutcome::TemporaryFailure,
                        Err(actual) => remaining = actual,
                    }
                }
                if self
                    .count
                    .compare_exchange(
                        expected_change_count,
                        expected_change_count + 1,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_ok()
                {
                    self.cleared_calls.fetch_add(1, Ordering::SeqCst);
                    *self.contents.lock().unwrap() = None;
                    ClearClipboardOutcome::Cleared(expected_change_count + 1)
                } else {
                    ClearClipboardOutcome::Changed
                }
            }
        }

        let mut cfg = AppConfig::default();
        cfg.storage.expiration_cleanup.enabled = true;
        cfg.storage.expiration_cleanup.text_retention_minutes = 1;
        cfg.storage.expiration_cleanup.clear_system_clipboard = true;
        cfg.storage.threshold_cleanup.enabled = false;
        let f = Fixture::new(cfg);

        // Part 1: first two OS clear attempts fail transiently (e.g. Windows clipboard lock),
        // third attempt succeeds once unlocked even though the DB row is already purged.
        let mock_pb = Arc::new(FlakyPasteboard {
            count: AtomicI64::new(10),
            transient_failures_left: AtomicUsize::new(2),
            clear_attempts: AtomicUsize::new(0),
            cleared_calls: AtomicUsize::new(0),
            contents: StdMutex::new(None),
        });
        let release = Arc::new(PasteReleaseService::new(
            f.paste_dao.clone(),
            f.provider.clone(),
            Vec::new(),
        ));
        let consumer = Arc::new(TransferableConsumer::new(
            "local".into(),
            f.paste_dao.clone(),
            release,
            Vec::new(),
        ));
        let producer = Arc::new(TransferableProducer::new(vec![Arc::new(
            crate::paste::plugin::type_plugin::DesktopTextTypePlugin,
        )]));
        let pb_service = Arc::new(PasteboardService::new(
            mock_pb.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::default(),
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 10,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
                content_types: Default::default(),
            },
        ));

        let item1 = PasteItem::Text(create::text(Vec::new(), "retry-otp-1".into(), None));
        let paste1 = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: Some(item1.clone()),
            size: 11,
            hash: "h-retry-otp-1".into(),
            create_time: now_epoch_millis() - 2 * MILLIS_PER_MINUTE,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let id1 = f
            .paste_dao
            .create_paste_data(&paste1, Some(paste_state::LOADED))
            .unwrap();
        assert!(
            pb_service
                .try_write_pasteboard_item_with_id(Some(id1), &item1, true)
                .await
        );

        let mut scheduler = CleanScheduler::new(
            f.paste_dao.clone(),
            f.task_dao.clone(),
            f.config_manager.clone(),
        )
        .with_pasteboard_service(Some(pb_service.clone()))
        .with_clipboard_retry_backoffs(FAST_BACKOFFS);
        scheduler.start();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if mock_pb.cleared_calls.load(Ordering::SeqCst) == 1
                && f.paste_dao.get_no_delete_paste_data(id1).unwrap().is_none()
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected bounded retries to clear clipboard after transient failures"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(mock_pb.clear_attempts.load(Ordering::SeqCst), 3);
        assert!(mock_pb.read().is_none());

        // Part 2: transient failure followed by a new user copy before retry must stop retrying
        // and leave the newer user copy untouched.
        mock_pb.transient_failures_left.store(5, Ordering::SeqCst);
        let attempts_before = mock_pb.clear_attempts.load(Ordering::SeqCst);
        let item2 = PasteItem::Text(create::text(Vec::new(), "retry-otp-2".into(), None));
        let paste2 = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: Some(item2.clone()),
            size: 11,
            hash: "h-retry-otp-2".into(),
            create_time: now_epoch_millis() - 2 * MILLIS_PER_MINUTE,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let id2 = f
            .paste_dao
            .create_paste_data(&paste2, Some(paste_state::LOADED))
            .unwrap();
        assert!(
            pb_service
                .try_write_pasteboard_item_with_id(Some(id2), &item2, true)
                .await
        );

        let wait_first_attempt = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if mock_pb.clear_attempts.load(Ordering::SeqCst) > attempts_before {
                break;
            }
            assert!(tokio::time::Instant::now() < wait_first_attempt);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        mock_pb.simulate_external_copy("user-copied-newer-content");

        // Wait past the backoff window and verify the retry aborted cleanly as Changed.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(mock_pb.cleared_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            mock_pb.read().unwrap().representations,
            vec![Representation::Text("user-copied-newer-content".into())]
        );

        scheduler.stop().await;
    }
}
