//! Cross-platform clipboard capture and write orchestration service (port of Kotlin's
//! `AbstractPasteboardService` and platform pasteboard services):
//! - Capture: drives push-notified wakeups via [`Pasteboard::subscribe_changes`] (with safety-net
//!   fallback resync) or 280 ms polling on polling-only platforms, skips pre-launch/pre-resume and
//!   own-write changes, evaluates [`ClipboardCapturePolicy`] (conflict rules, explicit/fallback
//!   source lookup, source exclusions, password-manager concealment hints, Universal Clipboard
//!   notifications), caches source app icons via [`SourceIconSaver`], reads an unchanged snapshot,
//!   and hands it to [`TransferableConsumer`].
//! - Write: produces clipboard representations via [`TransferableProducer`], writes them through
//!   the platform [`Pasteboard`] with optional `local_only` origin marking and legacy ANSI text
//!   compatibility, tracks clipboard ownership and active `current_paste_id`, and drains a
//!   conflated background queue for incoming remote pastes.

mod icon_saver;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crosspaste_core::app_info::APP_NAME;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_platform::pasteboard::{
    ActiveApp, ClearClipboardOutcome, FullscreenState, Pasteboard, PasteboardChange,
    PasteboardReadOptions, PasteboardSnapshot,
};
use crosspaste_storage::path::UserDataPathProvider;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use tracing::{debug, error, info, warn};

use crate::config::ContentTypeFlags;
use crate::ports::RemotePasteSink;

use super::capture_policy::{
    APPLE_UNIVERSAL_CLIPBOARD_ID, ClipboardCaptureDecision, ClipboardCapturePolicy,
    ClipboardMetadata,
};
use super::plugin::type_plugin::PasteWriteScope;
use super::source_exclusion::DesktopSourceExclusionService;
use super::transferable_consumer::{CaptureFilterOptions, TransferableConsumer};
use super::transferable_producer::{PasteboardWrite, TransferableProducer};
use icon_saver::SourceIconSaver;

#[cfg(test)]
pub(crate) use tests::recording_pasteboard_service;

const POLL_INTERVAL: Duration = Duration::from_millis(280);
/// Safety-net resync interval when the platform provides real-time clipboard change notifications
/// (such as Windows `WM_CLIPBOARDUPDATE` or Linux Wayland/X11 watchers): real copies wake the
/// loop immediately via `change_notify`, while this fallback catches config resume toggles or
/// dropped OS notifications.
const WATCHER_FALLBACK_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// The source lookup takes at least this long, so the activation that came with the copy has
/// settled (Kotlin `ensureMinExecutionTime(20)`).
const MIN_SOURCE_LOOKUP: Duration = Duration::from_millis(20);
/// The read retries an empty pasteboard from this wait, doubling, for at most the budget below
/// (Kotlin `exponentialBackoffUntilValid(20, 1000)`).
const READ_RETRY_INITIAL: Duration = Duration::from_millis(20);
const READ_RETRY_BUDGET: Duration = Duration::from_millis(1000);

/// Result of attempting to clear the live OS system clipboard for expired text paste IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearClipboardAttempt {
    /// The live OS clipboard matched an expired paste ID and was cleared.
    Cleared,
    /// The live OS clipboard did not match any expired paste ID, had already changed, or
    /// clearing is unsupported on this backend — no retry is needed.
    NotMatchedOrChanged,
    /// The live OS clipboard still matched an expired paste ID, but the OS clear failed
    /// transiently (for example, Windows `OpenClipboard` lock contention). Callers may retry
    /// with bounded backoff using `paste_id` and `expected_change_count`.
    RetryableFailure {
        paste_id: i64,
        expected_change_count: i64,
    },
}

/// The pasteboard settings of `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteboardConfig {
    pub enable_pasteboard_listening: bool,
    pub last_pasteboard_change_count: i64,
    pub paste_write_scope: PasteWriteScope,
    pub content_types: ContentTypeFlags,
}

/// Coordinates queued and in-flight remote clipboard writes with auto-expiration clears so an
/// expired text item can never land on the OS clipboard after its history row was deleted.
#[derive(Default)]
struct RemoteWriteState {
    queued: Option<PasteData>,
    in_flight_id: Option<i64>,
    in_flight_cancelled: bool,
}

/// Tracks in-flight local clipboard copies (`try_write_pasteboard` /
/// `try_write_pasteboard_item_with_id`) so auto-expiration clearing can cancel a pending write
/// before it touches the OS clipboard, or wait for an already-executing OS write to finish and
/// clear the clipboard immediately afterward.
#[derive(Default)]
struct LocalWriteState {
    next_token: u64,
    in_flight: Vec<InFlightLocalWrite>,
}

struct InFlightLocalWrite {
    token: u64,
    paste_id: i64,
    cancelled: bool,
}

struct ClearLocalInFlightGuard {
    state: Arc<Mutex<LocalWriteState>>,
    token: u64,
}

impl Drop for ClearLocalInFlightGuard {
    fn drop(&mut self) {
        let mut state = crate::concurrency::lock(&self.state);
        state.in_flight.retain(|entry| entry.token != self.token);
    }
}

enum WriteOrigin {
    Remote,
    Local { token: Option<u64> },
}

