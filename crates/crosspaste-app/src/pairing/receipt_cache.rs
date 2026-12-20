//! Port of Kotlin `PairingReceiptCache`: a bounded cache of authenticated commit receipts for
//! idempotent commit retries.
//!
//! First write wins for the life of the entry: a byte-identical retry gets the original
//! receipt; a different commit for the same session is a conflict and never overwrites. Every
//! entry is bound to the committing peer, and record and lookup are each one atomic step.

use std::collections::HashMap;
use std::sync::Mutex;

use crosspaste_core::dto::pairing_v3::PairingCommitAckV3;

use super::{Clock, DEFAULT_RECEIPT_TTL_MILLIS};

pub const DEFAULT_MAX_ENTRIES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// This call stored the receipt; the caller's ack is now the canonical one.
    Inserted(PairingCommitAckV3),
    /// An identical commit was already recorded: return this original receipt.
    Hit(PairingCommitAckV3),
    /// A different commit exists for this session: reject, never overwrite.
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    Hit(PairingCommitAckV3),
    Conflict,
    Miss,
}

struct Entry {
    peer_app_instance_id: String,
    commit_mac_hex: String,
    ack: PairingCommitAckV3,
    stored_at: i64,
    last_ack_sent_at: i64,
    unconfirmed_commit: bool,
}

pub struct PairingReceiptCache {
    ttl_millis: i64,
    max_entries: usize,
    now_epoch_millis: Clock,
    entries: Mutex<HashMap<String, Entry>>,
}

impl PairingReceiptCache {
    pub fn new(ttl_millis: i64, max_entries: usize, now_epoch_millis: Clock) -> Self {
        Self {
            ttl_millis,
            max_entries,
            now_epoch_millis,
            entries: Mutex::default(),
        }
    }

    pub fn with_defaults(now_epoch_millis: Clock) -> Self {
        Self::new(
            DEFAULT_RECEIPT_TTL_MILLIS,
            DEFAULT_MAX_ENTRIES,
            now_epoch_millis,
        )
    }

    /// Records the first receipt for a session or resolves a retry. Eviction only makes room
    /// for new sessions; an existing entry is never replaced.
    pub fn record_or_lookup(
        &self,
        session_id: &str,
        peer_app_instance_id: &str,
        commit_mac_hex: &str,
        ack: &PairingCommitAckV3,
    ) -> Record {
        let mut entries = self.lock_and_evict();
        let now = (self.now_epoch_millis)();
        match entries.get_mut(session_id) {
            None => {
                if entries.len() >= self.max_entries
                    && let Some(oldest) = entries
                        .iter()
                        .min_by_key(|(_, e)| e.stored_at)
                        .map(|(k, _)| k.clone())
                {
                    entries.remove(&oldest);
                }
                entries.insert(
                    session_id.to_owned(),
                    Entry {
                        peer_app_instance_id: peer_app_instance_id.to_owned(),
                        commit_mac_hex: commit_mac_hex.to_owned(),
                        ack: ack.clone(),
                        stored_at: now,
                        last_ack_sent_at: now,
                        unconfirmed_commit: true,
                    },
                );
                Record::Inserted(ack.clone())
            }
            Some(existing)
                if existing.peer_app_instance_id == peer_app_instance_id
                    && existing.commit_mac_hex == commit_mac_hex =>
            {
                existing.last_ack_sent_at = now;
                Record::Hit(existing.ack.clone())
            }
            Some(_) => Record::Conflict,
        }
    }

    /// Resolves retries after the session keys were cleared, refreshing the post-commit grace
    /// timestamp on an authenticated hit without extending receipt TTL. A caller other than
    /// the recorded peer sees a plain miss: the receipt's existence is not disclosed.
    pub fn lookup(
        &self,
        session_id: &str,
        caller_app_instance_id: &str,
        commit_mac_hex: &str,
    ) -> Lookup {
        let mut entries = self.lock_and_evict();
        match entries.get_mut(session_id) {
            Some(entry) if entry.peer_app_instance_id == caller_app_instance_id => {
                if entry.commit_mac_hex == commit_mac_hex {
                    entry.last_ack_sent_at = (self.now_epoch_millis)();
                    Lookup::Hit(entry.ack.clone())
                } else {
                    Lookup::Conflict
                }
            }
            _ => Lookup::Miss,
        }
    }

