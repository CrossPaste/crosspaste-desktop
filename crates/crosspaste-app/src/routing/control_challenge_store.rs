//! Port of Kotlin `ControlChallengeStore`: single-use challenges that bind an exit or removal
//! notice to a fresh request from the paired peer, so a captured notice cannot be replayed.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use crosspaste_core::dto::sync::ControlChallenge;
use crosspaste_crypto::random_bytes;
use tokio::time::Instant;

const DEFAULT_TTL: Duration = Duration::from_secs(30);
const DEFAULT_MAX_ENTRIES: usize = 128;
const CHALLENGE_ID_SIZE: usize = 16;
const CHALLENGE_NONCE_SIZE: usize = 32;

struct Entry {
    peer_app_instance_id: String,
    challenge: ControlChallenge,
    created_at: Instant,
}

pub struct ControlChallengeStore {
    ttl: Duration,
    max_entries: usize,
    /// Keyed by the challenge ID.
    entries: Mutex<HashMap<Vec<u8>, Entry>>,
}

impl Default for ControlChallengeStore {
    fn default() -> Self {
        Self::new(DEFAULT_TTL, DEFAULT_MAX_ENTRIES)
    }
}

impl ControlChallengeStore {
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries,
            entries: Mutex::default(),
        }
    }

    /// A new challenge for `peer_app_instance_id`. When full, the oldest one is dropped.
    pub fn issue(&self, peer_app_instance_id: &str) -> ControlChallenge {
        let mut entries = self.lock();
        self.evict_expired(&mut entries);
        if entries.len() >= self.max_entries
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.created_at)
                .map(|(id, _)| id.clone())
        {
            entries.remove(&oldest);
        }
        let challenge = ControlChallenge {
            id: random_bytes(CHALLENGE_ID_SIZE),
            nonce: random_bytes(CHALLENGE_NONCE_SIZE),
        };
        entries.insert(
            challenge.id.clone(),
            Entry {
                peer_app_instance_id: peer_app_instance_id.to_owned(),
                challenge: challenge.clone(),
                created_at: Instant::now(),
            },
        );
        challenge
    }

    /// Whether the challenge was issued to this peer and is still live. Any lookup of an
    /// issued ID consumes it, matched or not.
    pub fn consume(&self, peer_app_instance_id: &str, challenge_id: &[u8], nonce: &[u8]) -> bool {
        let mut entries = self.lock();
        self.evict_expired(&mut entries);
        let Some(entry) = entries.remove(challenge_id) else {
            return false;
        };
        entry.peer_app_instance_id == peer_app_instance_id
            && constant_time_equals(&entry.challenge.id, challenge_id)
            && constant_time_equals(&entry.challenge.nonce, nonce)
    }

    fn evict_expired(&self, entries: &mut HashMap<Vec<u8>, Entry>) {
        let now = Instant::now();
        entries.retain(|_, entry| now.duration_since(entry.created_at) < self.ttl);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Vec<u8>, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn constant_time_equals(first: &[u8], second: &[u8]) -> bool {
    if first.len() != second.len() {
        return false;
    }
    first
        .iter()
        .zip(second)
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_challenge_is_consumed_once_by_its_peer() {
        let store = ControlChallengeStore::default();
        let challenge = store.issue("peer");
        assert_eq!(challenge.id.len(), CHALLENGE_ID_SIZE);
        assert_eq!(challenge.nonce.len(), CHALLENGE_NONCE_SIZE);
        assert!(store.consume("peer", &challenge.id, &challenge.nonce));
        assert!(!store.consume("peer", &challenge.id, &challenge.nonce));
    }

    #[tokio::test]
    async fn a_mismatched_peer_or_nonce_fails_and_burns_the_challenge() {
        let store = ControlChallengeStore::default();
        let challenge = store.issue("peer");
        assert!(!store.consume("other", &challenge.id, &challenge.nonce));
        assert!(!store.consume("peer", &challenge.id, &challenge.nonce));

        let challenge = store.issue("peer");
        let mut nonce = challenge.nonce.clone();
        nonce[0] ^= 1;
        assert!(!store.consume("peer", &challenge.id, &nonce));
        assert!(!store.consume("peer", &challenge.id, &challenge.nonce));
    }

    #[tokio::test(start_paused = true)]
    async fn a_challenge_expires() {
        let store = ControlChallengeStore::default();
        let challenge = store.issue("peer");
        tokio::time::advance(DEFAULT_TTL).await;
        assert!(!store.consume("peer", &challenge.id, &challenge.nonce));
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_store_drops_the_oldest_challenge() {
        let store = ControlChallengeStore::new(DEFAULT_TTL, 2);
        let oldest = store.issue("peer");
        tokio::time::advance(Duration::from_millis(1)).await;
        let middle = store.issue("peer");
        tokio::time::advance(Duration::from_millis(1)).await;
        let newest = store.issue("peer");
        assert!(!store.consume("peer", &oldest.id, &oldest.nonce));
        assert!(store.consume("peer", &middle.id, &middle.nonce));
        assert!(store.consume("peer", &newest.id, &newest.nonce));
    }
}
