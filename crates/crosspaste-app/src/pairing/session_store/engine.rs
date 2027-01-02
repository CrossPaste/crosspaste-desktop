//! Sans-I/O pairing session state-transition, capacity, deduplication, and tombstone engine.
//!
//! Pure synchronous functions parameterized by explicit timestamps (`now_epoch_millis`), with no
//! async runtime, locks, channels, or I/O dependencies. [`super::PairingSessionStore`] wraps this
//! engine with per-session serialization and UI snapshot publication.

use std::collections::HashMap;
use std::sync::Arc;

use crosspaste_crypto::pairing::{PairingSessionKeys, PakeRole};

use super::{
    NewGeneration, PairingBeginProofResult, PairingCompleteProofResult, PairingRotateResult,
    PairingSessionCreateResult, PairingSessionTransitionResult, hex,
};
use crate::pairing::MAX_PROOF_ATTEMPTS_PER_GENERATION;
use crate::pairing::session::PairingSession;
use crate::pairing::session_state::PairingSessionState::{self, *};

/// Non-terminal states eligible for abort/expiry transitions.
pub(super) const NON_TERMINAL_STATES: [PairingSessionState; 5] = [
    IntentReceived,
    PinAvailable,
    PakeNegotiating,
    PeerConfirmed,
    Committing,
];

/// States whose entry requires both transcript hash and derived session keys.
pub(super) const EVIDENCE_STATES: [PairingSessionState; 3] = [PeerConfirmed, Committing, Trusted];

/// Pure decision for inserting a new [`PairingSession`] into the store.
pub(super) enum CreatePolicyDecision {
    Allow,
    Reject(PairingSessionCreateResult),
}

/// Evaluates capacity, tombstone replay, deduplication, and identity-conflict rules for a
/// candidate session. Evicts expired tombstones at `now_epoch_millis` before checking replay.
pub(super) fn evaluate_create_policy<'a>(
    existing_sessions: impl Iterator<Item = &'a PairingSession>,
    has_session_id: bool,
    consumed_intents: &mut HashMap<String, i64>,
    session: &PairingSession,
    max_active_incoming: usize,
    intent_tombstone_ttl_millis: i64,
    now_epoch_millis: i64,
) -> CreatePolicyDecision {
    if has_session_id {
        return CreatePolicyDecision::Reject(PairingSessionCreateResult::SessionIdCollision);
    }
    if session.role != PakeRole::Acceptor {
        return CreatePolicyDecision::Allow;
    }

    evict_due_tombstones(
        consumed_intents,
        now_epoch_millis,
        intent_tombstone_ttl_millis,
    );
    if let Some(hash) = &session.intent_hash
        && consumed_intents.contains_key(&hex(hash))
    {
        return CreatePolicyDecision::Reject(PairingSessionCreateResult::IntentConsumed);
    }

    let active_incoming: Vec<&PairingSession> = existing_sessions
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
        return CreatePolicyDecision::Reject(if same_intent {
            PairingSessionCreateResult::Duplicate(existing)
        } else {
            PairingSessionCreateResult::PeerAlreadyActive(existing)
        });
    }

    if let Some(existing) = active_incoming
        .iter()
        .find(|s| s.peer_app_instance_id == session.peer_app_instance_id)
    {
        return CreatePolicyDecision::Reject(PairingSessionCreateResult::IdentityConflict(
            (*existing).clone(),
        ));
    }

    if active_incoming.len() >= max_active_incoming {
        return CreatePolicyDecision::Reject(PairingSessionCreateResult::CapacityExceeded);
    }

    CreatePolicyDecision::Allow
}

/// Tiny refusal enum for transition preconditions and graph/evidence validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TransitionRefusal {
    InvalidState(PairingSessionState),
    IllegalTransition {
        from: PairingSessionState,
        to: PairingSessionState,
    },
    EvidenceRequired(PairingSessionState),
}

impl From<TransitionRefusal> for PairingSessionTransitionResult {
    fn from(refusal: TransitionRefusal) -> Self {
        match refusal {
            TransitionRefusal::InvalidState(state) => Self::InvalidState(state),
            TransitionRefusal::IllegalTransition { from, to } => {
                Self::IllegalTransition { from, to }
            }
            TransitionRefusal::EvidenceRequired(state) => Self::EvidenceRequired(state),
        }
    }
}

