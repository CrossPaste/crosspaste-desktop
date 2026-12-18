use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofV3, PairingV3ErrorCode,
};
use crosspaste_core::text::take_utf16;
use crosspaste_crypto::SpkiSha256;
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::pairing::key_schedule::{
    acceptor_confirmation, commit_mac, constant_time_equals, derive_session_keys,
    identity_signature_payload, initiator_confirmation, receipt_mac,
};
use crosspaste_crypto::pairing::transcript_codec::{
    encode_intent_signature_payload, encode_pin_context, intent_hash, offer_hash, transcript_hash,
};
use crosspaste_crypto::pairing::{
    NONCE_SIZE, PIN_LENGTH, PROTOCOL_VERSION, PakeContext, PakeError, PakeRole, REQUEST_ID_SIZE,
    Spake2Session, key_fingerprint,
};
use crosspaste_crypto::random_bytes;
use crosspaste_crypto::signature::{sign_data, verify_data};
use crosspaste_crypto::tls_bootstrap::pairing_v3_tls_capability;
use zeroize::Zeroizing;

use super::runtime::InitiatorRuntime;
use super::validation::{refusal_code, state_refusal_code, validate_offer};
use super::{
    MAX_DISPLAY_NAME_LENGTH, NEGOTIATED_CAPABILITIES, PairingProtocolV3Service, PairingV3PinResult,
    PairingV3RefreshResult, PairingV3StartResult, hex, short_id,
};
use crate::device::is_same_app_instance_id;
use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::pairing::lock;
use crate::pairing::session::PairingSession;
use crate::pairing::session_state::PairingSessionState::*;
use crate::pairing::session_store::{
    PairingBeginProofResult, PairingCompleteProofResult, PairingSessionCreateResult,
    PairingSessionTransitionResult,
};

use PairingV3ErrorCode::*;

const COMMIT_ATTEMPTS: u32 = 3;
const COMMIT_RETRY_DELAY: Duration = Duration::from_millis(300);

impl PairingProtocolV3Service {
    // Initiator role

    pub async fn start_pairing(
        self: &Arc<Self>,
        target_app_instance_id: &str,
        target_display_name: &str,
        to: &HostAndPort,
    ) -> PairingV3StartResult {
        if !(self.is_pairing_v3_enabled)() {
            return PairingV3StartResult::Refused(PairingVersionUnsupported);
        }
        if target_app_instance_id.is_empty()
            || is_same_app_instance_id(&self.app_info.app_instance_id, target_app_instance_id)
        {
            return PairingV3StartResult::Refused(PairingIdentityInvalid);
        }
        let intent = self.create_intent(target_app_instance_id);
        let intent_hash = intent_hash(&intent);
        let intent_response = match self.transport.send_intent_with_tls(&intent, to, None).await {
            Ok(response) => response,
            Err(failure) => {
                return match refusal_code(&failure) {
                    Some(code) => PairingV3StartResult::Refused(code),
                    None => PairingV3StartResult::NetworkError(failure),
                };
            }
        };
        let offer = intent_response.offer;
        if let Err(code) = validate_offer(&intent, &intent_hash, &offer) {
            return PairingV3StartResult::Refused(code);
        }
        let peer_tls_spki_sha256 = match self.resolve_initiator_tls_binding(
            target_app_instance_id,
            &offer,
            intent_response.observed_server_spki,
        ) {
            Ok(spki) => spki,
            Err(code) => return PairingV3StartResult::Refused(code),
        };
        let negotiated_capabilities = match peer_tls_spki_sha256 {
            Some(server_spki) => vec![pairing_v3_tls_capability(
                self.secure_store.tls_identity().spki_sha256(),
                &server_spki,
            )],
            None => NEGOTIATED_CAPABILITIES.to_vec(),
        };
        let session_id = hex(&offer.session_id);
        let now = (self.now_epoch_millis)();
        let session = PairingSession {
            session_id: session_id.clone(),
            session_id_bytes: offer.session_id.clone(),
            role: PakeRole::Initiator,
            request_id: hex(&intent.request_id),
            peer_app_instance_id: target_app_instance_id.to_owned(),
            peer_display_name: target_display_name.to_owned(),
            peer_sign_public_key: offer.acceptor_sign_public_key.clone(),
            peer_crypt_public_key: offer.acceptor_crypt_public_key.clone(),
            peer_key_fingerprint: key_fingerprint::of(&offer.acceptor_sign_public_key),
            local_nonce: intent.initiator_nonce.clone(),
            peer_nonce: offer.acceptor_nonce.clone(),
            selected_ciphersuite: offer.selected_ciphersuite.clone(),
            negotiated_capabilities,
            peer_tls_spki_sha256,
            intent_hash: Some(intent_hash.to_vec()),
            offer_hash: Some(offer_hash(&offer).to_vec()),
            local_pake_share: None,
            peer_pake_share: Some(offer.acceptor_pake_share.clone()),
            token_generation: offer.token_generation,
            pin: None,
            pin_expires_at: self.local_pin_expiry(now),
            generation_frozen_until: 0,
            proof_attempts: 0,
            pake_session: None,
            session_keys: None,
            transcript_hash: None,
            state: PinAvailable,
            created_at: now,
            expires_at: now + self.timings.session_ttl_millis,
        };
        let PairingSessionCreateResult::Created(session) = self.session_store.create(session)
        else {
            return PairingV3StartResult::Refused(PairingInvalidState);
        };
        let runtime = Arc::new(InitiatorRuntime {
            intent,
            intent_hash,
        });
        lock(&self.initiator_runtimes).insert(session_id.clone(), runtime);
        self.ensure_maintenance();
        PairingV3StartResult::Started {
            session_id,
            token_generation: session.token_generation,
            pin_expires_at: session.pin_expires_at,
            peer_key_fingerprint_display: key_fingerprint::display(&session.peer_key_fingerprint)
                .to_owned(),
        }
    }

