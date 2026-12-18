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

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use crosspaste_core::app_info::APP_NAME;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_platform::pasteboard::{
    ActiveApp, FullscreenState, Pasteboard, PasteboardChange, PasteboardContents,
};
use crosspaste_storage::path::UserDataPathProvider;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use tracing::{debug, error, info, warn};

use crate::ports::{RemotePasteSink, SyncPeerCatalog};

use super::capture_policy::{
    APPLE_UNIVERSAL_CLIPBOARD_ID, ClipboardCaptureDecision, ClipboardCapturePolicy,
    ClipboardMetadata,
};
use super::plugin::type_plugin::PasteWriteScope;
use super::source_exclusion::DesktopSourceExclusionService;
use super::transferable_consumer::TransferableConsumer;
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

/// The pasteboard settings of `appConfig.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteboardConfig {
    pub enable_pasteboard_listening: bool,
    pub last_pasteboard_change_count: i64,
    pub paste_write_scope: PasteWriteScope,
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
    change_count: AtomicI64,
    was_listening: AtomicBool,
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
    icon_saver: Option<Arc<SourceIconSaver>>,
    universal_clipboard_tx: tokio::sync::watch::Sender<u64>,
    job: Mutex<Option<JoinHandle<()>>>,
    remote_writer_job: Mutex<Option<JoinHandle<()>>>,
    change_notify: Arc<Notify>,
    change_watcher: Mutex<Option<Box<dyn Send + Sync>>>,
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
            change_count: AtomicI64::new(config.last_pasteboard_change_count),
            was_listening: AtomicBool::new(config.enable_pasteboard_listening),
            config,
            write_lock: tokio::sync::Mutex::new(()),
            owner_change_count: Mutex::new(None),
            current_paste: Arc::new(Mutex::new(None)),
            remote_write_slot: Mutex::new(None),
            remote_write_notify: Notify::new(),
            peer_catalog: OnceLock::new(),
            config_manager: OnceLock::new(),
            icon_saver: None,
            universal_clipboard_tx: tokio::sync::watch::channel(0).0,
            job: Mutex::new(None),
            remote_writer_job: Mutex::new(None),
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
        self.icon_saver = Some(SourceIconSaver::new(
            self.pasteboard.clone(),
            local_app_instance_id,
            paths,
        ));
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
        if let Some(saver) = &self.icon_saver {
            saver.start();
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
        if let Some(saver) = &self.icon_saver {
            saver.stop();
        }
        self.persist_last_change_count();
    }

    /// Whether CrossPaste's last write is still the active content on the clipboard. Updated by
    /// the polling/watcher loop, so an external copy can leave this `true` until the next check.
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
                        // Run each write in its own task so a panic in a platform clipboard call
                        // is logged and does not kill the remote writer loop.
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
            // Each poll runs as its own task, so a panic in it (a platform clipboard call or the
            // code around it) is logged and the next poll still runs, as Kotlin's `runCatching`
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

        if let Some(app) = active_app
            && let Some(saver) = &self.icon_saver
        {
            saver.schedule(app.bundle_id, app.name);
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
