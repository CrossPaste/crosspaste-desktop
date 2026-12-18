//! GTK-free notifications store managing both:
//! 1. Discrete live toast/desktop notifications (`NotificationListener` -> `UiNotification`) via
//!    [`OrderedEventQueue`] (FIFO, never overwriting earlier undrained notifications).
//! 2. Replaceable persisted Notification Center snapshots (`NotificationCenterListener` ->
//!    `NotificationCenterSnapshot`) via [`LatestValueMailbox`] with monotonic revision guarding.
//!
//! Canonical L2 store matching macOS `NotificationStore.swift` and Windows `NotificationStore.cs`.

use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, NotificationCenterListener, NotificationCenterSnapshot, NotificationListener, UiError,
    UiNotification,
};

use crate::mailbox::{LatestValueMailbox, OrderedEventQueue};
use crate::stores::CancelableSubscription;

/// Abstract host seam for [`NotificationStore`].
pub trait NotificationHost: Send + Sync {
    fn subscribe_notifications(
        &self,
        listener: Arc<dyn NotificationListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;

    fn subscribe_saved_notifications(
        &self,
        listener: Arc<dyn NotificationCenterListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl NotificationHost for AppHost {
    fn subscribe_notifications(
        &self,
        listener: Arc<dyn NotificationListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_notifications(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }

    fn subscribe_saved_notifications(
        &self,
        listener: Arc<dyn NotificationCenterListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_saved_notifications(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

struct QueueNotificationListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    queue: Arc<OrderedEventQueue<UiNotification>>,
    schedule_wakeup: W,
}

impl<W> NotificationListener for QueueNotificationListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_notification(&self, notification: UiNotification) {
        if self.queue.push(notification) {
            (self.schedule_wakeup)();
        }
    }
}

struct MailboxSavedNotificationsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<NotificationCenterSnapshot>>,
    schedule_wakeup: W,
}

impl<W> NotificationCenterListener for MailboxSavedNotificationsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_snapshot(&self, snapshot: NotificationCenterSnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

/// Outcome returned by [`NotificationStore::apply_load_result`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationLoadOutcome {
    pub applied: bool,
    pub was_loaded: bool,
    pub had_load_failed: bool,
    pub succeeded: bool,
}

/// Outcome returned by [`NotificationStore::apply_clear_result`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationClearOutcome {
    pub applied: bool,
    pub succeeded: bool,
}

/// App-scoped GTK-free store for live discrete notifications and Notification Center history.
pub struct NotificationStore {
    live_queue: Option<Arc<OrderedEventQueue<UiNotification>>>,
    live_sub: Option<Box<dyn CancelableSubscription>>,

    saved_mailbox: Option<Arc<LatestValueMailbox<NotificationCenterSnapshot>>>,
    saved_sub: Option<Box<dyn CancelableSubscription>>,

    saved_notifications: Option<NotificationCenterSnapshot>,
    loaded: bool,
    load_failed: bool,
    clear_failed: bool,
    clearing: bool,
}

impl Default for NotificationStore {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationStore {
    pub fn new() -> Self {
        Self {
            live_queue: None,
            live_sub: None,
            saved_mailbox: None,
            saved_sub: None,
            saved_notifications: None,
            loaded: false,
            load_failed: false,
            clear_failed: false,
            clearing: false,
        }
    }

    pub fn attach_live<W>(
        &mut self,
        host: &dyn NotificationHost,
        schedule_wakeup: W,
    ) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach_live();
        let queue = OrderedEventQueue::new();
        let listener: Arc<dyn NotificationListener> = Arc::new(QueueNotificationListener {
            queue: queue.clone(),
            schedule_wakeup,
        });
        let sub = host.subscribe_notifications(listener)?;
        self.live_queue = Some(queue);
        self.live_sub = Some(sub);
        Ok(())
    }

    pub fn attach_saved<W>(
        &mut self,
        host: &dyn NotificationHost,
        schedule_wakeup: W,
    ) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach_saved();
        let mailbox = LatestValueMailbox::new();
        let listener: Arc<dyn NotificationCenterListener> =
            Arc::new(MailboxSavedNotificationsListener {
                mailbox: mailbox.clone(),
                schedule_wakeup,
            });
        let sub = host.subscribe_saved_notifications(listener)?;
        self.saved_mailbox = Some(mailbox);
        self.saved_sub = Some(sub);
        Ok(())
    }

    pub fn detach_live(&mut self) {
        if let Some(queue) = self.live_queue.take() {
            queue.close();
        }
        if let Some(sub) = self.live_sub.take() {
            sub.cancel();
        }
    }

    pub fn detach_saved(&mut self) {
        if let Some(mailbox) = self.saved_mailbox.take() {
            mailbox.close();
        }
        if let Some(sub) = self.saved_sub.take() {
            sub.cancel();
        }
    }

    pub fn detach(&mut self) {
        self.detach_live();
        self.detach_saved();
    }

    /// Pops the next queued discrete live notification in FIFO order.
    ///
    /// Using `pop_next` in a drain loop ensures that if handling a notification closes/detaches
    /// the store, any remaining queued notifications are dropped immediately.
    pub fn pop_next_live_notification(&self) -> Option<UiNotification> {
        self.live_queue.as_ref()?.pop_next()
    }

    /// Drains the latest coalesced Notification Center snapshot and applies it if its revision
    /// does not regress. Returns `true` when `saved_notifications` changed.
    pub fn drain_saved_mailbox(&mut self) -> bool {
        let Some(snapshot) = self.saved_mailbox.as_ref().and_then(|m| m.take_latest()) else {
            return false;
        };
        self.apply_saved_snapshot(snapshot)
    }

    /// Applies `snapshot` only if its revision does not regress behind the currently held snapshot.
    /// Returns `true` when `saved_notifications` was updated.
    pub fn apply_saved_snapshot(&mut self, snapshot: NotificationCenterSnapshot) -> bool {
        if !should_apply_notification_snapshot(self.saved_notifications.as_ref(), &snapshot) {
            return false;
        }
        let loaded = snapshot.loaded;
        self.saved_notifications = Some(snapshot);
        if loaded {
            self.loaded = true;
            self.load_failed = false;
        }
        true
    }

    pub fn apply_load_result(
        &mut self,
        result: Result<NotificationCenterSnapshot, UiError>,
    ) -> NotificationLoadOutcome {
        let was_loaded = self.loaded;
        let had_load_failed = self.load_failed;
        match result {
            Ok(snapshot) => {
                let applied = self.apply_saved_snapshot(snapshot);
                self.loaded = true;
                self.load_failed = false;
                NotificationLoadOutcome {
                    applied,
                    was_loaded,
                    had_load_failed,
                    succeeded: true,
                }
            }
            Err(_) => {
                if !self.loaded {
                    self.load_failed = true;
                }
                NotificationLoadOutcome {
                    applied: false,
                    was_loaded,
                    had_load_failed,
                    succeeded: false,
                }
            }
        }
    }

    pub fn apply_clear_result(
        &mut self,
        result: Result<NotificationCenterSnapshot, UiError>,
    ) -> NotificationClearOutcome {
        self.clearing = false;
        match result {
            Ok(snapshot) => {
                let applied = self.apply_saved_snapshot(snapshot);
                self.loaded = true;
                self.clear_failed = false;
                NotificationClearOutcome {
                    applied,
                    succeeded: true,
                }
            }
            Err(_) => {
                self.clear_failed = true;
                NotificationClearOutcome {
                    applied: false,
                    succeeded: false,
                }
            }
        }
    }

    pub fn saved_notifications(&self) -> Option<&NotificationCenterSnapshot> {
        self.saved_notifications.as_ref()
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn has_load_failed(&self) -> bool {
        self.load_failed
    }

    pub fn has_clear_failed(&self) -> bool {
        self.clear_failed
    }

    pub fn is_clearing(&self) -> bool {
        self.clearing
    }

    pub fn set_clearing(&mut self, clearing: bool) {
        self.clearing = clearing;
        if clearing {
            self.clear_failed = false;
        }
    }

    pub fn set_load_failed(&mut self, failed: bool) {
        self.load_failed = failed;
    }

    pub fn set_clear_failed(&mut self, failed: bool) {
        self.clear_failed = failed;
    }
}

impl Drop for NotificationStore {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Relative-time refresh interval for the Notification Center matching macOS & Windows:
/// 1s when the newest notification is less than 60s old, otherwise 30s.
pub fn notification_relative_time_interval_ms(newest_created_at_ms: i64, now_ms: i64) -> u64 {
    if now_ms.saturating_sub(newest_created_at_ms) < 60_000 {
        1_000
    } else {
        30_000
    }
}

/// Returns `true` when `incoming` should replace `current` without regressing to an older
/// Notification Center snapshot revision.
///
/// Same-revision snapshots are accepted when they transition `loaded` from `false` to `true` or
/// refresh localized relative times (`incoming.loaded || !current.loaded`), while strictly older
/// revisions are ignored.
pub fn should_apply_notification_snapshot(
    current: Option<&NotificationCenterSnapshot>,
    incoming: &NotificationCenterSnapshot,
) -> bool {
    let Some(cur) = current else {
        return true;
    };
    if incoming.revision > cur.revision {
        return true;
    }
    if incoming.revision == cur.revision {
        return incoming.loaded || !cur.loaded;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_ui_core::NotificationMessageType;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FakeSub(Arc<AtomicBool>);
    impl CancelableSubscription for FakeSub {
        fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct FakeNotificationHost {
        live_listener: Mutex<Option<Arc<dyn NotificationListener>>>,
        saved_listener: Mutex<Option<Arc<dyn NotificationCenterListener>>>,
        live_cancelled: Arc<AtomicBool>,
        saved_cancelled: Arc<AtomicBool>,
    }

    impl FakeNotificationHost {
        fn new() -> Self {
            Self {
                live_listener: Mutex::new(None),
                saved_listener: Mutex::new(None),
                live_cancelled: Arc::new(AtomicBool::new(false)),
                saved_cancelled: Arc::new(AtomicBool::new(false)),
            }
        }

        fn emit_live(&self, title: &str) {
            if let Some(l) = self.live_listener.lock().unwrap().as_ref() {
                l.on_notification(UiNotification {
                    id: 1,
                    title: title.to_owned(),
                    message: None,
                    message_type: NotificationMessageType::Info,
                    duration_ms: None,
                });
            }
        }

        fn emit_saved(&self, revision: u64, loaded: bool) {
            if let Some(l) = self.saved_listener.lock().unwrap().as_ref() {
                l.on_snapshot(NotificationCenterSnapshot {
                    revision,
                    loaded,
                    entries: Vec::new(),
                    has_saved_notifications: false,
                });
            }
        }
    }

    impl NotificationHost for FakeNotificationHost {
        fn subscribe_notifications(
            &self,
            listener: Arc<dyn NotificationListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.live_listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.live_cancelled.clone())))
        }

        fn subscribe_saved_notifications(
            &self,
            listener: Arc<dyn NotificationCenterListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.saved_listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.saved_cancelled.clone())))
        }
    }

