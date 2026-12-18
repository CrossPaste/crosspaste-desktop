//! Port of Kotlin `PairingSessionStore` and its result types: the bounded, thread-safe store of
//! pairing sessions.
//!
//! Transitions of one session are serialized by a per-session async mutex (held across the
//! commit side effects of `complete_trust`); every store commit (session replacement and UI
//! snapshot) happens under one short global lock, so the published snapshot never moves
//! backwards. Lock order is always session lock, then global lock.
//!
//! State changes are checked against [`PairingSessionState::successors`]; states from
//! `PeerConfirmed` on also require the session to carry its evidence (transcript hash and
//! session keys). Protocol steps use the semantic entry points (`begin_proof`,
//! `complete_proof`, `begin_commit`, `complete_trust`, `reject`, `cancel`, `fail`).

// The result enums carry a whole session in their success variant; they are returned once and
// matched at once, so boxing it would only add an allocation.
#![allow(clippy::large_enum_variant)]

mod transitions;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crosspaste_crypto::pairing::{PakeRole, Spake2Session};
use tokio::sync::watch;
use zeroize::Zeroizing;

use super::session::{PairingSession, PairingSessionUiState};
use super::session_state::PairingSessionState;
use super::{
    Clock, DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS, DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
    DEFAULT_MAX_INTENT_TOMBSTONES, publish_latest,
};

#[derive(Debug, Clone)]
pub enum PairingSessionCreateResult {
    Created(PairingSession),
    /// A byte-identical intent retry (same request id and intent hash): idempotent.
    Duplicate(PairingSession),
    /// A different active session exists for the same full signing-key fingerprint.
    PeerAlreadyActive(PairingSession),
    /// Same app instance id with a different signing key: an explicit identity conflict.
    IdentityConflict(PairingSession),
    /// This exact intent already drove a session to a terminal state.
    IntentConsumed,
    /// The session id exists (any state); ids are never reused or overwritten.
    SessionIdCollision,
    CapacityExceeded,
}

#[derive(Debug, Clone)]
pub enum PairingSessionTransitionResult {
    Success(PairingSession),
    InvalidState(PairingSessionState),
    /// The action returned a state that is not a legal successor; nothing was stored.
    IllegalTransition {
        from: PairingSessionState,
        to: PairingSessionState,
    },
    /// The target state needs evidence (transcript hash and session keys) the session lacks.
    EvidenceRequired(PairingSessionState),
    /// A guarded side effect refused the transition; the state is unchanged.
    ActionFailed,
    NotFound,
}

#[derive(Debug, Clone)]
pub enum PairingBeginProofResult {
    Proceed(PairingSession),
    WrongGeneration,
    PinExpired,
    AttemptsExhausted,
    /// The generation has no published PAKE share or signed offer yet.
    GenerationNotReady,
    InvalidState(PairingSessionState),
    NotFound,
}

#[derive(Debug, Clone)]
pub enum PairingCompleteProofResult {
    Confirmed(PairingSession),
    WrongGeneration,
    /// The negotiation outlived the frozen generation deadline.
    DeadlineExceeded,
    InvalidState(PairingSessionState),
    NotFound,
}

#[derive(Debug, Clone)]
pub enum PairingRotateResult {
    Rotated(PairingSession),
    /// A PAKE first message arrived before expiry; the generation is frozen for the grace time.
    Frozen,
    /// The caller prepared material for a generation that is no longer current.
    StaleGeneration,
    InvalidState(PairingSessionState),
    NotFound,
}

/// One complete PIN generation, prepared before `rotate_generation` publishes it.
pub struct NewGeneration {
    pub pin: Zeroizing<String>,
    pub pin_expires_at: i64,
    pub pake_session: Arc<Spake2Session>,
    pub local_pake_share: Vec<u8>,
    pub offer_hash: Vec<u8>,
}

type Gate = Arc<tokio::sync::Mutex<()>>;

struct Slot {
    /// Serializes this session's transitions. Identity also detects a removed-and-recreated id.
    gate: Gate,
    session: PairingSession,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, Slot>,
    /// Consumed-intent index by intent hash hex, with the time recorded. Independent of the
    /// session map: dismissing a terminal card must not erase the replay record.
    consumed_intents: HashMap<String, i64>,
    /// Bumped on every change to `sessions`, for [`publish_latest`].
    version: u64,
}