/// Platform-agnostic clipboard capture, ownership tracking, and write service backed by any
/// [`Pasteboard`] implementation (macOS, Windows, Linux, or test fakes).
pub struct PasteboardService {
    pasteboard: Arc<dyn Pasteboard>,
    consumer: Arc<TransferableConsumer>,
    producer: Arc<TransferableProducer>,
    source_exclusion: DesktopSourceExclusionService,
    capture_policy: ClipboardCapturePolicy,
    config: PasteboardConfig,
    change_count: Arc<AtomicI64>,
    was_listening: AtomicBool,
    /// Serializes clipboard writes against `poll_pasteboard`'s change-count/ownership check so a
    /// poll can never observe a new `changeCount` from `write()` before `owner_change_count` is
    /// recorded (especially when `local_only == false`). Intentionally serializes writes behind
    /// `change()` — `change()` is a lightweight pasteboard query, and if the window server stalls
    /// it, `write()` would block there as well.
    write_lock: tokio::sync::Mutex<()>,
    /// The change count of our last clipboard write while we still own the clipboard (`None` once
    /// another app writes to the clipboard).
    owner_change_count: Arc<Mutex<Option<i64>>>,
    /// `(change_count, paste_id)` for the paste currently represented on the system clipboard,
    /// updated on local capture release and on CrossPaste clipboard writes (matching Kotlin
    /// `CurrentPaste`, additionally bound to the clipboard's `change_count` so external copies,
    /// pre-launch content, or excluded/concealed copies never resolve to a stale history row).
    current_paste: Arc<Mutex<Option<(i64, i64)>>>,
    /// `(write_change_count, paste_id)` of CrossPaste's most recent successful `write()`, kept
    /// across transient intervening external events so a delayed Wayland own-write echo resync can
    /// rebind `owner_change_count` and `current_paste` to the new monotonic `change_count`.
    last_own_write: Mutex<Option<(i64, Option<i64>)>>,
    /// Conflated one-slot queue plus in-flight tracking for incoming remote pastes (Kotlin
    /// `Channel.CONFLATED`).
    remote_write_state: Arc<Mutex<RemoteWriteState>>,
    remote_write_notify: Notify,
    /// Active local clipboard copy operations tracked for expiration cancellation/clearing.
    local_write_state: Arc<Mutex<LocalWriteState>>,
    config_manager: OnceLock<Arc<crate::config::ConfigManager>>,
    state_manager: OnceLock<Arc<crate::state::StateManager>>,
    icon_saver: Option<Arc<SourceIconSaver>>,
    universal_clipboard_tx: tokio::sync::watch::Sender<u64>,
    stop_tx: tokio::sync::watch::Sender<bool>,
    job: Mutex<Option<JoinHandle<()>>>,
    remote_writer_job: Mutex<Option<JoinHandle<()>>>,
    change_notify: Arc<Notify>,
    change_watcher: Mutex<Option<Box<dyn Send + Sync>>>,
}

/// Aborts an owned [`JoinHandle`] when dropped so cooperative cancellation or aborting an outer
/// task never leaves nested spawned tasks detached.
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs a pasteboard call on the blocking pool: platform clipboard APIs can wait on the window
/// server or clipboard owner.
async fn blocking<T: Send + 'static>(
    pasteboard: &Arc<dyn Pasteboard>,
    call: impl FnOnce(&dyn Pasteboard) -> T + Send + 'static,
) -> T {
    let pasteboard = pasteboard.clone();
    tokio::task::spawn_blocking(move || call(pasteboard.as_ref()))
        .await
        .expect("pasteboard call panicked")
}

/// Kotlin `ControlUtils.exponentialBackoffUntilValid`: retries `action` with doubling waits
/// until it gives a value or `budget` of real time (the action's included) is spent.
async fn exponential_backoff_until_some<T, F, Fut>(
    initial: Duration,
    budget: Duration,
    mut action: F,
) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let start = Instant::now();
    let mut result = action().await;
    let mut waiting = initial;
    while result.is_none() {
        let Some(remaining) = budget.checked_sub(start.elapsed()).filter(|r| !r.is_zero()) else {
            break;
        };
        sleep(waiting.min(remaining)).await;
        waiting *= 2;
        result = action().await;
    }
    result
}

/// Keeps a read only if no other write landed while it ran: the source and concealed checks
/// made before the read describe only the content at `change_count`, and a write in between
/// can mix two contents. The next poll reads the new count whole, with its own source.
pub async fn read_unchanged_snapshot<T, Fut>(
    change_count: i64,
    read_change_count: impl Future<Output = i64>,
    read: Fut,
) -> Option<T>
where
    Fut: Future<Output = Option<T>>,
{
    let snapshot = read.await?;
    let change_count_now = read_change_count.await;
    if change_count_now != change_count {
        warn!(
            "Discarding pasteboard snapshot at change count {change_count}: it moved to \
             {change_count_now} during the read"
        );
        return None;
    }
    Some(snapshot)
}

