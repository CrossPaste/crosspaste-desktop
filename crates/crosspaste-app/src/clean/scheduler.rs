//! Event-driven background scheduler for automatic cleanup, text expiration, and clipboard clearing.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::task::{PasteTaskExtraInfo, SqlTaskDao, task_type};
use tokio::sync::{Mutex, Notify, oneshot};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use crate::config::ConfigManager;
use crate::paste::pasteboard_service::{ClearClipboardAttempt, PasteboardService};

use super::{
    clamp_text_retention_minutes, compute_next_text_expiry_delay, drain_delete_paste_tasks,
    run_paste_cleanup_detailed, run_task_cleanup, run_text_expiration_cleanup,
};

const CLEAN_INTERVAL: Duration = Duration::from_secs(5 * 60);
const ERROR_RETRY_INTERVAL: Duration = Duration::from_secs(60);
/// Bounded exponential backoff schedule when clearing the OS system clipboard fails transiently
/// (for example, Windows `OpenClipboard` lock contention held by another app).
const CLIPBOARD_CLEAR_RETRY_BACKOFFS: &[Duration] = &[
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];

#[cfg(test)]
pub(super) type ClockOffset = Arc<std::sync::atomic::AtomicI64>;

#[cfg(test)]
pub(super) type FailFollowupOnce = Arc<std::sync::atomic::AtomicBool>;

#[cfg(test)]
fn maybe_inject_followup_error(flag: &FailFollowupOnce) -> Result<(), crosspaste_storage::Error> {
    if flag.swap(false, std::sync::atomic::Ordering::AcqRel) {
        return Err(crosspaste_storage::Error::InvalidQuery);
    }
    Ok(())
}