pub struct PairingSessionStore {
    max_active_incoming: usize,
    max_intent_tombstones: usize,
    intent_tombstone_ttl_millis: i64,
    now_epoch_millis: Clock,
    inner: Mutex<Inner>,
    ui_sessions: watch::Sender<Vec<PairingSessionUiState>>,
}

impl PairingSessionStore {
    pub fn new(
        max_active_incoming: usize,
        max_intent_tombstones: usize,
        intent_tombstone_ttl_millis: i64,
        now_epoch_millis: Clock,
    ) -> Self {
        Self {
            max_active_incoming,
            max_intent_tombstones,
            intent_tombstone_ttl_millis,
            now_epoch_millis,
            inner: Mutex::default(),
            ui_sessions: watch::Sender::new(Vec::new()),
        }
    }

    pub fn with_defaults(now_epoch_millis: Clock) -> Self {
        Self::new(
            DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
            DEFAULT_MAX_INTENT_TOMBSTONES,
            DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
            now_epoch_millis,
        )
    }

    /// Live sanitized snapshot for UI session cards, ordered by creation time.
    pub fn subscribe_ui_sessions(&self) -> watch::Receiver<Vec<PairingSessionUiState>> {
        self.ui_sessions.subscribe()
    }

    /// For the protocol service only: the session carries key material.
    pub fn get(&self, session_id: &str) -> Option<PairingSession> {
        self.lock()
            .sessions
            .get(session_id)
            .map(|slot| slot.session.clone())
    }

    /// True when the store holds no session card, active or terminal.
    pub fn is_empty(&self) -> bool {
        self.lock().sessions.is_empty()
    }

    pub fn active_sessions(&self) -> Vec<PairingSession> {
        let mut active: Vec<_> = self
            .lock()
            .sessions
            .values()
            .map(|slot| &slot.session)
            .filter(|session| session.is_active())
            .cloned()
            .collect();
        sort_by_creation(&mut active);
        active
    }

    /// An exact, still-active signed intent retry. Used only after the intent's shape, keys,
    /// and signature are validated, so an offer refresh does not spend a new pairing's budget.
    pub fn find_active_acceptor_session_for_intent(
        &self,
        peer_key_fingerprint: &str,
        request_id: &str,
        intent_hash: &[u8],
    ) -> Option<PairingSession> {
        self.lock()
            .sessions
            .values()
            .map(|slot| &slot.session)
            .find(|session| {
                session.is_active()
                    && session.role == PakeRole::Acceptor
                    && session.peer_key_fingerprint == peer_key_fingerprint
                    && session.request_id == request_id
                    && session.intent_hash.as_deref() == Some(intent_hash)
            })
            .cloned()
    }

    /// Applies capacity and deduplication policy to incoming (acceptor-role) sessions, by full
    /// fingerprint. Initiator-role sessions skip the peer policies but never an existing id.
    pub fn create(&self, session: PairingSession) -> PairingSessionCreateResult {
        let mut inner = self.lock();
        if inner.sessions.contains_key(&session.session_id) {
            return PairingSessionCreateResult::SessionIdCollision;
        }
        if session.role == PakeRole::Acceptor {
            self.evict_due_tombstones(&mut inner);
            if let Some(hash) = &session.intent_hash
                && inner.consumed_intents.contains_key(&hex(hash))
            {
                return PairingSessionCreateResult::IntentConsumed;
            }
            let active_incoming: Vec<&PairingSession> = inner
                .sessions
                .values()
                .map(|slot| &slot.session)
                .filter(|s| s.is_active() && s.role == PakeRole::Acceptor)
                .collect();
            if let Some(existing) = active_incoming
                .iter()
                .find(|s| s.peer_key_fingerprint == session.peer_key_fingerprint)
            {
                let same_intent = existing.request_id == session.request_id
                    && existing.intent_hash.is_some()
                    && existing.intent_hash == session.intent_hash;
                let existing = (*existing).clone();
                return if same_intent {
                    PairingSessionCreateResult::Duplicate(existing)
                } else {
                    PairingSessionCreateResult::PeerAlreadyActive(existing)
                };
            }
            if let Some(existing) = active_incoming
                .iter()
                .find(|s| s.peer_app_instance_id == session.peer_app_instance_id)
            {
                return PairingSessionCreateResult::IdentityConflict((*existing).clone());
            }
            if active_incoming.len() >= self.max_active_incoming {
                return PairingSessionCreateResult::CapacityExceeded;
            }
        }
        inner.sessions.insert(
            session.session_id.clone(),
            Slot {
                gate: Gate::default(),
                session: session.clone(),
            },
        );
        inner.version += 1;
        drop(inner);
        self.publish();
        PairingSessionCreateResult::Created(session)
    }

