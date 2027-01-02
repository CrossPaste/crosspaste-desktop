use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingQrIntentV3,
    PairingV3ErrorCode,
};
use crosspaste_core::net::qr_uri::QrPairingUriV1;
use crosspaste_core::text::take_utf16;
use crosspaste_crypto::SpkiSha256;
use crosspaste_crypto::pairing::transcript_codec::{
    encode_intent_signature_payload, encode_pin_context, encode_qr_intent_signature_payload,
    intent_hash, offer_hash, qr_intent_hash,
};
use crosspaste_crypto::pairing::{
    NONCE_SIZE, PROTOCOL_VERSION, PakeContext, PakeError, PakeRole, REQUEST_ID_SIZE, Spake2Session,
    key_fingerprint,
};
use crosspaste_crypto::random_bytes;
use crosspaste_crypto::signature::sign_data;
use zeroize::Zeroizing;

use super::runtime::InitiatorRuntime;
use super::state_machine::{
    CommitRetryDecision, RefreshErrorDecision, build_initiator_proof,
    build_refreshed_initiator_session, classify_refresh_error, decide_commit_retry,
    map_begin_proof_for_initiator, map_initiator_commit_transition_error, negotiated_capabilities,
    prepare_initiator_commit, qr_negotiated_capabilities, validate_initiator_offer_tls_binding,
    validate_pin_format, validate_refreshed_offer, validate_start_pairing,
    verify_initiator_commit_ack, verify_initiator_proof_response, verify_spki_ownership,
};
use super::validation::{refusal_code, validate_offer, validate_qr_offer};
use super::{
    MAX_DISPLAY_NAME_LENGTH, PairingProtocolV3Service, PairingV3PinResult, PairingV3RefreshResult,
    PairingV3StartResult, hex, short_id,
};
use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::pairing::lock;
use crate::pairing::session::{PairingMode, PairingSession};
use crate::pairing::session_state::PairingSessionState::*;
use crate::pairing::session_store::{
    PairingCompleteProofResult, PairingSessionCreateResult, PairingSessionTransitionResult,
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
        if let Err(code) = validate_start_pairing(
            (self.is_pairing_v3_enabled)(),
            &self.app_info.app_instance_id,
            target_app_instance_id,
        ) {
            return PairingV3StartResult::Refused(code);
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
        let peer_tls_spki_sha256 = match validate_initiator_offer_tls_binding(
            intent_response.observed_server_spki,
            offer.acceptor_tls_spki_sha256.as_deref(),
        ) {
            Ok(Some(observed)) => {
                if let Err(code) =
                    verify_spki_ownership(target_app_instance_id, self.spki_ownership(&observed))
                {
                    return PairingV3StartResult::Refused(code);
                }
                Some(observed)
            }
            Ok(None) => {
                if self.is_ratcheted_v4_peer(target_app_instance_id) {
                    tracing::warn!(
                        peer = %target_app_instance_id,
                        "pairing v3 offer rejected: ratcheted peer requires TLS channel binding"
                    );
                    return PairingV3StartResult::Refused(PairingIdentityInvalid);
                }
                None
            }
            Err(code) => return PairingV3StartResult::Refused(code),
        };
        let local_tls_spki = self.secure_store.tls_identity().spki_sha256();
        let negotiated = negotiated_capabilities(
            peer_tls_spki_sha256
                .as_ref()
                .map(|server| (local_tls_spki, server)),
        );
        let session_id = hex(&offer.session_id);
        let now = (self.now_epoch_millis)();
        let mono_now = (self.monotonic_clock)();
        let session = PairingSession {
            session_id: session_id.clone(),
            session_id_bytes: offer.session_id.clone(),
            role: PakeRole::Initiator,
            mode: PairingMode::ManualPin,
            qr_token_id: None,
            qr_generation: None,
            request_id: hex(&intent.request_id),
            peer_app_instance_id: target_app_instance_id.to_owned(),
            peer_display_name: target_display_name.to_owned(),
            peer_sign_public_key: offer.acceptor_sign_public_key.clone(),
            peer_crypt_public_key: offer.acceptor_crypt_public_key.clone(),
            peer_key_fingerprint: key_fingerprint::of(&offer.acceptor_sign_public_key),
            local_nonce: intent.initiator_nonce.clone(),
            peer_nonce: offer.acceptor_nonce.clone(),
            selected_ciphersuite: offer.selected_ciphersuite.clone(),
            negotiated_capabilities: negotiated,
            peer_tls_spki_sha256,
            intent_hash: Some(intent_hash.to_vec()),
            offer_hash: Some(offer_hash(&offer).to_vec()),
            local_pake_share: None,
            peer_pake_share: Some(offer.acceptor_pake_share.clone()),
            token_generation: offer.token_generation,
            pin: None,
            pin_expires_at: self.local_pin_expiry(now),
            pin_expires_at_mono: self.local_pin_expiry(mono_now),
            generation_frozen_until: 0,
            generation_frozen_until_mono: 0,
            proof_attempts: 0,
            pake_session: None,
            session_keys: None,
            transcript_hash: None,
            state: PinAvailable,
            created_at: now,
            created_at_mono: mono_now,
            expires_at: now.saturating_add(self.timings.session_ttl_millis),
            expires_at_mono: mono_now.saturating_add(self.timings.session_ttl_millis),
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

    fn local_initiator_display_name(&self) -> String {
        let candidate = self.local_display_name.as_ref().map(|provider| provider());
        resolve_initiator_display_name(candidate.as_deref(), &self.app_info.user_name)
    }

    fn create_intent(&self, target_app_instance_id: &str) -> PairingIntentV3 {
        let key_pair = self.secure_store.secure_key_pair();
        let mut intent = PairingIntentV3 {
            protocol_version: PROTOCOL_VERSION,
            request_id: random_bytes(REQUEST_ID_SIZE),
            initiator_app_instance_id: self.app_info.app_instance_id.clone(),
            target_app_instance_id: target_app_instance_id.to_owned(),
            initiator_display_name: self.local_initiator_display_name(),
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

    fn create_qr_intent(&self, uri: &QrPairingUriV1) -> PairingQrIntentV3 {
        let key_pair = self.secure_store.secure_key_pair();
        let mut intent = PairingQrIntentV3 {
            protocol_version: PROTOCOL_VERSION,
            request_id: random_bytes(REQUEST_ID_SIZE),
            initiator_app_instance_id: self.app_info.app_instance_id.clone(),
            target_app_instance_id: uri.app_instance_id.clone(),
            initiator_display_name: self.local_initiator_display_name(),
            initiator_sign_public_key: key_pair.sign_public_key_bytes(),
            initiator_crypt_public_key: key_pair.crypt_public_key_bytes(),
            initiator_nonce: random_bytes(NONCE_SIZE),
            supported_ciphersuites: vec![self.pake_provider.ciphersuite().to_owned()],
            qr_token_id: uri.qr_token_id.to_vec(),
            signature: Vec::new(),
            initiator_tls_spki_sha256: uri
                .tls_spki_sha256
                .map(|_| self.secure_store.tls_identity().spki_sha256().to_vec()),
        };
        intent.signature = sign_data(
            &key_pair.sign.secret,
            &encode_qr_intent_signature_payload(&intent),
        );
        intent
    }

    /// Completes an automated QR-driven Pairing v3 handshake (`qr/intent` -> `proof` -> `commit`)
    /// from a decoded `crosspaste://pair?v=1&...` URI against `to`.
    ///
    /// When `uri.tls_spki_sha256` is present, every request (starting with `qr/intent`) runs over
    /// strictly Server-SPKI-pinned TLS 1.3 with zero plaintext fallback. In all modes, the offer's
    /// signing public key is verified in constant time against `uri.sign_key_fingerprint` before
    /// sending `proof`, and `uri.qr_secret` drives SPAKE2/P-256 mutual key confirmation.
    pub async fn pair_by_qr_uri(
        self: &Arc<Self>,
        uri: &QrPairingUriV1,
        to: &HostAndPort,
    ) -> PairingV3PinResult {
        if let Err(code) = validate_start_pairing(
            (self.is_pairing_v3_enabled)(),
            &self.app_info.app_instance_id,
            &uri.app_instance_id,
        ) {
            return PairingV3PinResult::Refused(code);
        }
        if uri.tls_spki_sha256.is_none() && self.is_ratcheted_v4_peer(&uri.app_instance_id) {
            tracing::warn!(
                peer = %uri.app_instance_id,
                "pairing v3 QR aborted: ratcheted peer requires TLS SPKI in QR URI"
            );
            return PairingV3PinResult::Refused(PairingIdentityInvalid);
        }
        let intent = self.create_qr_intent(uri);
        let intent_hash = qr_intent_hash(&intent);
        let intent_response = match self
            .transport
            .send_qr_intent_with_tls(&intent, to, uri.tls_spki_sha256)
            .await
        {
            Ok(response) => response,
            Err(failure) => {
                return match refusal_code(&failure) {
                    Some(code) => PairingV3PinResult::Refused(code),
                    None => PairingV3PinResult::NetworkError {
                        failure,
                        commit_pending: false,
                    },
                };
            }
        };
        let offer = intent_response.offer;
        if let Err(code) =
            validate_qr_offer(&intent, &intent_hash, &uri.sign_key_fingerprint, &offer)
        {
            return PairingV3PinResult::Refused(code);
        }
        let peer_tls_spki_sha256 = match validate_initiator_offer_tls_binding(
            intent_response.observed_server_spki,
            offer.acceptor_tls_spki_sha256.as_deref(),
        ) {
            Ok(Some(observed)) => {
                if let Some(expected_spki) = uri.tls_spki_sha256
                    && observed != expected_spki
                {
                    return PairingV3PinResult::Refused(PairingIdentityInvalid);
                }
                if let Err(code) =
                    verify_spki_ownership(&uri.app_instance_id, self.spki_ownership(&observed))
                {
                    return PairingV3PinResult::Refused(code);
                }
                Some(observed)
            }
            Ok(None) => {
                if uri.tls_spki_sha256.is_some() || self.is_ratcheted_v4_peer(&uri.app_instance_id)
                {
                    return PairingV3PinResult::Refused(PairingIdentityInvalid);
                }
                None
            }
            Err(code) => return PairingV3PinResult::Refused(code),
        };
        let local_tls_spki = self.secure_store.tls_identity().spki_sha256();
        let negotiated = qr_negotiated_capabilities(
            &uri.qr_token_id,
            peer_tls_spki_sha256
                .as_ref()
                .map(|server| (local_tls_spki, server)),
        );
        let session_id = hex(&offer.session_id);
        let now = (self.now_epoch_millis)();
        let mono_now = (self.monotonic_clock)();
        let session = PairingSession {
            session_id: session_id.clone(),
            session_id_bytes: offer.session_id.clone(),
            role: PakeRole::Initiator,
            mode: PairingMode::Qr,
            qr_token_id: Some(uri.qr_token_id),
            qr_generation: None,
            request_id: hex(&intent.request_id),
            peer_app_instance_id: uri.app_instance_id.clone(),
            peer_display_name: uri
                .device_name
                .clone()
                .unwrap_or_else(|| uri.app_instance_id.clone()),
            peer_sign_public_key: offer.acceptor_sign_public_key.clone(),
            peer_crypt_public_key: offer.acceptor_crypt_public_key.clone(),
            peer_key_fingerprint: key_fingerprint::of(&offer.acceptor_sign_public_key),
            local_nonce: intent.initiator_nonce.clone(),
            peer_nonce: offer.acceptor_nonce.clone(),
            selected_ciphersuite: offer.selected_ciphersuite.clone(),
            negotiated_capabilities: negotiated,
            peer_tls_spki_sha256,
            intent_hash: Some(intent_hash.to_vec()),
            offer_hash: Some(offer_hash(&offer).to_vec()),
            local_pake_share: None,
            peer_pake_share: Some(offer.acceptor_pake_share.clone()),
            token_generation: offer.token_generation,
            pin: None,
            pin_expires_at: self.local_pin_expiry(now),
            pin_expires_at_mono: self.local_pin_expiry(mono_now),
            generation_frozen_until: 0,
            generation_frozen_until_mono: 0,
            proof_attempts: 0,
            pake_session: None,
            session_keys: None,
            transcript_hash: None,
            state: PinAvailable,
            created_at: now,
            created_at_mono: mono_now,
            expires_at: now.saturating_add(self.timings.session_ttl_millis),
            expires_at_mono: mono_now.saturating_add(self.timings.session_ttl_millis),
        };
        let PairingSessionCreateResult::Created(session) = self.session_store.create(session)
        else {
            return PairingV3PinResult::Refused(PairingInvalidState);
        };
        self.ensure_maintenance();
        let result = self
            .execute_initiator_proof_and_commit(&session_id, &session, &uri.qr_secret, to)
            .await;
        if !matches!(result, PairingV3PinResult::Paired { .. }) {
            self.session_store.fail(&session_id).await;
            self.cleanup_runtime(&session_id);
        }
        result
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
        if let Err(code) = validate_pin_format(pin) {
            return PairingV3PinResult::Refused(code);
        }
        self.execute_initiator_proof_and_commit(session_id, &session, pin, to)
            .await
    }

    async fn execute_initiator_proof_and_commit(
        &self,
        session_id: &str,
        session: &PairingSession,
        password: &str,
        to: &HostAndPort,
    ) -> PairingV3PinResult {
        let Some(peer_share) = session.peer_pake_share.clone() else {
            return PairingV3PinResult::Refused(PairingInvalidState);
        };
        let Ok(pake_session) = self.create_initiator_pake_session(session, password) else {
            return PairingV3PinResult::Refused(PairingInvalidState);
        };
        let pake_session = Arc::new(pake_session);
        let local_share = pake_session.local_share().to_vec();
        let attached = self
            .session_store
            .transition(session_id, &[PinAvailable], |current| PairingSession {
                pin: Some(Zeroizing::new(password.to_owned())),
                pake_session: Some(pake_session.clone()),
                local_pake_share: Some(local_share.clone()),
                ..current.clone()
            })
            .await;
        if !matches!(attached, PairingSessionTransitionResult::Success(_)) {
            return PairingV3PinResult::Refused(PairingInvalidState);
        }
        let negotiating = match map_begin_proof_for_initiator(
            self.session_store
                .begin_proof(
                    session_id,
                    session.token_generation,
                    self.timings.generation_grace_millis,
                )
                .await,
        ) {
            Ok(session) => session,
            Err(code) => return PairingV3PinResult::Refused(code),
        };
        let Ok(shared_secret) = pake_session.derive_shared_secret(&peer_share) else {
            self.session_store.record_proof_failure(session_id).await;
            return PairingV3PinResult::Refused(PairingProofInvalid);
        };
        let local = self.local_pairing_identity();
        let built = build_initiator_proof(
            &local,
            &negotiating,
            local_share,
            &peer_share,
            shared_secret.as_slice(),
        );
        drop(shared_secret);
        // Any failure here retires this generation locally. Without a v3 error code the outcome
        // is ambiguous (the acceptor may have verified the proof before the response was lost),
        // so the caller restarts with a fresh session instead of refreshing this one.
        let response = match self
            .transport
            .send_proof_with_tls(&built.proof, to, session.peer_tls_spki_sha256)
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
        if !verify_initiator_proof_response(session, &built.transcript_hash, &built.keys, &response)
        {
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
                built.transcript_hash.to_vec(),
                built.keys,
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
        let (commit, transcript_hash, keys) = match prepare_initiator_commit(&session) {
            Ok(prepared) => prepared,
            Err(code) => return PairingV3PinResult::Refused(code),
        };
        if session.state == PeerConfirmed
            && !matches!(
                self.session_store.begin_commit(session_id).await,
                PairingSessionTransitionResult::Success(_)
            )
        {
            return PairingV3PinResult::Refused(PairingInvalidState);
        }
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
        if !verify_initiator_commit_ack(&session, &transcript_hash, &keys, &ack) {
            self.session_store.fail(session_id).await;
            self.cleanup_runtime(session_id);
            return PairingV3PinResult::Refused(PairingProofInvalid);
        }
        if session.peer_tls_spki_sha256.is_none()
            && self.is_ratcheted_v4_peer(&session.peer_app_instance_id)
        {
            tracing::warn!(
                peer = %session.peer_app_instance_id,
                "pairing v3 commit rejected: ratcheted peer requires TLS channel binding"
            );
            self.session_store.fail(session_id).await;
            self.cleanup_runtime(session_id);
            return PairingV3PinResult::Refused(PairingIdentityInvalid);
        }
        // Detach the critical section (session gate lock -> SQLite key persistence -> `Trusted`
        // transition) into an independent task so cancelling the outer caller future mid-write
        // cannot persist a key while leaving the session stuck in `Committing`.
        let session_store = self.session_store.clone();
        let secure_store = self.secure_store.clone();
        let session_id_owned = session_id.to_owned();
        let peer_id = session.peer_app_instance_id.clone();
        let peer_key = session.peer_crypt_public_key.clone();
        let peer_spki = session.peer_tls_spki_sha256;
        let commit_task = tokio::spawn(async move {
            let mut persistence_failed = false;
            let completed = session_store
                .complete_trust(&session_id_owned, async |_| {
                    let secure_store = secure_store.clone();
                    let peer_id = peer_id.clone();
                    let peer_key = peer_key.clone();
                    let persist_result = tokio::task::spawn_blocking(move || match peer_spki {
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
                        Ok(Ok(())) => true,
                        Ok(Err(e)) => {
                            tracing::error!(
                                "pairing v3 key persistence failed session={}: {e}",
                                short_id(&session_id_owned)
                            );
                            persistence_failed = true;
                            false
                        }
                        Err(e) => {
                            tracing::error!(
                                "pairing v3 key persistence worker failed session={}: {e}",
                                short_id(&session_id_owned)
                            );
                            persistence_failed = true;
                            false
                        }
                    }
                })
                .await;
            (completed, persistence_failed)
        });
        let (completed, persistence_failed) = match commit_task.await {
            Ok(outcome) => outcome,
            Err(e) => {
                tracing::error!(
                    "pairing v3 commit task failed session={}: {e}",
                    short_id(session_id)
                );
                return PairingV3PinResult::NetworkError {
                    failure: ClientApiError::UnknownError,
                    commit_pending: true,
                };
            }
        };
        if persistence_failed {
            return PairingV3PinResult::NetworkError {
                failure: ClientApiError::UnknownError,
                commit_pending: true,
            };
        }
        if !matches!(completed, PairingSessionTransitionResult::Success(_)) {
            let code = map_initiator_commit_transition_error(
                self.session_store.get(session_id).map(|s| s.state),
            );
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
                Ok(ack) => return Ok(ack),
                Err(failure) => match decide_commit_retry(
                    attempt,
                    COMMIT_ATTEMPTS,
                    COMMIT_RETRY_DELAY,
                    &failure,
                ) {
                    CommitRetryDecision::RetryAfter(delay) => {
                        tracing::debug!("pairing v3 commit attempt {attempt} failed: {failure:?}");
                        attempt += 1;
                        tokio::time::sleep(delay).await;
                    }
                    CommitRetryDecision::Stop => return Err(failure),
                },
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
            Err(failure) => match classify_refresh_error(&failure) {
                RefreshErrorDecision::NetworkError => {
                    return PairingV3RefreshResult::NetworkError(failure);
                }
                RefreshErrorDecision::Refused { code, fail_session } => {
                    if fail_session {
                        self.session_store.fail(session_id).await;
                        self.cleanup_runtime(session_id);
                    }
                    return PairingV3RefreshResult::Refused(code);
                }
            },
        };
        let offer = intent_response.offer;
        let offer_hash = match validate_refreshed_offer(
            &session,
            &runtime.intent,
            &runtime.intent_hash,
            &offer,
            intent_response.observed_server_spki,
        ) {
            Ok(hash) => hash.to_vec(),
            Err(code) => return PairingV3RefreshResult::Refused(code),
        };
        let pin_expires_at = self.local_pin_expiry((self.now_epoch_millis)());
        let pin_expires_at_mono = self.local_pin_expiry((self.monotonic_clock)());
        let adopted = self
            .session_store
            .transition(session_id, &[PinAvailable, PakeNegotiating], |current| {
                build_refreshed_initiator_session(
                    current,
                    &offer,
                    offer_hash,
                    pin_expires_at,
                    pin_expires_at_mono,
                )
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
        now.saturating_add(self.timings.pin_lifetime_millis)
    }
}

/// Resolves the `initiatorDisplayName` advertised in Pairing v3 intents.
///
/// Prefers the local device/computer name when available and not the `"Unknown"` fallback so
/// acceptors see a recognizable machine name instead of an OS home-directory basename (e.g. a
/// 5-character Windows profile folder). Falls back to `user_name` otherwise, capped to
/// `MAX_DISPLAY_NAME_LENGTH` UTF-16 code units.
pub(super) fn resolve_initiator_display_name(device_name: Option<&str>, user_name: &str) -> String {
    let trimmed_device = device_name.map(str::trim).filter(|s| !s.is_empty());
    let trimmed_user = user_name.trim();
    let chosen = match trimmed_device {
        Some(name) if !name.eq_ignore_ascii_case("Unknown") => name,
        _ if !trimmed_user.is_empty() => trimmed_user,
        Some(name) => name,
        None => "",
    };
    take_utf16(chosen, MAX_DISPLAY_NAME_LENGTH).to_owned()
}
