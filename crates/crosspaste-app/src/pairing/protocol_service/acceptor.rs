use std::sync::Arc;

use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3, PairingV3ErrorCode,
};
use crosspaste_crypto::SpkiSha256;
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::pairing::key_schedule::{
    acceptor_confirmation, commit_mac, constant_time_equals, derive_session_keys,
    identity_signature_payload, initiator_confirmation, receipt_mac,
};
use crosspaste_crypto::pairing::transcript_codec::{
    encode_intent_signature_payload, intent_hash, transcript_hash,
};
use crosspaste_crypto::pairing::{
    NONCE_SIZE, PROTOCOL_VERSION, PakeRole, SESSION_ID_SIZE, key_fingerprint,
};
use crosspaste_crypto::random_bytes;
use crosspaste_crypto::signature::{sign_data, verify_data};
use crosspaste_crypto::tls_bootstrap::pairing_v3_tls_capability;

use super::validation::{state_refusal_code, validate_commit_shape, validate_proof_shape};
use super::{NEGOTIATED_CAPABILITIES, PairingProtocolV3Service, hex, short_id};
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::pairing::acceptance_window::ProofAttempt;
use crate::pairing::rate_limiter::PairingAttemptSource;
use crate::pairing::receipt_cache::{Lookup, Record};
use crate::pairing::session::PairingSession;
use crate::pairing::session_state::PairingSessionState::*;
use crate::pairing::session_store::{
    PairingBeginProofResult, PairingCompleteProofResult, PairingSessionCreateResult,
    PairingSessionTransitionResult,
};

use PairingV3ErrorCode::*;

const MAX_SESSION_ID_COLLISION_RETRIES: u32 = 3;

impl PairingProtocolV3Service {
    // Acceptor role

    pub async fn handle_intent(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        self.handle_intent_with_tls(intent, caller_app_instance_id, remote_address, None, false)
            .await
    }

    pub async fn handle_intent_with_tls(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
        observed_client_spki: Option<SpkiSha256>,
        is_tls: bool,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        if !(self.is_pairing_v3_enabled)() || intent.protocol_version != PROTOCOL_VERSION {
            return Err(PairingVersionUnsupported);
        }
        if !self.acceptance_window.is_open() {
            return Err(PairingDisabled);
        }
        self.validate_intent_shape(intent, caller_app_instance_id)?;
        if !intent
            .supported_ciphersuites
            .iter()
            .any(|suite| suite == self.pake_provider.ciphersuite())
        {
            return Err(PairingCiphersuiteUnsupported);
        }
        let bound_client_spki = self.resolve_acceptor_tls_binding(
            intent,
            caller_app_instance_id,
            observed_client_spki,
            is_tls,
        )?;
        let initiator_sign_key = decode_public_key(&intent.initiator_sign_public_key)
            .map_err(|_| PairingIdentityInvalid)?;
        decode_public_key(&intent.initiator_crypt_public_key)
            .map_err(|_| PairingIdentityInvalid)?;
        if !verify_data(
            &initiator_sign_key,
            &intent.signature,
            &encode_intent_signature_payload(intent),
        ) {
            return Err(PairingIdentityInvalid);
        }
        let fingerprint = key_fingerprint::of(&intent.initiator_sign_public_key);
        let intent_hash = intent_hash(intent);
        if let Some(duplicate) = self.session_store.find_active_acceptor_session_for_intent(
            &fingerprint,
            &hex(&intent.request_id),
            &intent_hash,
        ) && let Some(runtime) = self.runtime(&duplicate.session_id)
        {
            if duplicate.peer_tls_spki_sha256.is_some()
                && duplicate.peer_tls_spki_sha256 != observed_client_spki
            {
                return Err(PairingIdentityInvalid);
            }
            return Ok(runtime.current_offer.lock().await.clone());
        }
        let source = PairingAttemptSource {
            peer_key_fingerprint: Some(fingerprint.clone()),
            peer_app_instance_id: Some(intent.initiator_app_instance_id.clone()),
            remote_address: remote_address.map(Into::into),
        };
        if !self.rate_limiter.try_acquire(&source) {
            return Err(PairingRateLimited);
        }
        self.create_acceptor_session(intent, &intent_hash, fingerprint, bound_client_spki)
            .await
    }