/// Checks whether a session is eligible to enter a guarded transition before side effects run.
pub(super) fn check_transition_precondition(
    current: &PairingSession,
    expected: &[PairingSessionState],
) -> Result<(), TransitionRefusal> {
    if current.state.is_terminal() || !expected.contains(&current.state) {
        return Err(TransitionRefusal::InvalidState(current.state));
    }
    Ok(())
}

/// Validates the target state graph and evidence invariants of a transition, clearing secret
/// material whenever the session enters a terminal state.
pub(super) fn finalize_transition(
    current: &PairingSession,
    updated: PairingSession,
) -> Result<PairingSession, TransitionRefusal> {
    if !current.state.can_transition_to(updated.state) {
        return Err(TransitionRefusal::IllegalTransition {
            from: current.state,
            to: updated.state,
        });
    }
    if EVIDENCE_STATES.contains(&updated.state)
        && (updated.transcript_hash.is_none() || updated.session_keys.is_none())
    {
        return Err(TransitionRefusal::EvidenceRequired(updated.state));
    }
    Ok(if updated.state.is_terminal() {
        updated.clear_secrets()
    } else {
        updated
    })
}

/// Pure gate for `begin_proof`: verifies state, generation, attempt budget, material readiness,
/// and PIN expiry at `now_epoch_millis`, returning the frozen `PakeNegotiating` state.
pub(super) fn evaluate_begin_proof(
    current: PairingSession,
    generation: i64,
    grace_millis: i64,
    now_epoch_millis: i64,
) -> PairingBeginProofResult {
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
    if !current.is_pin_usable(now_epoch_millis) {
        return PairingBeginProofResult::PinExpired;
    }
    let updated = PairingSession {
        state: PakeNegotiating,
        generation_frozen_until: current.pin_expires_at.saturating_add(grace_millis),
        generation_frozen_until_mono: current.pin_expires_at_mono.saturating_add(grace_millis),
        ..current
    };
    PairingBeginProofResult::Proceed(updated)
}

/// Pure gate for `complete_proof`: verifies state, generation, and frozen deadline at
/// `now_mono_millis`, attaching verified transcript evidence and moving to `PeerConfirmed`.
pub(super) fn evaluate_complete_proof(
    current: PairingSession,
    generation: i64,
    transcript_hash: Vec<u8>,
    session_keys: PairingSessionKeys,
    peer_pake_share: Vec<u8>,
    now_mono_millis: i64,
) -> PairingCompleteProofResult {
    if current.state != PakeNegotiating {
        return PairingCompleteProofResult::InvalidState(current.state);
    }
    if current.token_generation != generation {
        return PairingCompleteProofResult::WrongGeneration;
    }
    if now_mono_millis >= current.generation_frozen_until_mono {
        return PairingCompleteProofResult::DeadlineExceeded;
    }
    let updated = PairingSession {
        state: PeerConfirmed,
        transcript_hash: Some(transcript_hash),
        session_keys: Some(Arc::new(session_keys)),
        peer_pake_share: Some(peer_pake_share),
        ..current
    };
    PairingCompleteProofResult::Confirmed(updated)
}

/// Produces the post-failure `PinAvailable` session with attempt counted, current generation
/// immediately invalidated at `(now_wall_millis, now_mono_millis)`, and secrets/shares dropped.
pub(super) fn apply_proof_failure(
    current: &PairingSession,
    now_wall_millis: i64,
    now_mono_millis: i64,
) -> PairingSession {
    PairingSession {
        state: PinAvailable,
        proof_attempts: current.proof_attempts + 1,
        pin_expires_at: now_wall_millis,
        pin_expires_at_mono: now_mono_millis,
        generation_frozen_until: 0,
        generation_frozen_until_mono: 0,
        local_pake_share: None,
        peer_pake_share: None,
        offer_hash: None,
        transcript_hash: None,
        ..current.clone().clear_secrets()
    }
}

