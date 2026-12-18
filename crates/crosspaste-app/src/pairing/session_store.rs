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

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crosspaste_crypto::pairing::{PairingSessionKeys, PakeRole, Spake2Session};
use tokio::sync::watch;
use zeroize::Zeroizing;

use super::session::{PairingSession, PairingSessionUiState};
use super::session_state::PairingSessionState::{self, *};
use super::{
    Clock, DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS, DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
    DEFAULT_MAX_INTENT_TOMBSTONES, MAX_PROOF_ATTEMPTS_PER_GENERATION, publish_latest,
};

const NON_TERMINAL_STATES: [PairingSessionState; 5] = [
    IntentReceived,
    PinAvailable,
    PakeNegotiating,
    PeerConfirmed,
    Committing,
];

/// States whose entry requires the transcript hash and session keys on the session.
const EVIDENCE_STATES: [PairingSessionState; 3] = [PeerConfirmed, Committing, Trusted];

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

    /// Serialized, graph-checked transition. Crate-private: protocol steps go through the
    /// semantic entry points. `action` runs only when the state is in `expected` (terminal
    /// states never are). An illegal target, or an evidence state without evidence, stores
    /// nothing. A terminal result drops the secrets, whatever the action left in it.
    pub(crate) async fn transition(
        &self,
        session_id: &str,
        expected: &[PairingSessionState],
        action: impl FnOnce(&PairingSession) -> PairingSession,
    ) -> PairingSessionTransitionResult {
        self.guarded_transition(session_id, expected, async |_| true, action)
            .await
    }

    async fn guarded_transition(
        &self,
        session_id: &str,
        expected: &[PairingSessionState],
        guard: impl AsyncFnOnce(&PairingSession) -> bool,
        action: impl FnOnce(&PairingSession) -> PairingSession,
    ) -> PairingSessionTransitionResult {
        let Some(gate) = self.gate(session_id) else {
            return PairingSessionTransitionResult::NotFound;
        };
        let _serialized = gate.lock().await;
        let Some(current) = self.current(session_id, &gate) else {
            return PairingSessionTransitionResult::NotFound;
        };
        if current.state.is_terminal() || !expected.contains(&current.state) {
            return PairingSessionTransitionResult::InvalidState(current.state);
        }
        if !guard(&current).await {
            return PairingSessionTransitionResult::ActionFailed;
        }
        let updated = action(&current);
        if !current.state.can_transition_to(updated.state) {
            return PairingSessionTransitionResult::IllegalTransition {
                from: current.state,
                to: updated.state,
            };
        }
        if EVIDENCE_STATES.contains(&updated.state)
            && (updated.transcript_hash.is_none() || updated.session_keys.is_none())
        {
            return PairingSessionTransitionResult::EvidenceRequired(updated.state);
        }
        let result = if updated.state.is_terminal() {
            updated.clear_secrets()
        } else {
            updated
        };
        if self.commit(session_id, &gate, result.clone()) {
            PairingSessionTransitionResult::Success(result)
        } else {
            PairingSessionTransitionResult::NotFound
        }
    }

    /// Gate for an incoming PAKE first message: checks the generation, its readiness, the PIN
    /// lifetime, and the attempt budget, then freezes the generation until
    /// `pin_expires_at + grace_millis` (a grace beyond the PIN lifetime) and moves to
    /// `PakeNegotiating`.
    pub async fn begin_proof(
        &self,
        session_id: &str,
        generation: i64,
        grace_millis: i64,
    ) -> PairingBeginProofResult {
        let Some(gate) = self.gate(session_id) else {
            return PairingBeginProofResult::NotFound;
        };
        let _serialized = gate.lock().await;
        let Some(current) = self.current(session_id, &gate) else {
            return PairingBeginProofResult::NotFound;
        };
        let now = (self.now_epoch_millis)();
        if current.state != PinAvailable {
            return PairingBeginProofResult::InvalidState(current.state);
        }
        if current.token_generation != generation {
            return PairingBeginProofResult::WrongGeneration;
        }
        if current.proof_attempts >= MAX_PROOF_ATTEMPTS_PER_GENERATION {
            return PairingBeginProofResult::AttemptsExhausted;
        }
        if current.pin.is_none()
            || current.pake_session.is_none()
            || current.local_pake_share.is_none()
            || current.offer_hash.is_none()
        {
            return PairingBeginProofResult::GenerationNotReady;
        }
        if !current.is_pin_usable(now) {
            return PairingBeginProofResult::PinExpired;
        }
        let updated = PairingSession {
            state: PakeNegotiating,
            generation_frozen_until: current.pin_expires_at + grace_millis,
            ..current
        };
        if self.commit(session_id, &gate, updated.clone()) {
            PairingBeginProofResult::Proceed(updated)
        } else {
            PairingBeginProofResult::NotFound
        }
    }

    /// Confirms the peer proof (whose MAC and identity signature the caller verified):
    /// re-checks the generation and the frozen deadline, attaches the evidence, and moves to
    /// `PeerConfirmed`.
    pub async fn complete_proof(
        &self,
        session_id: &str,
        generation: i64,
        transcript_hash: Vec<u8>,
        session_keys: PairingSessionKeys,
        peer_pake_share: Vec<u8>,
    ) -> PairingCompleteProofResult {
        let Some(gate) = self.gate(session_id) else {
            return PairingCompleteProofResult::NotFound;
        };
        let _serialized = gate.lock().await;
        let Some(current) = self.current(session_id, &gate) else {
            return PairingCompleteProofResult::NotFound;
        };
        let now = (self.now_epoch_millis)();
        if current.state != PakeNegotiating {
            return PairingCompleteProofResult::InvalidState(current.state);
        }
        if current.token_generation != generation {
            return PairingCompleteProofResult::WrongGeneration;
        }
        if now >= current.generation_frozen_until {
            return PairingCompleteProofResult::DeadlineExceeded;
        }
        let updated = PairingSession {
            state: PeerConfirmed,
            transcript_hash: Some(transcript_hash),
            session_keys: Some(Arc::new(session_keys)),
            peer_pake_share: Some(peer_pake_share),
            ..current
        };
        if self.commit(session_id, &gate, updated.clone()) {
            PairingCompleteProofResult::Confirmed(updated)
        } else {
            PairingCompleteProofResult::NotFound
        }
    }

    /// `PeerConfirmed` → `Committing`; the evidence check is the transition's.
    pub async fn begin_commit(&self, session_id: &str) -> PairingSessionTransitionResult {
        self.transition(session_id, &[PeerConfirmed], |current| PairingSession {
            state: Committing,
            ..current.clone()
        })
        .await
    }

    /// Runs the commit side effects and `Committing` → `Trusted` under the session lock, so a
    /// concurrent reject, cancel, or expiry either wins before `before_transition` starts or
    /// sees the final `Trusted` state.
    pub async fn complete_trust(
        &self,
        session_id: &str,
        before_transition: impl AsyncFnOnce(&PairingSession) -> bool,
    ) -> PairingSessionTransitionResult {
        self.guarded_transition(session_id, &[Committing], before_transition, |current| {
            PairingSession {
                state: Trusted,
                ..current.clone()
            }
        })
        .await
    }

    pub async fn reject(&self, session_id: &str) -> PairingSessionTransitionResult {
        self.abort(session_id, Rejected).await
    }

    pub async fn cancel(&self, session_id: &str) -> PairingSessionTransitionResult {
        self.abort(session_id, Cancelled).await
    }

    pub async fn fail(&self, session_id: &str) -> PairingSessionTransitionResult {
        self.abort(session_id, Failed).await
    }

    async fn abort(
        &self,
        session_id: &str,
        target: PairingSessionState,
    ) -> PairingSessionTransitionResult {
        self.transition(session_id, &NON_TERMINAL_STATES, |current| PairingSession {
            state: target,
            ..current.clone()
        })
        .await
    }

    /// A failed proof invalidates the generation at once: the attempt is counted, the PIN and
    /// PAKE state are dropped, and the session waits in `PinAvailable` for rotation.
    pub async fn record_proof_failure(&self, session_id: &str) -> PairingSessionTransitionResult {
        let now = (self.now_epoch_millis)();
        self.transition(session_id, &[PakeNegotiating], |current| PairingSession {
            state: PinAvailable,
            proof_attempts: current.proof_attempts + 1,
            pin_expires_at: now,
            generation_frozen_until: 0,
            local_pake_share: None,
            peer_pake_share: None,
            offer_hash: None,
            transcript_hash: None,
            ..current.clone().clear_secrets()
        })
        .await
    }

    /// Publishes a complete new PIN generation in one step, so `begin_proof` never sees a
    /// half-published one. `expected_generation` guards against material prepared from a stale
    /// read. Refused while an in-flight negotiation freezes the generation.
    pub async fn rotate_generation(
        &self,
        session_id: &str,
        expected_generation: i64,
        generation: NewGeneration,
    ) -> PairingRotateResult {
        let Some(gate) = self.gate(session_id) else {
            return PairingRotateResult::NotFound;
        };
        let _serialized = gate.lock().await;
        let Some(current) = self.current(session_id, &gate) else {
            return PairingRotateResult::NotFound;
        };
        let now = (self.now_epoch_millis)();
        if current.state != PinAvailable && current.state != PakeNegotiating {
            return PairingRotateResult::InvalidState(current.state);
        }
        if now < current.generation_frozen_until {
            return PairingRotateResult::Frozen;
        }
        if current.token_generation != expected_generation {
            return PairingRotateResult::StaleGeneration;
        }
        let updated = PairingSession {
            state: PinAvailable,
            token_generation: current.token_generation + 1,
            pin: Some(generation.pin),
            pin_expires_at: generation.pin_expires_at,
            generation_frozen_until: 0,
            proof_attempts: 0,
            pake_session: Some(generation.pake_session),
            session_keys: None,
            local_pake_share: Some(generation.local_pake_share),
            peer_pake_share: None,
            offer_hash: Some(generation.offer_hash),
            transcript_hash: None,
            ..current
        };
        if self.commit(session_id, &gate, updated.clone()) {
            PairingRotateResult::Rotated(updated)
        } else {
            PairingRotateResult::NotFound
        }
    }

    /// Moves every overdue active session to `Expired` and returns them.
    pub async fn expire_due_sessions(&self) -> Vec<PairingSession> {
        let now = (self.now_epoch_millis)();
        let due: Vec<String> = self
            .lock()
            .sessions
            .values()
            .map(|slot| &slot.session)
            .filter(|s| s.is_active() && now >= s.expires_at)
            .map(|s| s.session_id.clone())
            .collect();
        let mut expired = Vec::new();
        for session_id in due {
            let result = self
                .transition(&session_id, &NON_TERMINAL_STATES, |current| {
                    PairingSession {
                        state: Expired,
                        ..current.clone()
                    }
                })
                .await;
            if let PairingSessionTransitionResult::Success(session) = result {
                expired.push(session);
            }
        }
        expired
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

#[cfg(test)]
mod tests {
    use std::sync::Weak;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crosspaste_crypto::pairing::key_schedule::derive_session_keys;
    use crosspaste_crypto::pairing::{
        CIPHERSUITE_SPAKE2_P256, NONCE_SIZE, PakeContext, Spake2PakeProvider,
    };

    use super::*;
    use crate::pairing::DEFAULT_GENERATION_GRACE_MILLIS;
    use crate::pairing::test_clock::ManualClock;

    const START: i64 = 1_000_000;

    struct Fixture {
        clock: ManualClock,
        store: PairingSessionStore,
    }

    impl Fixture {
        fn new() -> Self {
            Self::with(
                DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
                DEFAULT_MAX_INTENT_TOMBSTONES,
                DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
            )
        }

        fn with(max_active: usize, max_tombstones: usize, tombstone_ttl: i64) -> Self {
            let clock = ManualClock::default();
            clock.advance(START);
            let store =
                PairingSessionStore::new(max_active, max_tombstones, tombstone_ttl, clock.clock());
            Self { clock, store }
        }

        fn now(&self) -> i64 {
            (self.clock.clock())()
        }

        /// A PIN-available acceptor session `id` from peer `fp-<id>`.
        fn session(&self, id: &str) -> PairingSession {
            let fingerprint = format!("fp-{id}");
            let request_id = format!("req-{id}");
            let mut intent_hash = request_id.as_bytes().to_vec();
            intent_hash.resize(32, 0);
            PairingSession {
                session_id: id.into(),
                session_id_bytes: id.as_bytes().to_vec(),
                role: PakeRole::Acceptor,
                request_id,
                peer_app_instance_id: format!("app-{fingerprint}"),
                peer_display_name: format!("Device {id}"),
                peer_sign_public_key: vec![1; 8],
                peer_crypt_public_key: vec![2; 8],
                peer_key_fingerprint: fingerprint,
                local_nonce: vec![0; NONCE_SIZE],
                peer_nonce: vec![0; NONCE_SIZE],
                selected_ciphersuite: CIPHERSUITE_SPAKE2_P256.into(),
                negotiated_capabilities: vec![],
                peer_tls_spki_sha256: None,
                intent_hash: Some(intent_hash),
                offer_hash: Some(vec![3; 32]),
                local_pake_share: Some(vec![4; 8]),
                peer_pake_share: None,
                token_generation: 1,
                pin: Some(Zeroizing::new("123456".into())),
                pin_expires_at: self.now() + 30_000,
                generation_frozen_until: 0,
                proof_attempts: 0,
                pake_session: Some(pake_session()),
                session_keys: None,
                transcript_hash: None,
                state: PinAvailable,
                created_at: self.now(),
                expires_at: self.now() + 600_000,
            }
        }

        /// A session `id` from peer `fingerprint` for the intent (`request_id`, hash byte).
        fn peer_session(
            &self,
            id: &str,
            fingerprint: &str,
            request_id: &str,
            intent_hash: u8,
        ) -> PairingSession {
            PairingSession {
                peer_key_fingerprint: fingerprint.into(),
                peer_app_instance_id: format!("app-{fingerprint}"),
                request_id: request_id.into(),
                intent_hash: Some(vec![intent_hash; 32]),
                ..self.session(id)
            }
        }

        fn created(&self, session: PairingSession) {
            assert!(matches!(
                self.store.create(session),
                PairingSessionCreateResult::Created(_)
            ));
        }

        async fn begin_proof(&self, id: &str, generation: i64) -> PairingBeginProofResult {
            self.store
                .begin_proof(id, generation, DEFAULT_GENERATION_GRACE_MILLIS)
                .await
        }

        async fn confirm_peer(&self, id: &str) {
            assert!(matches!(
                self.store
                    .complete_proof(id, 1, vec![9; 32], evidence_keys(), vec![5; 8])
                    .await,
                PairingCompleteProofResult::Confirmed(_)
            ));
        }

        /// Drives `id` from `PinAvailable` to `Committing`.
        async fn to_committing(&self, id: &str) {
            assert!(matches!(
                self.begin_proof(id, 1).await,
                PairingBeginProofResult::Proceed(_)
            ));
            self.confirm_peer(id).await;
            assert!(matches!(
                self.store.begin_commit(id).await,
                PairingSessionTransitionResult::Success(_)
            ));
        }

        fn new_generation(&self, pin: &str) -> NewGeneration {
            NewGeneration {
                pin: Zeroizing::new(pin.into()),
                pin_expires_at: self.now() + 30_000,
                pake_session: pake_session(),
                local_pake_share: vec![6; 8],
                offer_hash: vec![7; 32],
            }
        }

        fn state(&self, id: &str) -> Option<PairingSessionState> {
            self.store.get(id).map(|s| s.state)
        }
    }

    fn pake_session() -> Arc<Spake2Session> {
        let context = PakeContext::new(&[0; 16], "i".into(), "a".into(), vec![1]).unwrap();
        Arc::new(
            Spake2PakeProvider::new()
                .create_session(PakeRole::Acceptor, "123456", &context)
                .unwrap(),
        )
    }

    fn evidence_keys() -> PairingSessionKeys {
        derive_session_keys(&[9; 32], &[1; 16])
    }

    fn with_state(session: &PairingSession, state: PairingSessionState) -> PairingSession {
        PairingSession {
            state,
            ..session.clone()
        }
    }

    // create: dedup, identity conflict, capacity, collision

    #[test]
    fn independent_sessions_coexist() {
        let f = Fixture::new();
        f.created(f.session("b"));
        f.created(f.session("c"));
        assert_eq!(f.store.active_sessions().len(), 2);
        assert_eq!(f.store.subscribe_ui_sessions().borrow().len(), 2);
    }

    #[test]
    fn creating_while_the_ui_list_is_borrowed_elsewhere_does_not_deadlock() {
        let f = Fixture::new();
        let ui = f.store.subscribe_ui_sessions();
        std::thread::scope(|scope| {
            let borrowed = ui.borrow();
            let writer = scope.spawn(|| f.created(f.session("b")));
            // The writer waits on the watch without holding the store lock.
            while f.store.get("b").is_none() {
                std::thread::yield_now();
            }
            drop(borrowed);
            writer.join().unwrap();
        });
        assert_eq!(ui.borrow().len(), 1);
    }

    #[test]
    fn session_id_is_never_overwritten() {
        let f = Fixture::new();
        f.created(f.peer_session("b", "fp-x", "req-b", 1));
        assert!(matches!(
            f.store.create(f.peer_session("b", "fp-y", "req-b", 1)),
            PairingSessionCreateResult::SessionIdCollision
        ));
        let initiator = PairingSession {
            role: PakeRole::Initiator,
            ..f.session("b")
        };
        assert!(matches!(
            f.store.create(initiator),
            PairingSessionCreateResult::SessionIdCollision
        ));
        assert_eq!(f.store.get("b").unwrap().peer_key_fingerprint, "fp-x");
    }

    #[test]
    fn byte_identical_intent_retry_is_idempotent() {
        let f = Fixture::new();
        f.created(f.peer_session("b", "fp-x", "req-1", 7));
        match f.store.create(f.peer_session("b2", "fp-x", "req-1", 7)) {
            PairingSessionCreateResult::Duplicate(existing) => {
                assert_eq!(existing.session_id, "b")
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(f.store.active_sessions().len(), 1);
    }

    #[test]
    fn same_request_id_with_different_intent_bytes_is_not_duplicate() {
        let f = Fixture::new();
        f.created(f.peer_session("b", "fp-x", "req-1", 7));
        assert!(matches!(
            f.store.create(f.peer_session("b2", "fp-x", "req-1", 8)),
            PairingSessionCreateResult::PeerAlreadyActive(_)
        ));
    }

    #[test]
    fn same_fingerprint_different_request_is_rejected() {
        let f = Fixture::new();
        f.created(f.peer_session("b", "fp-x", "req-1", 1));
        assert!(matches!(
            f.store.create(f.peer_session("b2", "fp-x", "req-2", 2)),
            PairingSessionCreateResult::PeerAlreadyActive(_)
        ));
    }

    #[test]
    fn same_app_instance_with_different_signing_key_is_identity_conflict() {
        let f = Fixture::new();
        f.created(PairingSession {
            peer_app_instance_id: "app-1".into(),
            ..f.session("b")
        });
        let other_key = PairingSession {
            peer_app_instance_id: "app-1".into(),
            ..f.session("c")
        };
        assert!(matches!(
            f.store.create(other_key),
            PairingSessionCreateResult::IdentityConflict(_)
        ));
    }

    #[test]
    fn capacity_exceeded() {
        let f = Fixture::with(
            4,
            DEFAULT_MAX_INTENT_TOMBSTONES,
            DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
        );
        for i in 0..4 {
            f.created(f.session(&format!("s{i}")));
        }
        assert!(matches!(
            f.store.create(f.session("s4")),
            PairingSessionCreateResult::CapacityExceeded
        ));
    }

    #[tokio::test]
    async fn terminal_session_frees_capacity_and_fingerprint() {
        let f = Fixture::with(
            1,
            DEFAULT_MAX_INTENT_TOMBSTONES,
            DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
        );
        f.created(f.peer_session("b", "fp-x", "req-1", 1));
        f.store.reject("b").await;
        f.created(f.peer_session("b2", "fp-x", "req-new", 2));
    }

    #[test]
    fn initiator_sessions_bypass_incoming_capacity() {
        let f = Fixture::with(
            1,
            DEFAULT_MAX_INTENT_TOMBSTONES,
            DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
        );
        f.created(f.session("in1"));
        f.created(PairingSession {
            role: PakeRole::Initiator,
            ..f.session("out1")
        });
    }

    // transition graph and evidence

    #[tokio::test]
    async fn transition_requires_expected_state() {
        let f = Fixture::new();
        f.created(f.session("b"));
        let result = f
            .store
            .transition("b", &[PakeNegotiating], |c| with_state(c, PeerConfirmed))
            .await;
        assert!(matches!(
            result,
            PairingSessionTransitionResult::InvalidState(PinAvailable)
        ));
        assert!(matches!(
            f.store
                .transition("missing", &[PinAvailable], Clone::clone)
                .await,
            PairingSessionTransitionResult::NotFound
        ));
    }

    #[tokio::test]
    async fn cannot_jump_to_trusted_from_pin_available() {
        let f = Fixture::new();
        f.created(f.session("b"));
        let result = f
            .store
            .transition("b", &[PinAvailable], |c| with_state(c, Trusted))
            .await;
        assert!(matches!(
            result,
            PairingSessionTransitionResult::IllegalTransition {
                from: PinAvailable,
                to: Trusted
            }
        ));
        assert_eq!(f.state("b"), Some(PinAvailable));
    }

    #[tokio::test]
    async fn confirmed_requires_cryptographic_evidence() {
        let f = Fixture::new();
        f.created(f.session("b"));
        assert!(matches!(
            f.begin_proof("b", 1).await,
            PairingBeginProofResult::Proceed(_)
        ));
        let result = f
            .store
            .transition("b", &[PakeNegotiating], |c| with_state(c, PeerConfirmed))
            .await;
        assert!(matches!(
            result,
            PairingSessionTransitionResult::EvidenceRequired(PeerConfirmed)
        ));
        assert_eq!(f.state("b"), Some(PakeNegotiating));
    }

    #[tokio::test]
    async fn trusted_is_reachable_only_through_the_full_chain() {
        let f = Fixture::new();
        f.created(f.session("b"));
        f.to_committing("b").await;
        assert!(matches!(
            f.store.complete_trust("b", async |_| true).await,
            PairingSessionTransitionResult::Success(_)
        ));
        let trusted = f.store.get("b").unwrap();
        assert_eq!(trusted.state, Trusted);
        assert!(trusted.pin.is_none());
        assert!(trusted.session_keys.is_none());
    }

    #[tokio::test]
    async fn terminal_states_are_absorbing() {
        let f = Fixture::new();
        f.created(f.session("b"));
        f.store.reject("b").await;
        let result = f
            .store
            .transition("b", &[Rejected], |c| with_state(c, PinAvailable))
            .await;
        assert!(matches!(
            result,
            PairingSessionTransitionResult::InvalidState(Rejected)
        ));
        assert_eq!(f.state("b"), Some(Rejected));
    }

    // secret clearing

    #[tokio::test]
    async fn terminal_transition_releases_secrets() {
        let f = Fixture::new();
        let session = f.session("b");
        let pake: Weak<Spake2Session> = Arc::downgrade(session.pake_session.as_ref().unwrap());
        f.created(session);

        match f.store.fail("b").await {
            PairingSessionTransitionResult::Success(failed) => assert!(failed.pin.is_none()),
            other => panic!("{other:?}"),
        }
        // No holder is left: the PAKE session was dropped, and so zeroized.
        assert!(pake.upgrade().is_none());
    }

    #[tokio::test]
    async fn action_keeping_references_cannot_bypass_secret_release() {
        let f = Fixture::new();
        let keys = Arc::new(evidence_keys());
        let session = PairingSession {
            session_keys: Some(keys.clone()),
            ..f.session("b")
        };
        let pake = Arc::downgrade(session.pake_session.as_ref().unwrap());
        let weak_keys = Arc::downgrade(&keys);
        drop(keys);
        f.created(session);

        // The action tries to carry the secrets into the terminal state.
        let result = f
            .store
            .transition("b", &[PinAvailable], |c| with_state(c, Failed))
            .await;
        match result {
            PairingSessionTransitionResult::Success(failed) => {
                assert!(failed.pin.is_none());
                assert!(failed.session_keys.is_none());
                assert!(failed.pake_session.is_none());
            }
            other => panic!("{other:?}"),
        }
        assert!(pake.upgrade().is_none());
        assert!(weak_keys.upgrade().is_none());
    }

    // PIN generation lifecycle

    #[tokio::test]
    async fn begin_proof_freezes_generation_beyond_pin_expiry() {
        let f = Fixture::new();
        f.created(f.session("b"));
        let pin_expires_at = f.now() + 30_000;
        match f.store.begin_proof("b", 1, 15_000).await {
            PairingBeginProofResult::Proceed(session) => {
                assert_eq!(session.state, PakeNegotiating);
                assert_eq!(session.generation_frozen_until, pin_expires_at + 15_000);
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn begin_proof_rejects_wrong_generation_expired_pin_and_exhausted_budget() {
        let f = Fixture::new();
        f.created(f.session("wrong-gen"));
        assert!(matches!(
            f.begin_proof("wrong-gen", 2).await,
            PairingBeginProofResult::WrongGeneration
        ));

        f.created(PairingSession {
            proof_attempts: 1,
            ..f.session("exhausted")
        });
        assert!(matches!(
            f.begin_proof("exhausted", 1).await,
            PairingBeginProofResult::AttemptsExhausted
        ));

        f.created(f.session("expired"));
        f.clock.advance(31_000);
        assert!(matches!(
            f.begin_proof("expired", 1).await,
            PairingBeginProofResult::PinExpired
        ));
    }

    #[tokio::test]
    async fn begin_proof_requires_complete_generation() {
        let f = Fixture::new();
        f.created(PairingSession {
            local_pake_share: None,
            ..f.session("no-share")
        });
        f.created(PairingSession {
            offer_hash: None,
            ..f.session("no-offer")
        });
        f.created(PairingSession {
            pake_session: None,
            ..f.session("no-pake")
        });
        for id in ["no-share", "no-offer", "no-pake"] {
            assert!(
                matches!(
                    f.begin_proof(id, 1).await,
                    PairingBeginProofResult::GenerationNotReady
                ),
                "{id}"
            );
        }
    }

    #[tokio::test]
    async fn complete_proof_revalidates_generation_and_deadline() {
        let f = Fixture::new();
        f.created(f.session("b"));
        assert!(matches!(
            f.store.begin_proof("b", 1, 15_000).await,
            PairingBeginProofResult::Proceed(_)
        ));
        assert!(matches!(
            f.store
                .complete_proof("b", 2, vec![9; 32], evidence_keys(), vec![5; 8])
                .await,
            PairingCompleteProofResult::WrongGeneration
        ));
        f.clock.advance(45_001);
        assert!(matches!(
            f.store
                .complete_proof("b", 1, vec![9; 32], evidence_keys(), vec![5; 8])
                .await,
            PairingCompleteProofResult::DeadlineExceeded
        ));
    }

    #[tokio::test]
    async fn proof_failure_invalidates_generation_immediately() {
        let f = Fixture::new();
        let session = f.session("b");
        let pake = Arc::downgrade(session.pake_session.as_ref().unwrap());
        f.created(session);
        assert!(matches!(
            f.begin_proof("b", 1).await,
            PairingBeginProofResult::Proceed(_)
        ));

        match f.store.record_proof_failure("b").await {
            PairingSessionTransitionResult::Success(failed) => {
                assert_eq!(failed.state, PinAvailable);
                assert_eq!(failed.proof_attempts, 1);
                assert!(failed.pin.is_none());
                assert!(!failed.is_pin_usable(f.now()));
            }
            other => panic!("{other:?}"),
        }
        assert!(pake.upgrade().is_none());
        assert!(matches!(
            f.begin_proof("b", 1).await,
            PairingBeginProofResult::AttemptsExhausted
        ));
    }

    #[tokio::test]
    async fn rotate_generation_publishes_complete_generation_atomically() {
        let f = Fixture::new();
        let session = PairingSession {
            proof_attempts: 1,
            ..f.session("b")
        };
        let old_pake = Arc::downgrade(session.pake_session.as_ref().unwrap());
        f.created(session);

        let generation = f.new_generation("654321");
        let new_pake = generation.pake_session.clone();
        match f.store.rotate_generation("b", 1, generation).await {
            PairingRotateResult::Rotated(rotated) => {
                assert_eq!(rotated.token_generation, 2);
                assert_eq!(rotated.proof_attempts, 0);
                assert_eq!(rotated.pin.as_deref().map(String::as_str), Some("654321"));
                assert_eq!(rotated.pin_expires_at, f.now() + 30_000);
                assert_eq!(rotated.local_pake_share, Some(vec![6; 8]));
                assert_eq!(rotated.offer_hash, Some(vec![7; 32]));
                assert!(Arc::ptr_eq(
                    rotated.pake_session.as_ref().unwrap(),
                    &new_pake
                ));
            }
            other => panic!("{other:?}"),
        }
        assert!(old_pake.upgrade().is_none());
        assert!(matches!(
            f.begin_proof("b", 2).await,
            PairingBeginProofResult::Proceed(_)
        ));
    }

    #[tokio::test]
    async fn rotation_rejects_stale_generation() {
        let f = Fixture::new();
        f.created(f.session("b"));
        assert!(matches!(
            f.store
                .rotate_generation("b", 0, f.new_generation("654321"))
                .await,
            PairingRotateResult::StaleGeneration
        ));
    }

    #[tokio::test]
    async fn rotation_is_refused_while_generation_is_frozen() {
        let f = Fixture::new();
        f.created(f.session("b"));
        assert!(matches!(
            f.store.begin_proof("b", 1, 15_000).await,
            PairingBeginProofResult::Proceed(_)
        ));
        assert!(matches!(
            f.store
                .rotate_generation("b", 1, f.new_generation("654321"))
                .await,
            PairingRotateResult::Frozen
        ));
        // The freeze ends at pin_expires_at + grace, 45 s after creation.
        f.clock.advance(45_001);
        assert!(matches!(
            f.store
                .rotate_generation("b", 1, f.new_generation("654321"))
                .await,
            PairingRotateResult::Rotated(_)
        ));
    }

    #[tokio::test]
    async fn rotating_one_session_does_not_change_another() {
        let f = Fixture::new();
        f.created(f.session("b"));
        f.created(f.session("c"));
        f.store
            .rotate_generation("b", 1, f.new_generation("999999"))
            .await;
        let c = f.store.get("c").unwrap();
        assert_eq!(c.token_generation, 1);
        assert_eq!(c.pin.as_deref().map(String::as_str), Some("123456"));
    }

    // lifecycle and concurrency

    #[tokio::test]
    async fn completing_one_session_does_not_affect_another() {
        let f = Fixture::new();
        f.created(f.session("b"));
        f.created(f.session("c"));
        f.store.reject("b").await;
        let c = f.store.get("c").unwrap();
        assert_eq!(c.state, PinAvailable);
        assert!(c.pin.is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_transitions_produce_one_terminal_state() {
        for _ in 0..50 {
            let f = Arc::new(Fixture::new());
            f.created(f.session("b"));
            let (a, b) = (f.clone(), f.clone());
            let (reject, cancel) = tokio::join!(
                tokio::spawn(async move { a.store.reject("b").await }),
                tokio::spawn(async move { b.store.cancel("b").await }),
            );
            let results = [reject.unwrap(), cancel.unwrap()];
            let successes = results
                .iter()
                .filter(|r| matches!(r, PairingSessionTransitionResult::Success(_)))
                .count();
            let invalid = results
                .iter()
                .filter(|r| matches!(r, PairingSessionTransitionResult::InvalidState(_)))
                .count();
            assert_eq!((successes, invalid), (1, 1));
            assert!(f.state("b").unwrap().is_terminal());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn trust_side_effects_and_terminal_transition_are_serialized_against_reject() {
        let f = Arc::new(Fixture::new());
        f.created(f.session("b"));
        f.to_committing("b").await;

        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let side_effects = Arc::new(AtomicUsize::new(0));
        let trust = {
            let (f, side_effects) = (f.clone(), side_effects.clone());
            tokio::spawn(async move {
                f.store
                    .complete_trust("b", async |_| {
                        started_tx.send(()).unwrap();
                        release_rx.await.unwrap();
                        side_effects.fetch_add(1, Ordering::SeqCst);
                        true
                    })
                    .await
            })
        };
        started_rx.await.unwrap();
        let reject = {
            let f = f.clone();
            tokio::spawn(async move { f.store.reject("b").await })
        };
        tokio::task::yield_now().await;
        release_tx.send(()).unwrap();

        assert!(matches!(
            trust.await.unwrap(),
            PairingSessionTransitionResult::Success(_)
        ));
        assert!(matches!(
            reject.await.unwrap(),
            PairingSessionTransitionResult::InvalidState(Trusted)
        ));
        assert_eq!(side_effects.load(Ordering::SeqCst), 1);
        assert_eq!(f.state("b"), Some(Trusted));
    }

    #[tokio::test]
    async fn refused_trust_side_effect_leaves_state_unchanged() {
        let f = Fixture::new();
        f.created(f.session("b"));
        f.to_committing("b").await;
        assert!(matches!(
            f.store.complete_trust("b", async |_| false).await,
            PairingSessionTransitionResult::ActionFailed
        ));
        assert_eq!(f.state("b"), Some(Committing));
    }

    #[tokio::test]
    async fn expire_due_sessions() {
        let f = Fixture::new();
        f.created(PairingSession {
            expires_at: f.now() + 1_000,
            ..f.session("soon")
        });
        f.created(PairingSession {
            expires_at: f.now() + 100_000,
            ..f.session("later")
        });
        f.clock.advance(5_000);
        let expired: Vec<String> = f
            .store
            .expire_due_sessions()
            .await
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert_eq!(expired, ["soon"]);
        assert_eq!(f.state("soon"), Some(Expired));
        assert_eq!(f.state("later"), Some(PinAvailable));
    }

    #[tokio::test]
    async fn remove_terminal_refuses_active_sessions() {
        let f = Fixture::new();
        f.created(f.session("b"));
        assert!(!f.store.remove_terminal("b"));
        f.store.reject("b").await;
        assert!(f.store.remove_terminal("b"));
        assert!(f.store.get("b").is_none());
    }

    #[tokio::test]
    async fn prune_terminal_keeps_recent_and_active() {
        let f = Fixture::new();
        f.created(f.session("old"));
        f.created(f.session("active"));
        f.store.reject("old").await;
        f.clock.advance(60_000);
        f.store.prune_terminal(30_000);
        assert!(f.store.get("old").is_none());
        assert_eq!(f.state("active"), Some(PinAvailable));
    }

    #[test]
    fn pin_usability_window_and_grace_freeze() {
        let f = Fixture::new();
        let base = f.session("b");
        assert!(base.is_pin_usable(f.now()));
        assert!(!base.is_pin_usable(base.pin_expires_at));
        let frozen = PairingSession {
            generation_frozen_until: base.pin_expires_at + 15_000,
            ..base.clone()
        };
        assert!(frozen.is_pin_usable(base.pin_expires_at + 1_000));
        assert!(!frozen.is_pin_usable(base.pin_expires_at + 15_000));
    }

    // consumed-intent replay protection

    #[tokio::test]
    async fn replay_of_terminated_intent_is_consumed() {
        let f = Fixture::new();
        f.created(f.peer_session("b", "fp-x", "req-1", 7));
        f.store.reject("b").await;
        assert!(matches!(
            f.store.create(f.peer_session("b2", "fp-x", "req-1", 7)),
            PairingSessionCreateResult::IntentConsumed
        ));
    }

    #[tokio::test]
    async fn dismissing_terminal_card_keeps_replay_record() {
        let f = Fixture::new();
        f.created(f.peer_session("b", "fp-x", "req-1", 7));
        f.store.reject("b").await;
        assert!(f.store.remove_terminal("b"));
        assert!(matches!(
            f.store.create(f.peer_session("b2", "fp-x", "req-1", 7)),
            PairingSessionCreateResult::IntentConsumed
        ));
    }

    #[tokio::test]
    async fn trusted_intent_cannot_be_replayed() {
        let f = Fixture::new();
        f.created(f.peer_session("b", "fp-x", "req-1", 7));
        f.to_committing("b").await;
        f.store.complete_trust("b", async |_| true).await;
        assert!(matches!(
            f.store.create(f.peer_session("b2", "fp-x", "req-1", 7)),
            PairingSessionCreateResult::IntentConsumed
        ));
    }

    #[tokio::test]
    async fn fresh_intent_from_same_peer_is_allowed_after_terminal_state() {
        let f = Fixture::new();
        f.created(f.peer_session("b", "fp-x", "req-1", 7));
        f.store.reject("b").await;
        f.created(f.peer_session("b2", "fp-x", "req-2", 8));
    }

    #[tokio::test]
    async fn tombstone_expires_after_ttl() {
        let f = Fixture::with(
            DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
            DEFAULT_MAX_INTENT_TOMBSTONES,
            1_000,
        );
        f.created(f.peer_session("b", "fp-x", "req-1", 7));
        f.store.reject("b").await;
        f.clock.advance(1_001);
        f.created(f.peer_session("b2", "fp-x", "req-1", 7));
    }

    #[tokio::test]
    async fn tombstone_index_is_bounded() {
        let f = Fixture::with(
            DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
            2,
            DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
        );
        for i in 0..3u8 {
            let id = format!("s{i}");
            f.created(f.peer_session(&id, &format!("fp-{id}"), &format!("req-{id}"), i));
            f.clock.advance(1);
            f.store.reject(&id).await;
            f.clock.advance(1);
        }
        // The oldest record was evicted; the newest still blocks a replay.
        f.created(f.peer_session("r0", "fp-s0", "req-s0", 0));
        assert!(matches!(
            f.store.create(f.peer_session("r2", "fp-s2", "req-s2", 2)),
            PairingSessionCreateResult::IntentConsumed
        ));
    }

    #[test]
    fn ui_snapshot_exposes_sanitized_state_only() {
        let f = Fixture::new();
        let fingerprint = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        f.created(PairingSession {
            peer_key_fingerprint: fingerprint.into(),
            ..f.session("b")
        });
        let ui = f.store.subscribe_ui_sessions().borrow().clone();
        assert_eq!(ui.len(), 1);
        assert_eq!(ui[0].session_id, "b");
        assert_eq!(ui[0].pin.as_deref(), Some("123456"));
        assert_eq!(ui[0].peer_key_fingerprint_display, "aabbccdd");
        assert_eq!(ui[0].state, PinAvailable);
    }
}