    #[test]
    fn live_notifications_preserve_fifo_order_with_single_wakeup() {
        let host = FakeNotificationHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = NotificationStore::new();
        store
            .attach_live(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        host.emit_live("first");
        host.emit_live("second");
        host.emit_live("third");
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        let mut titles = Vec::new();
        while let Some(n) = store.pop_next_live_notification() {
            titles.push(n.title);
        }
        assert_eq!(titles, vec!["first", "second", "third"]);

        // Detach drops queued events immediately.
        host.emit_live("stale");
        store.detach_live();
        assert!(host.live_cancelled.load(Ordering::SeqCst));
        assert!(store.pop_next_live_notification().is_none());
    }

    #[test]
    fn saved_notifications_coalesce_and_enforce_revision_guard() {
        let host = FakeNotificationHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = NotificationStore::new();
        store
            .attach_saved(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        host.emit_saved(1, false);
        host.emit_saved(3, true);
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        assert!(store.drain_saved_mailbox());
        assert_eq!(store.saved_notifications().unwrap().revision, 3);
        assert!(store.is_loaded());

        // Stale revision must be rejected.
        host.emit_saved(2, true);
        assert!(!store.drain_saved_mailbox());
        assert_eq!(store.saved_notifications().unwrap().revision, 3);

        // Load error after already loaded must not flip load_failed to true.
        let load_err = store.apply_load_result(Err(UiError::HostStopped));
        assert!(!load_err.succeeded);
        assert!(!store.has_load_failed());

        // Clear failure records clear_failed and clears in-flight flag.
        store.set_clearing(true);
        let clear_err = store.apply_clear_result(Err(UiError::HostStopped));
        assert!(!clear_err.succeeded);
        assert!(!store.is_clearing());
        assert!(store.has_clear_failed());

        store.detach();
        assert!(host.saved_cancelled.load(Ordering::SeqCst));
    }

    #[test]
    fn notification_relative_time_timer_intervals_match_kotlin() {
        assert_eq!(
            notification_relative_time_interval_ms(10_000, 40_000),
            1_000
        );
        assert_eq!(
            notification_relative_time_interval_ms(10_000, 75_000),
            30_000
        );
    }

    #[test]
    fn notification_snapshot_revision_guard_rejects_stale_revisions() {
        let rev1_unloaded = NotificationCenterSnapshot {
            revision: 1,
            loaded: false,
            entries: Vec::new(),
            has_saved_notifications: false,
        };
        let rev1_loaded = NotificationCenterSnapshot {
            revision: 1,
            loaded: true,
            entries: Vec::new(),
            has_saved_notifications: false,
        };
        let rev2_loaded = NotificationCenterSnapshot {
            revision: 2,
            loaded: true,
            entries: Vec::new(),
            has_saved_notifications: true,
        };

        assert!(should_apply_notification_snapshot(None, &rev1_unloaded));
        assert!(should_apply_notification_snapshot(
            Some(&rev1_unloaded),
            &rev1_loaded
        ));
        assert!(!should_apply_notification_snapshot(
            Some(&rev1_loaded),
            &rev1_unloaded
        ));
        assert!(should_apply_notification_snapshot(
            Some(&rev1_loaded),
            &rev2_loaded
        ));
        assert!(!should_apply_notification_snapshot(
            Some(&rev2_loaded),
            &rev1_loaded
        ));
    }
}
