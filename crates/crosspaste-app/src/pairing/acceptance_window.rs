//! Port of Kotlin `PairingAcceptanceWindow` and `WindowOpenSource`: the acceptor accepts v3
//! intents only while this window is open (typically while the Add Device screen is shown).
//!
//! The window also carries a cumulative proof-failure budget across all peers and generations.
//! A failed proof rotates a fresh PIN at once, so per-generation caps alone put no ceiling on
//! total online guesses. When the budget is spent the window closes and locks: a `Remote` open
//! is refused, and only a `Local` open (a user gesture) clears the lock and resets the budget.

use std::sync::Mutex;

use tokio::sync::watch;

use super::{Clock, MAX_ACCEPTOR_PROOF_FAILURES, lock, publish_latest};

/// Kotlin `DEFAULT_WINDOW_DURATION` (5 minutes).
pub const DEFAULT_WINDOW_DURATION_MILLIS: i64 = 5 * 60 * 1000;

/// Who asks to open or renew the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowOpenSource {
    /// A local user gesture. Trusted: resets the failure budget and clears a lock.
    Local,
    /// A remote `/sync/showPairingCode` request. Refused while locked; never resets the budget.
    Remote,
}

/// What the UI observes (Kotlin's `openUntil` and `locked` state flows). Authorization never
/// reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowView {
    /// Epoch millis until which the window is open; 0 when closed.
    pub open_until: i64,
    /// True once the failure budget is spent; cleared only by a `Local` open.
    pub locked: bool,
}

#[derive(Default)]
struct WindowState {
    open_until: i64,
    open_until_mono: i64,
    proof_failures: u32,
    in_flight_proofs: u32,
    locked: bool,
    /// Bumped on every transition, for [`publish_latest`].
    version: u64,
}

pub struct PairingAcceptanceWindow {
    max_proof_failures: u32,
    now_epoch_millis: Clock,
    /// Monotonic clock governing [`Self::is_open`]. Defaults to `now_epoch_millis` so unit tests
    /// using `ManualClock` stay deterministic; production injects [`crate::pairing::monotonic_clock`].
    monotonic_clock: Clock,
    /// The security source of truth. Kotlin uses a CAS loop on one atomic value; a mutex gives
    /// the same all-or-nothing transitions.
    state: Mutex<WindowState>,
    view: watch::Sender<WindowView>,
}

impl PairingAcceptanceWindow {
    pub fn new(max_proof_failures: u32, now_epoch_millis: Clock) -> Self {
        assert!(
            max_proof_failures > 0,
            "max_proof_failures must be positive"
        );
        let monotonic_clock = now_epoch_millis.clone();
        Self {
            max_proof_failures,
            now_epoch_millis,
            monotonic_clock,
            state: Mutex::default(),
            view: watch::Sender::new(WindowView::default()),
        }
    }

    pub fn with_defaults(now_epoch_millis: Clock) -> Self {
        Self::new(MAX_ACCEPTOR_PROOF_FAILURES, now_epoch_millis)
    }

    /// Uses a separate monotonic clock for authorization checks (`is_open`) while keeping wall
    /// epoch millis in [`WindowView::open_until`] for UI display.
    pub fn with_monotonic_clock(mut self, monotonic_clock: Clock) -> Self {
        self.monotonic_clock = monotonic_clock;
        self
    }

    pub fn subscribe(&self) -> watch::Receiver<WindowView> {
        self.view.subscribe()
    }

    /// Opens or renews the window. `Local` always succeeds and resets the budget and lock;
    /// `Remote` is refused (returns false, no change) while locked and otherwise only renews.
    pub fn open(&self, source: WindowOpenSource, duration_millis: i64) -> bool {
        let open_until = (self.now_epoch_millis)().saturating_add(duration_millis);
        let open_until_mono = (self.monotonic_clock)().saturating_add(duration_millis);
        self.update(|state| match source {
            WindowOpenSource::Remote if state.locked => false,
            WindowOpenSource::Remote => {
                state.open_until = open_until;
                state.open_until_mono = open_until_mono;
                true
            }
            WindowOpenSource::Local => {
                state.open_until = open_until;
                state.open_until_mono = open_until_mono;
                state.proof_failures = 0;
                state.locked = false;
                true
            }
        })
    }

    /// Renews an open window without resetting the budget or clearing a lock (the on-screen
    /// keep-alive), so keeping the screen open does not refill a guess budget. No-op while
    /// locked.
    pub fn extend(&self, duration_millis: i64) {
        let open_until = (self.now_epoch_millis)().saturating_add(duration_millis);
        let open_until_mono = (self.monotonic_clock)().saturating_add(duration_millis);
        self.update(|state| {
            if !state.locked {
                state.open_until = open_until;
                state.open_until_mono = open_until_mono;
            }
        });
    }

