//! Shared synchronization helpers used across `crosspaste-app` subsystems.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

/// Locks without propagating poison: guarded maps and counters remain valid after every
/// statement, so a panic in one request must not lock every later one out.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Publishes state to a watch channel without holding the state's own lock (Kotlin
/// `publishState`). `snapshot` and `version` each take that lock briefly. A publisher that raced
/// with a newer change resends until the version it published is still current, so the channel
/// always ends on the latest state; equal values are not re-notified.
///
/// Sending while holding the state lock would deadlock against a reader that holds a
/// `watch::Ref` and then calls into the service.
pub(crate) fn publish_latest<T: PartialEq>(
    sender: &watch::Sender<T>,
    snapshot: impl Fn() -> (T, u64),
    version: impl Fn() -> u64,
) {
    loop {
        let (value, published) = snapshot();
        sender.send_if_modified(|current| {
            let changed = *current != value;
            if changed {
                *current = value;
            }
            changed
        });
        if version() == published {
            return;
        }
    }
}