impl PasteboardService {
    pub fn new(
        pasteboard: Arc<dyn Pasteboard>,
        consumer: Arc<TransferableConsumer>,
        producer: Arc<TransferableProducer>,
        source_exclusion: DesktopSourceExclusionService,
        config: PasteboardConfig,
    ) -> Self {
        Self {
            pasteboard,
            consumer,
            producer,
            source_exclusion,
            capture_policy: ClipboardCapturePolicy::new(),
            change_count: Arc::new(AtomicI64::new(config.last_pasteboard_change_count)),
            was_listening: AtomicBool::new(config.enable_pasteboard_listening),
            config,
            write_lock: tokio::sync::Mutex::new(()),
            owner_change_count: Arc::new(Mutex::new(None)),
            current_paste: Arc::new(Mutex::new(None)),
            last_own_write: Mutex::new(None),
            remote_write_state: Arc::new(Mutex::new(RemoteWriteState::default())),
            remote_write_notify: Notify::new(),
            local_write_state: Arc::new(Mutex::new(LocalWriteState::default())),
            config_manager: OnceLock::new(),
            state_manager: OnceLock::new(),
            icon_saver: None,
            universal_clipboard_tx: tokio::sync::watch::channel(0).0,
            stop_tx: tokio::sync::watch::channel(false).0,
            job: Mutex::new(None),
            remote_writer_job: Mutex::new(None),
            change_notify: Arc::new(Notify::new()),
            change_watcher: Mutex::new(None),
        }
    }

    pub fn with_config_manager(self, manager: Arc<crate::config::ConfigManager>) -> Self {
        let _ = self.config_manager.set(manager);
        self
    }

    pub fn attach_config_manager(&self, manager: &Arc<crate::config::ConfigManager>) {
        let _ = self.config_manager.set(manager.clone());
    }

    pub fn with_state_manager(self, manager: Arc<crate::state::StateManager>) -> Self {
        let _ = self.state_manager.set(manager);
        self
    }

    pub fn attach_state_manager(&self, manager: &Arc<crate::state::StateManager>) {
        let _ = self.state_manager.set(manager.clone());
    }

    /// Subscribes to Universal Clipboard change events (monotonic counter bumped on each
    /// observed `RemoteSource::UniversalClipboard` clipboard change).
    pub fn subscribe_universal_clipboard(&self) -> tokio::sync::watch::Receiver<u64> {
        self.universal_clipboard_tx.subscribe()
    }

    fn is_listening(&self) -> bool {
        self.config_manager
            .get()
            .map_or(self.config.enable_pasteboard_listening, |m| {
                m.current().pasteboard.listening
            })
    }

    fn capture_content_types(&self) -> ContentTypeFlags {
        self.config_manager
            .get()
            .map_or(self.config.content_types, |m| {
                m.current().pasteboard.content_type_flags()
            })
    }

    fn last_persisted_change_count(&self) -> i64 {
        self.state_manager
            .get()
            .map_or(self.config.last_pasteboard_change_count, |m| {
                m.current().last_pasteboard_change_count
            })
    }

    fn is_source_excluded(&self, source: Option<&str>) -> bool {
        if let Some(manager) = self.config_manager.get() {
            let cfg = manager.current();
            DesktopSourceExclusionService::from_lists(
                cfg.pasteboard.source_exclusions,
                cfg.pasteboard.source_exclusion_patterns,
            )
            .is_excluded(source)
        } else {
            self.source_exclusion.is_excluded(source)
        }
    }

    fn persist_last_change_count(&self) {
        let Some(manager) = self.state_manager.get() else {
            return;
        };
        let current = self.change_count.load(Ordering::Relaxed);
        if current == manager.current().last_pasteboard_change_count {
            return;
        }
        if let Err(e) = manager.update(|s| s.last_pasteboard_change_count = current) {
            warn!("Failed to persist lastPasteboardChangeCount ({current}): {e}");
        }
    }

    fn default_write_scope(&self) -> PasteWriteScope {
        self.config_manager
            .get()
            .map_or(self.config.paste_write_scope, |m| {
                PasteWriteScope::from_paste_primary_type_only(
                    m.current().pasteboard.primary_type_only,
                )
            })
    }

    pub fn with_local_icon_cache(
        mut self,
        local_app_instance_id: String,
        paths: Arc<UserDataPathProvider>,
    ) -> Self {
        self.icon_saver = Some(SourceIconSaver::new(
            self.pasteboard.clone(),
            local_app_instance_id,
            paths,
        ));
        self
    }

    pub fn start(self: &Arc<Self>) {
        // Use `send_if_modified` so restarting after `stop()` (when all prior receivers have been
        // dropped) still resets the stored stop flag from `true` back to `false`, while idempotent
        // `start()` calls when already running do not disturb active tasks.
        self.stop_tx.send_if_modified(|stopped| {
            if *stopped {
                *stopped = false;
                true
            } else {
                false
            }
        });
        let mut watcher = crate::concurrency::lock(&self.change_watcher);
        if watcher.is_none() {
            let notify = self.change_notify.clone();
            *watcher = self.pasteboard.subscribe_changes(Box::new(move || {
                notify.notify_one();
            }));
        }
        drop(watcher);

        let mut job = crate::concurrency::lock(&self.job);
        if job.as_ref().is_none_or(JoinHandle::is_finished) {
            *job = Some(tokio::spawn(self.clone().run()));
        }
        drop(job);
        let mut remote_job = crate::concurrency::lock(&self.remote_writer_job);
        if remote_job.as_ref().is_none_or(JoinHandle::is_finished) {
            *remote_job = Some(tokio::spawn(self.clone().run_remote_writer()));
        }
        drop(remote_job);
        if let Some(saver) = &self.icon_saver {
            saver.start();
        }
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send_replace(true);
        if let Some(watcher) = crate::concurrency::lock(&self.change_watcher).take() {
            drop(watcher);
        }
        if let Some(job) = crate::concurrency::lock(&self.job).take() {
            job.abort();
        }
        if let Some(job) = crate::concurrency::lock(&self.remote_writer_job).take() {
            job.abort();
        }
        if let Some(saver) = &self.icon_saver {
            saver.stop();
        }
        self.persist_last_change_count();
    }