    pub fn close(&self) {
        self.update(|state| {
            state.open_until = 0;
            state.open_until_mono = 0;
        });
    }

    pub fn is_open(&self) -> bool {
        let state = self.lock();
        !state.locked && (self.monotonic_clock)() < state.open_until_mono
    }

    pub fn is_locked(&self) -> bool {
        self.lock().locked
    }

    /// Reserves one online proof attempt. Failed and in-flight attempts jointly consume the
    /// budget, so concurrent sessions cannot overshoot it. `None` when locked or spent.
    pub fn try_begin_proof_attempt(&self) -> Option<ProofAttempt<'_>> {
        let mut state = self.lock();
        if state.locked || state.proof_failures + state.in_flight_proofs >= self.max_proof_failures
        {
            return None;
        }
        state.in_flight_proofs += 1;
        Some(ProofAttempt { window: self })
    }

    /// Returns true when this failure locks the window.
    fn complete_proof_attempt(&self, failed: bool) -> bool {
        self.update(|state| {
            assert!(
                state.in_flight_proofs > 0,
                "completed without a reservation"
            );
            state.in_flight_proofs -= 1;
            state.proof_failures += u32::from(failed);
            let was_locked = state.locked;
            if state.proof_failures >= self.max_proof_failures {
                state.locked = true;
                state.open_until = 0;
                state.open_until_mono = 0;
            }
            !was_locked && state.locked
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WindowState> {
        lock(&self.state)
    }

    /// Applies one transition, then publishes the view after releasing the lock.
    fn update<T>(&self, transition: impl FnOnce(&mut WindowState) -> T) -> T {
        let result = {
            let mut state = self.lock();
            let result = transition(&mut state);
            state.version += 1;
            result
        };
        publish_latest(
            &self.view,
            || {
                let state = self.lock();
                let view = WindowView {
                    open_until: state.open_until,
                    locked: state.locked,
                };
                (view, state.version)
            },
            || self.lock().version,
        );
        result
    }
}

/// One reserved proof attempt. Dropping it without [`record_failure`](Self::record_failure)
/// releases the reservation (Kotlin `release()`), so a success or an early rejection can never
/// leak budget.
pub struct ProofAttempt<'a> {
    window: &'a PairingAcceptanceWindow,
}

impl ProofAttempt<'_> {
    /// Turns the reservation into a failed guess. Returns true when it locks the window.
    pub fn record_failure(self) -> bool {
        let window = self.window;
        std::mem::forget(self);
        window.complete_proof_attempt(true)
    }
}

