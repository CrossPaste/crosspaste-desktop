//! Generic thread-safe bridges between Rust background callbacks and the GLib/GTK main context.
//!
//! Per `docs/rewrite/ui-patterns.md` and `docs/rewrite/ui-architecture.md`:
//! - Replaceable state snapshots use [`LatestValueMailbox`], overwriting any undrained older
//!   snapshot and scheduling at most one UI wakeup.
//! - Discrete event streams (such as `NotificationListener` emitting individual `UiNotification`
//!   values) use [`OrderedEventQueue`], preserving FIFO order without overwriting earlier undrained
//!   events while still coalescing UI wakeups.
//! - [`CoalescingListener`] and [`EventQueueListener`] adapt `crosspaste-ui-core` listener traits
//!   without per-store wrapper boilerplate, while [`CoalescedSubscription`] and
//!   [`QueuedSubscription`] pair each mailbox/queue with its subscription handle so `detach()` and
//!   `Drop` always close the mailbox before canceling the handle.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crosspaste_ui_core::{
    AccountListener, AccountSnapshot, CrossMousePromoListener, CrossMousePromoSnapshot,
    HistoryListener, HistorySnapshot, LocaleListener, LocaleSnapshot, NetworkInterfacesListener,
    NetworkInterfacesSnapshot, NotificationCenterListener, NotificationCenterSnapshot,
    NotificationListener, OfficialPluginsListener, OfficialPluginsSnapshot, PluginListSnapshot,
    PluginsListener, SettingsListener, SettingsSnapshot, ShortcutsListener, ShortcutsSnapshot,
    SyncProgressListener, SyncProgressSnapshot, TransferProgressListener, UiNotification,
};

/// Abstract cancelable subscription handle implemented by all `crosspaste-ui-core` subscription
/// handles so Linux L2 stores can be unit-tested without a live `AppHost` runtime.
pub trait CancelableSubscription: Send + Sync {
    fn cancel(&self);
}

/// Internal cancellation seam for subscription handle wrappers owned by [`CoalescedSubscription`]
/// and [`QueuedSubscription`].
pub trait CancelableHandle {
    fn cancel_handle(&self);
}

impl CancelableHandle for Box<dyn CancelableSubscription> {
    fn cancel_handle(&self) {
        self.as_ref().cancel();
    }
}

struct MailboxInner<T> {
    latest: Option<T>,
    scheduled: bool,
    closed: bool,
}

/// Thread-safe latest-value coalescing mailbox.
pub struct LatestValueMailbox<T> {
    inner: Mutex<MailboxInner<T>>,
}

impl<T> LatestValueMailbox<T> {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(MailboxInner {
                latest: None,
                scheduled: false,
                closed: false,
            }),
        })
    }

    /// Stores `value` as the newest pending update.
    ///
    /// Returns `true` if the caller should schedule a single wakeup on the UI main context.
    /// Returns `false` if a wakeup is already scheduled (value was coalesced) or if the mailbox
    /// has been closed (value was discarded).
    pub fn push(&self, value: T) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return false;
        }
        guard.latest = Some(value);
        if guard.scheduled {
            false
        } else {
            guard.scheduled = true;
            true
        }
    }

    /// Drains the latest pending value on the UI thread and clears the `scheduled` flag.
    ///
    /// Returns `None` if the mailbox was closed before the wakeup ran or if nothing was queued.
    pub fn take_latest(&self) -> Option<T> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.scheduled = false;
        if guard.closed {
            guard.latest = None;
            return None;
        }
        guard.latest.take()
    }

    /// Closes the mailbox and immediately drops any queued value so a closed view never applies
    /// stale updates.
    pub fn close(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.closed = true;
        guard.latest = None;
    }

    pub fn is_closed(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .closed
    }
}

struct EventQueueInner<T> {
    queue: VecDeque<T>,
    scheduled: bool,
    closed: bool,
}

/// Thread-safe FIFO event queue with single-wakeup coalescing for discrete event streams.
///
/// Unlike [`LatestValueMailbox`], pushing a new event never overwrites earlier undrained events.
/// Wakeups are still coalesced so at most one UI-thread drain is scheduled at a time.
pub struct OrderedEventQueue<T> {
    inner: Mutex<EventQueueInner<T>>,
}