/// Pure gate for `rotate_generation`: refuses rotation while frozen or stale, otherwise publishes
/// the complete next PIN generation atomically.
pub(super) fn evaluate_rotate_generation(
    current: PairingSession,
    expected_generation: i64,
    generation: NewGeneration,
    now_mono_millis: i64,
) -> PairingRotateResult {
    if current.state != PinAvailable && current.state != PakeNegotiating {
        return PairingRotateResult::InvalidState(current.state);
    }
    if now_mono_millis < current.generation_frozen_until_mono {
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
        pin_expires_at_mono: generation.pin_expires_at_mono,
        generation_frozen_until: 0,
        generation_frozen_until_mono: 0,
        proof_attempts: 0,
        pake_session: Some(generation.pake_session),
        session_keys: None,
        local_pake_share: Some(generation.local_pake_share),
        peer_pake_share: None,
        offer_hash: Some(generation.offer_hash),
        transcript_hash: None,
        ..current
    };
    PairingRotateResult::Rotated(updated)
}

/// Returns whether a session should be kept during terminal pruning at `now_mono_millis`.
pub(super) fn should_retain_on_prune(
    session: &PairingSession,
    now_mono_millis: i64,
    retention_millis: i64,
) -> bool {
    session.is_active() || now_mono_millis - session.created_at_mono < retention_millis
}

/// Returns whether an active session has reached or passed its monotonic session TTL deadline.
pub(super) fn is_due_for_expiry(session: &PairingSession, now_mono_millis: i64) -> bool {
    session.is_active() && now_mono_millis >= session.expires_at_mono
}

/// Extracts the consumed-intent tombstone key when an acceptor session enters a terminal state.
pub(super) fn tombstone_key_for_commit(updated: &PairingSession) -> Option<String> {
    (updated.state.is_terminal() && updated.role == PakeRole::Acceptor)
        .then(|| updated.intent_hash.as_deref().map(hex))
        .flatten()
}

/// Records an intent tombstone with TTL eviction and bounded-capacity oldest-entry eviction.
pub(super) fn record_tombstone(
    consumed_intents: &mut HashMap<String, i64>,
    intent_hash_hex: String,
    now_epoch_millis: i64,
    max_intent_tombstones: usize,
    intent_tombstone_ttl_millis: i64,
) {
    evict_due_tombstones(
        consumed_intents,
        now_epoch_millis,
        intent_tombstone_ttl_millis,
    );
    if consumed_intents.len() >= max_intent_tombstones
        && !consumed_intents.contains_key(&intent_hash_hex)
        && let Some(oldest) = consumed_intents
            .iter()
            .min_by_key(|(_, recorded_at)| **recorded_at)
            .map(|(key, _)| key.clone())
    {
        consumed_intents.remove(&oldest);
    }
    consumed_intents
        .entry(intent_hash_hex)
        .or_insert(now_epoch_millis);
}

/// Evicts intent tombstones older than `intent_tombstone_ttl_millis` at `now_epoch_millis`.
pub(super) fn evict_due_tombstones(
    consumed_intents: &mut HashMap<String, i64>,
    now_epoch_millis: i64,
    intent_tombstone_ttl_millis: i64,
) {
    let cutoff = now_epoch_millis - intent_tombstone_ttl_millis;
    consumed_intents.retain(|_, recorded_at| *recorded_at > cutoff);
}

#[cfg(test)]
mod tests {
    use crosspaste_crypto::pairing::key_schedule::derive_session_keys;
    use crosspaste_crypto::pairing::{
        CIPHERSUITE_SPAKE2_P256, NONCE_SIZE, PakeContext, Spake2PakeProvider,
    };
    use zeroize::Zeroizing;

    use super::*;

    fn pake_session() -> Arc<crosspaste_crypto::pairing::Spake2Session> {
        let context = PakeContext::new(
            &[7u8; 16],
            "initiator".into(),
            "acceptor".into(),
            vec![1, 2, 3],
        )
        .unwrap();
        Arc::new(
            Spake2PakeProvider::new()
                .create_session(PakeRole::Acceptor, "123456", &context)
                .unwrap(),
        )
    }