    /// True when an unexpired, still-unconfirmed commit receipt for `peer_app_instance_id` was
    /// recorded or re-served on an authenticated retry within `max_age_millis` of the current
    /// clock.
    ///
    /// Used by `SyncResolver` to trigger short burst retries immediately after commit or retry
    /// while the initiator finishes persisting our key.
    pub fn has_recent_commit_for_peer(
        &self,
        peer_app_instance_id: &str,
        max_age_millis: i64,
    ) -> bool {
        if max_age_millis <= 0 {
            return false;
        }
        let entries = self.lock_and_evict();
        let now = (self.now_epoch_millis)();
        entries.values().any(|entry| {
            entry.peer_app_instance_id == peer_app_instance_id
                && entry.unconfirmed_commit
                && now.saturating_sub(entry.last_ack_sent_at).max(0) <= max_age_millis
        })
    }

    /// True while an unexpired commit receipt for `peer_app_instance_id` is still retryable and
    /// the peer has not yet completed a successful authenticated exchange.
    ///
    /// Used by `SyncResolver` to defer early key deletion for the full manual Retry Commit
    /// lifetime (receipt TTL) until the initiator either confirms possession of the key or the
    /// receipt expires.
    pub fn has_unconfirmed_commit_for_peer(&self, peer_app_instance_id: &str) -> bool {
        let entries = self.lock_and_evict();
        entries.values().any(|entry| {
            entry.peer_app_instance_id == peer_app_instance_id && entry.unconfirmed_commit
        })
    }

    /// Clears the unconfirmed-commit protection for `peer_app_instance_id` once the peer has
    /// completed an authenticated exchange, restoring normal key-mismatch cleanup immediately.
    pub fn mark_peer_authenticated(&self, peer_app_instance_id: &str) {
        let mut entries = self.lock_and_evict();
        for entry in entries.values_mut() {
            if entry.peer_app_instance_id == peer_app_instance_id {
                entry.unconfirmed_commit = false;
            }
        }
    }