    fn resolve_acceptor_tls_binding(
        &self,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
        observed_client_spki: Option<SpkiSha256>,
        is_tls: bool,
    ) -> Result<Option<SpkiSha256>, PairingV3ErrorCode> {
        if !is_tls {
            // A v4 initiator always attaches `initiatorTlsSpkiSha256`. Rejecting that field over
            // plaintext HTTP on a v4 acceptor prevents two v4 devices from silently downgrading to
            // unpinned v3 on a transient TLS error while keeping legacy v3 initiators compatible.
            if self
                .app_info
                .max_transport_version
                .is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
                && intent.initiator_tls_spki_sha256.is_some()
            {
                tracing::warn!(
                    caller = %caller_app_instance_id,
                    "Rejected plaintext pairing v3 intent carrying initiatorTlsSpkiSha256 on v4 acceptor"
                );
                return Err(PairingIdentityInvalid);
            }
            return Ok(None);
        }
        let Some(claimed) = intent.initiator_tls_spki_sha256.as_deref() else {
            return Ok(None);
        };
        let Some(observed) = observed_client_spki else {
            return Err(PairingIdentityInvalid);
        };
        if claimed != observed.as_slice() {
            return Err(PairingIdentityInvalid);
        }
        match self.secure_store.find_peer_by_spki_sha256(&observed) {
            Ok(Some(owner)) if owner != caller_app_instance_id => {
                tracing::warn!(
                    caller = %caller_app_instance_id,
                    owner = %owner,
                    "Rejected pairing v3 intent whose client TLS cert is pinned to another peer"
                );
                return Err(PairingIdentityInvalid);
            }
            Ok(_) => {}
            Err(e) => {
                tracing::error!("Failed to check SPKI ownership during pairing v3 intent: {e}");
                return Err(PairingInvalidState);
            }
        }
        Ok(Some(observed))
    }

