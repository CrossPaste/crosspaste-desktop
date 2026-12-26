//! Server routes (Kotlin `net/routing/*`).

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use crate::concurrency::lock;

pub(crate) mod auth;
pub mod control_challenge_store;
pub mod pairing_v3;
pub mod paste;
pub mod pull;
mod push;
pub mod sync;
pub mod tls_bootstrap;

/// Local TCP socket address that accepted a connection, attached to request extensions by
/// `PasteServer` so `/sync/syncInfo` can identify which local interface a hostname-dialed
/// request arrived on (Kotlin `#5386`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalAddr(pub SocketAddr);

/// Handle attached to request extensions by `PasteServer` so a route handler can wait until
/// the HTTP transport has actually written and flushed its response bytes (or closed/dropped)
/// before running post-response side effects (such as `trust_peer_from_pairing`, Kotlin `#5385`).
#[derive(Clone)]
pub struct ResponseFlushHandle {
    state: Arc<FlushTrackState>,
}

impl std::fmt::Debug for ResponseFlushHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResponseFlushHandle")
            .finish_non_exhaustive()
    }
}

struct FlushTrackState {
    waiter_count: AtomicUsize,
    inner: Mutex<FlushTrackInner>,
}

struct FlushTrackInner {
    bytes_written: u64,
    waiters: Vec<(u64, oneshot::Sender<()>)>,
}

impl ResponseFlushHandle {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(FlushTrackState {
                waiter_count: AtomicUsize::new(0),
                inner: Mutex::new(FlushTrackInner {
                    bytes_written: 0,
                    waiters: Vec::new(),
                }),
            }),
        }
    }

    /// Registers a one-shot notification that fires once at least one byte is written after this
    /// call and the underlying transport completes `poll_flush` (or immediately on drop if the
    /// transport closes/errors first).
    pub fn wait_for_response_flush(&self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        let mut inner = lock(&self.state.inner);
        let baseline = inner.bytes_written;
        inner.waiters.push((baseline, tx));
        self.state
            .waiter_count
            .store(inner.waiters.len(), Ordering::Release);
        rx
    }

    pub(crate) fn record_bytes_written(&self, n: usize) {
        if n == 0 || self.state.waiter_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut inner = lock(&self.state.inner);
        inner.bytes_written = inner.bytes_written.saturating_add(n as u64);
    }

    pub(crate) fn notify_flushed(&self) {
        if self.state.waiter_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let ready = {
            let mut inner = lock(&self.state.inner);
            let written = inner.bytes_written;
            let mut still_pending = Vec::new();
            let mut ready = Vec::new();
            for (baseline, tx) in inner.waiters.drain(..) {
                if written > baseline {
                    ready.push(tx);
                } else {
                    still_pending.push((baseline, tx));
                }
            }
            inner.waiters = still_pending;
            self.state
                .waiter_count
                .store(inner.waiters.len(), Ordering::Release);
            ready
        };
        for tx in ready {
            let _ = tx.send(());
        }
    }

    pub(crate) fn close(&self) {
        if self.state.waiter_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut inner = lock(&self.state.inner);
        inner.waiters.clear();
        self.state.waiter_count.store(0, Ordering::Release);
    }
}
