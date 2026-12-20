//! Port of Kotlin `PairingRateLimiter` and `PairingAttemptSource`: sliding-window limits on
//! pairing attempts.
//!
//! One `try_acquire` checks the per-fingerprint, per-app-instance, per-address, and global
//! windows atomically: either the attempt fits every applicable window and is recorded once in
//! each (global counted once), or nothing is consumed. Rotating identities therefore does not
//! escape the global window.

use std::collections::HashMap;
use std::sync::Mutex;

use super::Clock;

pub const DEFAULT_MAX_PER_KEY: usize = 10;
pub const DEFAULT_MAX_GLOBAL: usize = 100;
pub const DEFAULT_WINDOW_MILLIS: i64 = 60_000;

/// The identity dimensions of one attempt; unknown ones are `None` and not checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PairingAttemptSource {
    pub peer_key_fingerprint: Option<String>,
    pub peer_app_instance_id: Option<String>,
    pub remote_address: Option<String>,
}

pub struct PairingRateLimiter {
    max_per_key: usize,
    max_global: usize,
    window_millis: i64,
    now_epoch_millis: Clock,
    attempts: Mutex<Attempts>,
}

#[derive(Default)]
struct Attempts {
    by_key: HashMap<String, Vec<i64>>,
    global: Vec<i64>,
}

impl PairingRateLimiter {
    pub fn new(
        max_per_key: usize,
        max_global: usize,
        window_millis: i64,
        now_epoch_millis: Clock,
    ) -> Self {
        Self {
            max_per_key,
            max_global,
            window_millis,
            now_epoch_millis,
            attempts: Mutex::default(),
        }
    }

    pub fn with_defaults(now_epoch_millis: Clock) -> Self {
        Self::new(
            DEFAULT_MAX_PER_KEY,
            DEFAULT_MAX_GLOBAL,
            DEFAULT_WINDOW_MILLIS,
            now_epoch_millis,
        )
    }

    pub fn try_acquire(&self, source: &PairingAttemptSource) -> bool {
        let mut attempts = super::lock(&self.attempts);
        let now = (self.now_epoch_millis)();
        let cutoff = now - self.window_millis;

        drop_expired(&mut attempts.global, cutoff);
        attempts.by_key.retain(|_, times| {
            drop_expired(times, cutoff);
            !times.is_empty()
        });

        let keys: Vec<String> = [
            source
                .peer_key_fingerprint
                .as_ref()
                .map(|v| format!("fp:{v}")),
            source
                .peer_app_instance_id
                .as_ref()
                .map(|v| format!("app:{v}")),
            source.remote_address.as_ref().map(|v| format!("ip:{v}")),
        ]
        .into_iter()
        .flatten()
        .collect();

        let global_exhausted = attempts.global.len() >= self.max_global;
        let any_key_exhausted = keys
            .iter()
            .any(|key| attempts.by_key.get(key).map_or(0, Vec::len) >= self.max_per_key);
        if global_exhausted || any_key_exhausted {
            return false;
        }
        attempts.global.push(now);
        for key in keys {
            attempts.by_key.entry(key).or_default().push(now);
        }
        true
    }
}

/// Scans every entry, as Kotlin's `removeAll` does, so a wall clock that steps back cannot
/// strand older timestamps behind newer ones.
fn drop_expired(times: &mut Vec<i64>, cutoff: i64) {
    times.retain(|&t| t > cutoff);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::test_clock::ManualClock;

    fn source(fp: Option<&str>, app: Option<&str>, ip: Option<&str>) -> PairingAttemptSource {
        PairingAttemptSource {
            peer_key_fingerprint: fp.map(Into::into),
            peer_app_instance_id: app.map(Into::into),
            remote_address: ip.map(Into::into),
        }
    }

    fn fp(fingerprint: &str) -> PairingAttemptSource {
        source(Some(fingerprint), None, None)
    }

    fn limiter(clock: &ManualClock, max_per_key: usize, max_global: usize) -> PairingRateLimiter {
        PairingRateLimiter::new(max_per_key, max_global, 60_000, clock.clock())
    }

    #[test]
    fn default_budgets_allow_ten_per_peer_and_one_hundred_global() {
        let clock = ManualClock::default();
        let per_peer = PairingRateLimiter::with_defaults(clock.clock());
        for _ in 0..10 {
            assert!(per_peer.try_acquire(&fp("fp-a")));
        }
        assert!(!per_peer.try_acquire(&fp("fp-a")));

        let global = PairingRateLimiter::with_defaults(clock.clock());
        for i in 0..100 {
            assert!(global.try_acquire(&fp(&format!("fp-{i}"))));
        }
        assert!(!global.try_acquire(&fp("fp-over-global-budget")));
    }

    #[test]
    fn per_fingerprint_limit() {
        let limiter = limiter(&ManualClock::default(), 2, 10);
        assert!(limiter.try_acquire(&fp("fp-a")));
        assert!(limiter.try_acquire(&fp("fp-a")));
        assert!(!limiter.try_acquire(&fp("fp-a")));
        assert!(limiter.try_acquire(&fp("fp-b")));
    }

    #[test]
    fn global_limit_across_rotating_identities() {
        let limiter = limiter(&ManualClock::default(), 2, 3);
        for i in 0..3 {
            assert!(limiter.try_acquire(&source(
                Some(&format!("fp-{i}")),
                Some(&format!("app-{i}")),
                Some(&format!("10.0.0.{i}")),
            )));
        }
        assert!(!limiter.try_acquire(&source(
            Some("fp-fresh"),
            Some("app-fresh"),
            Some("10.0.0.99")
        )));
    }

    #[test]
    fn one_attempt_counts_global_once_across_dimensions() {
        let limiter = limiter(&ManualClock::default(), 5, 2);
        assert!(limiter.try_acquire(&source(Some("fp-1"), Some("app-1"), Some("10.0.0.1"))));
        assert!(limiter.try_acquire(&source(Some("fp-2"), Some("app-2"), Some("10.0.0.2"))));
        assert!(!limiter.try_acquire(&source(Some("fp-3"), Some("app-3"), Some("10.0.0.3"))));
    }

    #[test]
    fn exhausted_dimension_blocks_without_consuming_others() {
        let limiter = limiter(&ManualClock::default(), 2, 10);
        let shared = Some("10.0.0.1");
        assert!(limiter.try_acquire(&source(Some("fp-x"), None, shared)));
        assert!(limiter.try_acquire(&source(Some("fp-y"), None, shared)));
        assert!(!limiter.try_acquire(&source(Some("fp-a"), None, shared)));
        // The rejection consumed nothing from fp-a's own budget.
        assert!(limiter.try_acquire(&source(Some("fp-a"), None, Some("10.0.0.2"))));
        assert!(limiter.try_acquire(&source(Some("fp-a"), None, Some("10.0.0.2"))));
    }

    #[test]
    fn window_slides() {
        let clock = ManualClock::default();
        let limiter = limiter(&clock, 1, 10);
        assert!(limiter.try_acquire(&fp("fp-a")));
        assert!(!limiter.try_acquire(&fp("fp-a")));
        clock.advance(60_001);
        assert!(limiter.try_acquire(&fp("fp-a")));
    }
}
