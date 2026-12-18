//! Port of Kotlin `MacosPasteboardService` (with `AbstractPasteboardService`):
//! - Capture: poll the change count every 280 ms, decide whether a change is recorded (not
//!   CrossPaste's own write, not a password manager's secret, not content from before launch,
//!   not an excluded source), read it whole, and hand it to the consumer.
//! - Write: produce clipboard representations via [`TransferableProducer`], write them to the
//!   platform [`Pasteboard`] with optional `local_only` (`com.crosspaste`) marking, track
//!   clipboard ownership so own writes are never re-captured, and drain a conflated queue for
//!   incoming remote pastes.
//!
//! The logic runs against any [`Pasteboard`]; only the macOS implementation exists so far.
//! Not yet: the Universal Clipboard UI notice, sound, `CurrentPaste` tracking (with the UI), and
//! saving `lastPasteboardChangeCount` on stop (config writes).

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use crosspaste_core::app_info::APP_NAME;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_platform::pasteboard::{
    ActiveApp, Pasteboard, PasteboardChange, PasteboardContents,
};
use crosspaste_storage::paste::SourceIcon;
use crosspaste_storage::path::UserDataPathProvider;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use tracing::{debug, error, info, warn};

use crate::ports::{RemotePasteSink, SyncPeerCatalog};

use super::capture_policy::{
    APPLE_UNIVERSAL_CLIPBOARD_ID, ClipboardCaptureDecision, ClipboardCapturePolicy,
    ClipboardMetadata, MACOS_PASTEBOARD_SOURCE_TYPE,
};
use super::plugin::type_plugin::PasteWriteScope;
use super::source_exclusion::DesktopSourceExclusionService;
use super::transferable_consumer::TransferableConsumer;
use super::transferable_producer::{PasteboardWrite, TransferableProducer};

const POLL_INTERVAL: Duration = Duration::from_millis(280);
/// Safety-net resync interval when the platform provides real-time clipboard change notifications
/// (such as Windows `WM_CLIPBOARDUPDATE`): real copies wake the loop immediately via
/// `change_notify`, while this fallback catches config resume toggles or dropped OS notifications.
const WATCHER_FALLBACK_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// The source lookup takes at least this long, so the activation that came with the copy has
/// settled (Kotlin `ensureMinExecutionTime(20)`).
const MIN_SOURCE_LOOKUP: Duration = Duration::from_millis(20);
/// The read retries an empty pasteboard from this wait, doubling, for at most the budget below
/// (Kotlin `exponentialBackoffUntilValid(20, 1000)`).
const READ_RETRY_INITIAL: Duration = Duration::from_millis(20);
const READ_RETRY_BUDGET: Duration = Duration::from_millis(1000);

/// Serial FIFO queue with name-level deduplication for background source app icon saves
/// (matching Kotlin's `@Synchronized saveImagePathByApp`, avoiding concurrent ~74 MB TIFF buffers).
#[derive(Default)]
struct IconSaveQueue {
    pending: VecDeque<(String, String)>,
    tracked: HashSet<String>,
}

/// The pasteboard settings of `appConfig.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteboardConfig {
    pub enable_pasteboard_listening: bool,
    pub last_pasteboard_change_count: i64,
    pub paste_write_scope: PasteWriteScope,
}

pub struct MacosPasteboardService {
    pasteboard: Arc<dyn Pasteboard>,
    consumer: Arc<TransferableConsumer>,
    producer: Arc<TransferableProducer>,
    source_exclusion: DesktopSourceExclusionService,
    capture_policy: ClipboardCapturePolicy,
    config: PasteboardConfig,
    change_count: AtomicI64,
    was_listening: std::sync::atomic::AtomicBool,
    /// Serializes clipboard writes against `poll_pasteboard`'s change-count/ownership check so a
    /// poll can never observe a new `changeCount` from `write()` before `owner_change_count` is
    /// recorded (especially when `local_only == false`). Intentionally serializes writes behind
    /// `change()` — `change()` is a lightweight pasteboard query, and if the window server stalls
    /// it, `write()` would block there as well.
    write_lock: tokio::sync::Mutex<()>,
    /// The change count of our last clipboard write while we still own the clipboard (`None` once
    /// another app writes to the clipboard).
    owner_change_count: Mutex<Option<i64>>,
    /// `(change_count, paste_id)` for the paste currently represented on the system clipboard,
    /// updated on local capture release and on CrossPaste clipboard writes (matching Kotlin
    /// `CurrentPaste`, additionally bound to the clipboard's `change_count` so external copies,
    /// pre-launch content, or excluded/concealed copies never resolve to a stale history row).
    current_paste: Arc<Mutex<Option<(i64, i64)>>>,
    /// Conflated one-slot queue for incoming remote pastes (Kotlin `Channel.CONFLATED`).
    remote_write_slot: Mutex<Option<PasteData>>,
    remote_write_notify: Notify,
    peer_catalog: OnceLock<Weak<dyn SyncPeerCatalog>>,
    config_manager: OnceLock<Arc<crate::config::ConfigManager>>,
    /// When set, locally captured source applications have their icon cached under
    /// `icons/<local_app_instance_id>/<source>.png` (Kotlin `saveImagePathByApp`).
    local_icon_cache: Option<(String, Arc<UserDataPathProvider>)>,
    icon_save_queue: Arc<Mutex<IconSaveQueue>>,
    icon_save_notify: Notify,
    universal_clipboard_tx: tokio::sync::watch::Sender<u64>,
    job: Mutex<Option<JoinHandle<()>>>,
    remote_writer_job: Mutex<Option<JoinHandle<()>>>,
    icon_saver_job: Mutex<Option<JoinHandle<()>>>,
    change_notify: Arc<Notify>,
    change_watcher: Mutex<Option<Box<dyn Send + Sync>>>,
}

/// Runs a pasteboard call on the blocking pool: AppKit can wait on the window server.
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