impl<T> OrderedEventQueue<T> {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(EventQueueInner {
                queue: VecDeque::new(),
                scheduled: false,
                closed: false,
            }),
        })
    }

    /// Appends `event` to the FIFO queue.
    ///
    /// Returns `true` if the caller should schedule a single wakeup on the UI main context.
    /// Returns `false` if a wakeup is already scheduled (wakeup coalesced) or if the queue has
    /// been closed (event discarded).
    pub fn push(&self, event: T) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return false;
        }
        guard.queue.push_back(event);
        if guard.scheduled {
            false
        } else {
            guard.scheduled = true;
            true
        }
    }

    /// Pops the next queued event in FIFO order while keeping `scheduled` set until the queue
    /// becomes empty or closed.
    ///
    /// Use this in a loop on the UI thread when each delivered event might call [`Self::close`],
    /// so any remaining queued events are discarded immediately once closed.
    pub fn pop_next(&self) -> Option<T> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            guard.queue.clear();
            guard.scheduled = false;
            return None;
        }
        if let Some(event) = guard.queue.pop_front() {
            Some(event)
        } else {
            guard.scheduled = false;
            None
        }
    }

    /// Drains all currently queued events in FIFO order and clears the `scheduled` flag.
    ///
    /// Returns an empty `Vec` if the queue was closed before the wakeup ran or if nothing was
    /// queued.
    pub fn drain_all(&self) -> Vec<T> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.scheduled = false;
        if guard.closed {
            guard.queue.clear();
            return Vec::new();
        }
        guard.queue.drain(..).collect()
    }

    /// Closes the queue and immediately drops any buffered events so a closed scope never applies
    /// stale updates.
    pub fn close(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.closed = true;
        guard.queue.clear();
    }

    pub fn is_closed(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .closed
    }
}

/// Generic listener adapter forwarding replaceable snapshots into a [`LatestValueMailbox`] and
/// firing `schedule_wakeup` only when the mailbox transitions from idle to scheduled.
pub struct CoalescingListener<T, W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<T>>,
    schedule_wakeup: W,
}

impl<T, W> CoalescingListener<T, W>
where
    W: Fn() + Send + Sync + 'static,
{
    pub fn new(mailbox: Arc<LatestValueMailbox<T>>, schedule_wakeup: W) -> Self {
        Self {
            mailbox,
            schedule_wakeup,
        }
    }

    fn push(&self, value: T) {
        if self.mailbox.push(value) {
            (self.schedule_wakeup)();
        }
    }
}

macro_rules! impl_coalescing_listener {
    ($($trait_ty:path, $method:ident, $value_ty:ty);+ $(;)?) => {
        $(
            impl<W> $trait_ty for CoalescingListener<$value_ty, W>
            where
                W: Fn() + Send + Sync + 'static,
            {
                fn $method(&self, value: $value_ty) {
                    self.push(value);
                }
            }
        )+
    };
}

impl_coalescing_listener!(
    HistoryListener, on_snapshot, HistorySnapshot;
    SyncProgressListener, on_snapshot, SyncProgressSnapshot;
    SettingsListener, on_snapshot, SettingsSnapshot;
    NetworkInterfacesListener, on_snapshot, NetworkInterfacesSnapshot;
    LocaleListener, on_locale_changed, LocaleSnapshot;
    ShortcutsListener, on_snapshot, ShortcutsSnapshot;
    PluginsListener, on_plugins_changed, PluginListSnapshot;
    CrossMousePromoListener, on_crossmouse_promo_changed, CrossMousePromoSnapshot;
    OfficialPluginsListener, on_official_plugins_changed, OfficialPluginsSnapshot;
    AccountListener, on_account_changed, AccountSnapshot;
    NotificationCenterListener, on_snapshot, NotificationCenterSnapshot;
    TransferProgressListener, on_progress, f32;
);

/// Generic listener adapter forwarding discrete events into an [`OrderedEventQueue`] with
/// single-wakeup coalescing.
pub struct EventQueueListener<T, W>
where
    W: Fn() + Send + Sync + 'static,
{
    queue: Arc<OrderedEventQueue<T>>,
    schedule_wakeup: W,
}

impl<T, W> EventQueueListener<T, W>
where
    W: Fn() + Send + Sync + 'static,
{
    pub fn new(queue: Arc<OrderedEventQueue<T>>, schedule_wakeup: W) -> Self {
        Self {
            queue,
            schedule_wakeup,
        }
    }
}

impl<W> NotificationListener for EventQueueListener<UiNotification, W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_notification(&self, notification: UiNotification) {
        if self.queue.push(notification) {
            (self.schedule_wakeup)();
        }
    }
}

/// Owns a paired `(LatestValueMailbox<T>, S)` subscription slot, enforcing `close() -> cancel()`
/// teardown ordering on `detach()` and `Drop` (isomorphic with macOS/Windows `ManagedSubscription`).
pub struct CoalescedSubscription<T, S: CancelableHandle = Box<dyn CancelableSubscription>> {
    mailbox: Option<Arc<LatestValueMailbox<T>>>,
    handle: Option<S>,
}

