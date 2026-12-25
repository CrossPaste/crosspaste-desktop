//! Pairing v3 services (both roles): ports of `app/.../pairing/v3/*` in crosspaste-desktop.
//! The protocol primitives and the initiator engine live in `crosspaste_crypto::pairing`.

pub mod acceptance_window;
pub mod error_mapping;
pub mod protocol_service;
pub mod qr_token_service;
pub mod rate_limiter;
pub mod receipt_cache;
pub mod session;
pub mod session_state;
pub mod session_store;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod version_coordinator;

use std::sync::{Arc, OnceLock};
use std::time::Instant;

pub(crate) use crate::concurrency::{lock, publish_latest};

// Acceptor policy defaults (Kotlin `PairingV3`). The protocol allows endpoints to tune them.

pub const DEFAULT_PIN_LIFETIME_MILLIS: i64 = 30 * 1000;
pub const DEFAULT_GENERATION_GRACE_MILLIS: i64 = 15 * 1000;
pub const DEFAULT_SESSION_TTL_MILLIS: i64 = 10 * 60 * 1000;
/// Bounded lifetime for QR-driven sessions (automated 3-RTT handshake; no manual typing wait).
pub const DEFAULT_QR_SESSION_TTL_MILLIS: i64 = 60 * 1000;
pub const DEFAULT_RECEIPT_TTL_MILLIS: i64 = 10 * 60 * 1000;
/// How long a consumed intent stays replay-blocked; outlives the session TTL so a replayed
/// completed or rejected intent cannot open a fresh session with a new PIN.
pub const DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS: i64 = 30 * 60 * 1000;
pub const DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS: usize = 4;
pub const DEFAULT_MAX_INTENT_TOMBSTONES: usize = 64;
/// Hard protocol rule, not tunable: one failed proof invalidates the generation.
pub const MAX_PROOF_ATTEMPTS_PER_GENERATION: u32 = 1;
/// Cumulative proof-failure budget of one acceptance window, across peers and generations.
pub const MAX_ACCEPTOR_PROOF_FAILURES: u32 = 10;

/// Epoch milliseconds, injected like Kotlin's `nowEpochMillis: () -> Long` so tests can move
/// time.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(crosspaste_core::time::now_epoch_millis)
}

/// Process-local monotonic milliseconds for internal TTL, rate-limit, and authorization windows
/// so wall-clock jumps (NTP adjustments, sleep/wake, manual clock changes) cannot prematurely
/// expire tokens or extend lockout windows.
pub fn monotonic_clock() -> Clock {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = *ORIGIN.get_or_init(Instant::now);
    Arc::new(move || origin.elapsed().as_millis().min(i64::MAX as u128) as i64)
}

#[cfg(test)]
pub(crate) mod test_clock {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::Clock;

    /// A clock that only moves when told to.
    #[derive(Clone, Default)]
    pub struct ManualClock(Arc<AtomicI64>);

    impl ManualClock {
        pub fn advance(&self, millis: i64) {
            self.0.fetch_add(millis, Ordering::SeqCst);
        }

        pub fn clock(&self) -> Clock {
            let now = self.0.clone();
            Arc::new(move || now.load(Ordering::SeqCst))
        }
    }
}
