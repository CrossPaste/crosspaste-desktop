//! Shared notification event stream for native desktop shells.
//!
//! Mirrors Kotlin `com.crosspaste.notification.NotificationManager`:
//! - Deduplicates identical notifications within a 300 ms window (`equalDebounce`).
//! - Delivers typed toast/notification events to any attached native UI subscriber.
//! - Designed so future Notification Center history and OS-native notifications can
//!   plug into the same stream without changing call sites.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::{broadcast, watch};

use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// Default toast duration matching Kotlin `NotificationManager.sendNotification`.
pub const DEFAULT_NOTIFICATION_DURATION_MS: u64 = 3_000;

/// Deduplication window matching Kotlin `NotificationManager.equalDebounce(durationMillis = 300)`.
const EQUAL_DEBOUNCE_WINDOW: Duration = Duration::from_millis(300);

/// Severity/kind of a notification, matching Kotlin `com.crosspaste.notification.MessageType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationMessageType {
    Info,
    Success,
    Warning,
    Error,
}

/// One localized notification emitted by CrossPaste services or UI actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiNotification {
    pub id: u64,
    pub title: String,
    pub message: Option<String>,
    pub message_type: NotificationMessageType,
    pub duration_ms: Option<u64>,
}

impl UiNotification {
    fn equal_content(&self, other: &Self) -> bool {
        self.title == other.title
            && self.message == other.message
            && self.message_type == other.message_type
    }
}

/// Callback implemented by native UI shells to receive live notifications.
pub trait NotificationListener: Send + Sync + 'static {
    fn on_notification(&self, notification: UiNotification);
}

/// Active notification subscription. Dropping or calling [`Self::cancel`] stops delivery.
pub struct NotificationSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl NotificationSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send_replace(true);
        }
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
    }
}

impl Drop for NotificationSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct DedupState {
    last_sent: Option<(UiNotification, Instant)>,
}

/// In-process notification hub owned by [`crate::AppHost`].
pub struct NotificationService {
    next_id: AtomicU64,
    sender: broadcast::Sender<UiNotification>,
    dedup: Mutex<DedupState>,
    host_cancel_tx: watch::Sender<bool>,
    runtime: Handle,
}

impl NotificationService {
    pub fn new(runtime: Handle) -> Self {
        let (sender, _) = broadcast::channel(64);
        let (host_cancel_tx, _) = watch::channel(false);
        Self {
            next_id: AtomicU64::new(1),
            sender,
            dedup: Mutex::new(DedupState { last_sent: None }),
            host_cancel_tx,
            runtime,
        }
    }

    /// Cancels all active subscriptions spawned by this service (called from `AppHost::shutdown`).
    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
    }

    /// Emits a notification to all active subscribers, dropping duplicate content sent
    /// within [`EQUAL_DEBOUNCE_WINDOW`].
    pub fn send(
        &self,
        title: impl Into<String>,
        message: Option<String>,
        message_type: NotificationMessageType,
        duration_ms: Option<u64>,
    ) -> Option<UiNotification> {
        let notification = UiNotification {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            title: title.into(),
            message,
            message_type,
            duration_ms,
        };
        let now = Instant::now();
        {
            let mut state = self
                .dedup
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((ref prev, prev_at)) = state.last_sent
                && prev.equal_content(&notification)
                && now.duration_since(prev_at) < EQUAL_DEBOUNCE_WINDOW
            {
                return None;
            }
            state.last_sent = Some((notification.clone(), now));
        }
        let _ = self.sender.send(notification.clone());
        Some(notification)
    }

    /// Subscribes `listener` to subsequent notifications.
    pub fn subscribe(
        &self,
        listener: Arc<dyn NotificationListener>,
    ) -> NotificationSubscriptionHandle {
        let mut rx = self.sender.subscribe();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return NotificationSubscriptionHandle {
                cancelled,
                cancel_tx: None,
                task: Mutex::new(None),
            };
        }
        let cancelled_clone = cancelled.clone();
        let task = self.runtime.spawn(async move {
            loop {
                let notification = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    _ = wait_cancelled(&mut host_cancel_rx) => {
                        cancelled_clone.store(true, Ordering::SeqCst);
                        break;
                    }
                    recv = rx.recv() => match recv {
                        Ok(notification) => notification,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &cancelled_clone,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_notification(notification),
                )
                .await
                {
                    break;
                }
            }
        });
        NotificationSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
            task: Mutex::new(Some(task)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CollectingListener {
        received: Mutex<Vec<UiNotification>>,
    }

    impl NotificationListener for CollectingListener {
        fn on_notification(&self, notification: UiNotification) {
            self.received.lock().unwrap().push(notification);
        }
    }

    #[tokio::test]
    async fn deduplicates_identical_notifications_within_window() {
        let service = NotificationService::new(Handle::current());
        let listener = Arc::new(CollectingListener {
            received: Mutex::new(Vec::new()),
        });
        let _sub = service.subscribe(listener.clone());

        let first = service.send(
            "Device blocked",
            Some("Details".into()),
            NotificationMessageType::Info,
            Some(5000),
        );
        let duplicate = service.send(
            "Device blocked",
            Some("Details".into()),
            NotificationMessageType::Info,
            Some(5000),
        );
        let distinct = service.send(
            "Refresh failed",
            None,
            NotificationMessageType::Error,
            Some(3000),
        );

        assert!(first.is_some());
        assert!(duplicate.is_none());
        assert!(distinct.is_some());

        tokio::time::sleep(Duration::from_millis(50)).await;
        let received = listener.received.lock().unwrap();
        assert_eq!(received.len(), 2);
        assert_eq!(received[0].title, "Device blocked");
        assert_eq!(received[1].title, "Refresh failed");
    }
}