    fn resolve_initiator_tls_binding(
        &self,
        target_app_instance_id: &str,
        offer: &PairingOfferV3,
        observed_server_spki: Option<SpkiSha256>,
    ) -> Result<Option<SpkiSha256>, PairingV3ErrorCode> {
        match (
            observed_server_spki,
            offer.acceptor_tls_spki_sha256.as_deref(),
        ) {
            (Some(observed), Some(claimed)) => {
                if claimed != observed.as_slice() {
                    tracing::warn!(
                        peer = %target_app_instance_id,
                        "Rejected pairing v3 offer: acceptorTlsSpkiSha256 does not match TLS server certificate"
                    );
                    return Err(PairingIdentityInvalid);
                }
                match self.secure_store.find_peer_by_spki_sha256(&observed) {
                    Ok(Some(owner)) if owner != target_app_instance_id => {
                        tracing::warn!(
                            peer = %target_app_instance_id,
                            owner = %owner,
                            "Rejected pairing v3 offer whose server TLS cert is pinned to another peer"
                        );
                        return Err(PairingIdentityInvalid);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::error!(
                            "Failed to check SPKI ownership during pairing v3 offer: {e}"
                        );
                        return Err(PairingInvalidState);
                    }
                }
                Ok(Some(observed))
            }
            (Some(_), None) => {
                // Initiator always offers `initiatorTlsSpkiSha256` over TLS; missing acceptor SPKI
                // on a TLS offer indicates tampering or stripping.
                tracing::warn!(
                    peer = %target_app_instance_id,
                    "Rejected pairing v3 TLS offer missing acceptorTlsSpkiSha256"
                );
                Err(PairingTranscriptMismatch)
            }
            (None, Some(_)) => {
                // Cannot bind a TLS SPKI received over plaintext without an observed TLS channel.
                tracing::warn!(
                    peer = %target_app_instance_id,
                    "Rejected pairing v3 plaintext offer carrying acceptorTlsSpkiSha256"
                );
                Err(PairingIdentityInvalid)
            }
            (None, None) => Ok(None),
        }
    }