impl MacosPasteboardService {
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
            change_count: AtomicI64::new(config.last_pasteboard_change_count),
            was_listening: std::sync::atomic::AtomicBool::new(config.enable_pasteboard_listening),
            config,
            write_lock: tokio::sync::Mutex::new(()),
            owner_change_count: Mutex::new(None),
            current_paste: Arc::new(Mutex::new(None)),
            remote_write_slot: Mutex::new(None),
            remote_write_notify: Notify::new(),
            peer_catalog: OnceLock::new(),
            config_manager: OnceLock::new(),
            local_icon_cache: None,
            icon_save_queue: Arc::new(Mutex::new(IconSaveQueue::default())),
            icon_save_notify: Notify::new(),
            universal_clipboard_tx: tokio::sync::watch::channel(0).0,
            job: Mutex::new(None),
            remote_writer_job: Mutex::new(None),
            icon_saver_job: Mutex::new(None),
            change_notify: Arc::new(Notify::new()),
            change_watcher: Mutex::new(None),
        }
    }

    pub fn attach_sync_manager<C: SyncPeerCatalog + 'static>(&self, manager: &Arc<C>) {
        let weak: Weak<dyn SyncPeerCatalog> = Arc::downgrade(manager) as Weak<dyn SyncPeerCatalog>;
        let _ = self.peer_catalog.set(weak);
    }

    pub fn with_config_manager(self, manager: Arc<crate::config::ConfigManager>) -> Self {
        let _ = self.config_manager.set(manager);
        self
    }

    pub fn attach_config_manager(&self, manager: &Arc<crate::config::ConfigManager>) {
        let _ = self.config_manager.set(manager.clone());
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
                m.current().enable_pasteboard_listening
            })
    }

    fn last_persisted_change_count(&self) -> i64 {
        self.config_manager
            .get()
            .map_or(self.config.last_pasteboard_change_count, |m| {
                m.current().last_pasteboard_change_count
            })
    }

    fn is_source_excluded(&self, source: Option<&str>) -> bool {
        if let Some(manager) = self.config_manager.get() {
            let cfg = manager.current();
            DesktopSourceExclusionService::new(
                &cfg.source_exclusions,
                &cfg.source_exclusion_patterns,
            )
            .is_excluded(source)
        } else {
            self.source_exclusion.is_excluded(source)
        }
    }

    fn persist_last_change_count(&self) {
        let Some(manager) = self.config_manager.get() else {
            return;
        };
        let current = self.change_count.load(Ordering::Relaxed);
        if current == manager.current().last_pasteboard_change_count {
            return;
        }
        if let Err(e) = manager.update_fields(&[(
            "lastPasteboardChangeCount",
            crate::config::ConfigValue::Int(current),
        )]) {
            warn!("Failed to persist lastPasteboardChangeCount ({current}): {e}");
        }
    }

    fn default_write_scope(&self) -> PasteWriteScope {
        self.config_manager
            .get()
            .map_or(self.config.paste_write_scope, |m| {
                PasteWriteScope::from_paste_primary_type_only(m.current().paste_primary_type_only)
            })
    }

    pub fn with_local_icon_cache(
        mut self,
        local_app_instance_id: String,
        paths: Arc<UserDataPathProvider>,
    ) -> Self {
        self.local_icon_cache = Some((local_app_instance_id, paths));
        self
    }

    pub fn start(self: &Arc<Self>) {
        let mut watcher = self
            .change_watcher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if watcher.is_none() {
            let notify = self.change_notify.clone();
            *watcher = self.pasteboard.subscribe_changes(Box::new(move || {
                notify.notify_one();
            }));
        }
        drop(watcher);

        let mut job = self.job.lock().unwrap();
        if job.as_ref().is_none_or(JoinHandle::is_finished) {
            *job = Some(tokio::spawn(self.clone().run()));
        }
        drop(job);
        let mut remote_job = self.remote_writer_job.lock().unwrap();
        if remote_job.as_ref().is_none_or(JoinHandle::is_finished) {
            *remote_job = Some(tokio::spawn(self.clone().run_remote_writer()));
        }
        drop(remote_job);
        if self.local_icon_cache.is_some() {
            let mut icon_job = self.icon_saver_job.lock().unwrap();
            if icon_job.as_ref().is_none_or(JoinHandle::is_finished) {
                *icon_job = Some(tokio::spawn(self.clone().run_icon_saver()));
            }
        }
    }

    pub fn stop(&self) {
        if let Some(watcher) = self
            .change_watcher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            drop(watcher);
        }
        if let Some(job) = self.job.lock().unwrap().take() {
            job.abort();
        }
        if let Some(job) = self.remote_writer_job.lock().unwrap().take() {
            job.abort();
        }
        if let Some(job) = self.icon_saver_job.lock().unwrap().take() {
            job.abort();
        }
        self.persist_last_change_count();
        let mut queue = self
            .icon_save_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.pending.clear();
        queue.tracked.clear();
    }

    /// Whether CrossPaste's last write is still the active content on the clipboard. Updated by
    /// the 280 ms polling loop, so an external copy can leave this `true` until the next poll.
    #[allow(dead_code)] // Used by the UI and clipboard ownership checks once wired.
    pub fn is_owner(&self) -> bool {
        self.owner_change_count.lock().unwrap().is_some()
    }

    /// Lists distinct running desktop application identifiers exposed by the active platform
    /// resolver (e.g. Wayland compositor IPC / `zwlr_foreign_toplevel_management_v1` on Linux).
    pub fn running_app_names(&self) -> Vec<String> {
        self.pasteboard.running_app_names()
    }

    /// Probes whether another application currently has a fullscreen window according to the
    /// platform resolver, distinguishing transient IPC errors from unsupported sessions.
    pub fn fullscreen_state(&self) -> crosspaste_platform::pasteboard::FullscreenState {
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
        let (recorded_change_count, paste_id) = recorded?;
        let live_change_count = blocking(&self.pasteboard, |p| p.change_count()).await;
        if live_change_count == recorded_change_count {
            Some(paste_id)
        } else {
            None
        }
    }

    /// Writes a single [`PasteItem`] to the clipboard (Kotlin `tryWritePasteboard(pasteItem)`).
    /// Returns `true` when the clipboard was updated.
    #[allow(dead_code)] // Retained for callers that write standalone items without a paste ID.
    pub async fn try_write_pasteboard_item(&self, item: &PasteItem, local_only: bool) -> bool {
        self.try_write_pasteboard_item_with_id(None, item, local_only)
            .await
    }

    /// Writes a single [`PasteItem`] associated with `paste_id` to the clipboard and records
    /// `paste_id` as the active clipboard entry on success.
    pub async fn try_write_pasteboard_item_with_id(
        &self,
        paste_id: Option<i64>,
        item: &PasteItem,
        local_only: bool,
    ) -> bool {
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
        self.write_prepared(write, paste_id).await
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
        self.write_prepared(write, Some(paste_id)).await
    }

    fn legacy_software_compatibility(&self) -> bool {
        self.config_manager
            .get()
            .is_some_and(|m| m.current().legacy_software_compatibility)
    }

    async fn write_prepared(&self, write: PasteboardWrite, paste_id: Option<i64>) -> bool {
        let _guard = self.write_lock.lock().await;
        let supplement_ansi_text = self.legacy_software_compatibility();
        let written = blocking(&self.pasteboard, move |p| {
            p.write_with_options(&write.contents, write.local_only, supplement_ansi_text)
        })
        .await;
        match written {
            Some(new_change_count) => {
                *self.owner_change_count.lock().unwrap() = Some(new_change_count);
                *self
                    .current_paste
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    paste_id.map(|id| (new_change_count, id));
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
        *self.remote_write_slot.lock().unwrap() = Some(paste);
        self.remote_write_notify.notify_one();
    }

    async fn run_remote_writer(self: Arc<Self>) {
        loop {
            let next = { self.remote_write_slot.lock().unwrap().take() };
            match next {
                Some(paste) => {
                    if self.is_listening() {
                        // Run each write in its own task so a panic in an AppKit/platform call is
                        // logged and does not kill the remote writer loop.
                        let service = self.clone();
                        if let Err(e) = tokio::spawn(async move {
                            service.try_write_pasteboard(&paste, true, None).await;
                        })
                        .await
                        {
                            error!("Failed to write remote paste to the pasteboard: {e}");
                        }
                    }
                }
                None => self.remote_write_notify.notified().await,
            }
        }
    }

    async fn run(self: Arc<Self>) {
        let mut first_read = true;
        loop {
            // Each poll runs as its own task, so a panic in it (an AppKit/Win32 call or the code
            // around it) is logged and the next poll still runs, as Kotlin's `runCatching`
            // around each poll does. A capture runs on its own; the poll only waits for the
            // decision.
            let service = self.clone();
            match tokio::spawn(async move { service.poll_pasteboard(first_read).await }).await {
                Ok(_) => first_read = false,
                Err(e) => error!("Failed to poll the pasteboard: {e}"),
            }
            let has_watcher = self
                .change_watcher
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_some();
            if has_watcher {
                tokio::select! {
                    _ = self.change_notify.notified() => {}
                    _ = sleep(WATCHER_FALLBACK_POLL_INTERVAL) => {}
                }
            } else {
                sleep(POLL_INTERVAL).await;
            }
        }
    }

    /// One poll of the change count. Returns the capture it started, if any.
    async fn poll_pasteboard(&self, first_read: bool) -> Option<JoinHandle<()>> {
        if !self.is_listening() {
            if self.was_listening.swap(false, Ordering::Relaxed)
                && let Some(manager) = self.config_manager.get().cloned()
            {
                let current = self.change_count.load(Ordering::Relaxed);
                if current != manager.current().last_pasteboard_change_count {
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = manager.update_fields(&[(
                            "lastPasteboardChangeCount",
                            crate::config::ConfigValue::Int(current),
                        )]) {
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
            let change = blocking(&self.pasteboard, move |p| p.change(known)).await;
            if change.change_count == known {
                return None;
            }
            info!(
                "currentChangeCount {} changeCount {known}",
                change.change_count
            );
            let first_change = first_read && known == self.last_persisted_change_count();
            self.change_count
                .store(change.change_count, Ordering::Relaxed);

            let is_own_write = {
                let mut owner = self.owner_change_count.lock().unwrap();
                if *owner == Some(change.change_count) {
                    true
                } else {
                    *owner = None;
                    let mut current = self
                        .current_paste
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let expected_change_count = change.change_count;
        let metadata = ClipboardMetadata::from_change(&change);
        let decision = self
            .capture_policy
            .evaluate(
                &metadata,
                |source| self.is_source_excluded(source),
                || async {
                    if metadata.has_format(MACOS_PASTEBOARD_SOURCE_TYPE) {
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
                || self.non_apple_sync_targets(),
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

        if let Some(app) = active_app {
            self.schedule_save_app_icon(app.bundle_id, app.name);
        }

        let contents: PasteboardContents = read_unchanged_snapshot(
            expected_change_count,
            blocking(&self.pasteboard, |p| p.change_count()),
            exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || {
                blocking(&self.pasteboard, |p| p.read())
            }),
        )
        .await?;

        let consumer = self.consumer.clone();
        let pasteboard = self.pasteboard.clone();
        let current_paste = self.current_paste.clone();
        Some(tokio::task::spawn_blocking(move || {
            match consumer.consume(&contents, context) {
                Ok(Some(released_id)) => {
                    if pasteboard.change_count() == expected_change_count {
                        *current_paste
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                            Some((expected_change_count, released_id));
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    error!("Failed to consume pasteboard contents: {e}");
                }
            }
        }))
    }

    fn non_apple_sync_targets(&self) -> HashSet<String> {
        let Some(catalog) = self.peer_catalog.get().and_then(Weak::upgrade) else {
            return HashSet::new();
        };
        catalog.non_apple_peer_ids()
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

    /// Enqueues a best-effort background save of the active application's icon into managed local
    /// icon storage (Kotlin `MacAppWindowManager.saveImagePathByApp`), so peers can fetch it via
    /// `/pull/icon/{source}` or receive it on file push. Processed serially by [`Self::run_icon_saver`].
    fn schedule_save_app_icon(&self, bundle_id: String, name: String) {
        let Some((local_id, paths)) = &self.local_icon_cache else {
            return;
        };
        if SourceIcon::new(paths, local_id, &name).is_none() {
            debug!("Skipping source icon save for unsafe name: {name:?}");
            return;
        }
        let mut queue = self
            .icon_save_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.tracked.insert(name.clone()) {
            queue.pending.push_back((bundle_id, name));
            drop(queue);
            self.icon_save_notify.notify_one();
        }
    }

    async fn run_icon_saver(self: Arc<Self>) {
        loop {
            let next = {
                self.icon_save_queue
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .pending
                    .pop_front()
            };
            let Some((bundle_id, name)) = next else {
                self.icon_save_notify.notified().await;
                continue;
            };
            if let Some((local_id, paths)) = self.local_icon_cache.clone() {
                let pasteboard = self.pasteboard.clone();
                let name_for_task = name.clone();
                if let Err(error) = tokio::task::spawn_blocking(move || {
                    save_app_icon_blocking(
                        pasteboard.as_ref(),
                        &paths,
                        &local_id,
                        &bundle_id,
                        &name_for_task,
                    );
                })
                .await
                {
                    error!("Failed to save app icon for {name}: {error}");
                }
            }
            self.icon_save_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tracked
                .remove(&name);
        }
    }

    #[cfg(test)]
    fn is_icon_save_idle(&self) -> bool {
        self.icon_save_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tracked
            .is_empty()
    }
}

fn save_app_icon_blocking(
    pasteboard: &dyn Pasteboard,
    paths: &UserDataPathProvider,
    local_id: &str,
    bundle_id: &str,
    name: &str,
) {
    let Some(icon) = SourceIcon::new(paths, local_id, name) else {
        return;
    };
    match icon.is_cached() {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            warn!("Failed to inspect cached icon for {name} ({bundle_id}): {error}");
            return;
        }
    }
    let Some(png) = pasteboard.app_icon_png(bundle_id) else {
        debug!("No icon available for {name} ({bundle_id})");
        return;
    };
    if let Err(error) = icon.store(&png) {
        warn!("Failed to save app icon for {name} ({bundle_id}): {error}");
    }
}

#[cfg(test)]
pub(crate) type RecordedWrites = Arc<Mutex<Vec<(PasteboardContents, bool)>>>;

#[cfg(test)]
pub(crate) fn recording_pasteboard_service(
    storage: Arc<crosspaste_storage::path::UserDataPathProvider>,
) -> (Arc<MacosPasteboardService>, RecordedWrites) {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_platform::pasteboard::{PasteboardChange, RemoteSource};
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::SqlPasteDao;

    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::plugin::process_plugin::process_plugins;
    use crate::paste::plugin::type_plugin::{FilePluginDependencies, type_plugins};

    struct RecordingPasteboard {
        writes: Arc<Mutex<Vec<(PasteboardContents, bool)>>>,
        change_count: AtomicI64,
    }

    impl Pasteboard for RecordingPasteboard {
        fn change_count(&self) -> i64 {
            self.change_count.load(Ordering::Relaxed)
        }

        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count.load(Ordering::Relaxed),
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            }
        }

        fn read(&self) -> Option<PasteboardContents> {
            None
        }

        fn active_app(&self) -> Option<ActiveApp> {
            None
        }

        fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
            if contents.representations.is_empty() {
                return None;
            }
            self.writes
                .lock()
                .unwrap()
                .push((contents.clone(), local_only));
            Some(self.change_count.fetch_add(1, Ordering::Relaxed) + 1)
        }
    }

    let writes = Arc::new(Mutex::new(Vec::new()));
    let pasteboard = Arc::new(RecordingPasteboard {
        writes: writes.clone(),
        change_count: AtomicI64::new(0),
    });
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
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage.clone()),
    ));
    let plugins = type_plugins(FilePluginDependencies {
        app_instance_id: "test-instance".into(),
        max_backup_file_size: 32,
        user_data_path_provider: storage,
        image_writer: crate::paste::system_image_writer(),
    });
    let consumer = Arc::new(TransferableConsumer::new(
        "test-instance".into(),
        dao,
        release,
        plugins.clone(),
    ));
    let producer = Arc::new(TransferableProducer::new(plugins));
    let service = Arc::new(MacosPasteboardService::new(
        pasteboard,
        consumer,
        producer,
        DesktopSourceExclusionService::new("[]", "[]"),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
        },
    ));
    (service, writes)
}

impl RemotePasteSink for MacosPasteboardService {
    fn enqueue_remote_paste(&self, paste: PasteData) {
        self.enqueue_remote_paste(paste);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::PasteItem;
    use crosspaste_platform::pasteboard::{PasteboardChange, RemoteSource, Representation};
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::paste::capture_policy::{
        APPLE_UNIVERSAL_CLIPBOARD_TYPE, MACOS_PASTEBOARD_SOURCE_TYPE, RUSTDESK_OWNER_FORMAT,
        RUSTDESK_SOURCE, WINDOWS_CAN_INCLUDE_IN_HISTORY,
    };
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::plugin::process_plugin::process_plugins;
    use crate::paste::plugin::type_plugin::{FilePluginDependencies, type_plugins};

    #[derive(Default)]
    struct FakePasteboard {
        state: StdMutex<FakeState>,
    }

    #[derive(Default)]
    struct FakeState {
        change_count: i64,
        remote: Option<RemoteSource>,
        concealed: bool,
        from_crosspaste: bool,
        types: Vec<String>,
        contents: Option<PasteboardContents>,
        app: Option<String>,
        app_bundle_id: Option<String>,
        explicit_source: Option<ActiveApp>,
        active_app_calls: usize,
        dwords: HashMap<String, Option<u32>>,
        dword_reads: usize,
        icon_png: Option<Vec<u8>>,
        icon_requested_bundle_ids: Vec<String>,
        /// Writes that land while the content is read.
        writes_during_read: i64,
        /// The next change lookup panics.
        panic_once: bool,
        /// The next clipboard write panics.
        panic_write_once: bool,
    }

    impl FakePasteboard {
        fn copy(&self, text: &str) {
            let mut state = self.state.lock().unwrap();
            state.change_count += 1;
            state.contents = Some(PasteboardContents {
                representations: vec![Representation::Text(text.into())],
            });
        }
    }

    impl Pasteboard for FakePasteboard {
        fn change_count(&self) -> i64 {
            self.state.lock().unwrap().change_count
        }

        fn change(&self, known: i64) -> PasteboardChange {
            let mut state = self.state.lock().unwrap();
            if std::mem::take(&mut state.panic_once) {
                drop(state);
                panic!("change lookup failed");
            }
            let moved = state.change_count != known;
            PasteboardChange {
                change_count: state.change_count,
                remote: if moved {
                    state.remote.unwrap_or(RemoteSource::Local)
                } else {
                    RemoteSource::Local
                },
                from_crosspaste: moved && state.from_crosspaste,
                concealed: moved && state.concealed,
                types: if moved {
                    state.types.clone()
                } else {
                    Vec::new()
                },
            }
        }

        fn read(&self) -> Option<PasteboardContents> {
            let mut state = self.state.lock().unwrap();
            state.change_count += state.writes_during_read;
            state.contents.clone()
        }

        fn active_app(&self) -> Option<ActiveApp> {
            let mut state = self.state.lock().unwrap();
            state.active_app_calls += 1;
            let name = state.app.clone()?;
            let bundle_id = state
                .app_bundle_id
                .clone()
                .unwrap_or_else(|| format!("com.example.{}", name.to_lowercase()));
            Some(ActiveApp { bundle_id, name })
        }

        fn explicit_source(&self, expected_change_count: i64) -> Option<ActiveApp> {
            let state = self.state.lock().unwrap();
            if state.change_count != expected_change_count {
                return None;
            }
            state.explicit_source.clone()
        }

        fn read_clipboard_dword(&self, format_name: &str) -> Option<u32> {
            let mut state = self.state.lock().unwrap();
            state.dword_reads += 1;
            state.dwords.get(format_name).copied().flatten()
        }

        fn app_icon_png(&self, bundle_id: &str) -> Option<Vec<u8>> {
            let mut state = self.state.lock().unwrap();
            state.icon_requested_bundle_ids.push(bundle_id.to_owned());
            state.icon_png.clone()
        }

        fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
            let mut state = self.state.lock().unwrap();
            if std::mem::take(&mut state.panic_write_once) {
                drop(state);
                panic!("clipboard write failed");
            }
            if contents.representations.is_empty() {
                return None;
            }
            state.change_count += 1;
            state.from_crosspaste = local_only;
            state.concealed = false;
            state.contents = Some(contents.clone());
            Some(state.change_count)
        }
    }

    struct Fixture {
        pasteboard: Arc<FakePasteboard>,
        dao: Arc<SqlPasteDao>,
        service: Arc<MacosPasteboardService>,
    }

    fn fixture(config: PasteboardConfig, exclusions: &str) -> Fixture {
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
        let storage = Arc::new(UserDataPathProvider::new(
            std::env::temp_dir().join("crosspaste-test-unused-storage"),
        ));
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage.clone()),
        ));
        let plugins = type_plugins(FilePluginDependencies {
            app_instance_id: "test-instance".into(),
            max_backup_file_size: 32,
            user_data_path_provider: storage,
            image_writer: crate::paste::system_image_writer(),
        });
        let consumer = Arc::new(TransferableConsumer::new(
            "test-instance".into(),
            dao.clone(),
            release,
            plugins.clone(),
        ));
        let producer = Arc::new(TransferableProducer::new(plugins));
        let pasteboard = Arc::new(FakePasteboard::default());
        let service = Arc::new(MacosPasteboardService::new(
            pasteboard.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::new(exclusions, "[]"),
            config,
        ));
        Fixture {
            pasteboard,
            dao,
            service,
        }
    }

    const RECORD_PRE_LAUNCH: PasteboardConfig = PasteboardConfig {
        enable_pasteboard_listening: true,
        last_pasteboard_change_count: -1,
        paste_write_scope: PasteWriteScope::PrimaryCategory,
    };

    async fn poll(fixture: &Fixture, first_read: bool) -> bool {
        match fixture.service.poll_pasteboard(first_read).await {
            Some(capture) => {
                capture.await.unwrap();
                true
            }
            None => false,
        }
    }

    fn texts(fixture: &Fixture) -> Vec<String> {
        fixture
            .dao
            .get_paste_data_list(10)
            .unwrap()
            .into_iter()
            .filter_map(|p| match p.paste_appear_item {
                Some(PasteItem::Text(t)) => Some(t.text),
                _ => None,
            })
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_is_recorded_once_with_its_source() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.pasteboard.state.lock().unwrap().app = Some("Notes".into());
        fixture.pasteboard.copy("hello");
        assert!(poll(&fixture, false).await);
        assert!(!poll(&fixture, false).await, "unchanged count");
        let rows = fixture.dao.get_paste_data_list(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source.as_deref(), Some("Notes"));
        assert_eq!(texts(&fixture), ["hello"]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_content_from_before_launch_is_always_skipped() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.pasteboard.copy("before launch");
        assert!(!poll(&fixture, true).await);
        fixture.pasteboard.copy("after launch");
        assert!(poll(&fixture, false).await);
        assert_eq!(texts(&fixture), ["after launch"]);
    }

    #[tokio::test(start_paused = true)]
    async fn own_writes_secrets_and_excluded_sources_are_not_recorded() {
        let fixture = fixture(RECORD_PRE_LAUNCH, r#"["1Password"]"#);
        fixture.pasteboard.state.lock().unwrap().from_crosspaste = true;
        fixture.pasteboard.copy("ours");
        assert!(!poll(&fixture, false).await);
        {
            let mut state = fixture.pasteboard.state.lock().unwrap();
            state.from_crosspaste = false;
            state.concealed = true;
        }
        fixture.pasteboard.copy("secret");
        assert!(!poll(&fixture, false).await);
        {
            let mut state = fixture.pasteboard.state.lock().unwrap();
            state.concealed = false;
            state.app = Some("1Password".into());
        }
        fixture.pasteboard.copy("from an excluded app");
        assert!(!poll(&fixture, false).await);
        assert!(texts(&fixture).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_that_a_write_overtook_is_discarded_and_the_next_poll_records_it() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.pasteboard.copy("mixed");
        fixture.pasteboard.state.lock().unwrap().writes_during_read = 1;
        assert!(!poll(&fixture, false).await);
        fixture.pasteboard.state.lock().unwrap().writes_during_read = 0;
        assert!(poll(&fixture, false).await);
        assert_eq!(texts(&fixture), ["mixed"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_pasteboard_is_retried_within_the_budget() {
        let calls = Arc::new(StdMutex::new(0));
        let counter = calls.clone();
        let result = exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || {
            let counter = counter.clone();
            async move {
                let mut calls = counter.lock().unwrap();
                *calls += 1;
                (*calls == 3).then_some("content")
            }
        })
        .await;
        assert_eq!(result, Some("content"));
        let start = Instant::now();
        let never: Option<()> =
            exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || async {
                None
            })
            .await;
        assert_eq!(never, None);
        assert_eq!(start.elapsed(), READ_RETRY_BUDGET);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panicking_poll_is_logged_and_polling_goes_on() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.service.start();
        // Let the initial poll establish the pre-launch baseline before injecting a panic.
        tokio::time::sleep(Duration::from_millis(50)).await;
        fixture.pasteboard.state.lock().unwrap().panic_once = true;
        fixture.pasteboard.copy("after a failed poll");
        let mut recorded = Vec::new();
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            recorded = texts(&fixture);
            if !recorded.is_empty() {
                break;
            }
        }
        fixture.service.stop();
        assert!(!fixture.pasteboard.state.lock().unwrap().panic_once);
        assert_eq!(recorded, ["after a failed poll"]);
    }

    fn text_paste(text: &str) -> PasteData {
        let item = PasteItem::Text(crosspaste_core::paste::create::text(
            vec!["Unicode String".into()],
            text.into(),
            None,
        ));
        PasteData {
            id: 1,
            app_instance_id: "peer".into(),
            paste_type: item.paste_type().code,
            paste_appear_item: Some(item),
            ..PasteData::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn own_writes_track_ownership_and_are_never_recaptured() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        assert!(!fixture.service.is_owner());

        // Write with local_only = false: even without the com.crosspaste marker, ownership
        // keeps the poll loop from recapturing our own write.
        let paste = text_paste("from crosspaste");
        assert!(
            fixture
                .service
                .try_write_pasteboard(&paste, false, None)
                .await
        );
        assert!(fixture.service.is_owner());
        assert!(!poll(&fixture, false).await);
        assert!(fixture.service.is_owner());
        assert!(texts(&fixture).is_empty());

        // Another app copies: ownership is lost and the new content is captured.
        fixture.pasteboard.copy("from another app");
        assert!(poll(&fixture, false).await);
        assert!(!fixture.service.is_owner());
        assert_eq!(texts(&fixture), ["from another app"]);

        // Single-item write with local_only = true sets both ownership and the marker.
        let item = PasteItem::Text(crosspaste_core::paste::create::text(
            vec!["Unicode String".into()],
            "single item".into(),
            None,
        ));
        assert!(fixture.service.try_write_pasteboard_item(&item, true).await);
        assert!(fixture.service.is_owner());
        assert!(fixture.pasteboard.state.lock().unwrap().from_crosspaste);
        assert!(!poll(&fixture, false).await);
        assert_eq!(texts(&fixture), ["from another app"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn enqueue_remote_paste_conflates_and_writes_newest() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.service.enqueue_remote_paste(text_paste("first"));
        fixture.service.enqueue_remote_paste(text_paste("second"));
        fixture.service.start();
        for _ in 0..30 {
            let contents = fixture.pasteboard.state.lock().unwrap().contents.clone();
            if contents
                .as_ref()
                .is_some_and(|c| c.representations == [Representation::Text("second".into())])
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        fixture.service.stop();
        assert_eq!(
            fixture.pasteboard.state.lock().unwrap().contents,
            Some(PasteboardContents {
                representations: vec![Representation::Text("second".into())],
            })
        );
        assert!(fixture.pasteboard.state.lock().unwrap().from_crosspaste);
    }

    #[tokio::test(start_paused = true)]
    async fn enqueue_remote_paste_is_ignored_when_listening_is_disabled() {
        let fixture = fixture(
            PasteboardConfig {
                enable_pasteboard_listening: false,
                ..RECORD_PRE_LAUNCH
            },
            "[]",
        );
        fixture.service.enqueue_remote_paste(text_paste("ignored"));
        assert!(fixture.service.remote_write_slot.lock().unwrap().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panicking_remote_write_is_logged_and_subsequent_writes_still_run() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.pasteboard.state.lock().unwrap().panic_write_once = true;
        fixture.service.start();
        fixture.service.enqueue_remote_paste(text_paste("panics"));
        for _ in 0..30 {
            if !fixture.pasteboard.state.lock().unwrap().panic_write_once {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!fixture.pasteboard.state.lock().unwrap().panic_write_once);

        fixture
            .service
            .enqueue_remote_paste(text_paste("after panic"));
        for _ in 0..30 {
            let contents = fixture.pasteboard.state.lock().unwrap().contents.clone();
            if contents
                .as_ref()
                .is_some_and(|c| c.representations == [Representation::Text("after panic".into())])
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        fixture.service.stop();
        assert_eq!(
            fixture.pasteboard.state.lock().unwrap().contents,
            Some(PasteboardContents {
                representations: vec![Representation::Text("after panic".into())],
            })
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn universal_clipboard_narrows_sync_targets_to_non_apple_peers() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use axum::routing::post;
        use crosspaste_core::platform::Platform;
        use crosspaste_storage::sync::sync_state;

        use crate::config::AppConfig;
        use crate::endpoint_info_factory::EndpointInfoFactory;
        use crate::net::paste_client::PasteClient;
        use crate::net::response::success_response;
        use crate::net::sync_info_factory::SyncInfoFactory;
        use crate::net::ws::WsSessionManager;
        use crate::paste::image_handler::tests::Recorder;
        use crate::routing::sync::{SyncRouting, sync_routing};
        use crate::sync::paste_sync_service::PasteSyncService;
        use crate::sync::test_support::{Device, LOOPBACK, serve, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let iphone = Device::new("iphone");
        let pixel = Device::new("pixel");
        desktop.pair(&iphone);
        desktop.pair(&pixel);

        let serve_peer = |peer: &Device, platform_name: &str, hits: Arc<AtomicUsize>| {
            let mut platform = crate::platform_utils::platform().clone();
            platform.name = platform_name.into();
            let (port_tx, port_rx) = tokio::sync::watch::channel(0);
            let sync_info_factory = Arc::new(SyncInfoFactory::new(
                peer.app_info.clone(),
                EndpointInfoFactory::new(port_rx, platform),
            ));
            let routing = Arc::new(SyncRouting {
                app_info: peer.app_info.clone(),
                network_interface_service: peer.network_interface_service.clone(),
                secure_store: peer.secure_store.clone(),
                sync_info_factory,
                sync_manager: peer.sync_manager(),
                control_challenge_store: Default::default(),
                enable_remote_show_pairing_code: true,
                config_manager: None,
                acceptance_window: Arc::new(
                    crate::pairing::acceptance_window::PairingAcceptanceWindow::with_defaults(
                        crate::pairing::system_clock(),
                    ),
                ),
                show_pairing_code_tx: None,
                qr_token_service: None,
                qr_rate_limiter: None,
                version_coordinator: None,
                pairing_v3_service: None,
                nearby_devices: None,
            });
            let router = sync_routing(routing)
                .route(
                    "/sync/paste",
                    post(move || {
                        let hits = hits.clone();
                        async move {
                            hits.fetch_add(1, Ordering::Relaxed);
                            success_response()
                        }
                    }),
                )
                .layer(axum::middleware::from_fn_with_state(
                    peer.secure_store.clone(),
                    crate::net::plugin::server_encryption::server_encryption,
                ));
            async move {
                let served = serve(router).await;
                port_tx.send_replace(served.port);
                served
            }
        };

        let apple_hits = Arc::new(AtomicUsize::new(0));
        let apple_peer = serve_peer(&iphone, Platform::IPHONE, apple_hits.clone()).await;

        let android_hits = Arc::new(AtomicUsize::new(0));
        let android_peer = serve_peer(&pixel, Platform::ANDROID, android_hits.clone()).await;

        let save_platform = |peer: &str, port: u16, platform_name: &str| {
            use crosspaste_core::dto::sync::{EndpointInfo, SyncInfo};
            let mut platform = crate::platform_utils::platform().clone();
            platform.name = platform_name.into();
            let sync_info = SyncInfo {
                app_info: crate::app_info_factory::create_app_info(peer.into()),
                endpoint_info: EndpointInfo {
                    device_id: "device".into(),
                    device_name: "Peer".into(),
                    platform,
                    host_info_list: Vec::new(),
                    port: i32::from(port),
                },
            };
            desktop
                .dao
                .insert_or_update_sync_info(&sync_info, None)
                .unwrap();
        };
        let iphone_info = desktop.know(
            &iphone,
            apple_peer.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        save_platform(iphone.id(), apple_peer.port, Platform::IPHONE);
        desktop.dao.update_connect_info(&iphone_info).unwrap();

        let pixel_info = desktop.know(
            &pixel,
            android_peer.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        save_platform(pixel.id(), android_peer.port, Platform::ANDROID);
        desktop.dao.update_connect_info(&pixel_info).unwrap();

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| {
            manager.get_sync_handler("iphone").is_some()
                && manager.get_sync_handler("pixel").is_some()
        })
        .await;

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let (sync_service, queue) = PasteSyncService::new(
            desktop.id().into(),
            dao.clone(),
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &AppConfig::default(),
        );
        let sync_service = Arc::new(sync_service);
        sync_service.attach_sync_manager(&manager);
        let worker = tokio::spawn(sync_service.clone().run_sync_jobs(queue));

        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(8 << 20, storage.clone()),
        ));
        release.attach_paste_sync(&sync_service);
        let plugins = type_plugins(FilePluginDependencies {
            app_instance_id: desktop.id().into(),
            max_backup_file_size: 1,
            user_data_path_provider: storage,
            image_writer: Arc::new(Recorder::default()),
        });
        let consumer = Arc::new(TransferableConsumer::new(
            desktop.id().into(),
            dao.clone(),
            release,
            plugins.clone(),
        ));
        let producer = Arc::new(TransferableProducer::new(plugins));
        let pasteboard = Arc::new(FakePasteboard::default());
        let service = Arc::new(MacosPasteboardService::new(
            pasteboard.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::new("[]", "[]"),
            RECORD_PRE_LAUNCH,
        ));
        service.attach_sync_manager(&manager);

        {
            let mut state = pasteboard.state.lock().unwrap();
            state.change_count = 1;
            state.remote = Some(RemoteSource::UniversalClipboard);
            state.contents = Some(PasteboardContents {
                representations: vec![Representation::Text("from iphone".into())],
            });
        }

        assert_eq!(
            service.non_apple_sync_targets(),
            HashSet::from(["pixel".to_owned()])
        );
        let task = service.poll_pasteboard(false).await.unwrap();
        task.await.unwrap();
        assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 1);
        assert_eq!(
            manager
                .get_sync_handler("pixel")
                .unwrap()
                .current_sync_runtime_info()
                .connect_state,
            sync_state::CONNECTED
        );

        wait_until(|| android_hits.load(Ordering::Relaxed) == 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(apple_hits.load(Ordering::Relaxed), 0);
        assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 1);

        // Xcode DeviceSync also counts as remote and narrows to non-Apple peers.
        {
            let mut state = pasteboard.state.lock().unwrap();
            state.change_count = 2;
            state.remote = Some(RemoteSource::DeviceSync);
            state.contents = Some(PasteboardContents {
                representations: vec![Representation::Text("from xcode device".into())],
            });
        }
        let task = service.poll_pasteboard(false).await.unwrap();
        task.await.unwrap();
        wait_until(|| android_hits.load(Ordering::Relaxed) == 2).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(apple_hits.load(Ordering::Relaxed), 0);
        assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 2);

        worker.abort();
        let _ = worker.await;
        manager.stop();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn local_capture_caches_source_app_icon_once_and_skips_excluded_and_unsafe_sources() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "local-mac".into(),
            app_version: "1.0.0".into(),
            app_revision: "abc".into(),
            user_name: "testUser".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage.clone()),
        ));
        let plugins = type_plugins(FilePluginDependencies {
            app_instance_id: "local-mac".into(),
            max_backup_file_size: 32,
            user_data_path_provider: storage.clone(),
            image_writer: crate::paste::system_image_writer(),
        });
        let consumer = Arc::new(TransferableConsumer::new(
            "local-mac".into(),
            dao,
            release,
            plugins.clone(),
        ));
        let producer = Arc::new(TransferableProducer::new(plugins));
        let pasteboard = Arc::new(FakePasteboard::default());
        let service = Arc::new(
            MacosPasteboardService::new(
                pasteboard.clone(),
                consumer,
                producer,
                DesktopSourceExclusionService::new(r#"["1Password"]"#, "[]"),
                RECORD_PRE_LAUNCH,
            )
            .with_local_icon_cache("local-mac".into(), storage.clone()),
        );
        // Spawn only the icon saver worker (not the 280 ms polling loop) so the test drives
        // `poll_pasteboard` deterministically while verifying serial background icon saving.
        let icon_worker = tokio::spawn(service.clone().run_icon_saver());

        let png_bytes = b"\x89PNG\r\n\x1a\nfake-icon".to_vec();

        // 1. First copy from Notes saves its icon to icons/local-mac/Notes.png.
        {
            let mut state = pasteboard.state.lock().unwrap();
            state.app = Some("Notes".into());
            state.app_bundle_id = Some("com.apple.Notes".into());
            state.icon_png = Some(png_bytes.clone());
        }
        pasteboard.copy("first");
        service.poll_pasteboard(false).await.unwrap().await.unwrap();

        let icon = SourceIcon::new(&storage, "local-mac", "Notes").unwrap();
        for _ in 0..50 {
            if icon.is_cached().unwrap_or(false) && service.is_icon_save_idle() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(service.is_icon_save_idle());
        assert_eq!(icon.read().unwrap(), png_bytes);
        assert_eq!(
            pasteboard.state.lock().unwrap().icon_requested_bundle_ids,
            vec!["com.apple.Notes"]
        );

        // 2. Second copy from Notes after the worker is idle goes through the worker again,
        //    hits `icon.is_cached() == Ok(true)`, and does NOT re-render the icon.
        pasteboard.copy("second");
        service.poll_pasteboard(false).await.unwrap().await.unwrap();
        for _ in 0..50 {
            if service.is_icon_save_idle() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(service.is_icon_save_idle());
        assert_eq!(
            pasteboard.state.lock().unwrap().icon_requested_bundle_ids,
            vec!["com.apple.Notes"]
        );

        // 3. Excluded source does not save an icon.
        pasteboard.state.lock().unwrap().app = Some("1Password".into());
        pasteboard.copy("secret");
        assert!(service.poll_pasteboard(false).await.is_none());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            pasteboard.state.lock().unwrap().icon_requested_bundle_ids,
            vec!["com.apple.Notes"]
        );
        assert!(
            !SourceIcon::new(&storage, "local-mac", "1Password")
                .unwrap()
                .is_cached()
                .unwrap()
        );

        // 4. Unsafe source name is skipped without error or extra icon requests.
        pasteboard.state.lock().unwrap().app = Some("../evil".into());
        pasteboard.copy("weird");
        service.poll_pasteboard(false).await.unwrap().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            pasteboard.state.lock().unwrap().icon_requested_bundle_ids,
            vec!["com.apple.Notes"]
        );

        icon_worker.abort();
        let _ = icon_worker.await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn resume_after_pause_always_skips_pre_resume_content() {
        use crate::config::{AppConfig, ConfigManager, ConfigValue};

        let f = fixture(RECORD_PRE_LAUNCH, "[]");
        let cfg_dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(ConfigManager::for_user_dir(
            cfg_dir.path(),
            AppConfig {
                enable_pasteboard_listening: true,
                source_exclusions: r#"["1Password"]"#.into(),
                ..AppConfig::default()
            },
        ));
        f.service.attach_config_manager(&manager);

        // Initial active copy establishes change_count = 1.
        f.pasteboard.copy("initial");
        assert!(poll(&f, false).await);
        assert_eq!(texts(&f), ["initial"]);

        // Pause listening -> persists lastPasteboardChangeCount = 1.
        manager
            .update_fields(&[("enablePasteboardListening", ConfigValue::Bool(false))])
            .unwrap();
        assert!(!poll(&f, false).await);
        assert_eq!(manager.current().last_pasteboard_change_count, 1);

        // Copy from an excluded app while paused -> change_count becomes 2.
        f.pasteboard.state.lock().unwrap().app = Some("1Password".into());
        f.pasteboard.copy("secret-while-paused");
        assert!(!poll(&f, false).await);

        // Resume while CrossPaste is in front -> skips "secret-while-paused", syncs to 2.
        f.pasteboard.state.lock().unwrap().app = Some(APP_NAME.into());
        manager
            .update_fields(&[("enablePasteboardListening", ConfigValue::Bool(true))])
            .unwrap();
        assert!(!poll(&f, false).await);
        assert_eq!(texts(&f), ["initial"]);

        // Subsequent copy from a non-excluded app while active IS recorded.
        f.pasteboard.state.lock().unwrap().app = Some("Notes".into());
        f.pasteboard.copy("after-resume-1");
        assert!(poll(&f, false).await);
        assert_eq!(texts(&f), ["after-resume-1", "initial"]);

        // Pause and resume with NO clipboard change -> must not duplicate.
        manager
            .update_fields(&[("enablePasteboardListening", ConfigValue::Bool(false))])
            .unwrap();
        assert!(!poll(&f, false).await);
        manager
            .update_fields(&[("enablePasteboardListening", ConfigValue::Bool(true))])
            .unwrap();
        assert!(!poll(&f, false).await);
        assert_eq!(texts(&f), ["after-resume-1", "initial"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_source_exclusion_updates_take_effect_without_restart() {
        use crate::config::{AppConfig, ConfigManager, ConfigValue};

        let f = fixture(RECORD_PRE_LAUNCH, "[]");
        let cfg_dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(ConfigManager::for_user_dir(
            cfg_dir.path(),
            AppConfig::default(),
        ));
        f.service.attach_config_manager(&manager);

        f.pasteboard.state.lock().unwrap().app = Some("Bitwarden".into());
        f.pasteboard.copy("before-exclude");
        assert!(poll(&f, false).await);
        assert_eq!(texts(&f), ["before-exclude"]);

        manager
            .update_fields(&[(
                "sourceExclusions",
                ConfigValue::String(r#"["Bitwarden"]"#.into()),
            )])
            .unwrap();
        f.pasteboard.copy("after-exact-exclude");
        assert!(!poll(&f, false).await);

        manager
            .update_fields(&[
                ("sourceExclusions", ConfigValue::String("[]".into())),
                (
                    "sourceExclusionPatterns",
                    ConfigValue::String(r#"["warden"]"#.into()),
                ),
            ])
            .unwrap();
        f.pasteboard.copy("after-pattern-exclude");
        assert!(!poll(&f, false).await);
        assert_eq!(texts(&f), ["before-exclude"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn current_paste_id_tracks_live_clipboard_and_clears_on_external_or_skipped_copy() {
        let f = fixture(RECORD_PRE_LAUNCH, r#"["1Password"]"#);

        // Pre-launch clipboard content is ignored and must not populate current_paste_id.
        f.pasteboard.copy("pre-launch");
        assert!(!poll(&f, true).await);
        assert_eq!(f.service.current_paste_id().await, None);

        // Captured normal copy binds current_paste_id to the released paste at this change_count.
        f.pasteboard.copy("captured-first");
        assert!(poll(&f, false).await);
        let first_id = f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id;
        assert_eq!(f.service.current_paste_id().await, Some(first_id));

        // Even BEFORE the next poll runs, a brand-new external copy invalidates current_paste_id.
        f.pasteboard.state.lock().unwrap().app = Some("1Password".into());
        f.pasteboard.copy("secret-external");
        assert_eq!(f.service.current_paste_id().await, None);

        // Excluded copy skipped by poll keeps current_paste_id cleared.
        assert!(!poll(&f, false).await);
        assert_eq!(f.service.current_paste_id().await, None);

        // Writing a stored paste via CrossPaste re-binds current_paste_id to that paste.
        let first_paste = f.dao.get_loaded_paste_data(first_id).unwrap().unwrap();
        assert!(
            f.service
                .try_write_pasteboard(&first_paste, true, None)
                .await
        );
        assert_eq!(f.service.current_paste_id().await, Some(first_id));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn duplicate_image_copy_keeps_current_paste_id_bound_to_kept_record() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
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
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage.clone()),
        ));
        let plugins = type_plugins(FilePluginDependencies {
            app_instance_id: "test-instance".into(),
            max_backup_file_size: 32,
            user_data_path_provider: storage,
            image_writer: Arc::new(crate::paste::image_handler::tests::Recorder::default()),
        });
        let consumer = Arc::new(TransferableConsumer::new(
            "test-instance".into(),
            dao.clone(),
            release,
            plugins.clone(),
        ));
        let producer = Arc::new(TransferableProducer::new(plugins));
        let pasteboard = Arc::new(FakePasteboard::default());
        let service = Arc::new(MacosPasteboardService::new(
            pasteboard.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::new("[]", "[]"),
            RECORD_PRE_LAUNCH,
        ));
        let f = Fixture {
            pasteboard,
            dao,
            service,
        };
        let png = b"duplicate-png-bytes".to_vec();

        // First copy of the PNG creates and binds record 1.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.change_count += 1;
            state.contents = Some(PasteboardContents {
                representations: vec![Representation::Image(png.clone())],
            });
        }
        assert!(poll(&f, false).await);
        let first_id = f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id;
        assert_eq!(f.service.current_paste_id().await, Some(first_id));

        // Second copy of the exact same PNG within the dedup window discards the duplicate row
        // while keeping the active clipboard bound to the retained record.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.change_count += 1;
            state.contents = Some(PasteboardContents {
                representations: vec![Representation::Image(png)],
            });
        }
        assert!(poll(&f, false).await);
        assert_eq!(f.dao.get_paste_data_list(10).unwrap().len(), 1);
        assert_eq!(f.service.current_paste_id().await, Some(first_id));
    }

    #[tokio::test]
    async fn push_change_watcher_wakes_capture_loop_and_drops_on_stop() {
        use std::sync::atomic::AtomicBool;

        struct PushPasteboard {
            inner: FakePasteboard,
            callback: StdMutex<Option<Box<dyn Fn() + Send + Sync>>>,
            dropped: Arc<AtomicBool>,
        }

        struct DropGuard(Arc<AtomicBool>);
        impl Drop for DropGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        impl Pasteboard for PushPasteboard {
            fn change_count(&self) -> i64 {
                self.inner.change_count()
            }
            fn change(&self, known: i64) -> PasteboardChange {
                self.inner.change(known)
            }
            fn read(&self) -> Option<PasteboardContents> {
                self.inner.read()
            }
            fn active_app(&self) -> Option<ActiveApp> {
                self.inner.active_app()
            }
            fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
                self.inner.write(contents, local_only)
            }
            fn subscribe_changes(
                &self,
                on_change: Box<dyn Fn() + Send + Sync>,
            ) -> Option<Box<dyn Send + Sync>> {
                *self.callback.lock().unwrap() = Some(on_change);
                Some(Box::new(DropGuard(self.dropped.clone())))
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let pasteboard = Arc::new(PushPasteboard {
            inner: FakePasteboard::default(),
            callback: StdMutex::new(None),
            dropped: dropped.clone(),
        });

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
        let storage = Arc::new(UserDataPathProvider::new(
            std::env::temp_dir().join("crosspaste-test-push-watcher"),
        ));
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage.clone()),
        ));
        let plugins = type_plugins(FilePluginDependencies {
            app_instance_id: "test-instance".into(),
            max_backup_file_size: 32,
            user_data_path_provider: storage,
            image_writer: crate::paste::system_image_writer(),
        });
        let consumer = Arc::new(TransferableConsumer::new(
            "test-instance".into(),
            dao.clone(),
            release,
            plugins.clone(),
        ));
        let producer = Arc::new(TransferableProducer::new(plugins));
        let service = Arc::new(MacosPasteboardService::new(
            pasteboard.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::new("[]", "[]"),
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 0,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
            },
        ));

        service.start();
        // Let the initial pre-launch sync run and enter `select!`.
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!dropped.load(Ordering::SeqCst));

        // Copy and fire the push callback; capture should finish well before the 1s fallback poll.
        pasteboard.inner.copy("pushed-in-realtime");
        if let Some(cb) = pasteboard.callback.lock().unwrap().as_ref() {
            cb();
        }

        let deadline = Instant::now() + Duration::from_millis(500);
        while dao.get_latest_loaded_paste_data().unwrap().is_none() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let loaded = dao
            .get_latest_loaded_paste_data()
            .unwrap()
            .expect("pushed paste should be released well before fallback interval");
        assert_eq!(
            loaded.paste_search_content.as_deref(),
            Some("pushed in realtime")
        );

        service.stop();
        assert!(
            dropped.load(Ordering::SeqCst),
            "watcher guard must be dropped synchronously on stop()"
        );
    }

    #[tokio::test]
    async fn explicit_source_overrides_frontmost_app_and_honors_exclusions() {
        let f = fixture(
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 0,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
            },
            r#"["Bitwarden"]"#,
        );
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.app = Some("Ghostty".into());
            state.types = vec![
                "public.utf8-plain-text".into(),
                MACOS_PASTEBOARD_SOURCE_TYPE.into(),
            ];
            state.explicit_source = Some(ActiveApp {
                bundle_id: "com.apple.calculator".into(),
                name: "Calculator".into(),
            });
        }
        f.pasteboard.copy("42");

        let handle = f.service.poll_pasteboard(false).await.unwrap();
        handle.await.unwrap();

        let stored = f.dao.get_latest_loaded_paste_data().unwrap().unwrap();
        assert_eq!(stored.source.as_deref(), Some("Calculator"));
        assert!(!stored.remote);
        assert_eq!(f.pasteboard.state.lock().unwrap().active_app_calls, 0);

        // Background password manager declaring explicit source must be excluded even when a
        // non-excluded app is frontmost.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.explicit_source = Some(ActiveApp {
                bundle_id: "com.bitwarden.desktop".into(),
                name: "Bitwarden".into(),
            });
        }
        f.pasteboard.copy("top-secret");
        assert!(f.service.poll_pasteboard(false).await.is_none());
        assert_eq!(
            f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id,
            stored.id
        );
    }

    #[tokio::test]
    async fn rustdesk_conflict_rule_attributes_local_only_and_skips_frontmost_app() {
        let f = fixture(
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 0,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
            },
            r#"["Bitwarden"]"#,
        );
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.app = Some("Bitwarden".into());
            state.types = vec![
                "public.utf8-plain-text".into(),
                RUSTDESK_OWNER_FORMAT.into(),
            ];
        }
        f.pasteboard.copy("from-remote-desktop");

        let handle = f.service.poll_pasteboard(false).await.unwrap();
        handle.await.unwrap();

        let stored = f.dao.get_latest_loaded_paste_data().unwrap().unwrap();
        assert_eq!(stored.source.as_deref(), Some(RUSTDESK_SOURCE));
        assert!(
            stored.remote,
            "RustDesk LocalOnly capture must set remote=true"
        );
        assert_eq!(f.pasteboard.state.lock().unwrap().active_app_calls, 0);
    }

    #[tokio::test]
    async fn universal_clipboard_counter_waits_for_pre_launch_exclusion_and_concealed_checks() {
        let f = fixture(
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 0,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
            },
            r#"["Notes"]"#,
        );
        let uc_rx = f.service.subscribe_universal_clipboard();

        // 1. Pre-launch Universal Clipboard content is skipped without notifying.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.app = Some("Safari".into());
            state.types = vec![APPLE_UNIVERSAL_CLIPBOARD_TYPE.into()];
        }
        f.pasteboard.copy("pre-launch");
        assert!(f.service.poll_pasteboard(true).await.is_none());
        assert_eq!(*uc_rx.borrow(), 0);

        // 2. Excluded source does not notify.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.app = Some("Notes".into());
            state.types = vec![APPLE_UNIVERSAL_CLIPBOARD_TYPE.into()];
        }
        f.pasteboard.copy("excluded");
        assert!(f.service.poll_pasteboard(false).await.is_none());
        assert_eq!(*uc_rx.borrow(), 0);

        // 3. Concealed Universal Clipboard content does not notify.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.app = Some("Safari".into());
            state.types = vec![
                APPLE_UNIVERSAL_CLIPBOARD_TYPE.into(),
                "org.nspasteboard.ConcealedType".into(),
            ];
        }
        f.pasteboard.copy("secret");
        assert!(f.service.poll_pasteboard(false).await.is_none());
        assert_eq!(*uc_rx.borrow(), 0);

        // 4. Allowed Universal Clipboard content notifies and captures.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.app = Some("Safari".into());
            state.types = vec![APPLE_UNIVERSAL_CLIPBOARD_TYPE.into()];
        }
        f.pasteboard.copy("allowed");
        let handle = f.service.poll_pasteboard(false).await.unwrap();
        handle.await.unwrap();
        assert_eq!(*uc_rx.borrow(), 1);
    }

    #[tokio::test]
    async fn windows_can_include_in_history_skips_dword_read_for_excluded_source() {
        let f = fixture(
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 0,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
            },
            r#"["Bitwarden"]"#,
        );
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.app = Some("Bitwarden".into());
            state.types = vec![WINDOWS_CAN_INCLUDE_IN_HISTORY.into()];
            state
                .dwords
                .insert(WINDOWS_CAN_INCLUDE_IN_HISTORY.into(), Some(0));
        }
        f.pasteboard.copy("excluded-secret");
        assert!(f.service.poll_pasteboard(false).await.is_none());
        assert_eq!(f.pasteboard.state.lock().unwrap().dword_reads, 0);

        // Non-excluded source with DWORD=0 is concealed.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state.app = Some("Notepad".into());
        }
        f.pasteboard.copy("concealed-secret");
        assert!(f.service.poll_pasteboard(false).await.is_none());
        assert_eq!(f.pasteboard.state.lock().unwrap().dword_reads, 1);

        // Non-excluded source with DWORD=1 is captured.
        {
            let mut state = f.pasteboard.state.lock().unwrap();
            state
                .dwords
                .insert(WINDOWS_CAN_INCLUDE_IN_HISTORY.into(), Some(1));
        }
        f.pasteboard.copy("allowed-text");
        let handle = f.service.poll_pasteboard(false).await.unwrap();
        handle.await.unwrap();
        assert!(f.dao.get_latest_loaded_paste_data().unwrap().is_some());
    }

    #[tokio::test]
    async fn legacy_software_compatibility_config_forwards_supplement_ansi_text_option() {
        struct OptionRecordingPasteboard {
            recorded_options: Arc<StdMutex<Vec<bool>>>,
            change_count: AtomicI64,
        }

        impl Pasteboard for OptionRecordingPasteboard {
            fn change_count(&self) -> i64 {
                self.change_count.load(Ordering::Relaxed)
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
                None
            }
            fn active_app(&self) -> Option<ActiveApp> {
                None
            }
            fn write(&self, _contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
                Some(self.change_count.fetch_add(1, Ordering::Relaxed) + 1)
            }
            fn write_with_options(
                &self,
                _contents: &PasteboardContents,
                _local_only: bool,
                supplement_ansi_text: bool,
            ) -> Option<i64> {
                self.recorded_options
                    .lock()
                    .unwrap()
                    .push(supplement_ansi_text);
                Some(self.change_count.fetch_add(1, Ordering::Relaxed) + 1)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let recorded = Arc::new(StdMutex::new(Vec::new()));
        let pb = Arc::new(OptionRecordingPasteboard {
            recorded_options: recorded.clone(),
            change_count: AtomicI64::new(0),
        });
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
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage.clone()),
        ));
        let plugins = type_plugins(FilePluginDependencies {
            app_instance_id: "test-instance".into(),
            max_backup_file_size: 32,
            user_data_path_provider: storage,
            image_writer: crate::paste::system_image_writer(),
        });
        let consumer = Arc::new(TransferableConsumer::new(
            "test-instance".into(),
            dao,
            release,
            plugins.clone(),
        ));
        let producer = Arc::new(TransferableProducer::new(plugins));
        let service = MacosPasteboardService::new(
            pb,
            consumer,
            producer,
            DesktopSourceExclusionService::new("[]", "[]"),
            PasteboardConfig {
                enable_pasteboard_listening: true,
                last_pasteboard_change_count: 0,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
            },
        );
        let cm = Arc::new(crate::config::ConfigManager::for_user_dir(
            dir.path(),
            crate::config::AppConfig::default(),
        ));
        service.attach_config_manager(&cm);

        let item = PasteItem::Text(crosspaste_core::paste::create::text(
            vec!["Unicode String".into()],
            "legacy test".into(),
            None,
        ));
        assert!(service.try_write_pasteboard_item(&item, true).await);

        cm.update_fields(&[(
            "legacySoftwareCompatibility",
            crate::config::ConfigValue::Bool(true),
        )])
        .unwrap();
        assert!(service.try_write_pasteboard_item(&item, true).await);

        assert_eq!(*recorded.lock().unwrap(), vec![false, true]);
    }
}
