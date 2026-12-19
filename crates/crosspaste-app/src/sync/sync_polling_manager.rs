//! Port of Kotlin `SyncPollingManager`: when a device's handler next re-resolves it. Every
//! minute normally; after failed polls, sooner, on an exponential schedule, so a peer that
//! just went away is found again quickly without retrying in a tight loop.
//!
//! Time is tokio's clock (Kotlin injects `now` for the same reason): tests run it paused.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(60_000);
const RETRY_BASE_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRY_POWER: u32 = 10;
/// How often a wait re-checks the schedule, so a failure or reset that moves the next run
/// earlier takes effect within a second.
const CHECK_INTERVAL: Duration = Duration::from_millis(1000);

/// Pure Sans-I/O exponential-backoff schedule parameterized by monotonic elapsed time (`Duration`).
///
/// Contains no wall-clock reads, locks, or async runtime dependencies.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PollSchedule {
    fail_count: u32,
    /// `None` until first scheduled (Kotlin's `0`, which is always in the past).
    next_execution: Option<Duration>,
}

/// Pure wait decision returned by [`PollSchedule::next_wait`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PollWait {
    Due,
    Sleep(Duration),
}

impl PollSchedule {
    pub(crate) fn compute_delay(fail_count: u32) -> Duration {
        if fail_count > 0 {
            let power = fail_count.min(MAX_RETRY_POWER);
            RETRY_BASE_DELAY + (RETRY_BASE_DELAY * (1 << power)).min(DEFAULT_POLL_INTERVAL)
        } else {
            DEFAULT_POLL_INTERVAL
        }
    }

    pub(crate) fn reset(&mut self, now: Duration, preserve_earlier_deadline: bool) {
        self.fail_count = 0;
        self.update_next_execution_time(now, preserve_earlier_deadline);
    }

    pub(crate) fn fail(&mut self, now: Duration, preserve_earlier_deadline: bool) {
        self.fail_count += 1;
        self.update_next_execution_time(now, preserve_earlier_deadline);
    }

    #[cfg(test)]
    pub(crate) fn fail_count(&self) -> u32 {
        self.fail_count
    }

    /// Ensures a future deadline is scheduled at `now` if none exists or the current one has
    /// already passed.
    pub(crate) fn ensure_scheduled(&mut self, now: Duration) {
        if self.next_execution.is_none_or(|next| next <= now) {
            self.update_next_execution_time(now, false);
        }
    }

    /// Evaluates whether the scheduled run is due at `now` or how long the caller should sleep
    /// before re-checking (capped at `CHECK_INTERVAL` so earlier schedule updates take effect
    /// promptly).
    pub(crate) fn next_wait(&self, now: Duration) -> PollWait {
        let next = self.next_execution.expect("scheduled above");
        if next <= now {
            PollWait::Due
        } else {
            PollWait::Sleep(CHECK_INTERVAL.min(next - now))
        }
    }

    fn update_next_execution_time(&mut self, now: Duration, preserve_earlier_deadline: bool) {
        let delay = Self::compute_delay(self.fail_count);
        let new_time = now + delay;
        self.next_execution = match (preserve_earlier_deadline, self.next_execution) {
            (true, Some(existing)) => Some(existing.min(new_time)),
            _ => Some(new_time),
        };
    }
}

#[derive(Debug, Default)]
struct PollState {
    origin: Option<Instant>,
    schedule: PollSchedule,
}

impl PollState {
    fn now_offset(&mut self) -> Duration {
        let origin = *self.origin.get_or_insert_with(Instant::now);
        Instant::now().saturating_duration_since(origin)
    }
}

#[derive(Debug, Default)]
pub struct SyncPollingManager {
    state: Mutex<PollState>,
}