    /// Whether CrossPaste's last write is still the active content on the clipboard. Updated by
    /// the polling/watcher loop, so an external copy can leave this `true` until the next check.
    #[allow(dead_code)] // Used by the UI and clipboard ownership checks once wired.
    pub fn is_owner(&self) -> bool {
        crate::concurrency::lock(&self.owner_change_count).is_some()
    }

    /// Lists distinct running desktop application identifiers exposed by the active platform
    /// resolver (e.g. Wayland compositor IPC / `zwlr_foreign_toplevel_management_v1` on Linux).
    pub fn running_app_names(&self) -> Vec<String> {
        self.pasteboard.running_app_names()
    }

    /// Probes whether another application currently has a fullscreen window according to the
    /// platform resolver, distinguishing transient IPC errors from unsupported sessions.
    pub fn fullscreen_state(&self) -> FullscreenState {
        self.pasteboard.fullscreen_state()
    }

    /// Returns the `paste_id` matching the live system clipboard's `change_count`, or `None` if
    /// the current clipboard content was not captured or written by CrossPaste (e.g. pre-launch
    /// content, excluded/concealed source, or a brand-new external copy not yet captured).
    pub async fn current_paste_id(&self) -> Option<i64> {
        let recorded = *self
            .current_paste
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let last_own_write = *crate::concurrency::lock(&self.last_own_write);
        if recorded.is_none() && !matches!(last_own_write, Some((_, Some(_)))) {
            return None;
        }
        let (live_change_count, resynced_origin) = blocking(&self.pasteboard, |p| {
            let live = p.change_count();
            let origin = p.own_write_origin_change_count(live);
            (live, origin)
        })
        .await;
        if let Some((recorded_change_count, paste_id)) = recorded
            && live_change_count == recorded_change_count
        {
            return Some(paste_id);
        }
        if let Some(origin_count) = resynced_origin
            && let Some((write_count, Some(paste_id))) = last_own_write
            && origin_count == write_count
        {
            return Some(paste_id);
        }
        None
    }

    /// Clears the OS system clipboard ONLY if its live content still corresponds to one of
    /// `expired_paste_ids` (matching the tracked `change_count` or resynced Wayland own-write
    /// origin). Never touches the clipboard when the user has already copied newer content.
    pub async fn clear_if_matches_paste_ids(
        &self,
        expired_paste_ids: &[i64],
    ) -> ClearClipboardAttempt {
        self.clear_matching_paste_ids(expired_paste_ids, None).await
    }

    /// Retries a previously failed system clipboard clear for a specific `(paste_id,
    /// expected_change_count)` pair, aborting immediately if the tracked or live clipboard has
    /// moved on to newer content.
    pub async fn retry_clear_if_matches(
        &self,
        paste_id: i64,
        expected_change_count: i64,
    ) -> ClearClipboardAttempt {
        self.clear_matching_paste_ids(&[paste_id], Some(expected_change_count))
            .await
    }