impl Drop for ProofAttempt<'_> {
    fn drop(&mut self) {
        self.window.complete_proof_attempt(false);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::pairing::test_clock::ManualClock;

    const DURATION: i64 = DEFAULT_WINDOW_DURATION_MILLIS;

    fn window(clock: &ManualClock, max_proof_failures: u32) -> PairingAcceptanceWindow {
        PairingAcceptanceWindow::new(max_proof_failures, clock.clock())
    }

    fn fail_proof(window: &PairingAcceptanceWindow) -> bool {
        window.try_begin_proof_attempt().unwrap().record_failure()
    }

    #[test]
    fn window_lifecycle() {
        let clock = ManualClock::default();
        let window = window(&clock, MAX_ACCEPTOR_PROOF_FAILURES);
        assert!(!window.is_open());
        assert!(window.open(WindowOpenSource::Local, DURATION));
        assert!(window.is_open());
        clock.advance(DURATION);
        assert!(!window.is_open());
        assert!(window.open(WindowOpenSource::Remote, DURATION));
        assert!(window.is_open());
        window.close();
        assert!(!window.is_open());
    }

    #[test]
    fn failure_budget_locks_the_window_and_blocks_remote_reopen() {
        let window = window(&ManualClock::default(), 3);
        assert!(window.open(WindowOpenSource::Remote, DURATION));
        assert!(!fail_proof(&window));
        assert!(!fail_proof(&window));
        assert!(window.is_open());

        assert!(fail_proof(&window));
        assert!(window.is_locked());
        assert!(!window.is_open());
        assert!(!window.open(WindowOpenSource::Remote, DURATION));
        assert!(!window.is_open());
    }

    #[test]
    fn local_open_clears_the_lock_and_resets_the_budget() {
        let window = window(&ManualClock::default(), 2);
        window.open(WindowOpenSource::Remote, DURATION);
        fail_proof(&window);
        assert!(fail_proof(&window));
        assert!(window.is_locked());

        assert!(window.open(WindowOpenSource::Local, DURATION));
        assert!(!window.is_locked());
        assert!(window.is_open());
        assert!(!fail_proof(&window));
        assert!(fail_proof(&window));
        assert!(window.is_locked());
    }

    #[test]
    fn extend_renews_without_resetting_the_budget() {
        let clock = ManualClock::default();
        let window = window(&clock, 3);
        window.open(WindowOpenSource::Local, DURATION);
        fail_proof(&window);
        fail_proof(&window);
        clock.advance(2 * 60 * 1000);
        window.extend(DURATION);
        assert!(window.is_open());
        assert!(fail_proof(&window));
        assert!(window.is_locked());
    }

    #[test]
    fn extend_is_a_no_op_while_locked() {
        let window = window(&ManualClock::default(), 1);
        window.open(WindowOpenSource::Remote, DURATION);
        assert!(fail_proof(&window));
        window.extend(DURATION);
        assert!(!window.is_open());
    }

    #[test]
    fn in_flight_proofs_reserve_the_remaining_failure_budget() {
        let window = window(&ManualClock::default(), 2);
        window.open(WindowOpenSource::Local, DURATION);
        let first = window.try_begin_proof_attempt().unwrap();
        let second = window.try_begin_proof_attempt().unwrap();
        assert!(window.try_begin_proof_attempt().is_none());

        assert!(!first.record_failure());
        assert!(window.try_begin_proof_attempt().is_none());

        drop(second);
        assert!(window.try_begin_proof_attempt().is_some());
        // The temporary above was released when dropped.
        assert!(window.try_begin_proof_attempt().is_some());
    }

    #[test]
    fn view_follows_the_state() {
        let clock = ManualClock::default();
        let window = window(&clock, 1);
        let view = window.subscribe();
        window.open(WindowOpenSource::Local, DURATION);
        assert_eq!(
            *view.borrow(),
            WindowView {
                open_until: DURATION,
                locked: false
            }
        );
        fail_proof(&window);
        assert_eq!(
            *view.borrow(),
            WindowView {
                open_until: 0,
                locked: true
            }
        );
    }

    #[test]
    fn concurrent_remote_renewals_cannot_reopen_a_locked_window() {
        for _ in 0..100 {
            let window = Arc::new(window(&ManualClock::default(), 1));
            window.open(WindowOpenSource::Remote, DURATION);
            std::thread::scope(|scope| {
                let attempt = window.try_begin_proof_attempt().unwrap();
                scope.spawn(|| {
                    for _ in 0..100 {
                        window.open(WindowOpenSource::Remote, DURATION);
                    }
                });
                scope.spawn(|| {
                    for _ in 0..100 {
                        window.extend(DURATION);
                    }
                });
                scope.spawn(move || attempt.record_failure());
            });
            assert!(window.is_locked());
            assert!(!window.is_open());
            assert_eq!(
                *window.subscribe().borrow(),
                WindowView {
                    open_until: 0,
                    locked: true
                }
            );
            assert!(!window.open(WindowOpenSource::Remote, DURATION));
        }
    }

    #[test]
    fn mutating_while_a_view_is_borrowed_on_another_thread_does_not_deadlock() {
        let window = window(&ManualClock::default(), 1);
        let view = window.subscribe();
        std::thread::scope(|scope| {
            let borrowed = view.borrow();
            let writer = scope.spawn(|| window.open(WindowOpenSource::Local, DURATION));
            // The writer commits its transition and then waits on the watch without holding
            // the state lock, so state reads from the borrowing thread stay live. (Publishing
            // under the state lock made this loop hang.)
            while !window.is_open() {
                std::thread::yield_now();
            }
            drop(borrowed);
            assert!(writer.join().unwrap());
        });
        assert_eq!(view.borrow().open_until, DURATION);
    }

    #[test]
    fn monotonic_clock_isolates_is_open_from_wall_clock_jumps() {
        let wall = ManualClock::default();
        let mono = ManualClock::default();
        wall.advance(1_700_000_000_000);
        mono.advance(1_000);
        let window =
            PairingAcceptanceWindow::new(3, wall.clock()).with_monotonic_clock(mono.clock());
        assert!(window.open(WindowOpenSource::Local, DURATION));
        assert!(window.is_open());

        // Forward wall-clock jump does not close the window early.
        wall.advance(DURATION * 10);
        assert!(window.is_open());

        // Backward wall-clock jump does not extend the window past monotonic expiry.
        wall.advance(-DURATION * 20);
        mono.advance(DURATION);
        assert!(!window.is_open());
    }
}