    async fn create_acceptor_session(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        intent_hash: &[u8; 32],
        fingerprint: String,
        bound_client_spki: Option<SpkiSha256>,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        let negotiated_capabilities = match bound_client_spki {
            Some(client_spki) => vec![pairing_v3_tls_capability(
                &client_spki,
                self.secure_store.tls_identity().spki_sha256(),
            )],
            None => NEGOTIATED_CAPABILITIES.to_vec(),
        };
        let include_acceptor_tls_spki = bound_client_spki.is_some();
        let mut replaced_peer_session = false;
        let mut session_id_collisions = 0;
        loop {
            let session_id_bytes = random_bytes(SESSION_ID_SIZE);
            let session_id = hex(&session_id_bytes);
            let acceptor_nonce = random_bytes(NONCE_SIZE);
            let material = self
                .prepare_generation(
                    &session_id_bytes,
                    1,
                    &intent.initiator_app_instance_id,
                    &intent.initiator_sign_public_key,
                    &intent.initiator_crypt_public_key,
                    intent_hash,
                    &acceptor_nonce,
                    include_acceptor_tls_spki,
                )
                .map_err(|_| PairingInvalidState)?;
            let now = (self.now_epoch_millis)();
            let session = PairingSession {
                session_id: session_id.clone(),
                session_id_bytes,
                role: PakeRole::Acceptor,
                request_id: hex(&intent.request_id),
                peer_app_instance_id: intent.initiator_app_instance_id.clone(),
                peer_display_name: intent.initiator_display_name.clone(),
                peer_sign_public_key: intent.initiator_sign_public_key.clone(),
                peer_crypt_public_key: intent.initiator_crypt_public_key.clone(),
                peer_key_fingerprint: fingerprint.clone(),
                local_nonce: acceptor_nonce,
                peer_nonce: intent.initiator_nonce.clone(),
                selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
                negotiated_capabilities: negotiated_capabilities.clone(),
                peer_tls_spki_sha256: bound_client_spki,
                intent_hash: Some(intent_hash.to_vec()),
                offer_hash: Some(material.offer_hash.clone()),
                local_pake_share: Some(material.local_pake_share.clone()),
                peer_pake_share: None,
                token_generation: 1,
                pin: Some(material.pin.clone()),
                pin_expires_at: material.pin_expires_at,
                generation_frozen_until: 0,
                proof_attempts: 0,
                pake_session: Some(material.pake_session.clone()),
                session_keys: None,
                transcript_hash: None,
                state: PinAvailable,
                created_at: now,
                expires_at: now + self.timings.session_ttl_millis,
            };
            match self.session_store.create(session) {
                PairingSessionCreateResult::Created(_) => {
                    let offer = material.offer.clone();
                    self.start_acceptor_runtime(&session_id, material.offer);
                    self.ensure_maintenance();
                    tracing::info!(
                        "pairing v3 session created session={} peerKey={} tlsBound={}",
                        short_id(&session_id),
                        key_fingerprint::display(&fingerprint),
                        include_acceptor_tls_spki
                    );
                    return Ok(offer);
                }
                PairingSessionCreateResult::Duplicate(existing) => {
                    if existing.peer_tls_spki_sha256.is_some()
                        && existing.peer_tls_spki_sha256 != bound_client_spki
                    {
                        return Err(PairingIdentityInvalid);
                    }
                    return match self.runtime(&existing.session_id) {
                        Some(runtime) => Ok(runtime.current_offer.lock().await.clone()),
                        None => Err(PairingInvalidState),
                    };
                }
                PairingSessionCreateResult::PeerAlreadyActive(existing) => {
                    if replaced_peer_session {
                        return Err(PairingInvalidState);
                    }
                    // A fresh intent signed by the same key means the peer restarted its
                    // attempt: the old session can never complete, so it is replaced.
                    tracing::info!(
                        "pairing v3 replacing stale session={}",
                        short_id(&existing.session_id)
                    );
                    self.session_store.cancel(&existing.session_id).await;
                    self.cleanup_runtime(&existing.session_id);
                    replaced_peer_session = true;
                }
                PairingSessionCreateResult::IdentityConflict(_) => {
                    return Err(PairingIdentityInvalid);
                }
                PairingSessionCreateResult::IntentConsumed => return Err(PairingSessionConsumed),
                PairingSessionCreateResult::SessionIdCollision => {
                    session_id_collisions += 1;
                    if session_id_collisions >= MAX_SESSION_ID_COLLISION_RETRIES {
                        return Err(PairingInvalidState);
                    }
                }
                PairingSessionCreateResult::CapacityExceeded => {
                    return Err(PairingCapacityExceeded);
                }
            }
        }
    }

    pub async fn handle_proof(
        &self,
        proof: &PairingProofV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
    ) -> Result<PairingProofResponseV3, PairingV3ErrorCode> {
        self.handle_proof_with_tls(proof, caller_app_instance_id, remote_address, None)
            .await
    }