    fn create_intent(&self, target_app_instance_id: &str) -> PairingIntentV3 {
        let key_pair = self.secure_store.secure_key_pair();
        let mut intent = PairingIntentV3 {
            protocol_version: PROTOCOL_VERSION,
            request_id: random_bytes(REQUEST_ID_SIZE),
            initiator_app_instance_id: self.app_info.app_instance_id.clone(),
            target_app_instance_id: target_app_instance_id.to_owned(),
            initiator_display_name: take_utf16(&self.app_info.user_name, MAX_DISPLAY_NAME_LENGTH)
                .to_owned(),
            initiator_sign_public_key: key_pair.sign_public_key_bytes(),
            initiator_crypt_public_key: key_pair.crypt_public_key_bytes(),
            initiator_nonce: random_bytes(NONCE_SIZE),
            supported_ciphersuites: vec![self.pake_provider.ciphersuite().to_owned()],
            signature: Vec::new(),
            initiator_tls_spki_sha256: Some(
                self.secure_store.tls_identity().spki_sha256().to_vec(),
            ),
        };
        intent.signature = sign_data(
            &key_pair.sign.secret,
            &encode_intent_signature_payload(&intent),
        );
        intent
    }

    /// Runs PAKE with the user-entered PIN, proves it to the acceptor, verifies the acceptor's
    /// proof, and commits.
    pub async fn submit_pin(
        &self,
        session_id: &str,
        pin: &str,
        to: &HostAndPort,
    ) -> PairingV3PinResult {
        let Some(session) = self
            .session_store
            .get(session_id)
            .filter(|s| s.role == PakeRole::Initiator)
        else {
            return PairingV3PinResult::Refused(PairingSessionNotFound);
        };
        if pin.len() != PIN_LENGTH || !pin.bytes().all(|b| b.is_ascii_digit()) {
            return PairingV3PinResult::Refused(PairingProofInvalid);
        }
        let Some(peer_share) = session.peer_pake_share.clone() else {
            return PairingV3PinResult::Refused(PairingInvalidState);
        };
        let Ok(pake_session) = self.create_initiator_pake_session(&session, pin) else {
            return PairingV3PinResult::Refused(PairingInvalidState);
        };
        let pake_session = Arc::new(pake_session);
        let local_share = pake_session.local_share().to_vec();
        let attached = self
            .session_store
            .transition(session_id, &[PinAvailable], |current| PairingSession {
                pin: Some(Zeroizing::new(pin.to_owned())),
                pake_session: Some(pake_session.clone()),
                local_pake_share: Some(local_share.clone()),
                ..current.clone()
            })
            .await;
        if !matches!(attached, PairingSessionTransitionResult::Success(_)) {
            return PairingV3PinResult::Refused(PairingInvalidState);
        }
        let negotiating = match self
            .session_store
            .begin_proof(
                session_id,
                session.token_generation,
                self.timings.generation_grace_millis,
            )
            .await
        {
            PairingBeginProofResult::Proceed(session) => session,
            PairingBeginProofResult::WrongGeneration
            | PairingBeginProofResult::PinExpired
            | PairingBeginProofResult::GenerationNotReady
            | PairingBeginProofResult::AttemptsExhausted => {
                return PairingV3PinResult::Refused(PairingPinExpired);
            }
            PairingBeginProofResult::InvalidState(_) => {
                return PairingV3PinResult::Refused(PairingInvalidState);
            }
            PairingBeginProofResult::NotFound => {
                return PairingV3PinResult::Refused(PairingSessionNotFound);
            }
        };
        let Ok(shared_secret) = pake_session.derive_shared_secret(&peer_share) else {
            self.session_store.record_proof_failure(session_id).await;
            return PairingV3PinResult::Refused(PairingProofInvalid);
        };
        let hash = transcript_hash(&self.build_transcript(&negotiating, &local_share, &peer_share));
        let keys = derive_session_keys(&hash, shared_secret.as_slice());
        drop(shared_secret);
        let proof = PairingProofV3 {
            session_id: session.session_id_bytes.clone(),
            token_generation: session.token_generation,
            initiator_pake_share: local_share,
            transcript_hash: hash.to_vec(),
            initiator_key_confirmation: initiator_confirmation(&keys, &hash).to_vec(),
            initiator_identity_signature: sign_data(
                &self.secure_store.secure_key_pair().sign.secret,
                &identity_signature_payload(PakeRole::Initiator, &hash),
            ),
        };
        // Any failure here retires this generation locally. Without a v3 error code the outcome
        // is ambiguous (the acceptor may have verified the proof before the response was lost),
        // so the caller restarts with a fresh session instead of refreshing this one.
        let response = match self
            .transport
            .send_proof_with_tls(&proof, to, session.peer_tls_spki_sha256)
            .await
        {
            Ok(response) => response,
            Err(failure) => {
                self.session_store.record_proof_failure(session_id).await;
                return match refusal_code(&failure) {
                    Some(code) => PairingV3PinResult::Refused(code),
                    None => PairingV3PinResult::NetworkError {
                        failure,
                        commit_pending: false,
                    },
                };
            }
        };
        let response_valid = response.session_id == session.session_id_bytes
            && response.transcript_hash == hash
            && constant_time_equals(
                &acceptor_confirmation(&keys, &hash),
                &response.acceptor_key_confirmation,
            )
            && decode_public_key(&session.peer_sign_public_key).is_ok_and(|key| {
                verify_data(
                    &key,
                    &response.acceptor_identity_signature,
                    &identity_signature_payload(PakeRole::Acceptor, &hash),
                )
            });
        if !response_valid {
            // The acceptor (or a MITM) failed mutual confirmation: hard failure.
            self.session_store.fail(session_id).await;
            self.cleanup_runtime(session_id);
            return PairingV3PinResult::Refused(PairingProofInvalid);
        }
        let confirmed = self
            .session_store
            .complete_proof(
                session_id,
                session.token_generation,
                hash.to_vec(),
                keys,
                peer_share,
            )
            .await;
        if !matches!(confirmed, PairingCompleteProofResult::Confirmed(_)) {
            return PairingV3PinResult::Refused(PairingPinExpired);
        }
        self.perform_commit(session_id, to).await
    }