impl<T, S: CancelableHandle> Default for CoalescedSubscription<T, S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, S: CancelableHandle> CoalescedSubscription<T, S> {
    pub fn new() -> Self {
        Self {
            mailbox: None,
            handle: None,
        }
    }

    /// Detaches any prior subscription, creates a fresh [`LatestValueMailbox`] and
    /// [`CoalescingListener`], and installs the handle returned by `subscribe`. If `subscribe`
    /// returns `Err`, the freshly created mailbox is closed immediately before propagating.
    pub fn attach<W, E, F>(&mut self, schedule_wakeup: W, subscribe: F) -> Result<(), E>
    where
        W: Fn() + Send + Sync + 'static,
        F: FnOnce(Arc<CoalescingListener<T, W>>) -> Result<S, E>,
    {
        self.detach();
        let mailbox = LatestValueMailbox::new();
        let listener = Arc::new(CoalescingListener::new(mailbox.clone(), schedule_wakeup));
        match subscribe(listener) {
            Ok(handle) => {
                self.mailbox = Some(mailbox);
                self.handle = Some(handle);
                Ok(())
            }
            Err(err) => {
                mailbox.close();
                Err(err)
            }
        }
    }

    /// Installs an already-constructed `(mailbox, handle)` pair after detaching any previous one
    /// (used by stores with a domain-specific pre-coalescing hook such as `DevicesStore`).
    pub fn install(&mut self, mailbox: Arc<LatestValueMailbox<T>>, handle: S) {
        self.detach();
        self.mailbox = Some(mailbox);
        self.handle = Some(handle);
    }

    /// Closes the mailbox synchronously before canceling the underlying subscription handle.
    pub fn detach(&mut self) {
        if let Some(mailbox) = self.mailbox.take() {
            mailbox.close();
        }
        if let Some(handle) = self.handle.take() {
            handle.cancel_handle();
        }
    }

    pub fn take_latest(&self) -> Option<T> {
        self.mailbox.as_ref()?.take_latest()
    }

    pub fn is_attached(&self) -> bool {
        self.handle.is_some()
    }

    pub fn handle(&self) -> Option<&S> {
        self.handle.as_ref()
    }
}

impl<T, S: CancelableHandle> Drop for CoalescedSubscription<T, S> {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Owns a paired `(OrderedEventQueue<T>, S)` subscription slot, enforcing `close() -> cancel()`
/// teardown ordering on `detach()` and `Drop`.
pub struct QueuedSubscription<T, S: CancelableHandle = Box<dyn CancelableSubscription>> {
    queue: Option<Arc<OrderedEventQueue<T>>>,
    handle: Option<S>,
}

impl<T, S: CancelableHandle> Default for QueuedSubscription<T, S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, S: CancelableHandle> QueuedSubscription<T, S> {
    pub fn new() -> Self {
        Self {
            queue: None,
            handle: None,
        }
    }

    pub fn attach<W, E, F>(&mut self, schedule_wakeup: W, subscribe: F) -> Result<(), E>
    where
        W: Fn() + Send + Sync + 'static,
        F: FnOnce(Arc<EventQueueListener<T, W>>) -> Result<S, E>,
    {
        self.detach();
        let queue = OrderedEventQueue::new();
        let listener = Arc::new(EventQueueListener::new(queue.clone(), schedule_wakeup));
        match subscribe(listener) {
            Ok(handle) => {
                self.queue = Some(queue);
                self.handle = Some(handle);
                Ok(())
            }
            Err(err) => {
                queue.close();
                Err(err)
            }
        }
    }

    pub fn detach(&mut self) {
        if let Some(queue) = self.queue.take() {
            queue.close();
        }
        if let Some(handle) = self.handle.take() {
            handle.cancel_handle();
        }
    }

    pub fn pop_next(&self) -> Option<T> {
        self.queue.as_ref()?.pop_next()
    }

    #[cfg(test)]
    pub fn drain_all(&self) -> Vec<T> {
        self.queue
            .as_ref()
            .map(|q| q.drain_all())
            .unwrap_or_default()
    }
}

impl<T, S: CancelableHandle> Drop for QueuedSubscription<T, S> {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordingSub {
        name: &'static str,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl CancelableSubscription for RecordingSub {
        fn cancel(&self) {
            self.log
                .lock()
                .unwrap()
                .push(format!("cancel:{}", self.name));
        }
    }

    #[test]
    fn coalesces_burst_updates_to_single_wakeup_and_latest_value() {
        let mailbox = LatestValueMailbox::<u64>::new();
        assert!(mailbox.push(1));
        assert!(!mailbox.push(2));
        assert!(!mailbox.push(3));
        assert_eq!(mailbox.take_latest(), Some(3));
        assert_eq!(mailbox.take_latest(), None);

        // After draining, the next push schedules a fresh wakeup.
        assert!(mailbox.push(4));
        assert_eq!(mailbox.take_latest(), Some(4));
    }

