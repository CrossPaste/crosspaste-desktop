use std::sync::Arc;

use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3, PairingQrIntentV3, PairingV3ErrorCode,
};
use crosspaste_crypto::SpkiSha256;
use crosspaste_crypto::pairing::{
    NONCE_SIZE, PakeRole, QR_TOKEN_ID_SIZE, SESSION_ID_SIZE, key_fingerprint,
};
use crosspaste_crypto::random_bytes;

use super::state_machine::{
    AcceptorCommitPlan, map_begin_proof_for_acceptor, map_complete_proof_for_acceptor,
    negotiated_capabilities, plan_acceptor_commit, qr_negotiated_capabilities,
    resolve_commit_race_state, resolve_commit_receipt_lookup, validate_acceptor_intent_pre_tls,
    validate_acceptor_qr_intent_pre_tls, verify_acceptor_intent_crypto, verify_acceptor_proof,
    verify_acceptor_qr_intent_crypto, verify_session_tls_binding, verify_spki_ownership,
};
use super::validation::{validate_commit_shape, validate_proof_shape, validate_qr_intent_shape};
use super::{PairingProtocolV3Service, hex, short_id};
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::pairing::DEFAULT_QR_SESSION_TTL_MILLIS;
use crate::pairing::acceptance_window::ProofAttempt;
use crate::pairing::qr_token_service::{ActiveQrSecret, QrSessionDenial};
use crate::pairing::rate_limiter::PairingAttemptSource;
use crate::pairing::receipt_cache::{Lookup, Record};
use crate::pairing::session::{PairingMode, PairingSession};
use crate::pairing::session_state::PairingSessionState::*;
use crate::pairing::session_store::{PairingSessionCreateResult, PairingSessionTransitionResult};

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
        let candidate_client_spki = validate_acceptor_intent_pre_tls(
            (self.is_pairing_v3_enabled)(),
            self.acceptance_window.is_open(),
            &self.app_info.app_instance_id,
            self.app_info.max_transport_version,
            self.pake_provider.ciphersuite(),
            intent,
            caller_app_instance_id,
            observed_client_spki,
            is_tls,
        )?;
        let bound_client_spki = match candidate_client_spki {
            Some(observed) => {
                verify_spki_ownership(caller_app_instance_id, self.spki_ownership(&observed))?;
                Some(observed)
            }
            None => {
                if self.is_ratcheted_v4_peer(&intent.initiator_app_instance_id) {
                    tracing::warn!(
                        peer = %caller_app_instance_id,
                        "pairing v3 intent rejected: ratcheted peer requires TLS channel binding"
                    );
                    return Err(PairingIdentityInvalid);
                }
                None
            }
        };
        let verified = verify_acceptor_intent_crypto(intent)?;
        if let Some(duplicate) = self.session_store.find_active_acceptor_session_for_intent(
            &verified.fingerprint,
            &hex(&intent.request_id),
            &verified.intent_hash,
        ) && let Some(runtime) = self.runtime(&duplicate.session_id)
        {
            verify_session_tls_binding(duplicate.peer_tls_spki_sha256, observed_client_spki)?;
            return Ok(runtime.current_offer.lock().await.clone());
        }
        let source = PairingAttemptSource {
            peer_key_fingerprint: Some(verified.fingerprint.clone()),
            peer_app_instance_id: Some(intent.initiator_app_instance_id.clone()),
            remote_address: remote_address.map(Into::into),
        };
        if !self.rate_limiter.try_acquire(&source) {
            return Err(PairingRateLimited);
        }
        self.create_acceptor_session(
            intent,
            &verified.intent_hash,
            verified.fingerprint,
            bound_client_spki,
        )
        .await
    }

    async fn create_acceptor_session(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        intent_hash: &[u8; 32],
        fingerprint: String,
        bound_client_spki: Option<SpkiSha256>,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        let local_tls_spki = self.secure_store.tls_identity().spki_sha256();
        let negotiated = negotiated_capabilities(
            bound_client_spki
                .as_ref()
                .map(|client| (client, local_tls_spki)),
        );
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
            let mono_now = (self.monotonic_clock)();
            let session = PairingSession {
                session_id: session_id.clone(),
                session_id_bytes,
                role: PakeRole::Acceptor,
                mode: PairingMode::ManualPin,
                qr_token_id: None,
                qr_generation: None,
                request_id: hex(&intent.request_id),
                peer_app_instance_id: intent.initiator_app_instance_id.clone(),
                peer_display_name: intent.initiator_display_name.clone(),
                peer_sign_public_key: intent.initiator_sign_public_key.clone(),
                peer_crypt_public_key: intent.initiator_crypt_public_key.clone(),
                peer_key_fingerprint: fingerprint.clone(),
                local_nonce: acceptor_nonce,
                peer_nonce: intent.initiator_nonce.clone(),
                selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
                negotiated_capabilities: negotiated.clone(),
                peer_tls_spki_sha256: bound_client_spki,
                intent_hash: Some(intent_hash.to_vec()),
                offer_hash: Some(material.offer_hash.clone()),
                local_pake_share: Some(material.local_pake_share.clone()),
                peer_pake_share: None,
                token_generation: 1,
                pin: Some(material.pin.clone()),
                pin_expires_at: material.pin_expires_at,
                pin_expires_at_mono: material.pin_expires_at_mono,
                generation_frozen_until: 0,
                generation_frozen_until_mono: 0,
                proof_attempts: 0,
                pake_session: Some(material.pake_session.clone()),
                session_keys: None,
                transcript_hash: None,
                state: PinAvailable,
                created_at: now,
                created_at_mono: mono_now,
                expires_at: now.saturating_add(self.timings.session_ttl_millis),
                expires_at_mono: mono_now.saturating_add(self.timings.session_ttl_millis),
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
                    verify_session_tls_binding(existing.peer_tls_spki_sha256, bound_client_spki)?;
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

    /// Acceptor entry point for QR-driven Pairing v3 (`POST /sync/pairing/v3/qr/intent`).
    pub async fn handle_qr_intent(
        self: &Arc<Self>,
        intent: &PairingQrIntentV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        self.handle_qr_intent_with_tls(intent, caller_app_instance_id, remote_address, None, false)
            .await
    }

    pub async fn handle_qr_intent_with_tls(
        self: &Arc<Self>,
        intent: &PairingQrIntentV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
        observed_client_spki: Option<SpkiSha256>,
        is_tls: bool,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        if !(self.is_pairing_v3_enabled)()
            || intent.protocol_version != crosspaste_crypto::pairing::PROTOCOL_VERSION
        {
            return Err(PairingVersionUnsupported);
        }
        if self.acceptance_window.is_locked() {
            return Err(PairingDisabled);
        }
        let Some(qr_service) = &self.qr_token_service else {
            return Err(PairingDisabled);
        };
        if !qr_service.is_active() {
            return Err(PairingDisabled);
        }
        validate_qr_intent_shape(
            &self.app_info.app_instance_id,
            intent,
            caller_app_instance_id,
        )?;
        let qr_token_id: [u8; QR_TOKEN_ID_SIZE] = intent
            .qr_token_id
            .as_slice()
            .try_into()
            .map_err(|_| PairingIdentityInvalid)?;
        let Some(slot) = qr_service.lookup_qr_secret(&qr_token_id) else {
            // Rate-limit unknown/expired `qr_token_id` probes by connection IP + global quota.
            let probe_source = PairingAttemptSource {
                peer_key_fingerprint: None,
                peer_app_instance_id: None,
                remote_address: remote_address.map(Into::into),
            };
            if !self.rate_limiter.try_acquire(&probe_source) {
                return Err(PairingRateLimited);
            }
            return Err(PairingPinExpired);
        };
        let candidate_client_spki = validate_acceptor_qr_intent_pre_tls(
            (self.is_pairing_v3_enabled)(),
            slot.tls_spki_bound,
            &self.app_info.app_instance_id,
            self.pake_provider.ciphersuite(),
            intent,
            caller_app_instance_id,
            observed_client_spki,
            is_tls,
        )?;
        let bound_client_spki = match candidate_client_spki {
            Some(observed) => {
                verify_spki_ownership(caller_app_instance_id, self.spki_ownership(&observed))?;
                Some(observed)
            }
            None => {
                if self.is_ratcheted_v4_peer(&intent.initiator_app_instance_id) {
                    tracing::warn!(
                        peer = %caller_app_instance_id,
                        "pairing v3 QR intent rejected: ratcheted peer requires TLS channel binding"
                    );
                    return Err(PairingIdentityInvalid);
                }
                None
            }
        };
        let verified = verify_acceptor_qr_intent_crypto(intent)?;
        if let Some(duplicate) = self.session_store.find_active_acceptor_session_for_intent(
            &verified.fingerprint,
            &hex(&intent.request_id),
            &verified.intent_hash,
        ) && let Some(runtime) = self.runtime(&duplicate.session_id)
        {
            verify_session_tls_binding(duplicate.peer_tls_spki_sha256, observed_client_spki)?;
            if duplicate.mode == PairingMode::Qr
                && let Err(code) = self.check_qr_session_permit(&duplicate)
            {
                self.cancel_disallowed_qr_session(&duplicate.session_id)
                    .await;
                return Err(code);
            }
            return Ok(runtime.current_offer.lock().await.clone());
        }
        // Key rate limiting by verified signing-key fingerprint + IP + global quota (never by a
        // spoofable unverified appInstanceId).
        let source = PairingAttemptSource {
            peer_key_fingerprint: Some(verified.fingerprint.clone()),
            peer_app_instance_id: None,
            remote_address: remote_address.map(Into::into),
        };
        if !self.rate_limiter.try_acquire(&source) {
            return Err(PairingRateLimited);
        }
        self.create_acceptor_qr_session(
            intent,
            &verified.intent_hash,
            verified.fingerprint,
            slot,
            bound_client_spki,
        )
        .await
    }

    pub(super) async fn create_acceptor_qr_session(
        self: &Arc<Self>,
        intent: &PairingQrIntentV3,
        intent_hash: &[u8; 32],
        fingerprint: String,
        slot: ActiveQrSecret,
        bound_client_spki: Option<SpkiSha256>,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        let local_tls_spki = self.secure_store.tls_identity().spki_sha256();
        let negotiated = qr_negotiated_capabilities(
            &slot.qr_token_id,
            bound_client_spki
                .as_ref()
                .map(|client| (client, local_tls_spki)),
        );
        let include_acceptor_tls_spki = bound_client_spki.is_some();
        let remaining_millis = slot
            .expires_at_mono
            .saturating_duration_since(tokio::time::Instant::now())
            .as_millis()
            .min(self.timings.pin_lifetime_millis as u128) as i64;
        let proof_window_millis = remaining_millis.max(self.timings.generation_grace_millis);
        let session_ttl_millis = self
            .timings
            .session_ttl_millis
            .min(DEFAULT_QR_SESSION_TTL_MILLIS);

        let mut replaced_peer_session = false;
        let mut session_id_collisions = 0;
        loop {
            self.check_qr_slot_permit(&slot.qr_token_id, slot.generation)?;
            let session_id_bytes = random_bytes(SESSION_ID_SIZE);
            let session_id = hex(&session_id_bytes);
            let acceptor_nonce = random_bytes(NONCE_SIZE);
            let material = self
                .prepare_qr_generation(
                    &session_id_bytes,
                    &slot.secret,
                    &intent.initiator_app_instance_id,
                    &intent.initiator_sign_public_key,
                    &intent.initiator_crypt_public_key,
                    intent_hash,
                    &acceptor_nonce,
                    include_acceptor_tls_spki,
                    proof_window_millis,
                )
                .map_err(|_| PairingInvalidState)?;
            let now = (self.now_epoch_millis)();
            let mono_now = (self.monotonic_clock)();
            let session = PairingSession {
                session_id: session_id.clone(),
                session_id_bytes,
                role: PakeRole::Acceptor,
                mode: PairingMode::Qr,
                qr_token_id: Some(slot.qr_token_id),
                qr_generation: Some(slot.generation),
                request_id: hex(&intent.request_id),
                peer_app_instance_id: intent.initiator_app_instance_id.clone(),
                peer_display_name: intent.initiator_display_name.clone(),
                peer_sign_public_key: intent.initiator_sign_public_key.clone(),
                peer_crypt_public_key: intent.initiator_crypt_public_key.clone(),
                peer_key_fingerprint: fingerprint.clone(),
                local_nonce: acceptor_nonce,
                peer_nonce: intent.initiator_nonce.clone(),
                selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
                negotiated_capabilities: negotiated.clone(),
                peer_tls_spki_sha256: bound_client_spki,
                intent_hash: Some(intent_hash.to_vec()),
                offer_hash: Some(material.offer_hash.clone()),
                local_pake_share: Some(material.local_pake_share.clone()),
                peer_pake_share: None,
                token_generation: 1,
                pin: Some(material.pin.clone()),
                pin_expires_at: material.pin_expires_at,
                pin_expires_at_mono: material.pin_expires_at_mono,
                generation_frozen_until: 0,
                generation_frozen_until_mono: 0,
                proof_attempts: 0,
                pake_session: Some(material.pake_session.clone()),
                session_keys: None,
                transcript_hash: None,
                state: PinAvailable,
                created_at: now,
                created_at_mono: mono_now,
                expires_at: now.saturating_add(session_ttl_millis),
                expires_at_mono: mono_now.saturating_add(session_ttl_millis),
            };
            match self.session_store.create(session) {
                PairingSessionCreateResult::Created(_) => {
                    let offer = material.offer.clone();
                    self.register_qr_acceptor_runtime(&session_id, material.offer);
                    // Post-insert re-check closes the TOCTOU window against concurrent
                    // `consume_and_rotate`, proof-failure rotation, and `stop()`/`start()`.
                    if let Err(code) = self.check_qr_slot_permit(&slot.qr_token_id, slot.generation)
                    {
                        self.session_store.cancel_pre_commit(&session_id).await;
                        self.cleanup_runtime(&session_id);
                        self.session_store.remove_terminal(&session_id);
                        return Err(code);
                    }
                    self.ensure_maintenance();
                    tracing::info!(
                        "pairing v3 QR session created session={} peerKey={} tlsBound={}",
                        short_id(&session_id),
                        key_fingerprint::display(&fingerprint),
                        include_acceptor_tls_spki
                    );
                    return Ok(offer);
                }
                PairingSessionCreateResult::Duplicate(existing) => {
                    verify_session_tls_binding(existing.peer_tls_spki_sha256, bound_client_spki)?;
                    if existing.mode == PairingMode::Qr
                        && let Err(code) = self.check_qr_session_permit(&existing)
                    {
                        self.cancel_disallowed_qr_session(&existing.session_id)
                            .await;
                        return Err(code);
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
                    let mut qr_denial = None;
                    let cancelled = self
                        .session_store
                        .cancel_pre_commit_if(&existing.session_id, async |_| {
                            match self.check_qr_slot_permit(&slot.qr_token_id, slot.generation) {
                                Ok(()) => true,
                                Err(code) => {
                                    qr_denial = Some(code);
                                    false
                                }
                            }
                        })
                        .await;
                    match cancelled {
                        PairingSessionTransitionResult::Success(_) => {
                            tracing::info!(
                                "pairing v3 QR replacing stale session={}",
                                short_id(&existing.session_id)
                            );
                            self.cleanup_runtime(&existing.session_id);
                            replaced_peer_session = true;
                        }
                        PairingSessionTransitionResult::ActionFailed => {
                            return Err(qr_denial.unwrap_or(PairingDisabled));
                        }
                        PairingSessionTransitionResult::InvalidState(state)
                            if state.is_terminal() =>
                        {
                            self.check_qr_slot_permit(&slot.qr_token_id, slot.generation)?;
                            replaced_peer_session = true;
                        }
                        PairingSessionTransitionResult::NotFound => {
                            self.check_qr_slot_permit(&slot.qr_token_id, slot.generation)?;
                            replaced_peer_session = true;
                        }
                        PairingSessionTransitionResult::InvalidState(_) => {
                            // `existing` already entered `Committing`: never cancel or detach its
                            // runtime.
                            self.check_qr_slot_permit(&slot.qr_token_id, slot.generation)?;
                            return Err(PairingInvalidState);
                        }
                        _ => return Err(PairingInvalidState),
                    }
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
        if session.mode == PairingMode::Qr
            && matches!(
                session.state,
                IntentReceived | PinAvailable | PakeNegotiating | PeerConfirmed
            )
            && let Err(code) = self.check_qr_session_permit(&session)
        {
            self.cancel_disallowed_qr_session(&session_id).await;
            return Err(code);
        }
        if verify_session_tls_binding(session.peer_tls_spki_sha256, observed_client_spki).is_err() {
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
        let negotiating = map_begin_proof_for_acceptor(
            self.session_store
                .begin_proof(
                    &session_id,
                    proof.token_generation,
                    self.timings.generation_grace_millis,
                )
                .await,
        )?;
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
        let local = self.local_pairing_identity();
        let verified = verify_acceptor_proof(
            &local,
            &negotiating,
            &acceptor_share,
            proof,
            shared_secret.as_slice(),
        );
        drop(shared_secret);
        let Some(verified) = verified else {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        };
        if session.mode == PairingMode::Qr
            && let Err(code) = self.check_qr_session_permit(&session)
        {
            drop(proof_attempt);
            self.cancel_disallowed_qr_session(&session_id).await;
            return Err(code);
        }
        map_complete_proof_for_acceptor(
            self.session_store
                .complete_proof(
                    &session_id,
                    proof.token_generation,
                    verified.transcript_hash.to_vec(),
                    verified.keys,
                    proof.initiator_pake_share.clone(),
                )
                .await,
        )?;
        drop(proof_attempt);
        if session.mode == PairingMode::Qr
            && let Err(code) = self.check_qr_session_permit(&session)
        {
            self.cancel_disallowed_qr_session(&session_id).await;
            return Err(code);
        }
        tracing::info!(
            "pairing v3 proof accepted session={}",
            short_id(&session_id)
        );
        Ok(verified.response)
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
            let pinned_spki = self
                .secure_store
                .get_peer_transport_security(caller_app_instance_id)
                .ok()
                .flatten()
                .and_then(|entry| entry.pinned_spki_sha256);
            verify_session_tls_binding(pinned_spki, observed_client_spki)?;
            return resolve_commit_receipt_lookup(
                self.receipt_cache
                    .lookup(&session_id, caller_app_instance_id, &commit_mac_hex),
                PairingSessionNotFound,
            );
        };
        match plan_acceptor_commit(
            &session,
            caller_app_instance_id,
            observed_client_spki,
            commit,
        ) {
            AcceptorCommitPlan::LookupCachedAck => resolve_commit_receipt_lookup(
                self.receipt_cache
                    .lookup(&session_id, caller_app_instance_id, &commit_mac_hex),
                PairingSessionConsumed,
            ),
            AcceptorCommitPlan::PersistTrust {
                needs_begin_commit,
                ack,
            } => {
                self.persist_acceptor_commit(
                    &session,
                    &session_id,
                    &commit_mac_hex,
                    needs_begin_commit,
                    ack,
                )
                .await
            }
            AcceptorCommitPlan::Refuse(code) => {
                if code == PairingIdentityInvalid {
                    tracing::warn!(
                        session = %short_id(&session_id),
                        peer = %caller_app_instance_id,
                        "Rejected pairing v3 commit with mismatched TLS client certificate"
                    );
                }
                Err(code)
            }
        }
    }

    async fn persist_acceptor_commit(
        &self,
        session: &PairingSession,
        session_id: &str,
        commit_mac_hex: &str,
        needs_begin_commit: bool,
        ack: PairingCommitAckV3,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        if needs_begin_commit {
            let mut qr_denial = None;
            let transition = if session.mode == PairingMode::Qr {
                self.session_store
                    .begin_commit_if(session_id, async |current| {
                        match self.try_claim_qr_commit(current) {
                            Ok(()) => true,
                            Err(code) => {
                                qr_denial = Some(code);
                                false
                            }
                        }
                    })
                    .await
            } else {
                self.session_store.begin_commit(session_id).await
            };
            match transition {
                PairingSessionTransitionResult::Success(_)
                | PairingSessionTransitionResult::InvalidState(Committing) => {}
                PairingSessionTransitionResult::InvalidState(Trusted) => {
                    return resolve_commit_receipt_lookup(
                        self.receipt_cache.lookup(
                            session_id,
                            session.peer_app_instance_id.as_str(),
                            commit_mac_hex,
                        ),
                        PairingSessionConsumed,
                    );
                }
                PairingSessionTransitionResult::ActionFailed => {
                    self.cancel_disallowed_qr_session(session_id).await;
                    return Err(qr_denial.unwrap_or(PairingDisabled));
                }
                _ => return Err(PairingInvalidState),
            }
        }
        #[cfg(test)]
        if let Some(pause) = {
            let mut guard = crate::pairing::lock(&self.after_begin_commit_pause);
            if guard
                .as_ref()
                .is_some_and(|pause| pause.session_id == session_id)
            {
                guard.take()
            } else {
                None
            }
        } {
            pause.entered.notify_one();
            pause.release.notified().await;
        }
        let peer = session.peer_app_instance_id.as_str();
        if session.peer_tls_spki_sha256.is_none() && self.is_ratcheted_v4_peer(peer) {
            tracing::warn!(
                peer = %peer,
                "pairing v3 acceptor commit rejected: ratcheted peer requires TLS channel binding"
            );
            self.session_store.fail(session_id).await;
            self.cleanup_runtime(session_id);
            return Err(PairingIdentityInvalid);
        }
        // Detach the critical section (session gate lock -> SQLite key persistence -> receipt
        // cache recording -> `Trusted` transition -> QR token consumption) into an independent
        // task so cancelling the HTTP request mid-write cannot leave the key saved without the
        // receipt and `Trusted` transition.
        let session_store = self.session_store.clone();
        let receipt_cache = self.receipt_cache.clone();
        let secure_store = self.secure_store.clone();
        let qr_token_service = self.qr_token_service.clone();
        let session_id_owned = session_id.to_owned();
        let peer_owned = peer.to_owned();
        let commit_mac_owned = commit_mac_hex.to_owned();
        let peer_key = session.peer_crypt_public_key.clone();
        let peer_spki = session.peer_tls_spki_sha256;
        let session_mode = session.mode;
        let qr_token_id = session.qr_token_id;
        let commit_task = tokio::spawn(async move {
            let mut canonical_ack = None;
            let mut persistence_failed = false;
            let completed = session_store
                .complete_trust(&session_id_owned, async |_| {
                    match receipt_cache.lookup(&session_id_owned, &peer_owned, &commit_mac_owned) {
                        Lookup::Hit(cached) => {
                            canonical_ack = Some(cached);
                            true
                        }
                        Lookup::Conflict => false,
                        Lookup::Miss => {
                            let secure_store = secure_store.clone();
                            let peer_id = peer_owned.clone();
                            let peer_key = peer_key.clone();
                            let persist_result =
                                tokio::task::spawn_blocking(move || match peer_spki {
                                    Some(spki) => secure_store
                                        .save_crypt_public_key_with_tls_pin(
                                            &peer_id,
                                            &peer_key,
                                            &spki,
                                            MAX_TRANSPORT_VERSION,
                                        )
                                        .map(drop),
                                    None => secure_store.save_crypt_public_key(&peer_id, &peer_key),
                                })
                                .await;
                            match persist_result {
                                Ok(Ok(())) => {}
                                Ok(Err(e)) => {
                                    tracing::error!(
                                        "pairing v3 key persistence failed session={}: {e}",
                                        short_id(&session_id_owned)
                                    );
                                    persistence_failed = true;
                                    return false;
                                }
                                Err(e) => {
                                    tracing::error!(
                                        "pairing v3 key persistence worker failed session={}: {e}",
                                        short_id(&session_id_owned)
                                    );
                                    persistence_failed = true;
                                    return false;
                                }
                            }
                            match receipt_cache.record_or_lookup(
                                &session_id_owned,
                                &peer_owned,
                                &commit_mac_owned,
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
            let mut cancelled_qr_sessions = Vec::new();
            if matches!(completed, PairingSessionTransitionResult::Success(_))
                && session_mode == PairingMode::Qr
                && let Some(qr_token_id) = qr_token_id
            {
                if let Some(qr_service) = &qr_token_service {
                    qr_service.consume_and_rotate(&qr_token_id);
                }
                cancelled_qr_sessions = session_store
                    .cancel_qr_sessions_for_token(&qr_token_id)
                    .await;
            }
            (
                completed,
                canonical_ack,
                persistence_failed,
                cancelled_qr_sessions,
            )
        });
        let (completed, canonical_ack, persistence_failed, cancelled_qr_sessions) =
            match commit_task.await {
                Ok(outcome) => outcome,
                Err(e) => {
                    tracing::error!(
                        "pairing v3 commit task failed session={}: {e}",
                        short_id(session_id)
                    );
                    return Err(PairingInvalidState);
                }
            };
        if persistence_failed {
            return Err(PairingInvalidState);
        }
        if let PairingSessionTransitionResult::Success(_) = completed {
            self.cleanup_runtime(session_id);
            for cancelled_id in cancelled_qr_sessions {
                self.cleanup_runtime(&cancelled_id);
            }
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
        Err(resolve_commit_race_state(
            self.session_store.get(session_id).map(|s| s.state),
        ))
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

    fn check_qr_slot_permit(
        &self,
        qr_token_id: &[u8; QR_TOKEN_ID_SIZE],
        qr_generation: u64,
    ) -> Result<(), PairingV3ErrorCode> {
        let Some(qr_service) = &self.qr_token_service else {
            return Err(PairingDisabled);
        };
        qr_service
            .check_qr_session_permit(qr_token_id, qr_generation)
            .map_err(qr_denial_to_error)
    }

    fn check_qr_session_permit(&self, session: &PairingSession) -> Result<(), PairingV3ErrorCode> {
        let (Some(qr_token_id), Some(qr_generation)) = (session.qr_token_id, session.qr_generation)
        else {
            return Err(PairingDisabled);
        };
        self.check_qr_slot_permit(&qr_token_id, qr_generation)
    }

    fn try_claim_qr_commit(&self, session: &PairingSession) -> Result<(), PairingV3ErrorCode> {
        let Some(qr_service) = &self.qr_token_service else {
            return Err(PairingDisabled);
        };
        let (Some(qr_token_id), Some(qr_generation)) = (session.qr_token_id, session.qr_generation)
        else {
            return Err(PairingDisabled);
        };
        qr_service
            .try_claim_qr_commit(&qr_token_id, qr_generation)
            .map_err(qr_denial_to_error)
    }

    async fn cancel_disallowed_qr_session(&self, session_id: &str) {
        if matches!(
            self.session_store.cancel_pre_commit(session_id).await,
            PairingSessionTransitionResult::Success(_)
        ) {
            self.cleanup_runtime(session_id);
        }
    }

    /// The single funnel for every acceptor-side proof rejection. Each spends the same budgets:
    /// the per-generation attempt (via `record_proof_failure`) and the window-wide failure
    /// budget, so no rejection path is an extra, unbudgeted guess.
    async fn proof_failure(
        &self,
        session_id: &str,
        proof_attempt: ProofAttempt<'_>,
    ) -> PairingV3ErrorCode {
        let qr_session = self
            .session_store
            .get(session_id)
            .filter(|s| s.mode == PairingMode::Qr)
            .map(|s| (s.qr_token_id, s.qr_generation));
        if let Some((qr_token_id, qr_generation)) = qr_session {
            self.session_store.fail(session_id).await;
            self.cleanup_runtime(session_id);
            if let (Some(qr_token_id), Some(qr_generation), Some(qr_service)) =
                (qr_token_id, qr_generation, &self.qr_token_service)
                && qr_service.record_qr_proof_failure_for_generation(&qr_token_id, qr_generation)
            {
                self.cancel_qr_sessions_for_token(&qr_token_id).await;
                tracing::warn!(
                    "pairing v3 QR slot rotated immediately after repeated proof failures"
                );
            }
        } else {
            self.session_store.record_proof_failure(session_id).await;
            // The failed proof invalidated the generation: rotate a fresh PIN right away.
            if let Some(runtime) = self.runtime(session_id) {
                runtime.rotation_nudge.notify_one();
            }
        }
        if proof_attempt.record_failure() {
            tracing::warn!(
                "pairing v3 acceptance window locked after too many proof failures; \
                 a local Add Device gesture is required to resume"
            );
        }
        tracing::info!(
            "pairing v3 proof rejected session={} reason=proof_invalid",
            short_id(session_id)
        );
        PairingProofInvalid
    }
}

fn qr_denial_to_error(denial: QrSessionDenial) -> PairingV3ErrorCode {
    match denial {
        QrSessionDenial::Inactive => PairingDisabled,
        QrSessionDenial::SlotInvalidated => PairingPinExpired,
    }
}