    pub async fn handle_proof_with_tls(
        &self,
        proof: &PairingProofV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
        observed_client_spki: Option<SpkiSha256>,
    ) -> Result<PairingProofResponseV3, PairingV3ErrorCode> {
        validate_proof_shape(proof)?;
        let session_id = hex(&proof.session_id);
        let session = self
            .session_store
            .get(&session_id)
            .filter(|s| {
                s.role == PakeRole::Acceptor && s.peer_app_instance_id == caller_app_instance_id
            })
            .ok_or(PairingSessionNotFound)?;
        if session.peer_tls_spki_sha256.is_some()
            && session.peer_tls_spki_sha256 != observed_client_spki
        {
            tracing::warn!(
                session = %short_id(&session_id),
                peer = %caller_app_instance_id,
                "Rejected pairing v3 proof with mismatched TLS client certificate"
            );
            return Err(PairingIdentityInvalid);
        }
        let source = PairingAttemptSource {
            peer_key_fingerprint: Some(session.peer_key_fingerprint.clone()),
            peer_app_instance_id: Some(session.peer_app_instance_id.clone()),
            remote_address: remote_address.map(Into::into),
        };
        if !self.rate_limiter.try_acquire(&source) {
            return Err(PairingRateLimited);
        }
        let Some(proof_attempt) = self.acceptance_window.try_begin_proof_attempt() else {
            return Err(if self.acceptance_window.is_locked() {
                PairingDisabled
            } else {
                PairingRateLimited
            });
        };
        // From here on, dropping `proof_attempt` releases it; `proof_failure` spends it.
        let negotiating = match self
            .session_store
            .begin_proof(
                &session_id,
                proof.token_generation,
                self.timings.generation_grace_millis,
            )
            .await
        {
            PairingBeginProofResult::Proceed(session) => session,
            PairingBeginProofResult::WrongGeneration
            | PairingBeginProofResult::PinExpired
            | PairingBeginProofResult::AttemptsExhausted
            | PairingBeginProofResult::GenerationNotReady => return Err(PairingPinExpired),
            PairingBeginProofResult::InvalidState(state) => return Err(state_refusal_code(state)),
            PairingBeginProofResult::NotFound => return Err(PairingSessionNotFound),
        };
        let (Some(pake_session), Some(acceptor_share)) = (
            negotiating.pake_session.clone(),
            negotiating.local_pake_share.clone(),
        ) else {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        };
        let Ok(shared_secret) = pake_session.derive_shared_secret(&proof.initiator_pake_share)
        else {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        };
        let hash = transcript_hash(&self.build_transcript(
            &negotiating,
            &proof.initiator_pake_share,
            &acceptor_share,
        ));
        if hash.as_slice() != proof.transcript_hash {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        }
        let keys = derive_session_keys(&hash, shared_secret.as_slice());
        drop(shared_secret);
        let confirmation_valid = constant_time_equals(
            &initiator_confirmation(&keys, &hash),
            &proof.initiator_key_confirmation,
        );
        let identity_valid = confirmation_valid
            && decode_public_key(&negotiating.peer_sign_public_key).is_ok_and(|key| {
                verify_data(
                    &key,
                    &proof.initiator_identity_signature,
                    &identity_signature_payload(PakeRole::Initiator, &hash),
                )
            });
        if !identity_valid {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        }
        let response = PairingProofResponseV3 {
            session_id: proof.session_id.clone(),
            transcript_hash: hash.to_vec(),
            acceptor_key_confirmation: acceptor_confirmation(&keys, &hash).to_vec(),
            acceptor_identity_signature: sign_data(
                &self.secure_store.secure_key_pair().sign.secret,
                &identity_signature_payload(PakeRole::Acceptor, &hash),
            ),
        };
        match self
            .session_store
            .complete_proof(
                &session_id,
                proof.token_generation,
                hash.to_vec(),
                keys,
                proof.initiator_pake_share.clone(),
            )
            .await
        {
            PairingCompleteProofResult::Confirmed(_) => {}
            PairingCompleteProofResult::WrongGeneration
            | PairingCompleteProofResult::DeadlineExceeded => return Err(PairingPinExpired),
            PairingCompleteProofResult::InvalidState(state) => {
                return Err(state_refusal_code(state));
            }
            PairingCompleteProofResult::NotFound => return Err(PairingSessionNotFound),
        }
        drop(proof_attempt);
        tracing::info!(
            "pairing v3 proof accepted session={}",
            short_id(&session_id)
        );
        Ok(response)
    }

    pub async fn handle_commit(
        &self,
        commit: &PairingCommitV3,
        caller_app_instance_id: &str,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        self.handle_commit_with_tls(commit, caller_app_instance_id, None)
            .await
    }