impl SyncPollingManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PollState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Back to the default interval, counted from now.
    pub fn reset(&self) {
        let mut state = self.state();
        let now = state.now_offset();
        state.schedule.reset(now, false);
    }

    /// Clears the failure count for a fast-reconnect attempt without pushing an
    /// already-scheduled earlier poll further into the future (Kotlin `#5369`).
    pub fn reset_backoff_preserving_earlier_deadline(&self) {
        let mut state = self.state();
        let now = state.now_offset();
        state.schedule.reset(now, true);
    }

    /// One more failed poll: the next run moves to the next backoff step, counted from now.
    pub fn fail(&self) {
        let mut state = self.state();
        let now = state.now_offset();
        state.schedule.fail(now, false);
    }

    /// Advances to the next backoff step after a failed fast-reconnect attempt, keeping
    /// whichever is earlier between the newly computed backoff deadline and any
    /// already-scheduled poll (Kotlin `#5369`).
    pub fn fail_preserving_earlier_deadline(&self) {
        let mut state = self.state();
        let now = state.now_offset();
        state.schedule.fail(now, true);
    }

    #[cfg(test)]
    pub fn current_fail_count(&self) -> u32 {
        self.state().schedule.fail_count()
    }

    /// Runs `action` on the schedule until the returned task is aborted.
    pub fn start_polling_resolve<F, Fut>(self: &Arc<Self>, mut action: F) -> JoinHandle<()>
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let manager = self.clone();
        tokio::spawn(async move {
            loop {
                manager.wait_for_next_execution().await;
                action().await;
            }
        })
    }

    async fn wait_for_next_execution(&self) {
        {
            let mut state = self.state();
            let now = state.now_offset();
            state.schedule.ensure_scheduled(now);
        }
        loop {
            let wait = {
                let mut state = self.state();
                let now = state.now_offset();
                state.schedule.next_wait(now)
            };
            match wait {
                PollWait::Due => return,
                PollWait::Sleep(duration) => tokio::time::sleep(duration).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    struct Harness {
        manager: Arc<SyncPollingManager>,
        count: Arc<AtomicU32>,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                manager: Arc::new(SyncPollingManager::new()),
                count: Arc::default(),
            }
        }

        fn start(&self) -> JoinHandle<()> {
            let count = self.count.clone();
            self.manager.start_polling_resolve(move || {
                count.fetch_add(1, Ordering::SeqCst);
                async {}
            })
        }

        fn count(&self) -> u32 {
            self.count.load(Ordering::SeqCst)
        }

        /// One millisecond before `at_ms` nothing has run; at `at_ms` exactly one more run.
        async fn assert_fires_at(&self, at_ms: u64) {
            let before = self.count();
            advance(Duration::from_millis(at_ms - 1)).await;
            assert_eq!(self.count(), before, "fired before {at_ms}ms");
            advance(Duration::from_millis(1)).await;
            assert_eq!(self.count(), before + 1, "did not fire at {at_ms}ms");
        }
    }

    /// Moves the paused clock and lets every woken task run.
    async fn advance(by: Duration) {
        tokio::time::advance(by).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn without_failures_the_default_interval_applies() {
        let h = Harness::new();
        let _task = h.start();
        advance(Duration::ZERO).await;
        h.assert_fires_at(60_000).await;
    }

    #[tokio::test(start_paused = true)]
    async fn failures_back_off_exponentially_up_to_the_default_interval() {
        // (failures, 500 + min(500 * 2^n, 60_000))
        for (failures, at_ms) in [(1, 1_500), (3, 4_500), (7, 60_500)] {
            let h = Harness::new();
            (0..failures).for_each(|_| h.manager.fail());
            let task = h.start();
            advance(Duration::ZERO).await;
            h.assert_fires_at(at_ms).await;
            task.abort();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn reset_restores_the_default_interval_and_restarts_the_backoff() {
        let h = Harness::new();
        (0..5).for_each(|_| h.manager.fail());
        h.manager.reset();
        assert_eq!(h.manager.current_fail_count(), 0);
        let task = h.start();
        advance(Duration::ZERO).await;
        h.assert_fires_at(60_000).await;
        task.abort();

        let h = Harness::new();
        (0..3).for_each(|_| h.manager.fail());
        h.manager.reset();
        h.manager.fail();
        let _task = h.start();
        advance(Duration::ZERO).await;
        h.assert_fires_at(1_500).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_while_waiting_pulls_the_next_run_forward() {
        let h = Harness::new();
        let _task = h.start();
        advance(Duration::from_millis(10_000)).await;
        h.manager.fail();
        h.assert_fires_at(1_500).await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_fail_count_stands_between_runs() {
        let h = Harness::new();
        h.manager.fail();
        let _task = h.start();
        advance(Duration::ZERO).await;
        h.assert_fires_at(1_500).await;
        h.assert_fires_at(1_500).await;
    }

    #[tokio::test(start_paused = true)]
    async fn aborting_the_task_stops_polling() {
        let h = Harness::new();
        h.manager.fail();
        let task = h.start();
        advance(Duration::ZERO).await;
        h.assert_fires_at(1_500).await;
        task.abort();
        advance(Duration::from_millis(120_000)).await;
        assert_eq!(h.count(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn preserving_earlier_deadline_keeps_sooner_poll_and_retries_promptly() {
        // 1. reset_backoff_preserving_earlier_deadline keeps an already-sooner poll deadline.
        let h = Harness::new();
        h.manager.fail(); // schedules 1_500ms from t=0
        let task = h.start();
        advance(Duration::from_millis(500)).await; // remaining 1_000ms
        h.manager.reset_backoff_preserving_earlier_deadline();
        assert_eq!(h.manager.current_fail_count(), 0);
        // Must still fire at the earlier deadline (1_000ms remaining), not 60_000ms.
        h.assert_fires_at(1_000).await;
        task.abort();

        // 2. fail_preserving_earlier_deadline shortens a 60s deadline to 1_500ms.
        let h = Harness::new();
        let task = h.start();
        advance(Duration::from_millis(1_000)).await; // 59_000ms remaining
        h.manager.fail_preserving_earlier_deadline();
        assert_eq!(h.manager.current_fail_count(), 1);
        h.assert_fires_at(1_500).await;
        task.abort();

        // 3. fail_preserving_earlier_deadline keeps an even earlier remaining deadline.
        let h = Harness::new();
        h.manager.fail(); // schedules 1_500ms from t=0
        let task = h.start();
        advance(Duration::from_millis(1_000)).await; // 500ms remaining
        h.manager.fail_preserving_earlier_deadline(); // fail_count=2 -> new would be 2_500ms
        assert_eq!(h.manager.current_fail_count(), 2);
        h.assert_fires_at(500).await;
        task.abort();
    }

    #[test]
    fn pure_poll_schedule_computes_backoff_and_preserves_earlier_deadlines() {
        assert_eq!(PollSchedule::compute_delay(0), Duration::from_secs(60));
        assert_eq!(PollSchedule::compute_delay(1), Duration::from_millis(1_500));
        assert_eq!(PollSchedule::compute_delay(3), Duration::from_millis(4_500));
        assert_eq!(
            PollSchedule::compute_delay(10),
            Duration::from_millis(60_500)
        );

        let mut schedule = PollSchedule::default();
        schedule.fail(Duration::ZERO, false); // next = 1500ms
        assert_eq!(
            schedule.next_wait(Duration::from_millis(400)),
            PollWait::Sleep(Duration::from_millis(1_000))
        );
        assert_eq!(
            schedule.next_wait(Duration::from_millis(1_200)),
            PollWait::Sleep(Duration::from_millis(300))
        );
        assert_eq!(
            schedule.next_wait(Duration::from_millis(1_500)),
            PollWait::Due
        );

        // Reset preserving earlier deadline keeps t=1500ms instead of pushing to t=60_500ms.
        schedule.reset(Duration::from_millis(500), true);
        assert_eq!(schedule.fail_count(), 0);
        assert_eq!(
            schedule.next_wait(Duration::from_millis(1_500)),
            PollWait::Due
        );
    }
}