    fn sample_session(id: &str, now: i64) -> PairingSession {
        let mut intent_hash = id.as_bytes().to_vec();
        intent_hash.resize(32, 0xAA);
        PairingSession {
            session_id: id.into(),
            session_id_bytes: id.as_bytes().to_vec(),
            role: PakeRole::Acceptor,
            mode: crate::pairing::session::PairingMode::ManualPin,
            qr_token_id: None,
            qr_generation: None,
            request_id: format!("req-{id}"),
            peer_app_instance_id: format!("peer-{id}"),
            peer_display_name: format!("Device {id}"),
            peer_sign_public_key: vec![1; 8],
            peer_crypt_public_key: vec![2; 8],
            peer_key_fingerprint: format!("fp-{id}"),
            local_nonce: vec![0; NONCE_SIZE],
            peer_nonce: vec![0; NONCE_SIZE],
            selected_ciphersuite: CIPHERSUITE_SPAKE2_P256.into(),
            negotiated_capabilities: Vec::new(),
            peer_tls_spki_sha256: None,
            intent_hash: Some(intent_hash),
            offer_hash: Some(vec![3; 32]),
            local_pake_share: Some(vec![4; 8]),
            peer_pake_share: None,
            token_generation: 1,
            pin: Some(Zeroizing::new("123456".into())),
            pin_expires_at: now + 30_000,
            pin_expires_at_mono: now + 30_000,
            generation_frozen_until: 0,
            generation_frozen_until_mono: 0,
            proof_attempts: 0,
            pake_session: Some(pake_session()),
            session_keys: None,
            transcript_hash: None,
            state: PinAvailable,
            created_at: now,
            created_at_mono: now,
            expires_at: now + 600_000,
            expires_at_mono: now + 600_000,
        }
    }

    #[test]
    fn create_policy_enforces_collision_tombstone_dedup_conflict_and_capacity() {
        let now = 100_000;
        let existing = sample_session("s1", now);
        let mut tombstones = HashMap::new();

        // Session ID collision takes precedence even for initiators.
        assert!(matches!(
            evaluate_create_policy(
                std::iter::once(&existing),
                true,
                &mut tombstones,
                &existing,
                5,
                60_000,
                now,
            ),
            CreatePolicyDecision::Reject(PairingSessionCreateResult::SessionIdCollision)
        ));

        // Exact intent retry from same fingerprint -> Duplicate.
        let mut retry = existing.clone();
        retry.session_id = "s1-retry".into();
        assert!(matches!(
            evaluate_create_policy(
                std::iter::once(&existing),
                false,
                &mut tombstones,
                &retry,
                5,
                60_000,
                now,
            ),
            CreatePolicyDecision::Reject(PairingSessionCreateResult::Duplicate(_))
        ));

        // Same fingerprint with different request -> PeerAlreadyActive.
        let mut restart = retry.clone();
        restart.request_id = "req-new".into();
        assert!(matches!(
            evaluate_create_policy(
                std::iter::once(&existing),
                false,
                &mut tombstones,
                &restart,
                5,
                60_000,
                now,
            ),
            CreatePolicyDecision::Reject(PairingSessionCreateResult::PeerAlreadyActive(_))
        ));

        // Same peer_app_instance_id with a different key fingerprint -> IdentityConflict.
        let mut conflict = sample_session("s2", now);
        conflict.peer_app_instance_id = existing.peer_app_instance_id.clone();
        assert!(matches!(
            evaluate_create_policy(
                std::iter::once(&existing),
                false,
                &mut tombstones,
                &conflict,
                5,
                60_000,
                now,
            ),
            CreatePolicyDecision::Reject(PairingSessionCreateResult::IdentityConflict(_))
        ));

        // Capacity cap enforced for distinct peers.
        let distinct = sample_session("s3", now);
        assert!(matches!(
            evaluate_create_policy(
                std::iter::once(&existing),
                false,
                &mut tombstones,
                &distinct,
                1,
                60_000,
                now,
            ),
            CreatePolicyDecision::Reject(PairingSessionCreateResult::CapacityExceeded)
        ));

        // Tombstone rejects replay before TTL and expires after TTL.
        let hash_hex = hex(distinct.intent_hash.as_deref().unwrap());
        record_tombstone(&mut tombstones, hash_hex.clone(), now, 2, 10_000);
        assert!(matches!(
            evaluate_create_policy(
                std::iter::empty(),
                false,
                &mut tombstones,
                &distinct,
                5,
                10_000,
                now + 9_999,
            ),
            CreatePolicyDecision::Reject(PairingSessionCreateResult::IntentConsumed)
        ));
        assert!(matches!(
            evaluate_create_policy(
                std::iter::empty(),
                false,
                &mut tombstones,
                &distinct,
                5,
                10_000,
                now + 10_000,
            ),
            CreatePolicyDecision::Allow
        ));
    }

