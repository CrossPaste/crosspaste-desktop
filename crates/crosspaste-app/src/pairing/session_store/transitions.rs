use crosspaste_crypto::pairing::PairingSessionKeys;

use super::engine::{
    self, NON_TERMINAL_STATES, apply_proof_failure, check_transition_precondition,
    evaluate_begin_proof, evaluate_complete_proof, evaluate_rotate_generation, finalize_transition,
};
use super::{
    NewGeneration, PairingBeginProofResult, PairingCompleteProofResult, PairingRotateResult,
    PairingSessionStore, PairingSessionTransitionResult,
};
use crate::pairing::session::PairingSession;
use crate::pairing::session_state::PairingSessionState::{self, *};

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
        if let Err(refusal) = check_transition_precondition(&current, expected) {
            return refusal.into();
        }
        if !guard(&current).await {
            return PairingSessionTransitionResult::ActionFailed;
        }
        let updated = action(&current);
        let result = match finalize_transition(&current, updated) {
            Ok(result) => result,
            Err(refusal) => return refusal.into(),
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
        let now = (self.monotonic_clock)();
        match evaluate_begin_proof(current, generation, grace_millis, now) {
            PairingBeginProofResult::Proceed(updated) => {
                if self.commit(session_id, &gate, updated.clone()) {
                    PairingBeginProofResult::Proceed(updated)
                } else {
                    PairingBeginProofResult::NotFound
                }
            }
            other => other,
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
        let now = (self.monotonic_clock)();
        match evaluate_complete_proof(
            current,
            generation,
            transcript_hash,
            session_keys,
            peer_pake_share,
            now,
        ) {
            PairingCompleteProofResult::Confirmed(updated) => {
                if self.commit(session_id, &gate, updated.clone()) {
                    PairingCompleteProofResult::Confirmed(updated)
                } else {
                    PairingCompleteProofResult::NotFound
                }
            }
            other => other,
        }
    }

    /// `PeerConfirmed` → `Committing`; the evidence check is the transition's.
    pub async fn begin_commit(&self, session_id: &str) -> PairingSessionTransitionResult {
        self.begin_commit_if(session_id, async |_| true).await
    }

    /// `PeerConfirmed` → `Committing` guarded under the per-session gate lock so QR slot
    /// permission and single-use commit ownership can be verified atomically before entering
    /// `Committing`.
    pub async fn begin_commit_if(
        &self,
        session_id: &str,
        before_transition: impl AsyncFnOnce(&PairingSession) -> bool,
    ) -> PairingSessionTransitionResult {
        self.guarded_transition(session_id, &[PeerConfirmed], before_transition, |current| {
            PairingSession {
                state: Committing,
                ..current.clone()
            }
        })
        .await
    }

    /// Cancels `session_id` only while it is still in a pre-commit state (`IntentReceived`,
    /// `PinAvailable`, `PakeNegotiating`, or `PeerConfirmed`), never aborting a session that has
    /// already entered `Committing` or reached a terminal state.
    pub async fn cancel_pre_commit(&self, session_id: &str) -> PairingSessionTransitionResult {
        self.cancel_pre_commit_if(session_id, async |_| true).await
    }

    /// Guarded variant of [`Self::cancel_pre_commit`] that runs `before_transition` under the
    /// per-session gate lock so callers can atomically re-verify preconditions (such as QR slot
    /// permission) without cancelling a session that already entered `Committing`.
    pub async fn cancel_pre_commit_if(
        &self,
        session_id: &str,
        before_transition: impl AsyncFnOnce(&PairingSession) -> bool,
    ) -> PairingSessionTransitionResult {
        self.guarded_transition(
            session_id,
            &super::PRE_COMMIT_STATES,
            before_transition,
            |current| PairingSession {
                state: Cancelled,
                ..current.clone()
            },
        )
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
        let now_wall = (self.now_epoch_millis)();
        let now_mono = (self.monotonic_clock)();
        self.transition(session_id, &[PakeNegotiating], |current| {
            apply_proof_failure(current, now_wall, now_mono)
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
        let now = (self.monotonic_clock)();
        match evaluate_rotate_generation(current, expected_generation, generation, now) {
            PairingRotateResult::Rotated(updated) => {
                if self.commit(session_id, &gate, updated.clone()) {
                    PairingRotateResult::Rotated(updated)
                } else {
                    PairingRotateResult::NotFound
                }
            }
            other => other,
        }
    }

    /// Moves every overdue active session to `Expired` and returns them.
    pub async fn expire_due_sessions(&self) -> Vec<PairingSession> {
        let now = (self.monotonic_clock)();
        let due: Vec<String> = self
            .lock()
            .sessions
            .values()
            .map(|slot| &slot.session)
            .filter(|s| engine::is_due_for_expiry(s, now))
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