    async fn clear_matching_paste_ids(
        &self,
        expired_paste_ids: &[i64],
        required_change_count: Option<i64>,
    ) -> ClearClipboardAttempt {
        if expired_paste_ids.is_empty() {
            return ClearClipboardAttempt::NotMatchedOrChanged;
        }
        // Drop any queued remote paste that just expired before `run_remote_writer` picks it up,
        // and flag any matching in-flight remote or local write for cancellation (plus fall
        // through to `write_lock` so if an OS write already started we wait for it to finish and
        // clear the OS clipboard immediately afterward).
        let cancelled_in_flight = if required_change_count.is_none() {
            let remote_cancelled = {
                let mut state = crate::concurrency::lock(&self.remote_write_state);
                if state
                    .queued
                    .as_ref()
                    .is_some_and(|paste| expired_paste_ids.contains(&paste.id))
                {
                    let dropped_id = state.queued.take().map(|paste| paste.id);
                    debug!(
                        paste_id = dropped_id,
                        "Dropped queued remote clipboard write for expired text item"
                    );
                }
                if state
                    .in_flight_id
                    .is_some_and(|id| expired_paste_ids.contains(&id))
                {
                    state.in_flight_cancelled = true;
                    true
                } else {
                    false
                }
            };
            let local_cancelled = {
                let mut state = crate::concurrency::lock(&self.local_write_state);
                let mut matched = false;
                for entry in &mut state.in_flight {
                    if expired_paste_ids.contains(&entry.paste_id) {
                        entry.cancelled = true;
                        matched = true;
                    }
                }
                matched
            };
            remote_cancelled || local_cancelled
        } else {
            false
        };
        // Fast path: avoid acquiring `write_lock` or probing the OS clipboard when neither the
        // active tracked paste ID nor any in-flight remote/local write matches the expired rows.
        let maybe_matches = {
            let current = *crate::concurrency::lock(&self.current_paste);
            let last_own = *crate::concurrency::lock(&self.last_own_write);
            current.is_some_and(|(count, id)| {
                expired_paste_ids.contains(&id)
                    && required_change_count.is_none_or(|req| req == count)
            }) || matches!(last_own, Some((_, Some(id))) if expired_paste_ids.contains(&id))
        };
        if !maybe_matches && !cancelled_in_flight {
            return ClearClipboardAttempt::NotMatchedOrChanged;
        }

        let _guard = self.write_lock.lock().await;
        let current = *crate::concurrency::lock(&self.current_paste);
        let last_own = *crate::concurrency::lock(&self.last_own_write);

        let direct_match = current.filter(|&(count, id)| {
            expired_paste_ids.contains(&id) && required_change_count.is_none_or(|req| req == count)
        });
        let resync_match = match last_own {
            Some((write_count, Some(id))) if expired_paste_ids.contains(&id) => {
                Some((write_count, id))
            }
            _ => None,
        };
        if direct_match.is_none() && resync_match.is_none() {
            return ClearClipboardAttempt::NotMatchedOrChanged;
        }

        let outcome = blocking(&self.pasteboard, move |p| {
            if let Some((expected_count, paste_id)) = direct_match {
                match p.clear_if_unchanged(expected_count) {
                    ClearClipboardOutcome::Cleared(new_count) => {
                        return Ok((new_count, paste_id));
                    }
                    ClearClipboardOutcome::TemporaryFailure => {
                        return Err(Some((paste_id, expected_count)));
                    }
                    ClearClipboardOutcome::Changed | ClearClipboardOutcome::Unsupported => {}
                }
            }
            if let Some((write_count, paste_id)) = resync_match {
                let live = p.change_count();
                let resync_count_matches =
                    required_change_count.is_none_or(|req| req == write_count || req == live);
                if resync_count_matches
                    && p.own_write_origin_change_count(live) == Some(write_count)
                {
                    match p.clear_if_unchanged(live) {
                        ClearClipboardOutcome::Cleared(new_count) => {
                            return Ok((new_count, paste_id));
                        }
                        ClearClipboardOutcome::TemporaryFailure => {
                            return Err(Some((paste_id, live)));
                        }
                        ClearClipboardOutcome::Changed | ClearClipboardOutcome::Unsupported => {}
                    }
                }
            }
            Err(None)
        })
        .await;

        match outcome {
            Ok((new_change_count, paste_id)) => {
                self.change_count.store(new_change_count, Ordering::Release);
                *crate::concurrency::lock(&self.owner_change_count) = None;
                *crate::concurrency::lock(&self.current_paste) = None;
                *crate::concurrency::lock(&self.last_own_write) = None;
                info!(
                    paste_id,
                    "Cleared system clipboard for expired text history item"
                );
                ClearClipboardAttempt::Cleared
            }
            Err(Some((paste_id, expected_change_count))) => {
                warn!(
                    paste_id,
                    "System clipboard clear temporarily failed; eligible for bounded retry"
                );
                ClearClipboardAttempt::RetryableFailure {
                    paste_id,
                    expected_change_count,
                }
            }
            Err(None) => ClearClipboardAttempt::NotMatchedOrChanged,
        }
    }

    /// Writes a single [`PasteItem`] to the clipboard (Kotlin `tryWritePasteboard(pasteItem)`).
    /// Returns `true` when the clipboard was updated.
    #[allow(dead_code)] // Retained for callers that write standalone items without a paste ID.
    pub async fn try_write_pasteboard_item(&self, item: &PasteItem, local_only: bool) -> bool {
        self.try_write_pasteboard_item_with_id(None, item, local_only)
            .await
    }

    fn begin_local_write(&self, paste_id: i64) -> ClearLocalInFlightGuard {
        let mut state = crate::concurrency::lock(&self.local_write_state);
        state.next_token = state.next_token.wrapping_add(1);
        let token = state.next_token;
        state.in_flight.push(InFlightLocalWrite {
            token,
            paste_id,
            cancelled: false,
        });
        ClearLocalInFlightGuard {
            state: self.local_write_state.clone(),
            token,
        }
    }

    /// Writes a single [`PasteItem`] associated with `paste_id` to the clipboard and records
    /// `paste_id` as the active clipboard entry on success.
    pub async fn try_write_pasteboard_item_with_id(
        &self,
        paste_id: Option<i64>,
        item: &PasteItem,
        local_only: bool,
    ) -> bool {
        let local_guard = paste_id.map(|id| self.begin_local_write(id));
        let producer = self.producer.clone();
        let item = item.clone();
        let write =
            match tokio::task::spawn_blocking(move || producer.produce_item(&item, local_only))
                .await
            {
                Ok(Some(write)) => write,
                Ok(None) => return false,
                Err(e) => {
                    error!("Failed to produce paste item for clipboard write: {e}");
                    return false;
                }
            };
        self.write_prepared(
            write,
            paste_id,
            WriteOrigin::Local {
                token: local_guard.as_ref().map(|g| g.token),
            },
        )
        .await
    }

