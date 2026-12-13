//! Generic thread-safe bridges between Rust background callbacks and the GLib/GTK main context.
//!
//! Per `docs/rewrite/ui-patterns.md` and `docs/rewrite/ui-architecture.md`:
//! - Replaceable state snapshots use [`LatestValueMailbox`], overwriting any undrained older
//!   snapshot and scheduling at most one UI wakeup.
//! - Discrete event streams (such as `NotificationListener` emitting individual `UiNotification`
//!   values) use [`OrderedEventQueue`], preserving FIFO order without overwriting earlier undrained
//!   events while still coalescing UI wakeups.
//! - Closing either primitive when its owning scope ends immediately drops queued updates and
//!   discards future pushes so stale callbacks never touch UI state.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