    #[test]
    fn closing_mailbox_discards_queued_and_future_updates() {
        let mailbox = LatestValueMailbox::<u64>::new();
        assert!(mailbox.push(42));
        mailbox.close();
        assert!(mailbox.is_closed());
        assert_eq!(mailbox.take_latest(), None);
        assert!(!mailbox.push(99));
        assert_eq!(mailbox.take_latest(), None);
    }

    #[test]
    fn event_queue_preserves_fifo_order_and_coalesces_wakeups() {
        let queue = OrderedEventQueue::<u64>::new();
        assert!(queue.push(10));
        assert!(!queue.push(20));
        assert!(!queue.push(30));

        assert_eq!(queue.drain_all(), vec![10, 20, 30]);
        assert!(queue.drain_all().is_empty());

        // After draining, the next push schedules a fresh wakeup.
        assert!(queue.push(40));
        assert!(!queue.push(50));
        assert_eq!(queue.pop_next(), Some(40));
        // Still scheduled while draining, so re-entrant push does not request a second wakeup.
        assert!(!queue.push(60));
        assert_eq!(queue.pop_next(), Some(50));
        assert_eq!(queue.pop_next(), Some(60));
        assert_eq!(queue.pop_next(), None);

        // Once pop_next observes empty queue, a subsequent push schedules a new wakeup.
        assert!(queue.push(70));
        assert_eq!(queue.drain_all(), vec![70]);
    }

    #[test]
    fn closing_event_queue_drops_buffered_and_future_events() {
        let queue = OrderedEventQueue::<u64>::new();
        assert!(queue.push(1));
        assert!(!queue.push(2));
        assert_eq!(queue.pop_next(), Some(1));

        // Closing mid-drain drops the remaining buffered event immediately.
        queue.close();
        assert!(queue.is_closed());
        assert_eq!(queue.pop_next(), None);
        assert!(queue.drain_all().is_empty());
        assert!(!queue.push(3));
        assert_eq!(queue.pop_next(), None);
    }

    #[test]
    fn coalesced_subscription_closes_mailbox_on_error_replace_and_drop() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut retained_listener: Option<Arc<CoalescingListener<u64, _>>> = None;

        {
            let mut sub: CoalescedSubscription<u64> = CoalescedSubscription::new();
            let err: Result<(), &str> = sub.attach(
                || {},
                |listener| {
                    retained_listener = Some(listener);
                    Err("subscribe failed")
                },
            );
            assert_eq!(err, Err("subscribe failed"));
            assert!(!sub.is_attached());
            // Mailbox created during failed attach must already be closed.
            assert!(retained_listener.as_ref().unwrap().mailbox.is_closed());

            sub.attach(
                || {},
                |listener| {
                    listener.push(10);
                    Ok::<_, &str>(Box::new(RecordingSub {
                        name: "first",
                        log: log.clone(),
                    }) as Box<dyn CancelableSubscription>)
                },
            )
            .unwrap();
            assert!(sub.is_attached());
            assert_eq!(sub.take_latest(), Some(10));

            sub.attach(
                || {},
                |listener| {
                    listener.push(20);
                    Ok::<_, &str>(Box::new(RecordingSub {
                        name: "second",
                        log: log.clone(),
                    }) as Box<dyn CancelableSubscription>)
                },
            )
            .unwrap();
            assert_eq!(*log.lock().unwrap(), vec!["cancel:first".to_owned()]);
            assert_eq!(sub.take_latest(), Some(20));
        }

        // Dropping the subscription cancels the active handle automatically.
        assert_eq!(
            *log.lock().unwrap(),
            vec!["cancel:first".to_owned(), "cancel:second".to_owned()]
        );
    }

    #[test]
    fn queued_subscription_preserves_order_and_cancels_on_drop() {
        let log = Arc::new(Mutex::new(Vec::new()));
        {
            let mut sub: QueuedSubscription<u64> = QueuedSubscription::new();
            sub.attach(
                || {},
                |listener| {
                    listener.queue.push(1);
                    listener.queue.push(2);
                    Ok::<_, &str>(Box::new(RecordingSub {
                        name: "queue",
                        log: log.clone(),
                    }) as Box<dyn CancelableSubscription>)
                },
            )
            .unwrap();
            assert_eq!(sub.drain_all(), vec![1, 2]);
        }
        assert_eq!(*log.lock().unwrap(), vec!["cancel:queue".to_owned()]);
    }
}