    fn create_initiator_pake_session(
        &self,
        session: &PairingSession,
        pin: &str,
    ) -> Result<Spake2Session, PakeError> {
        let key_pair = self.secure_store.secure_key_pair();
        let pin_context = encode_pin_context(
            &session.session_id_bytes,
            session.token_generation,
            &session.peer_app_instance_id,
            &self.app_info.app_instance_id,
            &session.peer_sign_public_key,
            &session.peer_crypt_public_key,
            &key_pair.sign_public_key_bytes(),
            &key_pair.crypt_public_key_bytes(),
        );
        let context = PakeContext::new(
            &session.session_id_bytes,
            self.app_info.app_instance_id.clone(),
            session.peer_app_instance_id.clone(),
            pin_context,
        )?;
        self.pake_provider
            .create_session(PakeRole::Initiator, pin, &context)
    }

    /// Completes an interrupted commit. The session must hold a verified transcript
    /// (`PeerConfirmed` or `Committing`); the commit bytes are deterministic, so a retry is
    /// byte-identical and the acceptor answers with the original receipt.
    pub async fn retry_commit(&self, session_id: &str, to: &HostAndPort) -> PairingV3PinResult {
        self.perform_commit(session_id, to).await
    }

    async fn perform_commit(&self, session_id: &str, to: &HostAndPort) -> PairingV3PinResult {
        let Some(session) = self
            .session_store
            .get(session_id)
            .filter(|s| s.role == PakeRole::Initiator)
        else {
            return PairingV3PinResult::Refused(PairingSessionNotFound);
        };
        let (PeerConfirmed | Committing, Some(keys), Some(transcript_hash)) = (
            session.state,
            &session.session_keys,
            &session.transcript_hash,
        ) else {
            return PairingV3PinResult::Refused(PairingInvalidState);
        };
        if session.state == PeerConfirmed
            && !matches!(
                self.session_store.begin_commit(session_id).await,
                PairingSessionTransitionResult::Success(_)
            )
        {
            return PairingV3PinResult::Refused(PairingInvalidState);
        }
        let commit = PairingCommitV3 {
            session_id: session.session_id_bytes.clone(),
            transcript_hash: transcript_hash.clone(),
            commit_mac: commit_mac(keys, transcript_hash).to_vec(),
        };
        let ack = match self
            .send_commit(&commit, to, session.peer_tls_spki_sha256)
            .await
        {
            Ok(ack) => ack,
            Err(failure) => {
                return match refusal_code(&failure) {
                    Some(code) => PairingV3PinResult::Refused(code),
                    None => PairingV3PinResult::NetworkError {
                        failure,
                        commit_pending: true,
                    },
                };
            }
        };
        let ack_valid = ack.session_id == session.session_id_bytes
            && ack.transcript_hash == *transcript_hash
            && constant_time_equals(&receipt_mac(keys, transcript_hash), &ack.receipt_mac);
        if !ack_valid {
            self.session_store.fail(session_id).await;
            self.cleanup_runtime(session_id);
            return PairingV3PinResult::Refused(PairingProofInvalid);
        }
        let mut persistence_failed = false;
        let completed = self
            .session_store
            .complete_trust(session_id, async |_| {
                let persist_result = match session.peer_tls_spki_sha256 {
                    Some(peer_spki) => self
                        .secure_store
                        .save_crypt_public_key_with_tls_pin(
                            &session.peer_app_instance_id,
                            &session.peer_crypt_public_key,
                            &peer_spki,
                            MAX_TRANSPORT_VERSION,
                        )
                        .map(drop),
                    None => self.secure_store.save_crypt_public_key(
                        &session.peer_app_instance_id,
                        &session.peer_crypt_public_key,
                    ),
                };
                match persist_result {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::error!(
                            "pairing v3 key persistence failed session={}: {e}",
                            short_id(session_id)
                        );
                        persistence_failed = true;
                        false
                    }
                }
            })
            .await;
        if persistence_failed {
            return PairingV3PinResult::NetworkError {
                failure: ClientApiError::UnknownError,
                commit_pending: true,
            };
        }
        if !matches!(completed, PairingSessionTransitionResult::Success(_)) {
            let code = match self.session_store.get(session_id).map(|s| s.state) {
                Some(state @ (Rejected | Cancelled | Expired)) => state_refusal_code(state),
                _ => PairingInvalidState,
            };
            return PairingV3PinResult::Refused(code);
        }
        self.cleanup_runtime(session_id);
        tracing::info!(
            "pairing v3 session completed session={}",
            short_id(session_id)
        );
        PairingV3PinResult::Paired {
            peer_app_instance_id: session.peer_app_instance_id,
        }
    }

    /// Sends the commit, retrying a transient transport failure a bounded number of times:
    /// the commit bytes are deterministic, so a retry is safe and idempotent. A peer answer
    /// (an error code included) ends the loop.
    async fn send_commit(
        &self,
        commit: &PairingCommitV3,
        to: &HostAndPort,
        pinned_server_spki: Option<SpkiSha256>,
    ) -> ClientApiResult<PairingCommitAckV3> {
        let mut attempt = 1;
        loop {
            match self
                .transport
                .send_commit_with_tls(commit, to, pinned_server_spki)
                .await
            {
                Err(failure @ ClientApiError::Failure(_)) => return Err(failure),
                Err(failure) if attempt < COMMIT_ATTEMPTS => {
                    tracing::debug!("pairing v3 commit attempt {attempt} failed: {failure:?}");
                    attempt += 1;
                    tokio::time::sleep(COMMIT_RETRY_DELAY).await;
                }
                result => return result,
            }
        }
    }

    /// Re-fetches the acceptor's current offer by resending the byte-identical intent and
    /// adopts its generation (rotated PIN, fresh PAKE share). Used after `PairingPinExpired` or
    /// `PairingProofInvalid`, where the acceptor is known to have invalidated the generation.
    /// Not for a lost proof response: the acceptor may have accepted that proof, and the intent
    /// would then return the same session with no provable generation left.
    pub async fn refresh_offer(
        &self,
        session_id: &str,
        to: &HostAndPort,
    ) -> PairingV3RefreshResult {
        let Some(runtime) = lock(&self.initiator_runtimes).get(session_id).cloned() else {
            return PairingV3RefreshResult::Refused(PairingSessionNotFound);
        };
        let Some(session) = self
            .session_store
            .get(session_id)
            .filter(|s| s.role == PakeRole::Initiator)
        else {
            return PairingV3RefreshResult::Refused(PairingSessionNotFound);
        };
        if !matches!(session.state, PinAvailable | PakeNegotiating) {
            return PairingV3RefreshResult::Refused(PairingInvalidState);
        }
        let intent_response = match self
            .transport
            .send_intent_with_tls(&runtime.intent, to, session.peer_tls_spki_sha256)
            .await
        {
            Ok(response) => response,
            Err(failure) => {
                let Some(code) = refusal_code(&failure) else {
                    return PairingV3RefreshResult::NetworkError(failure);
                };
                if matches!(
                    code,
                    PairingSessionConsumed
                        | PairingSessionNotFound
                        | PairingRejected
                        | PairingCancelled
                ) {
                    self.session_store.fail(session_id).await;
                    self.cleanup_runtime(session_id);
                }
                return PairingV3RefreshResult::Refused(code);
            }
        };
        let offer = intent_response.offer;
        if let Err(code) = validate_offer(&runtime.intent, &runtime.intent_hash, &offer) {
            return PairingV3RefreshResult::Refused(code);
        }
        if let Some(expected_spki) = session.peer_tls_spki_sha256
            && (intent_response.observed_server_spki != Some(expected_spki)
                || offer.acceptor_tls_spki_sha256.as_deref() != Some(expected_spki.as_slice()))
        {
            return PairingV3RefreshResult::Refused(PairingIdentityInvalid);
        }
        if offer.session_id != session.session_id_bytes {
            // The acceptor no longer knows this session and opened a new one; adopting it
            // silently would detach the store from the runtime intent.
            return PairingV3RefreshResult::Refused(PairingTranscriptMismatch);
        }
        let offer_hash = offer_hash(&offer).to_vec();
        let pin_expires_at = self.local_pin_expiry((self.now_epoch_millis)());
        let adopted = self
            .session_store
            .transition(session_id, &[PinAvailable, PakeNegotiating], |current| {
                PairingSession {
                    state: PinAvailable,
                    token_generation: offer.token_generation,
                    pin_expires_at,
                    generation_frozen_until: 0,
                    proof_attempts: 0,
                    local_pake_share: None,
                    peer_pake_share: Some(offer.acceptor_pake_share.clone()),
                    offer_hash: Some(offer_hash),
                    transcript_hash: None,
                    ..current.clone().clear_secrets()
                }
            })
            .await;
        match adopted {
            PairingSessionTransitionResult::Success(session) => PairingV3RefreshResult::Refreshed {
                token_generation: session.token_generation,
                pin_expires_at: session.pin_expires_at,
            },
            _ => PairingV3RefreshResult::Refused(PairingInvalidState),
        }
    }

    /// Initiator-side cancel: aborts locally and, given the peer address, notifies the acceptor
    /// best-effort.
    pub async fn cancel_session(&self, session_id: &str, to: Option<&HostAndPort>) -> bool {
        let Some(session) = self.session_store.get(session_id) else {
            return false;
        };
        let cancelled = matches!(
            self.session_store.cancel(session_id).await,
            PairingSessionTransitionResult::Success(_)
        );
        if cancelled {
            self.cleanup_runtime(session_id);
            if let Some(to) = to {
                let cancel = PairingCancelV3 {
                    session_id: session.session_id_bytes,
                };
                if let Err(failure) = self
                    .transport
                    .send_cancel_with_tls(&cancel, to, session.peer_tls_spki_sha256)
                    .await
                {
                    tracing::debug!("pairing v3 cancel notification failed: {failure:?}");
                }
            }
        }
        cancelled
    }

    /// The acceptor's `pin_expires_at` is on its own, possibly skewed, clock. Locally it only
    /// feeds the countdown and local hygiene gates, so the initiator projects its own full PIN
    /// lifetime; the acceptor stays the enforcement point for real expiry.
    fn local_pin_expiry(&self, now: i64) -> i64 {
        now + self.timings.pin_lifetime_millis
    }
}