    /// Writes a [`PasteData`] to the clipboard (Kotlin `tryWritePasteboard(pasteData)`). When
    /// `scope` is `None`, uses the configured `paste_write_scope`. Returns `true` when the
    /// clipboard was updated.
    pub async fn try_write_pasteboard(
        &self,
        paste: &PasteData,
        local_only: bool,
        scope: Option<PasteWriteScope>,
    ) -> bool {
        let paste_id = paste.id;
        let local_guard = self.begin_local_write(paste_id);
        let producer = self.producer.clone();
        let paste = paste.clone();
        let scope = scope.unwrap_or_else(|| self.default_write_scope());
        let write = match tokio::task::spawn_blocking(move || {
            producer.produce_paste(&paste, local_only, scope)
        })
        .await
        {
            Ok(Some(write)) => write,
            Ok(None) => return false,
            Err(e) => {
                error!("Failed to produce paste data for clipboard write: {e}");
                return false;
            }
        };
        self.write_prepared(
            write,
            Some(paste_id),
            WriteOrigin::Local {
                token: Some(local_guard.token),
            },
        )
        .await
    }

    async fn try_write_remote_pasteboard(&self, paste: &PasteData) -> bool {
        let paste_id = paste.id;
        let producer = self.producer.clone();
        let paste = paste.clone();
        let scope = self.default_write_scope();
        let write =
            match tokio::task::spawn_blocking(move || producer.produce_paste(&paste, true, scope))
                .await
            {
                Ok(Some(write)) => write,
                Ok(None) => return false,
                Err(e) => {
                    error!("Failed to produce paste data for clipboard write: {e}");
                    return false;
                }
            };
        self.write_prepared(write, Some(paste_id), WriteOrigin::Remote)
            .await
    }

    fn legacy_software_compatibility(&self) -> bool {
        self.config_manager
            .get()
            .is_some_and(|m| m.current().platform.windows.legacy_software_compatibility)
    }

    async fn write_prepared(
        &self,
        write: PasteboardWrite,
        paste_id: Option<i64>,
        origin: WriteOrigin,
    ) -> bool {
        let _guard = self.write_lock.lock().await;
        match origin {
            WriteOrigin::Remote => {
                let state = crate::concurrency::lock(&self.remote_write_state);
                if state.in_flight_id == paste_id && state.in_flight_cancelled {
                    debug!(
                        ?paste_id,
                        "Skipping remote clipboard write because paste expired before write"
                    );
                    return false;
                }
            }
            WriteOrigin::Local { token: Some(token) } => {
                let state = crate::concurrency::lock(&self.local_write_state);
                if state
                    .in_flight
                    .iter()
                    .any(|entry| entry.token == token && entry.cancelled)
                {
                    debug!(
                        ?paste_id,
                        "Skipping local clipboard write because paste expired before write"
                    );
                    return false;
                }
            }
            WriteOrigin::Local { token: None } => {}
        }
        let supplement_ansi_text = self.legacy_software_compatibility();
        let written = blocking(&self.pasteboard, move |p| {
            p.write_with_options(&write.contents, write.local_only, supplement_ansi_text)
        })
        .await;
        match written {
            Some(new_change_count) => {
                *crate::concurrency::lock(&self.owner_change_count) = Some(new_change_count);
                *crate::concurrency::lock(&self.current_paste) =
                    paste_id.map(|id| (new_change_count, id));
                *crate::concurrency::lock(&self.last_own_write) =
                    Some((new_change_count, paste_id));
                true
            }
            None => {
                warn!("Failed to write contents to the pasteboard");
                false
            }
        }
    }

    /// Queues a received remote paste to be written to the clipboard on the background writer
    /// task. Conflated: if another remote paste arrives before the previous one is picked up,
    /// only the newest one is written (matching Kotlin `Channel.CONFLATED`).
    pub fn enqueue_remote_paste(&self, paste: PasteData) {
        if !self.is_listening() {
            return;
        }
        crate::concurrency::lock(&self.remote_write_state).queued = Some(paste);
        self.remote_write_notify.notify_one();
    }