    pub async fn handle_commit_with_tls(
        &self,
        commit: &PairingCommitV3,
        caller_app_instance_id: &str,
        observed_client_spki: Option<SpkiSha256>,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        validate_commit_shape(commit)?;
        let session_id = hex(&commit.session_id);
        let commit_mac_hex = hex(&commit.commit_mac);
        let Some(session) = self.session_store.get(&session_id) else {
            // The card may be pruned already; the receipt cache still resolves retries, but
            // only for the peer (and matching pinned TLS certificate, if any) that earned it.
            if let Ok(Some(entry)) = self
                .secure_store
                .get_peer_transport_security(caller_app_instance_id)
                && entry.pinned_spki_sha256.is_some()
                && entry.pinned_spki_sha256 != observed_client_spki
            {
                return Err(PairingIdentityInvalid);
            }
            return match self.receipt_cache.lookup(
                &session_id,
                caller_app_instance_id,
                &commit_mac_hex,
            ) {
                Lookup::Hit(ack) => Ok(ack),
                Lookup::Conflict => Err(PairingSessionConsumed),
                Lookup::Miss => Err(PairingSessionNotFound),
            };
        };
        if session.role != PakeRole::Acceptor
            || session.peer_app_instance_id != caller_app_instance_id
        {
            return Err(PairingSessionNotFound);
        }
        if session.peer_tls_spki_sha256.is_some()
            && session.peer_tls_spki_sha256 != observed_client_spki
        {
            tracing::warn!(
                session = %short_id(&session_id),
                peer = %caller_app_instance_id,
                "Rejected pairing v3 commit with mismatched TLS client certificate"
            );
            return Err(PairingIdentityInvalid);
        }
        match session.state {
            Trusted => match self.receipt_cache.lookup(
                &session_id,
                caller_app_instance_id,
                &commit_mac_hex,
            ) {
                Lookup::Hit(ack) => Ok(ack),
                _ => Err(PairingSessionConsumed),
            },
            PeerConfirmed | Committing => {
                self.accept_commit(&session, commit, &session_id, &commit_mac_hex)
                    .await
            }
            state => Err(state_refusal_code(state)),
        }
    }

    async fn accept_commit(
        &self,
        session: &PairingSession,
        commit: &PairingCommitV3,
        session_id: &str,
        commit_mac_hex: &str,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        let (Some(keys), Some(transcript_hash)) = (&session.session_keys, &session.transcript_hash)
        else {
            return Err(PairingInvalidState);
        };
        if *transcript_hash != commit.transcript_hash
            || !constant_time_equals(&commit_mac(keys, transcript_hash), &commit.commit_mac)
        {
            return Err(PairingProofInvalid);
        }
        if session.state == PeerConfirmed {
            match self.session_store.begin_commit(session_id).await {
                PairingSessionTransitionResult::Success(_)
                | PairingSessionTransitionResult::InvalidState(Committing) => {}
                _ => return Err(PairingInvalidState),
            }
        }
        let ack = PairingCommitAckV3 {
            session_id: commit.session_id.clone(),
            transcript_hash: transcript_hash.clone(),
            receipt_mac: receipt_mac(keys, transcript_hash).to_vec(),
        };
        let peer = session.peer_app_instance_id.as_str();
        let mut canonical_ack = None;
        let mut persistence_failed = false;
        let completed = self
            .session_store
            .complete_trust(session_id, async |_| {
                match self.receipt_cache.lookup(session_id, peer, commit_mac_hex) {
                    Lookup::Hit(cached) => {
                        canonical_ack = Some(cached);
                        true
                    }
                    Lookup::Conflict => false,
                    Lookup::Miss => {
                        let persist_result = match session.peer_tls_spki_sha256 {
                            Some(peer_spki) => self
                                .secure_store
                                .save_crypt_public_key_with_tls_pin(
                                    peer,
                                    &session.peer_crypt_public_key,
                                    &peer_spki,
                                    MAX_TRANSPORT_VERSION,
                                )
                                .map(drop),
                            None => self
                                .secure_store
                                .save_crypt_public_key(peer, &session.peer_crypt_public_key),
                        };
                        if let Err(e) = persist_result {
                            tracing::error!(
                                "pairing v3 key persistence failed session={}: {e}",
                                short_id(session_id)
                            );
                            persistence_failed = true;
                            return false;
                        }
                        match self.receipt_cache.record_or_lookup(
                            session_id,
                            peer,
                            commit_mac_hex,
                            &ack,
                        ) {
                            Record::Inserted(recorded) | Record::Hit(recorded) => {
                                canonical_ack = Some(recorded);
                                true
                            }
                            Record::Conflict => false,
                        }
                    }
                }
            })
            .await;
        if persistence_failed {
            return Err(PairingInvalidState);
        }
        if let PairingSessionTransitionResult::Success(_) = completed {
            self.cleanup_runtime(session_id);
            tracing::info!(
                "pairing v3 session completed session={}",
                short_id(session_id)
            );
            return Ok(canonical_ack.expect("a successful trust guard records the receipt"));
        }
        // Concurrent byte-identical commits wait for the first finalization and then resolve to
        // its original receipt.
        match self.receipt_cache.lookup(session_id, peer, commit_mac_hex) {
            Lookup::Hit(cached) => return Ok(cached),
            Lookup::Conflict => return Err(PairingSessionConsumed),
            Lookup::Miss => {}
        }
        Err(match self.session_store.get(session_id).map(|s| s.state) {
            Some(Trusted) => PairingSessionConsumed,
            Some(state) => state_refusal_code(state),
            None => PairingInvalidState,
        })
    }