struct CleanCycleOutput {
    expired_text_ids: Vec<i64>,
    clear_clipboard: bool,
    next_delay: Option<Duration>,
    observed_rev: Option<u64>,
    followup_err: Option<crosspaste_storage::Error>,
}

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
    #[cfg(test)]
    fail_followup_once: FailFollowupOnce,
    #[cfg(test)]
    clean_interval: Duration,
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
            #[cfg(test)]
            fail_followup_once: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(test)]
            clean_interval: CLEAN_INTERVAL,
            clean_lock: Arc::new(Mutex::new(())),
            drain_notify: Arc::new(Notify::new()),
            wake_notify: Arc::new(Notify::new()),
            stop_tx: None,
            handle: None,
        }
    }

    #[cfg(test)]
    pub(super) fn with_clipboard_retry_backoffs(mut self, backoffs: &'static [Duration]) -> Self {
        self.clipboard_retry_backoffs = backoffs;
        self
    }

    #[cfg(test)]
    pub(super) fn with_clock_offset(mut self, now_offset_ms: ClockOffset) -> Self {
        self.now_offset_ms = now_offset_ms;
        self
    }

    #[cfg(test)]
    pub(super) fn with_fail_followup_once(mut self, fail_followup_once: FailFollowupOnce) -> Self {
        self.fail_followup_once = fail_followup_once;
        self
    }

    #[cfg(test)]
    pub(super) fn with_clean_interval(mut self, clean_interval: Duration) -> Self {
        self.clean_interval = clean_interval;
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
        #[cfg(test)]
        let fail_followup_once = self.fail_followup_once.clone();
        #[cfg(test)]
        let clean_interval = self.clean_interval;
        #[cfg(not(test))]
        let clean_interval = CLEAN_INTERVAL;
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
                            #[cfg(test)]
                            &fail_followup_once,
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
                            #[cfg(test)]
                            &fail_followup_once,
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
                            #[cfg(test)]
                            &fail_followup_once,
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
                            #[cfg(test)]
                            &fail_followup_once,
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
                        #[cfg(test)]
                        let tick_fail_followup = fail_followup_once.clone();
                        let tick_result = tokio::task::spawn_blocking(move || {
                            #[cfg(test)]
                            let now = current_scheduler_time_ms(&tick_offset);
                            #[cfg(not(test))]
                            let now = current_scheduler_time_ms();
                            let cfg = cm.current();
                            let empty_extra = PasteTaskExtraInfo::Base(Default::default());
                            let mut expired_text_ids = Vec::new();
                            let mut clear_clipboard = false;
                            let mut cleanup_err: Option<crosspaste_storage::Error> = None;
                            if cfg.storage.expiration_cleanup.enabled
                                || cfg.storage.threshold_cleanup.enabled
                            {
                                let clean_task_id = tdao.create_task(
                                    None,
                                    task_type::CLEAN_PASTE_TASK,
                                    &empty_extra,
                                )?;
                                let _ = tdao.executing_task(clean_task_id);
                                let outcome = run_paste_cleanup_detailed(&pdao, &cm, now);
                                expired_text_ids = outcome.expired_text_paste_ids;
                                clear_clipboard = outcome.clear_system_clipboard;
                                if let Some(err) = outcome.error {
                                    let _ = tdao.failure_task(clean_task_id, false, None);
                                    cleanup_err = Some(err);
                                } else {
                                    let _ = tdao.success_task(clean_task_id, None);
                                    if outcome.queued_count > 0 {
                                        info!(
                                            queued = outcome.queued_count,
                                            "Automatic paste cleanup queued deletions"
                                        );
                                    }
                                }
                            }
                            if let Some(err) = cleanup_err {
                                return Ok(CleanCycleOutput {
                                    expired_text_ids,
                                    clear_clipboard,
                                    next_delay: None,
                                    observed_rev: None,
                                    followup_err: Some(err),
                                });
                            }
                            let followup = (|| -> Result<(Option<Duration>, u64), crosspaste_storage::Error> {
                                #[cfg(test)]
                                maybe_inject_followup_error(&tick_fail_followup)?;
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
                                Ok((next_delay, observed_rev))
                            })();
                            let (next_delay, observed_rev, followup_err) = match followup {
                                Ok((next_delay, observed_rev)) => {
                                    (next_delay, Some(observed_rev), None)
                                }
                                Err(err) => (None, None, Some(err)),
                            };
                            Ok::<CleanCycleOutput, crosspaste_storage::Error>(CleanCycleOutput {
                                expired_text_ids,
                                clear_clipboard,
                                next_delay,
                                observed_rev,
                                followup_err,
                            })
                        }).await;

                        text_expiration_active = is_text_expiration_active(&config_manager);
                        if !is_clear_system_clipboard_active(&config_manager) {
                            pending_clipboard_clear = None;
                        }
                        match tick_result {
                            Ok(Ok(out)) => {
                                if let Some(observed_rev) = out.observed_rev
                                    && *paste_changes_rx.borrow() == observed_rev
                                {
                                    paste_changes_rx.borrow_and_update();
                                }
                                handle_expired_clipboard_clear(
                                    out.clear_clipboard,
                                    &out.expired_text_ids,
                                    pasteboard_service.as_ref(),
                                    &mut pending_clipboard_clear,
                                    clipboard_retry_backoffs,
                                )
                                .await;
                                if let Some(err) = out.followup_err {
                                    error!(%err, "Unexpected error in clean scheduler cycle");
                                    next_tick = tokio::time::Instant::now() + ERROR_RETRY_INTERVAL;
                                } else {
                                    next_text_expiry = out
                                        .next_delay
                                        .and_then(|wait| tokio::time::Instant::now().checked_add(wait));
                                    next_tick = tokio::time::Instant::now() + clean_interval;
                                }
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
    #[cfg(test)] fail_followup_once: &FailFollowupOnce,
) -> Option<tokio::time::Instant> {
    let _guard = clean_lock.lock().await;
    let pdao = paste_dao.clone();
    let tdao = task_dao.clone();
    let cm = config_manager.clone();
    #[cfg(test)]
    let cycle_offset = now_offset_ms.clone();
    #[cfg(test)]
    let cycle_fail_followup = fail_followup_once.clone();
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
        let followup = (|| -> Result<(Option<Duration>, u64), crosspaste_storage::Error> {
            #[cfg(test)]
            maybe_inject_followup_error(&cycle_fail_followup)?;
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
            Ok((next_delay, observed_rev))
        })();
        let (next_delay, observed_rev, followup_err) = match followup {
            Ok((next_delay, observed_rev)) => (next_delay, Some(observed_rev), None),
            Err(err) => (None, None, Some(err)),
        };
        Ok::<CleanCycleOutput, crosspaste_storage::Error>(CleanCycleOutput {
            expired_text_ids: expired_ids,
            clear_clipboard,
            next_delay,
            observed_rev,
            followup_err,
        })
    })
    .await;

    match result {
        Ok(Ok(out)) => {
            // Only mark our observed revision as seen so any concurrent insert after
            // `observed_rev` still wakes the scheduler on the next select iteration.
            if let Some(observed_rev) = out.observed_rev
                && *paste_changes_rx.borrow() == observed_rev
            {
                paste_changes_rx.borrow_and_update();
            }
            handle_expired_clipboard_clear(
                out.clear_clipboard,
                &out.expired_text_ids,
                pasteboard_service,
                pending_clipboard_clear,
                retry_backoffs,
            )
            .await;
            if let Some(err) = out.followup_err {
                error!(%err, "Error in text expiration cleanup cycle");
                Some(tokio::time::Instant::now() + ERROR_RETRY_INTERVAL)
            } else {
                out.next_delay
                    .and_then(|wait| tokio::time::Instant::now().checked_add(wait))
            }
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