    async fn run_remote_writer(self: Arc<Self>) {
        struct ClearInFlightGuard {
            state: Arc<Mutex<RemoteWriteState>>,
            paste_id: i64,
        }
        impl Drop for ClearInFlightGuard {
            fn drop(&mut self) {
                let mut state = crate::concurrency::lock(&self.state);
                if state.in_flight_id == Some(self.paste_id) {
                    state.in_flight_id = None;
                    state.in_flight_cancelled = false;
                }
            }
        }

        let mut stop_rx = self.stop_tx.subscribe();
        loop {
            if *stop_rx.borrow_and_update() {
                break;
            }
            let next = {
                let mut state = crate::concurrency::lock(&self.remote_write_state);
                let next = state.queued.take();
                state.in_flight_id = next.as_ref().map(|paste| paste.id);
                state.in_flight_cancelled = false;
                next
            };
            match next {
                Some(paste) => {
                    let _in_flight_guard = ClearInFlightGuard {
                        state: self.remote_write_state.clone(),
                        paste_id: paste.id,
                    };
                    if self.is_listening() {
                        // Run each write in its own task so a panic in a platform clipboard call
                        // is logged and does not kill the remote writer loop, while `AbortOnDrop`
                        // ensures stopping/aborting the writer does not detach the nested task.
                        let service = self.clone();
                        let mut task = AbortOnDrop(tokio::spawn(async move {
                            service.try_write_remote_pasteboard(&paste).await;
                        }));
                        tokio::select! {
                            biased;
                            changed = stop_rx.changed() => {
                                if changed.is_err() || *stop_rx.borrow() {
                                    break;
                                }
                            }
                            res = &mut task.0 => {
                                if let Err(e) = res {
                                    error!("Failed to write remote paste to the pasteboard: {e}");
                                }
                            }
                        }
                    }
                }
                None => {
                    tokio::select! {
                        biased;
                        changed = stop_rx.changed() => {
                            if changed.is_err() || *stop_rx.borrow() {
                                break;
                            }
                        }
                        _ = self.remote_write_notify.notified() => {}
                    }
                }
            }
        }
    }