    /// Advisory and idempotent: only the calling peer's own active session is cancelled.
    pub async fn handle_cancel(
        &self,
        cancel: &PairingCancelV3,
        caller_app_instance_id: &str,
    ) -> Result<(), PairingV3ErrorCode> {
        if cancel.session_id.len() != SESSION_ID_SIZE {
            return Err(PairingSessionNotFound);
        }
        let session_id = hex(&cancel.session_id);
        let is_callers_active_session = self
            .session_store
            .get(&session_id)
            .is_some_and(|s| s.peer_app_instance_id == caller_app_instance_id && s.is_active());
        // Gate on the atomic transition, not the read above: the session may reach a terminal
        // state in between, and that path already cleaned up.
        if is_callers_active_session
            && let PairingSessionTransitionResult::Success(_) =
                self.session_store.cancel(&session_id).await
        {
            self.cleanup_runtime(&session_id);
            tracing::info!(
                "pairing v3 session cancelled by peer session={}",
                short_id(&session_id)
            );
        }
        Ok(())
    }

    /// Local reject; wins over any session that has not entered trust finalization.
    pub async fn reject_session(&self, session_id: &str) -> bool {
        let rejected = matches!(
            self.session_store.reject(session_id).await,
            PairingSessionTransitionResult::Success(_)
        );
        if rejected {
            self.cleanup_runtime(session_id);
        }
        rejected
    }

    /// Removes a terminal session card (UI dismiss).
    pub fn dismiss_session(&self, session_id: &str) -> bool {
        self.session_store.remove_terminal(session_id)
    }

    /// The single funnel for every acceptor-side proof rejection. Each spends the same budgets:
    /// the per-generation attempt (via `record_proof_failure`) and the window-wide failure
    /// budget, so no rejection path is an extra, unbudgeted guess.
    async fn proof_failure(
        &self,
        session_id: &str,
        proof_attempt: ProofAttempt<'_>,
    ) -> PairingV3ErrorCode {
        self.session_store.record_proof_failure(session_id).await;
        if proof_attempt.record_failure() {
            tracing::warn!(
                "pairing v3 acceptance window locked after too many proof failures; \
                 a local Add Device gesture is required to resume"
            );
        }
        // The failed proof invalidated the generation: rotate a fresh PIN right away.
        if let Some(runtime) = self.runtime(session_id) {
            runtime.rotation_nudge.notify_one();
        }
        tracing::info!(
            "pairing v3 proof rejected session={} reason=proof_invalid",
            short_id(session_id)
        );
        PairingProofInvalid
    }
}
