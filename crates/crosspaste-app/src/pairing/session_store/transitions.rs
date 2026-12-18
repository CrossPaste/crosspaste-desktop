use std::sync::Arc;

use crosspaste_crypto::pairing::PairingSessionKeys;

use super::{
    NewGeneration, PairingBeginProofResult, PairingCompleteProofResult, PairingRotateResult,
    PairingSessionStore, PairingSessionTransitionResult,
};
use crate::pairing::MAX_PROOF_ATTEMPTS_PER_GENERATION;
use crate::pairing::session::PairingSession;
use crate::pairing::session_state::PairingSessionState::{self, *};

const NON_TERMINAL_STATES: [PairingSessionState; 5] = [
    IntentReceived,
    PinAvailable,
    PakeNegotiating,
    PeerConfirmed,
    Committing,
];

/// States whose entry requires the transcript hash and session keys on the session.
const EVIDENCE_STATES: [PairingSessionState; 3] = [PeerConfirmed, Committing, Trusted];

impl PairingSessionStore {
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
}