    #[test]
    fn proof_and_rotation_transitions_enforce_deadlines_and_evidence_purely() {
        let now = 50_000;
        let session = sample_session("s1", now);

        // Wrong generation and expired PIN are refused cleanly.
        assert!(matches!(
            evaluate_begin_proof(session.clone(), 2, 15_000, now),
            PairingBeginProofResult::WrongGeneration
        ));
        assert!(matches!(
            evaluate_begin_proof(session.clone(), 1, 15_000, now + 30_000),
            PairingBeginProofResult::PinExpired
        ));

        // Valid begin_proof freezes generation through pin_expires_at + grace.
        let PairingBeginProofResult::Proceed(negotiating) =
            evaluate_begin_proof(session, 1, 15_000, now + 10_000)
        else {
            panic!("expected Proceed");
        };
        assert_eq!(negotiating.state, PakeNegotiating);
        assert_eq!(negotiating.generation_frozen_until, now + 45_000);

        // Rotation is blocked while frozen, and succeeds once unfrozen.
        let next_gen = || NewGeneration {
            pin: Zeroizing::new("654321".into()),
            pin_expires_at: now + 90_000,
            pin_expires_at_mono: now + 90_000,
            pake_session: pake_session(),
            local_pake_share: vec![9; 8],
            offer_hash: vec![8; 32],
        };
        assert!(matches!(
            evaluate_rotate_generation(negotiating.clone(), 1, next_gen(), now + 44_999),
            PairingRotateResult::Frozen
        ));
        assert!(matches!(
            evaluate_rotate_generation(negotiating.clone(), 99, next_gen(), now + 45_000),
            PairingRotateResult::StaleGeneration
        ));
        let PairingRotateResult::Rotated(rotated) =
            evaluate_rotate_generation(negotiating.clone(), 1, next_gen(), now + 45_000)
        else {
            panic!("expected Rotated");
        };
        assert_eq!(rotated.token_generation, 2);
        assert_eq!(rotated.state, PinAvailable);
        assert_eq!(rotated.proof_attempts, 0);

        // complete_proof enforces deadline and attaches evidence.
        assert!(matches!(
            evaluate_complete_proof(
                negotiating.clone(),
                1,
                vec![0x11; 32],
                derive_session_keys(&[0x11; 32], &[0x22; 32]),
                vec![5; 8],
                now + 45_000,
            ),
            PairingCompleteProofResult::DeadlineExceeded
        ));
        let PairingCompleteProofResult::Confirmed(confirmed) = evaluate_complete_proof(
            negotiating.clone(),
            1,
            vec![0x11; 32],
            derive_session_keys(&[0x11; 32], &[0x22; 32]),
            vec![5; 8],
            now + 44_999,
        ) else {
            panic!("expected Confirmed");
        };
        assert_eq!(confirmed.state, PeerConfirmed);

        // finalize_transition rejects missing evidence and clears secrets on terminal states.
        let missing_evidence = PairingSession {
            state: PeerConfirmed,
            transcript_hash: None,
            session_keys: None,
            ..negotiating.clone()
        };
        assert!(matches!(
            finalize_transition(&negotiating, missing_evidence),
            Err(TransitionRefusal::EvidenceRequired(PeerConfirmed))
        ));
        let cancelled = finalize_transition(
            &confirmed,
            PairingSession {
                state: Cancelled,
                ..confirmed.clone()
            },
        )
        .unwrap();
        assert!(cancelled.pin.is_none());
        assert!(cancelled.session_keys.is_none());
        assert!(cancelled.pake_session.is_none());

        // Proof failure immediately expires PIN and clears secrets.
        let failed = apply_proof_failure(&negotiating, now + 12_000, now + 12_000);
        assert_eq!(failed.state, PinAvailable);
        assert_eq!(failed.proof_attempts, 1);
        assert_eq!(failed.pin_expires_at, now + 12_000);
        assert!(failed.pin.is_none());
        assert!(failed.local_pake_share.is_none());
    }
}
