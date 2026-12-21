//! Shared cancellation-aware listener dispatch for `crosspaste-ui-core` presentation services.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

/// Waits until `rx` observes `true` or the sender is dropped.
pub(crate) async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow_and_update() {
            return;
        }
    }
}

/// Dispatches an external FFI/shell listener callback onto Tokio's blocking pool (preventing
/// Tokio runtime re-entrancy panics if the callback invokes synchronous FFI methods that call
/// `runtime.block_on(...)`), while holding only a `Weak` listener reference inside the blocking
/// job so cancellation immediately drops the strong `Arc<L>` without waiting on a busy pool.
///
/// Returns `false` if per-subscription or host-level cancellation fired before or during dispatch.
pub(crate) async fn dispatch_listener_blocking<L, F>(
    listener: &Arc<L>,
    cancelled: &Arc<AtomicBool>,
    cancel_rx: &mut watch::Receiver<bool>,
    host_cancel_rx: &mut watch::Receiver<bool>,
    invoke: F,
) -> bool
where
    L: ?Sized + Send + Sync + 'static,
    F: FnOnce(Arc<L>) + Send + 'static,
{
    if cancelled.load(Ordering::SeqCst) || *cancel_rx.borrow() || *host_cancel_rx.borrow() {
        return false;
    }
    let weak = Arc::downgrade(listener);
    let cancelled_for_call = Arc::clone(cancelled);
    let host_cancel_for_call = host_cancel_rx.clone();
    let mut handle = tokio::task::spawn_blocking(move || {
        if cancelled_for_call.load(Ordering::SeqCst) || *host_cancel_for_call.borrow() {
            return;
        }
        if let Some(strong) = weak.upgrade() {
            invoke(strong);
        }
    });

    tokio::select! {
        biased;
        _ = wait_cancelled(cancel_rx) => false,
        _ = wait_cancelled(host_cancel_rx) => {
            cancelled.store(true, Ordering::SeqCst);
            false
        }
        _ = &mut handle => {
            !(cancelled.load(Ordering::SeqCst) || *cancel_rx.borrow() || *host_cancel_rx.borrow())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dispatch_listener_blocking_runs_off_tokio_worker_and_allows_block_on() {
        let rt_handle = tokio::runtime::Handle::current();
        let called = Arc::new(AtomicUsize::new(0));
        let listener = called.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let (_host_tx, mut host_rx) = watch::channel(false);

        let keep_going = dispatch_listener_blocking(
            &listener,
            &cancelled,
            &mut cancel_rx,
            &mut host_rx,
            move |counter| {
                // Calling `block_on` from a Tokio async worker panics; succeeding proves we are on
                // the blocking pool where FFI listeners can safely call synchronous AppHost APIs.
                let val = rt_handle.block_on(async { 42usize });
                counter.fetch_add(val, Ordering::SeqCst);
            },
        )
        .await;

        assert!(keep_going);
        assert_eq!(called.load(Ordering::SeqCst), 42);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dispatch_listener_blocking_respects_host_cancellation() {
        let called = Arc::new(AtomicUsize::new(0));
        let cancelled = Arc::new(AtomicBool::new(false));
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let (host_tx, mut host_rx) = watch::channel(false);
        let _ = host_tx.send(true);

        let keep_going = dispatch_listener_blocking(
            &called,
            &cancelled,
            &mut cancel_rx,
            &mut host_rx,
            |counter| {
                counter.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await;

        assert!(!keep_going);
        assert_eq!(called.load(Ordering::SeqCst), 0);
    }
}