    fn lock_and_evict(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        let mut entries = super::lock(&self.entries);
        let cutoff = (self.now_epoch_millis)() - self.ttl_millis;
        entries.retain(|_, entry| entry.stored_at > cutoff);
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::test_clock::ManualClock;

    fn cache(clock: &ManualClock, ttl_millis: i64) -> PairingReceiptCache {
        PairingReceiptCache::new(ttl_millis, 2, clock.clock())
    }

    fn ack(session_id: &str, marker: u8) -> PairingCommitAckV3 {
        PairingCommitAckV3 {
            session_id: session_id.as_bytes().to_vec(),
            transcript_hash: vec![1; 32],
            receipt_mac: vec![marker; 32],
        }
    }

    #[test]
    fn first_write_wins_for_identical_retries() {
        let cache = cache(&ManualClock::default(), 600_000);
        let original = ack("s1", 2);
        assert_eq!(
            cache.record_or_lookup("s1", "peer", "mac-1", &original),
            Record::Inserted(original.clone())
        );
        // A retry with a freshly built ack gets the original receipt back.
        assert_eq!(
            cache.record_or_lookup("s1", "peer", "mac-1", &ack("s1", 9)),
            Record::Hit(original)
        );
    }

    #[test]
    fn cached_receipt_is_isolated_from_caller_mutation() {
        let cache = cache(&ManualClock::default(), 600_000);
        let mut original = ack("s1", 2);
        let expected = ack("s1", 2);
        let Record::Inserted(mut inserted) =
            cache.record_or_lookup("s1", "peer", "mac-1", &original)
        else {
            panic!("expected an insert");
        };
        original.session_id.fill(0);
        original.transcript_hash.fill(0);
        original.receipt_mac.fill(0);
        inserted.receipt_mac.fill(9);

        let Lookup::Hit(mut first) = cache.lookup("s1", "peer", "mac-1") else {
            panic!("expected a hit");
        };
        assert_eq!(first, expected);
        first.receipt_mac.fill(8);
        assert_eq!(cache.lookup("s1", "peer", "mac-1"), Lookup::Hit(expected));
    }

    #[test]
    fn conflicting_commit_never_overwrites() {
        let cache = cache(&ManualClock::default(), 600_000);
        let original = ack("s1", 2);
        cache.record_or_lookup("s1", "peer", "mac-1", &original);
        assert_eq!(
            cache.record_or_lookup("s1", "peer", "mac-other", &ack("s1", 9)),
            Record::Conflict
        );
        assert_eq!(cache.lookup("s1", "peer", "mac-1"), Lookup::Hit(original));
    }

    #[test]
    fn lookup_resolves_retries_and_conflicts() {
        let cache = cache(&ManualClock::default(), 600_000);
        cache.record_or_lookup("s1", "peer", "mac-1", &ack("s1", 2));
        assert!(matches!(
            cache.lookup("s1", "peer", "mac-1"),
            Lookup::Hit(_)
        ));
        assert_eq!(cache.lookup("s1", "peer", "mac-other"), Lookup::Conflict);
        assert_eq!(cache.lookup("s2", "peer", "mac-1"), Lookup::Miss);
    }

    #[test]
    fn receipt_is_bound_to_the_committing_peer() {
        let cache = cache(&ManualClock::default(), 600_000);
        cache.record_or_lookup("s1", "peer", "mac-1", &ack("s1", 2));
        assert_eq!(cache.lookup("s1", "attacker", "mac-1"), Lookup::Miss);
        assert_eq!(
            cache.record_or_lookup("s1", "attacker", "mac-1", &ack("s1", 9)),
            Record::Conflict
        );
        assert!(matches!(
            cache.lookup("s1", "peer", "mac-1"),
            Lookup::Hit(_)
        ));
    }

    #[test]
    fn ttl_eviction() {
        let clock = ManualClock::default();
        let cache = cache(&clock, 1_000);
        cache.record_or_lookup("s1", "peer", "mac-1", &ack("s1", 2));
        clock.advance(1_001);
        assert_eq!(cache.lookup("s1", "peer", "mac-1"), Lookup::Miss);
    }

    #[test]
    fn bounded_capacity_evicts_oldest_only_for_new_sessions() {
        let clock = ManualClock::default();
        let cache = cache(&clock, 600_000);
        cache.record_or_lookup("s1", "peer", "mac-1", &ack("s1", 2));
        clock.advance(1);
        cache.record_or_lookup("s2", "peer", "mac-2", &ack("s2", 2));
        clock.advance(1);
        // A retry for an existing session does not evict anything.
        cache.record_or_lookup("s2", "peer", "mac-2", &ack("s2", 2));
        assert!(matches!(
            cache.lookup("s1", "peer", "mac-1"),
            Lookup::Hit(_)
        ));
        cache.record_or_lookup("s3", "peer", "mac-3", &ack("s3", 2));

        assert_eq!(cache.lookup("s1", "peer", "mac-1"), Lookup::Miss);
        assert!(matches!(
            cache.lookup("s2", "peer", "mac-2"),
            Lookup::Hit(_)
        ));
        assert!(matches!(
            cache.lookup("s3", "peer", "mac-3"),
            Lookup::Hit(_)
        ));
    }

    #[test]
    fn recent_commit_for_peer_honors_grace_window_and_peer_scope() {
        let clock = ManualClock::default();
        let cache = cache(&clock, 60_000);
        assert!(!cache.has_recent_commit_for_peer("peer", 5_000));

        cache.record_or_lookup("s1", "peer", "mac-1", &ack("s1", 2));
        assert!(cache.has_recent_commit_for_peer("peer", 5_000));
        assert!(!cache.has_recent_commit_for_peer("other-peer", 5_000));
        assert!(!cache.has_recent_commit_for_peer("peer", 0));

        clock.advance(5_000);
        assert!(cache.has_recent_commit_for_peer("peer", 5_000));

        clock.advance(1);
        assert!(!cache.has_recent_commit_for_peer("peer", 5_000));
    }

    #[test]
    fn commit_retry_refreshes_grace_without_extending_ttl() {
        let clock = ManualClock::default();
        let cache = cache(&clock, 10_000);
        let original = ack("s1", 2);
        assert_eq!(
            cache.record_or_lookup("s1", "peer", "mac-1", &original),
            Record::Inserted(original.clone())
        );

        // Once the initial grace elapses, wrong-peer and conflicting lookups must not refresh it.
        clock.advance(6_000);
        assert!(!cache.has_recent_commit_for_peer("peer", 5_000));
        assert_eq!(cache.lookup("s1", "attacker", "mac-1"), Lookup::Miss);
        assert_eq!(cache.lookup("s1", "peer", "mac-other"), Lookup::Conflict);
        assert!(!cache.has_recent_commit_for_peer("peer", 5_000));

        // An authenticated commit retry re-arms the grace window.
        assert_eq!(
            cache.lookup("s1", "peer", "mac-1"),
            Lookup::Hit(original.clone())
        );
        assert!(cache.has_recent_commit_for_peer("peer", 5_000));

        // `record_or_lookup` hit also refreshes grace, but receipt TTL remains anchored to stored_at.
        clock.advance(3_000);
        assert!(cache.has_recent_commit_for_peer("peer", 5_000));
        assert_eq!(
            cache.record_or_lookup("s1", "peer", "mac-1", &ack("s1", 9)),
            Record::Hit(original)
        );
        assert!(cache.has_recent_commit_for_peer("peer", 5_000));

        // Total elapsed time is now 10_001ms (> 10_000ms TTL): entry evicts despite recent hit.
        clock.advance(1_001);
        assert!(!cache.has_recent_commit_for_peer("peer", 5_000));
        assert_eq!(cache.lookup("s1", "peer", "mac-1"), Lookup::Miss);
    }

    #[test]
    fn unconfirmed_commit_persists_for_full_ttl_and_clears_on_authentication() {
        let clock = ManualClock::default();
        let cache = cache(&clock, 600_000);
        assert!(!cache.has_unconfirmed_commit_for_peer("peer"));

        cache.record_or_lookup("s1", "peer", "mac-1", &ack("s1", 2));
        cache.record_or_lookup("s2", "other-peer", "mac-2", &ack("s2", 3));
        assert!(cache.has_unconfirmed_commit_for_peer("peer"));
        assert!(cache.has_unconfirmed_commit_for_peer("other-peer"));

        // After the 15s burst-retry grace expires, unconfirmed protection remains active for the
        // full receipt TTL.
        clock.advance(20_000);
        assert!(!cache.has_recent_commit_for_peer("peer", 15_000));
        assert!(cache.has_unconfirmed_commit_for_peer("peer"));

        // Marking `peer` authenticated clears both grace and unconfirmed-commit protection only
        // for `peer`, leaving `other-peer` intact and keeping idempotent receipt lookup working.
        cache.mark_peer_authenticated("peer");
        assert!(!cache.has_unconfirmed_commit_for_peer("peer"));
        assert!(!cache.has_recent_commit_for_peer("peer", 15_000));
        assert!(cache.has_unconfirmed_commit_for_peer("other-peer"));
        assert!(matches!(
            cache.lookup("s1", "peer", "mac-1"),
            Lookup::Hit(_)
        ));
        // Lookup refresh must not re-enable unconfirmed protection after authentication.
        assert!(!cache.has_recent_commit_for_peer("peer", 15_000));

        // Receipt TTL expiry clears remaining unconfirmed protection.
        clock.advance(580_001);
        assert!(!cache.has_unconfirmed_commit_for_peer("other-peer"));
    }
}