    /// Removes a terminal session (UI dismiss). Active sessions are never removed silently.
    pub fn remove_terminal(&self, session_id: &str) -> bool {
        let mut inner = self.lock();
        match inner.sessions.get(session_id) {
            Some(slot) if !slot.session.is_active() => {
                inner.sessions.remove(session_id);
                inner.version += 1;
                drop(inner);
                self.publish();
                true
            }
            _ => false,
        }
    }

    /// Removes terminal sessions created at least `retention_millis` ago.
    pub fn prune_terminal(&self, retention_millis: i64) {
        let now = (self.now_epoch_millis)();
        let mut inner = self.lock();
        let before = inner.sessions.len();
        inner.sessions.retain(|_, slot| {
            slot.session.is_active() || now - slot.session.created_at < retention_millis
        });
        if inner.sessions.len() != before {
            inner.version += 1;
            drop(inner);
            self.publish();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        super::lock(&self.inner)
    }

    fn gate(&self, session_id: &str) -> Option<Gate> {
        self.lock()
            .sessions
            .get(session_id)
            .map(|slot| slot.gate.clone())
    }

    /// The stored session, if the slot is still the one `gate` belongs to.
    fn current(&self, session_id: &str, gate: &Gate) -> Option<PairingSession> {
        self.lock()
            .sessions
            .get(session_id)
            .filter(|slot| Arc::ptr_eq(&slot.gate, gate))
            .map(|slot| slot.session.clone())
    }

    /// Atomic commit. Writes nothing when the slot was removed (or replaced) meanwhile: a
    /// commit never resurrects a detached session.
    fn commit(&self, session_id: &str, gate: &Gate, updated: PairingSession) -> bool {
        debug_assert_eq!(
            updated.session_id, session_id,
            "a transition changed the id"
        );
        let mut inner = self.lock();
        let Some(slot) = inner
            .sessions
            .get_mut(session_id)
            .filter(|slot| Arc::ptr_eq(&slot.gate, gate))
        else {
            return false;
        };
        let tombstone = (updated.state.is_terminal() && updated.role == PakeRole::Acceptor)
            .then(|| updated.intent_hash.as_deref().map(hex))
            .flatten();
        slot.session = updated;
        if let Some(intent_hash_hex) = tombstone {
            self.record_tombstone(&mut inner, intent_hash_hex);
        }
        inner.version += 1;
        drop(inner);
        self.publish();
        true
    }

    fn record_tombstone(&self, inner: &mut Inner, intent_hash_hex: String) {
        self.evict_due_tombstones(inner);
        if inner.consumed_intents.len() >= self.max_intent_tombstones
            && !inner.consumed_intents.contains_key(&intent_hash_hex)
            && let Some(oldest) = inner
                .consumed_intents
                .iter()
                .min_by_key(|(_, recorded_at)| **recorded_at)
                .map(|(key, _)| key.clone())
        {
            inner.consumed_intents.remove(&oldest);
        }
        let now = (self.now_epoch_millis)();
        inner.consumed_intents.entry(intent_hash_hex).or_insert(now);
    }

    fn evict_due_tombstones(&self, inner: &mut Inner) {
        let cutoff = (self.now_epoch_millis)() - self.intent_tombstone_ttl_millis;
        inner
            .consumed_intents
            .retain(|_, recorded_at| *recorded_at > cutoff);
    }

    /// Publishes the UI list after the caller released the store lock.
    fn publish(&self) {
        publish_latest(
            &self.ui_sessions,
            || {
                let inner = self.lock();
                let mut sessions: Vec<&PairingSession> =
                    inner.sessions.values().map(|slot| &slot.session).collect();
                sessions.sort_by(|a, b| {
                    (a.created_at, &a.session_id).cmp(&(b.created_at, &b.session_id))
                });
                let ui = sessions
                    .into_iter()
                    .map(PairingSession::to_ui_state)
                    .collect();
                (ui, inner.version)
            },
            || self.lock().version,
        );
    }
}

fn sort_by_creation(sessions: &mut [PairingSession]) {
    sessions.sort_by(|a, b| (a.created_at, &a.session_id).cmp(&(b.created_at, &b.session_id)));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