    async fn run(self: Arc<Self>) {
        let mut stop_rx = self.stop_tx.subscribe();
        let mut first_read = true;
        loop {
            if *stop_rx.borrow_and_update() {
                break;
            }
            // Each poll runs as its own task, so a panic in it (a platform clipboard call or the
            // code around it) is logged and the next poll still runs, as Kotlin's `runCatching`
            // around each poll does. `AbortOnDrop` guarantees stopping the service aborts any
            // in-flight poll instead of detaching it.
            let service = self.clone();
            let mut poll_task = AbortOnDrop(tokio::spawn(async move {
                service.poll_pasteboard(first_read).await
            }));
            tokio::select! {
                biased;
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                res = &mut poll_task.0 => match res {
                    Ok(_) => first_read = false,
                    Err(e) => error!("Failed to poll the pasteboard: {e}"),
                }
            }
            if *stop_rx.borrow_and_update() {
                break;
            }
            let has_watcher = crate::concurrency::lock(&self.change_watcher).is_some();
            if has_watcher {
                tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = self.change_notify.notified() => {}
                    _ = sleep(WATCHER_FALLBACK_POLL_INTERVAL) => {}
                }
            } else {
                tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = sleep(POLL_INTERVAL) => {}
                }
            }
        }
    }

    /// One poll of the change count. Returns the capture it started, if any.
    async fn poll_pasteboard(&self, first_read: bool) -> Option<JoinHandle<()>> {
        if !self.is_listening() {
            if self.was_listening.swap(false, Ordering::Relaxed)
                && let Some(manager) = self.state_manager.get().cloned()
            {
                let current = self.change_count.load(Ordering::Relaxed);
                if current != manager.current().last_pasteboard_change_count {
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = manager.update(|s| s.last_pasteboard_change_count = current)
                        {
                            warn!("Failed to persist lastPasteboardChangeCount ({current}): {e}");
                        }
                    })
                    .await;
                }
            }
            return None;
        }
        let resumed_from_pause = !self.was_listening.swap(true, Ordering::Relaxed);

        let (change, first_change, is_own_write) = {
            let _guard = self.write_lock.lock().await;
            let known = self.change_count.load(Ordering::Relaxed);
            let (change, resynced_origin) = blocking(&self.pasteboard, move |p| {
                let change = p.change(known);
                let origin = if change.change_count != known {
                    p.own_write_origin_change_count(change.change_count)
                } else {
                    None
                };
                (change, origin)
            })
            .await;
            if change.change_count == known {
                return None;
            }
            info!(
                "currentChangeCount {} changeCount {known}",
                change.change_count
            );
            let first_change = first_read && known == self.last_persisted_change_count();
            self.change_count
                .store(change.change_count, Ordering::Release);

            let is_own_write = {
                let mut owner = crate::concurrency::lock(&self.owner_change_count);
                let last_write = *crate::concurrency::lock(&self.last_own_write);
                if *owner == Some(change.change_count) {
                    true
                } else if let Some(origin) = resynced_origin
                    && let Some((write_count, paste_id)) = last_write
                    && origin == write_count
                {
                    *owner = Some(change.change_count);
                    *crate::concurrency::lock(&self.current_paste) =
                        paste_id.map(|id| (change.change_count, id));
                    true
                } else {
                    *owner = None;
                    let mut current = crate::concurrency::lock(&self.current_paste);
                    if current.is_some_and(|(count, _)| count != change.change_count) {
                        *current = None;
                    }
                    false
                }
            };
            (change, first_change, is_own_write)
        };

        // Always ignore clipboard content present before launch or copied while listening was
        // paused: the first observed change only syncs `change_count` so excluded sources can
        // never leak through a stale clipboard read (and Universal Clipboard notifications are
        // never emitted for skipped pre-launch/pre-resume content).
        if first_change || resumed_from_pause {
            debug!("Ignoring pre-launch or pre-resume pasteboard content");
            None
        } else if is_own_write {
            debug!("Ignoring crosspaste own write");
            None
        } else {
            self.consume_change(change, false).await
        }
    }

    async fn consume_change(
        &self,
        change: PasteboardChange,
        first_change: bool,
    ) -> Option<JoinHandle<()>> {
        let content_types = self.capture_content_types();
        if content_types.is_all_disabled() {
            debug!("Ignoring pasteboard change: all local recording content types are disabled");
            return None;
        }
        let read_options = PasteboardReadOptions {
            include_image: content_types.image,
            ..PasteboardReadOptions::default()
        };
        if !read_options.include_image {
            let change_for_probe = change.clone();
            if blocking(&self.pasteboard, move |p| {
                p.can_skip_read(&change_for_probe, read_options)
            })
            .await
            {
                debug!("Skipping pasteboard read: clipboard only contains disabled image formats");
                return None;
            }
        }

        let expected_change_count = change.change_count;
        let metadata = ClipboardMetadata::from_change(&change);
        let decision = self
            .capture_policy
            .evaluate(
                &metadata,
                |source| self.is_source_excluded(source),
                || async {
                    if metadata.has_explicit_source_hint() {
                        blocking(&self.pasteboard, move |p| {
                            p.explicit_source(expected_change_count)
                        })
                        .await
                    } else {
                        None
                    }
                },
                || self.resolve_source(first_change),
                |format_name| {
                    blocking(&self.pasteboard, move |p| {
                        p.read_clipboard_dword(format_name)
                    })
                },
                |rule_id| {
                    if rule_id == APPLE_UNIVERSAL_CLIPBOARD_ID {
                        debug!("Universal Clipboard content");
                        self.universal_clipboard_tx.send_modify(|count| {
                            *count = count.saturating_add(1);
                        });
                    }
                },
            )
            .await;

        let (context, active_app) = match decision {
            ClipboardCaptureDecision::Ignore { reason } => {
                debug!("Ignoring pasteboard change: {reason}");
                return None;
            }
            ClipboardCaptureDecision::Capture {
                source_context,
                active_app,
                ..
            } => (source_context, active_app),
        };

        if let Some(app) = active_app
            && let Some(saver) = &self.icon_saver
        {
            saver.schedule(app.bundle_id, app.name);
        }

        let snapshot: PasteboardSnapshot = read_unchanged_snapshot(
            expected_change_count,
            blocking(&self.pasteboard, |p| p.change_count()),
            exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || {
                blocking(&self.pasteboard, move |p| p.read_with_options(read_options))
            }),
        )
        .await?;

        if *self.stop_tx.borrow() || snapshot.contents.representations.is_empty() {
            return None;
        }
        let consumer = self.consumer.clone();
        let pasteboard = self.pasteboard.clone();
        let change_count = self.change_count.clone();
        let owner_change_count = self.owner_change_count.clone();
        let current_paste = self.current_paste.clone();
        let stop_rx = self.stop_tx.subscribe();
        let filter_options = CaptureFilterOptions {
            content_types: Some(content_types),
            skipped_image: snapshot.skipped_image,
        };
        Some(tokio::task::spawn_blocking(move || {
            if *stop_rx.borrow() {
                return;
            }
            match consumer.consume_with_options(&snapshot.contents, context, filter_options) {
                Ok(Some(released_id)) => {
                    if !*stop_rx.borrow() && pasteboard.change_count() == expected_change_count {
                        Self::try_record_captured_current_paste(
                            &change_count,
                            &owner_change_count,
                            &current_paste,
                            expected_change_count,
                            released_id,
                        );
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    error!("Failed to consume pasteboard contents: {e}");
                }
            }
        }))
    }

    async fn resolve_source(&self, first_change: bool) -> Option<ActiveApp> {
        let start = Instant::now();
        let active = blocking(&self.pasteboard, |p| p.active_app()).await;
        if let Some(remaining) = MIN_SOURCE_LOOKUP.checked_sub(start.elapsed()) {
            sleep(remaining).await;
        }
        // CrossPaste in front on the first read is the app that was just launched, not the
        // content's source (crosspaste-desktop#1874).
        if first_change && active.as_ref().map(|a| a.name.as_str()) == Some(APP_NAME) {
            None
        } else {
            active
        }
    }

    fn try_record_captured_current_paste(
        change_count: &AtomicI64,
        owner_change_count: &Mutex<Option<i64>>,
        current_paste: &Mutex<Option<(i64, i64)>>,
        expected_change_count: i64,
        released_id: i64,
    ) -> bool {
        let owner = crate::concurrency::lock(owner_change_count);
        let mut current = crate::concurrency::lock(current_paste);
        if change_count.load(Ordering::Acquire) == expected_change_count
            && owner.is_none_or(|c| c == expected_change_count)
            && current.is_none_or(|(c, _)| c <= expected_change_count)
        {
            *current = Some((expected_change_count, released_id));
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    fn is_icon_save_idle(&self) -> bool {
        self.icon_saver.as_ref().is_none_or(|saver| saver.is_idle())
    }
}

impl RemotePasteSink for PasteboardService {
    fn enqueue_remote_paste(&self, paste: PasteData) {
        self.enqueue_remote_paste(paste);
    }
}
