//! Port of Kotlin `PairingV3InitiatorEngine`: a transport-free pairing v3 initiator. One engine
//! drives one pairing attempt against one acceptor, producing and consuming the v3 wire DTOs;
//! the caller owns transport, retries, timeouts, and persistence.
//!
//! Call sequence:
//! 1. [`create_intent`](PairingV3InitiatorEngine::create_intent): POST to
//!    `/sync/pairing/v3/intent`.
//! 2. [`accept_offer`](PairingV3InitiatorEngine::accept_offer) with the response; the acceptor
//!    now displays the PIN.
//! 3. [`build_proof`](PairingV3InitiatorEngine::build_proof) with the user-entered PIN: POST to
//!    `/sync/pairing/v3/proof`.
//! 4. [`verify_proof_response`](PairingV3InitiatorEngine::verify_proof_response). `false` is a
//!    hard failure (possible MITM).
//! 5. [`build_commit`](PairingV3InitiatorEngine::build_commit): POST to
//!    `/sync/pairing/v3/commit`. Deterministic, so safe to retry.
//! 6. [`verify_commit_ack`](PairingV3InitiatorEngine::verify_commit_ack). `true` completes the
//!    pairing; persist the acceptor's crypt public key as trusted.
//!
//! PIN rotation: after `PAIRING_PIN_EXPIRED` (or a wrong PIN, which kills the generation on the
//! acceptor), re-POST the byte-identical [`intent`](PairingV3InitiatorEngine::intent), feed the
//! fresh offer to `accept_offer`, then `build_proof` with the new PIN.

use std::fmt;
use std::sync::Arc;

use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3, PairingV3ErrorCode,
};
use crosspaste_core::text::take_utf16;

use super::key_schedule::{
    PairingSessionKeys, acceptor_confirmation, commit_mac, constant_time_equals,
    derive_session_keys, identity_signature_payload, initiator_confirmation, receipt_mac,
};
use super::spake2::{PakeContext, PakeError, Spake2PakeProvider};
use super::transcript_codec::{
    encode_intent_signature_payload, encode_offer_signature_payload, encode_pin_context,
    intent_hash, offer_hash, transcript_hash,
};
use super::{
    NONCE_SIZE, PAKE_SHARE_SIZE, PAKE_SHARE_UNCOMPRESSED_PREFIX, PIN_LENGTH, PROTOCOL_VERSION,
    PairingTranscript, PakeRole, REQUEST_ID_SIZE, SESSION_ID_SIZE, key_fingerprint,
};
use crate::SecureKeyPair;
use crate::key_pair::decode_public_key;
use crate::random_bytes;
use crate::signature::{sign_data, verify_data};

/// Frozen as empty until the first capability negotiation ships (matches the desktop service).
const NEGOTIATED_CAPABILITIES: [String; 0] = [];
const MAX_KEY_SIZE: usize = 256;
const MAX_SIGNATURE_SIZE: usize = 256;
/// In UTF-16 code units, as the Kotlin acceptor measures `initiatorDisplayName.length`.
const MAX_DISPLAY_NAME_LENGTH: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Created,
    IntentReady,
    OfferAccepted,
    ProofSent,
    PeerConfirmed,
    Trusted,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitiatorError {
    /// Called out of order (Kotlin `IllegalStateException`).
    InvalidState(&'static str),
    /// A caller-supplied argument is invalid (Kotlin `IllegalArgumentException`).
    InvalidArgument(&'static str),
    /// The acceptor's offer is refused with this code.
    Refused(PairingV3ErrorCode),
    /// SPAKE2 failed, e.g. a malformed acceptor share (Kotlin `PakeException`).
    Pake(PakeError),
}

impl fmt::Display for InitiatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidState(message) | Self::InvalidArgument(message) => f.write_str(message),
            Self::Refused(code) => write!(f, "offer refused: {code:?}"),
            Self::Pake(error) => write!(f, "PAKE failed: {error}"),
        }
    }
}

impl std::error::Error for InitiatorError {}

impl From<PakeError> for InitiatorError {
    fn from(error: PakeError) -> Self {
        Self::Pake(error)
    }
}

/// Not thread-safe: drive it from one task.
pub struct PairingV3InitiatorEngine {
    app_instance_id: String,
    secure_key_pair: Arc<SecureKeyPair>,
    pake_provider: Arc<Spake2PakeProvider>,
    phase: Phase,
    intent: Option<PairingIntentV3>,
    intent_hash: [u8; 32],
    offer: Option<PairingOfferV3>,
    offer_hash: [u8; 32],
    /// Present from a built proof until the pairing completes or fails.
    proof_state: Option<ProofState>,
}

struct ProofState {
    keys: PairingSessionKeys,
    transcript_hash: [u8; 32],
}

impl PairingV3InitiatorEngine {
    pub fn new(
        app_instance_id: String,
        secure_key_pair: Arc<SecureKeyPair>,
        pake_provider: Arc<Spake2PakeProvider>,
    ) -> Self {
        Self {
            app_instance_id,
            secure_key_pair,
            pake_provider,
            phase: Phase::Created,
            intent: None,
            intent_hash: [0; 32],
            offer: None,
            offer_hash: [0; 32],
            proof_state: None,
        }
    }

    /// The signed intent, for byte-identical retransmission on PIN rotation.
    pub fn intent(&self) -> Option<&PairingIntentV3> {
        self.intent.as_ref()
    }

    /// Session id from the accepted offer (empty before an offer is accepted).
    pub fn session_id(&self) -> &[u8] {
        self.offer.as_ref().map_or(&[], |o| &o.session_id)
    }

    pub fn token_generation(&self) -> i64 {
        self.offer.as_ref().map_or(0, |o| o.token_generation)
    }

    /// The acceptor's PIN expiry on the acceptor's clock; a display hint only.
    pub fn pin_expires_at(&self) -> i64 {
        self.offer.as_ref().map_or(0, |o| o.pin_expires_at)
    }

    /// The acceptor's long-term ECDH key; persist it once `verify_commit_ack` returns true.
    pub fn acceptor_crypt_public_key(&self) -> Option<&[u8]> {
        self.offer
            .as_ref()
            .map(|o| o.acceptor_crypt_public_key.as_slice())
    }

    pub fn acceptor_sign_public_key(&self) -> Option<&[u8]> {
        self.offer
            .as_ref()
            .map(|o| o.acceptor_sign_public_key.as_slice())
    }

    /// Short fingerprint of the acceptor's sign key, for display only.
    pub fn acceptor_key_fingerprint_display(&self) -> Option<String> {
        self.acceptor_sign_public_key()
            .map(|key| key_fingerprint::display(&key_fingerprint::of(key)).to_owned())
    }

    /// Builds and signs the intent for `target_app_instance_id`. Callable once per engine.
    pub fn create_intent(
        &mut self,
        target_app_instance_id: &str,
        display_name: &str,
    ) -> Result<PairingIntentV3, InitiatorError> {
        if self.phase != Phase::Created {
            return Err(InitiatorError::InvalidState("intent already created"));
        }
        if target_app_instance_id.is_empty() || target_app_instance_id == self.app_instance_id {
            return Err(InitiatorError::InvalidArgument(
                "invalid target app instance id",
            ));
        }
        let mut intent = PairingIntentV3 {
            protocol_version: PROTOCOL_VERSION,
            request_id: random_bytes(REQUEST_ID_SIZE),
            initiator_app_instance_id: self.app_instance_id.clone(),
            target_app_instance_id: target_app_instance_id.to_owned(),
            initiator_display_name: take_utf16(display_name, MAX_DISPLAY_NAME_LENGTH).to_owned(),
            initiator_sign_public_key: self.secure_key_pair.sign_public_key_bytes(),
            initiator_crypt_public_key: self.secure_key_pair.crypt_public_key_bytes(),
            initiator_nonce: random_bytes(NONCE_SIZE),
            supported_ciphersuites: vec![self.pake_provider.ciphersuite().to_owned()],
            signature: Vec::new(),
            initiator_tls_spki_sha256: None,
        };
        intent.signature = sign_data(
            &self.secure_key_pair.sign.secret,
            &encode_intent_signature_payload(&intent),
        );
        self.intent_hash = intent_hash(&intent);
        self.intent = Some(intent.clone());
        self.phase = Phase::IntentReady;
        Ok(intent)
    }

    /// Validates the acceptor's offer against the sent intent. May be called again with a
    /// fresh offer after PIN rotation, which resets any in-flight proof.
    pub fn accept_offer(&mut self, offer: PairingOfferV3) -> Result<(), InitiatorError> {
        if !matches!(
            self.phase,
            Phase::IntentReady | Phase::OfferAccepted | Phase::ProofSent
        ) {
            return Err(InitiatorError::InvalidState(
                "engine cannot accept an offer in this phase",
            ));
        }
        let intent = self
            .intent
            .as_ref()
            .expect("intent exists after IntentReady");
        validate_offer(intent, &self.intent_hash, &offer).map_err(InitiatorError::Refused)?;
        // A rotated offer must belong to the session created by the first offer.
        if let Some(previous) = &self.offer
            && previous.session_id != offer.session_id
        {
            return Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingTranscriptMismatch,
            ));
        }
        self.proof_state = None;
        self.offer_hash = offer_hash(&offer);
        self.offer = Some(offer);
        self.phase = Phase::OfferAccepted;
        Ok(())
    }

    /// Runs SPAKE2 with the user-entered PIN and builds the proof. The engine keeps no copy of
    /// `pin`; clearing the caller's buffer is the caller's job.
    pub fn build_proof(&mut self, pin: &str) -> Result<PairingProofV3, InitiatorError> {
        if self.phase != Phase::OfferAccepted {
            return Err(InitiatorError::InvalidState(
                "no accepted offer to prove against",
            ));
        }
        if pin.len() != PIN_LENGTH || !pin.bytes().all(|b| b.is_ascii_digit()) {
            return Err(InitiatorError::InvalidArgument("PIN must be 6 digits"));
        }
        let intent = self
            .intent
            .as_ref()
            .expect("intent exists after IntentReady");
        let offer = self
            .offer
            .as_ref()
            .expect("offer exists after OfferAccepted");
        let own_sign_public_key = self.secure_key_pair.sign_public_key_bytes();
        let own_crypt_public_key = self.secure_key_pair.crypt_public_key_bytes();
        let pin_context = encode_pin_context(
            &offer.session_id,
            offer.token_generation,
            &offer.acceptor_app_instance_id,
            &self.app_instance_id,
            &offer.acceptor_sign_public_key,
            &offer.acceptor_crypt_public_key,
            &own_sign_public_key,
            &own_crypt_public_key,
        );
        let context = PakeContext::new(
            &offer.session_id,
            self.app_instance_id.clone(),
            offer.acceptor_app_instance_id.clone(),
            pin_context,
        )?;
        let pake_session = self
            .pake_provider
            .create_session(PakeRole::Initiator, pin, &context)?;
        let local_share = pake_session.local_share();
        let shared_secret = pake_session.derive_shared_secret(&offer.acceptor_pake_share)?;
        let transcript = PairingTranscript {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: offer.selected_ciphersuite.clone(),
            session_id: offer.session_id.clone(),
            token_generation: offer.token_generation,
            initiator_app_instance_id: self.app_instance_id.clone(),
            acceptor_app_instance_id: offer.acceptor_app_instance_id.clone(),
            initiator_nonce: intent.initiator_nonce.clone(),
            acceptor_nonce: offer.acceptor_nonce.clone(),
            initiator_sign_public_key: own_sign_public_key,
            initiator_crypt_public_key: own_crypt_public_key,
            acceptor_sign_public_key: offer.acceptor_sign_public_key.clone(),
            acceptor_crypt_public_key: offer.acceptor_crypt_public_key.clone(),
            initiator_pake_share: local_share.to_vec(),
            acceptor_pake_share: offer.acceptor_pake_share.clone(),
            intent_hash: self.intent_hash.to_vec(),
            offer_hash: self.offer_hash.to_vec(),
            negotiated_capabilities: NEGOTIATED_CAPABILITIES.to_vec(),
        };
        let hash = transcript_hash(&transcript);
        let keys = derive_session_keys(&hash, shared_secret.as_slice());
        let proof = PairingProofV3 {
            session_id: offer.session_id.clone(),
            token_generation: offer.token_generation,
            initiator_pake_share: local_share.to_vec(),
            transcript_hash: hash.to_vec(),
            initiator_key_confirmation: initiator_confirmation(&keys, &hash).to_vec(),
            initiator_identity_signature: sign_data(
                &self.secure_key_pair.sign.secret,
                &identity_signature_payload(PakeRole::Initiator, &hash),
            ),
        };
        self.proof_state = Some(ProofState {
            keys,
            transcript_hash: hash,
        });
        self.phase = Phase::ProofSent;
        Ok(proof)
    }

    /// Verifies the acceptor's key confirmation and identity signature. `false` is a hard
    /// failure: the engine fails and the pairing must not proceed.
    pub fn verify_proof_response(
        &mut self,
        response: &PairingProofResponseV3,
    ) -> Result<bool, InitiatorError> {
        if self.phase != Phase::ProofSent {
            return Err(InitiatorError::InvalidState("no proof in flight"));
        }
        let offer = self
            .offer
            .as_ref()
            .expect("offer exists after OfferAccepted");
        let state = self
            .proof_state
            .as_ref()
            .expect("proof state exists after ProofSent");
        let hash = &state.transcript_hash;
        let valid = response.session_id == offer.session_id
            && response.transcript_hash == hash
            && constant_time_equals(
                &acceptor_confirmation(&state.keys, hash),
                &response.acceptor_key_confirmation,
            )
            && decode_public_key(&offer.acceptor_sign_public_key).is_ok_and(|key| {
                verify_data(
                    &key,
                    &response.acceptor_identity_signature,
                    &identity_signature_payload(PakeRole::Acceptor, hash),
                )
            });
        if valid {
            self.phase = Phase::PeerConfirmed;
        } else {
            self.fail();
        }
        Ok(valid)
    }

    /// Deterministic commit message; safe to rebuild for bounded retries.
    pub fn build_commit(&self) -> Result<PairingCommitV3, InitiatorError> {
        if self.phase != Phase::PeerConfirmed {
            return Err(InitiatorError::InvalidState("peer is not confirmed"));
        }
        let offer = self
            .offer
            .as_ref()
            .expect("offer exists after OfferAccepted");
        let state = self
            .proof_state
            .as_ref()
            .expect("proof state exists after ProofSent");
        Ok(PairingCommitV3 {
            session_id: offer.session_id.clone(),
            transcript_hash: state.transcript_hash.to_vec(),
            commit_mac: commit_mac(&state.keys, &state.transcript_hash).to_vec(),
        })
    }

    /// Verifies the acceptor's commit receipt. `true` completes the pairing.
    pub fn verify_commit_ack(&mut self, ack: &PairingCommitAckV3) -> Result<bool, InitiatorError> {
        if self.phase != Phase::PeerConfirmed {
            return Err(InitiatorError::InvalidState("no commit in flight"));
        }
        let offer = self
            .offer
            .as_ref()
            .expect("offer exists after OfferAccepted");
        let state = self
            .proof_state
            .as_ref()
            .expect("proof state exists after ProofSent");
        let hash = &state.transcript_hash;
        let valid = ack.session_id == offer.session_id
            && ack.transcript_hash == hash
            && constant_time_equals(&receipt_mac(&state.keys, hash), &ack.receipt_mac);
        if valid {
            self.phase = Phase::Trusted;
            self.proof_state = None;
        } else {
            self.fail();
        }
        Ok(valid)
    }

    /// Advisory cancel for the current session, if one exists.
    pub fn build_cancel(&self) -> Option<PairingCancelV3> {
        self.offer.as_ref().map(|o| PairingCancelV3 {
            session_id: o.session_id.clone(),
        })
    }

    /// Clears key material; the engine is unusable afterwards. Dropping it also clears them.
    pub fn destroy(&mut self) {
        self.fail();
    }

    fn fail(&mut self) {
        self.proof_state = None;
        self.phase = Phase::Failed;
    }
}

fn validate_offer(
    intent: &PairingIntentV3,
    intent_hash: &[u8; 32],
    offer: &PairingOfferV3,
) -> Result<(), PairingV3ErrorCode> {
    if offer.protocol_version != PROTOCOL_VERSION {
        return Err(PairingV3ErrorCode::PairingVersionUnsupported);
    }
    if !intent
        .supported_ciphersuites
        .contains(&offer.selected_ciphersuite)
    {
        return Err(PairingV3ErrorCode::PairingCiphersuiteUnsupported);
    }
    if offer.session_id.len() != SESSION_ID_SIZE
        || offer.acceptor_nonce.len() != NONCE_SIZE
        || offer.token_generation < 1
        || !is_canonical_pake_share(&offer.acceptor_pake_share)
        || offer.request_hash != intent_hash
        || offer.initiator_app_instance_id != intent.initiator_app_instance_id
        || offer.acceptor_app_instance_id != intent.target_app_instance_id
    {
        return Err(PairingV3ErrorCode::PairingTranscriptMismatch);
    }
    let sizes_valid = (1..=MAX_KEY_SIZE).contains(&offer.acceptor_sign_public_key.len())
        && (1..=MAX_KEY_SIZE).contains(&offer.acceptor_crypt_public_key.len())
        && (1..=MAX_SIGNATURE_SIZE).contains(&offer.signature.len());
    let signature_valid = sizes_valid
        && decode_public_key(&offer.acceptor_crypt_public_key).is_ok()
        && decode_public_key(&offer.acceptor_sign_public_key).is_ok_and(|key| {
            verify_data(
                &key,
                &offer.signature,
                &encode_offer_signature_payload(offer),
            )
        });
    if !signature_valid {
        return Err(PairingV3ErrorCode::PairingIdentityInvalid);
    }
    Ok(())
}

fn is_canonical_pake_share(share: &[u8]) -> bool {
    share.len() == PAKE_SHARE_SIZE && share[0] == PAKE_SHARE_UNCOMPRESSED_PREFIX
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::PIN_SECRET_SIZE;
    use crate::pairing::pin_generator::derive_pin;
    use crate::pairing::spake2::Spake2Session;

    const INITIATOR_ID: &str = "initiator-app";
    const ACCEPTOR_ID: &str = "acceptor-app";

    fn provider() -> Arc<Spake2PakeProvider> {
        Arc::new(Spake2PakeProvider::new())
    }

    fn new_engine(key_pair: &Arc<SecureKeyPair>) -> PairingV3InitiatorEngine {
        PairingV3InitiatorEngine::new(INITIATOR_ID.into(), key_pair.clone(), provider())
    }

    /// Minimal scripted acceptor (Kotlin `ScriptedAcceptor`): verifies what the real acceptor
    /// verifies and produces byte-exact messages, without session store or timers.
    struct ScriptedAcceptor {
        key_pair: SecureKeyPair,
        session_id: Vec<u8>,
        nonce: Vec<u8>,
        token_generation: i64,
        intent: Option<PairingIntentV3>,
        pake_session: Option<Spake2Session>,
        offer: Option<PairingOfferV3>,
        proof_state: Option<ProofState>,
        displayed_pin: String,
    }

    impl ScriptedAcceptor {
        fn new(key_pair: SecureKeyPair) -> Self {
            Self {
                key_pair,
                session_id: random_bytes(SESSION_ID_SIZE),
                nonce: random_bytes(NONCE_SIZE),
                token_generation: 0,
                intent: None,
                pake_session: None,
                offer: None,
                proof_state: None,
                displayed_pin: String::new(),
            }
        }

        /// Answers an intent with the next token generation (a re-sent intent rotates).
        fn handle_intent(&mut self, intent: &PairingIntentV3) -> PairingOfferV3 {
            let initiator_sign_key = decode_public_key(&intent.initiator_sign_public_key).unwrap();
            assert!(
                verify_data(
                    &initiator_sign_key,
                    &intent.signature,
                    &encode_intent_signature_payload(intent)
                ),
                "intent signature must verify"
            );
            self.token_generation += 1;
            let own_sign = self.key_pair.sign_public_key_bytes();
            let own_crypt = self.key_pair.crypt_public_key_bytes();
            let pin_context = encode_pin_context(
                &self.session_id,
                self.token_generation,
                ACCEPTOR_ID,
                &intent.initiator_app_instance_id,
                &own_sign,
                &own_crypt,
                &intent.initiator_sign_public_key,
                &intent.initiator_crypt_public_key,
            );
            self.displayed_pin =
                derive_pin(&random_bytes(PIN_SECRET_SIZE), &pin_context).to_string();
            let context = PakeContext::new(
                &self.session_id,
                intent.initiator_app_instance_id.clone(),
                ACCEPTOR_ID.into(),
                pin_context,
            )
            .unwrap();
            let session = provider()
                .create_session(PakeRole::Acceptor, &self.displayed_pin, &context)
                .unwrap();
            let mut offer = PairingOfferV3 {
                protocol_version: PROTOCOL_VERSION,
                selected_ciphersuite: intent.supported_ciphersuites[0].clone(),
                session_id: self.session_id.clone(),
                request_hash: intent_hash(intent).to_vec(),
                token_generation: self.token_generation,
                pin_expires_at: 1_700_000_000_000,
                initiator_app_instance_id: intent.initiator_app_instance_id.clone(),
                acceptor_app_instance_id: ACCEPTOR_ID.into(),
                acceptor_sign_public_key: own_sign,
                acceptor_crypt_public_key: own_crypt,
                acceptor_nonce: self.nonce.clone(),
                acceptor_pake_share: session.local_share().to_vec(),
                signature: Vec::new(),
                acceptor_tls_spki_sha256: None,
            };
            offer.signature = sign_data(
                &self.key_pair.sign.secret,
                &encode_offer_signature_payload(&offer),
            );
            self.intent = Some(intent.clone());
            self.pake_session = Some(session);
            self.offer = Some(offer.clone());
            offer
        }

        fn handle_proof(&mut self, proof: &PairingProofV3) -> PairingProofResponseV3 {
            let intent = self.intent.as_ref().unwrap();
            let offer = self.offer.as_ref().unwrap();
            let shared_secret = self
                .pake_session
                .as_ref()
                .unwrap()
                .derive_shared_secret(&proof.initiator_pake_share)
                .unwrap();
            let hash = transcript_hash(&PairingTranscript {
                protocol_version: PROTOCOL_VERSION,
                selected_ciphersuite: offer.selected_ciphersuite.clone(),
                session_id: self.session_id.clone(),
                token_generation: self.token_generation,
                initiator_app_instance_id: intent.initiator_app_instance_id.clone(),
                acceptor_app_instance_id: ACCEPTOR_ID.into(),
                initiator_nonce: intent.initiator_nonce.clone(),
                acceptor_nonce: self.nonce.clone(),
                initiator_sign_public_key: intent.initiator_sign_public_key.clone(),
                initiator_crypt_public_key: intent.initiator_crypt_public_key.clone(),
                acceptor_sign_public_key: offer.acceptor_sign_public_key.clone(),
                acceptor_crypt_public_key: offer.acceptor_crypt_public_key.clone(),
                initiator_pake_share: proof.initiator_pake_share.clone(),
                acceptor_pake_share: offer.acceptor_pake_share.clone(),
                intent_hash: intent_hash(intent).to_vec(),
                offer_hash: offer_hash(offer).to_vec(),
                negotiated_capabilities: vec![],
            });
            assert_eq!(
                hash.as_slice(),
                proof.transcript_hash,
                "transcript hashes must agree"
            );
            let keys = derive_session_keys(&hash, shared_secret.as_slice());
            assert!(
                constant_time_equals(
                    &initiator_confirmation(&keys, &hash),
                    &proof.initiator_key_confirmation
                ),
                "initiator key confirmation must verify"
            );
            let initiator_sign_key = decode_public_key(&intent.initiator_sign_public_key).unwrap();
            assert!(
                verify_data(
                    &initiator_sign_key,
                    &proof.initiator_identity_signature,
                    &identity_signature_payload(PakeRole::Initiator, &hash)
                ),
                "initiator identity signature must verify"
            );
            let response = PairingProofResponseV3 {
                session_id: self.session_id.clone(),
                transcript_hash: hash.to_vec(),
                acceptor_key_confirmation: acceptor_confirmation(&keys, &hash).to_vec(),
                acceptor_identity_signature: sign_data(
                    &self.key_pair.sign.secret,
                    &identity_signature_payload(PakeRole::Acceptor, &hash),
                ),
            };
            self.proof_state = Some(ProofState {
                keys,
                transcript_hash: hash,
            });
            response
        }

        /// The shared-secret confirmation check the real acceptor performs on a proof.
        fn proof_confirmation_matches(&self, proof: &PairingProofV3) -> bool {
            let shared_secret = self
                .pake_session
                .as_ref()
                .unwrap()
                .derive_shared_secret(&proof.initiator_pake_share)
                .unwrap();
            let keys = derive_session_keys(&proof.transcript_hash, shared_secret.as_slice());
            constant_time_equals(
                &initiator_confirmation(&keys, &proof.transcript_hash),
                &proof.initiator_key_confirmation,
            )
        }

        fn handle_commit(&self, commit: &PairingCommitV3) -> PairingCommitAckV3 {
            let state = self.proof_state.as_ref().unwrap();
            let hash = &state.transcript_hash;
            assert_eq!(hash.as_slice(), commit.transcript_hash);
            assert!(
                constant_time_equals(&commit_mac(&state.keys, hash), &commit.commit_mac),
                "commit MAC must verify"
            );
            PairingCommitAckV3 {
                session_id: self.session_id.clone(),
                transcript_hash: hash.to_vec(),
                receipt_mac: receipt_mac(&state.keys, hash).to_vec(),
            }
        }
    }

    fn keys() -> Arc<SecureKeyPair> {
        Arc::new(SecureKeyPair::generate())
    }

    /// An engine with an accepted offer from a fresh scripted acceptor.
    fn offer_accepted() -> (PairingV3InitiatorEngine, ScriptedAcceptor) {
        let mut engine = new_engine(&keys());
        let mut acceptor = ScriptedAcceptor::new(SecureKeyPair::generate());
        let intent = engine.create_intent(ACCEPTOR_ID, "Desktop").unwrap();
        engine
            .accept_offer(acceptor.handle_intent(&intent))
            .unwrap();
        (engine, acceptor)
    }

    #[test]
    fn happy_path_end_to_end() {
        let mut engine = new_engine(&keys());
        let acceptor_keys = SecureKeyPair::generate();
        let mut acceptor = ScriptedAcceptor::new(acceptor_keys.clone());

        let intent = engine.create_intent(ACCEPTOR_ID, "Desktop").unwrap();
        assert_eq!(intent.protocol_version, PROTOCOL_VERSION);
        assert_eq!(intent.initiator_app_instance_id, INITIATOR_ID);
        assert_eq!(engine.intent(), Some(&intent));

        engine
            .accept_offer(acceptor.handle_intent(&intent))
            .unwrap();
        assert_eq!(engine.token_generation(), 1);
        assert_eq!(engine.session_id(), acceptor.session_id);

        let proof = engine.build_proof(&acceptor.displayed_pin).unwrap();
        let response = acceptor.handle_proof(&proof);
        assert!(engine.verify_proof_response(&response).unwrap());

        let ack = acceptor.handle_commit(&engine.build_commit().unwrap());
        assert!(engine.verify_commit_ack(&ack).unwrap());

        assert_eq!(
            engine.acceptor_crypt_public_key(),
            Some(acceptor_keys.crypt_public_key_bytes().as_slice())
        );
        assert_eq!(
            engine.acceptor_sign_public_key(),
            Some(acceptor_keys.sign_public_key_bytes().as_slice())
        );
        assert_eq!(engine.acceptor_key_fingerprint_display().unwrap().len(), 8);
    }

    #[test]
    fn wrong_pin_fails_acceptor_side_confirmation() {
        let (mut engine, acceptor) = offer_accepted();
        let mut wrong_pin = acceptor.displayed_pin.clone().into_bytes();
        wrong_pin[5] = if wrong_pin[5] == b'9' {
            b'0'
        } else {
            wrong_pin[5] + 1
        };
        let proof = engine
            .build_proof(std::str::from_utf8(&wrong_pin).unwrap())
            .unwrap();
        assert!(!acceptor.proof_confirmation_matches(&proof));
    }

    fn refused(tamper: impl FnOnce(&mut PairingOfferV3)) -> Result<(), InitiatorError> {
        let mut engine = new_engine(&keys());
        let mut acceptor = ScriptedAcceptor::new(SecureKeyPair::generate());
        let mut offer =
            acceptor.handle_intent(&engine.create_intent(ACCEPTOR_ID, "Desktop").unwrap());
        tamper(&mut offer);
        engine.accept_offer(offer)
    }

    #[test]
    fn offer_with_tampered_signature_is_refused() {
        assert_eq!(
            refused(|o| o.signature[8] = o.signature[8].wrapping_add(1)),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingIdentityInvalid
            ))
        );
    }

    #[test]
    fn offer_with_wrong_request_hash_is_refused() {
        assert_eq!(
            refused(|o| o.request_hash = vec![0x7F; 32]),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingTranscriptMismatch
            ))
        );
    }

    #[test]
    fn offer_with_unsupported_ciphersuite_is_refused() {
        assert_eq!(
            refused(|o| o.selected_ciphersuite = "NOT-A-REAL-SUITE".into()),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingCiphersuiteUnsupported
            ))
        );
    }

    #[test]
    fn offer_with_bad_shape_or_version_is_refused() {
        assert_eq!(
            refused(|o| o.protocol_version = 2),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingVersionUnsupported
            ))
        );
        assert_eq!(
            refused(|o| o.token_generation = 0),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingTranscriptMismatch
            ))
        );
        assert_eq!(
            refused(|o| o.acceptor_pake_share[0] = 0x02),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingTranscriptMismatch
            ))
        );
        assert_eq!(
            refused(|o| o.acceptor_app_instance_id = "someone-else".into()),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingTranscriptMismatch
            ))
        );
        assert_eq!(
            refused(|o| o.acceptor_crypt_public_key = vec![1; 91]),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingIdentityInvalid
            ))
        );
        // Out-of-range sizes are refused before any decoding.
        for tamper in [
            (|o: &mut PairingOfferV3| o.acceptor_sign_public_key.clear()) as fn(&mut _),
            |o| o.acceptor_crypt_public_key = vec![1; MAX_KEY_SIZE + 1],
            |o| o.signature = vec![1; MAX_SIGNATURE_SIZE + 1],
            |o| o.signature.clear(),
        ] {
            assert_eq!(
                refused(tamper),
                Err(InitiatorError::Refused(
                    PairingV3ErrorCode::PairingIdentityInvalid
                ))
            );
        }
    }

    #[test]
    fn signed_offer_with_an_off_curve_share_fails_the_pake() {
        let mut engine = new_engine(&keys());
        let mut acceptor = ScriptedAcceptor::new(SecureKeyPair::generate());
        let mut offer =
            acceptor.handle_intent(&engine.create_intent(ACCEPTOR_ID, "Desktop").unwrap());
        // Canonical shape (0x04 prefix, 65 bytes) but not a curve point, properly signed.
        offer.acceptor_pake_share = [&[0x04][..], &[0xFF; 64][..]].concat();
        offer.signature = sign_data(
            &acceptor.key_pair.sign.secret,
            &encode_offer_signature_payload(&offer),
        );
        engine.accept_offer(offer).unwrap();
        assert!(matches!(
            engine.build_proof(&acceptor.displayed_pin),
            Err(InitiatorError::Pake(_))
        ));
    }

    #[test]
    fn tampered_proof_response_fails_hard() {
        let (mut engine, mut acceptor) = offer_accepted();
        let proof = engine.build_proof(&acceptor.displayed_pin).unwrap();
        let mut response = acceptor.handle_proof(&proof);
        response.acceptor_key_confirmation[0] ^= 1;
        assert!(!engine.verify_proof_response(&response).unwrap());
        // The engine has failed: committing is impossible.
        assert!(matches!(
            engine.build_commit(),
            Err(InitiatorError::InvalidState(_))
        ));
    }

    #[test]
    fn proof_response_with_foreign_identity_signature_fails() {
        let (mut engine, mut acceptor) = offer_accepted();
        let proof = engine.build_proof(&acceptor.displayed_pin).unwrap();
        let mut response = acceptor.handle_proof(&proof);
        response.acceptor_identity_signature = sign_data(
            &SecureKeyPair::generate().sign.secret,
            &identity_signature_payload(PakeRole::Acceptor, &proof.transcript_hash),
        );
        assert!(!engine.verify_proof_response(&response).unwrap());
    }

    #[test]
    fn tampered_commit_ack_is_rejected() {
        let (mut engine, mut acceptor) = offer_accepted();
        let proof = engine.build_proof(&acceptor.displayed_pin).unwrap();
        assert!(
            engine
                .verify_proof_response(&acceptor.handle_proof(&proof))
                .unwrap()
        );
        let mut ack = acceptor.handle_commit(&engine.build_commit().unwrap());
        ack.receipt_mac[0] ^= 1;
        assert!(!engine.verify_commit_ack(&ack).unwrap());
    }

    #[test]
    fn rotated_offer_must_keep_session_id() {
        let mut engine = new_engine(&keys());
        let acceptor_keys = SecureKeyPair::generate();
        let mut acceptor = ScriptedAcceptor::new(acceptor_keys.clone());
        let mut other_acceptor = ScriptedAcceptor::new(acceptor_keys);

        let intent = engine.create_intent(ACCEPTOR_ID, "Desktop").unwrap();
        engine
            .accept_offer(acceptor.handle_intent(&intent))
            .unwrap();
        assert_eq!(
            engine.accept_offer(other_acceptor.handle_intent(&intent)),
            Err(InitiatorError::Refused(
                PairingV3ErrorCode::PairingTranscriptMismatch
            ))
        );
    }

    #[test]
    fn pin_rotation_completes_with_the_new_pin() {
        let (mut engine, mut acceptor) = offer_accepted();
        // A proof for generation 1 is in flight, then the PIN expires and the intent is re-sent.
        engine.build_proof(&acceptor.displayed_pin).unwrap();
        let resent = engine.intent().unwrap().clone();
        engine
            .accept_offer(acceptor.handle_intent(&resent))
            .unwrap();
        assert_eq!(engine.token_generation(), 2);

        let proof = engine.build_proof(&acceptor.displayed_pin).unwrap();
        assert_eq!(proof.token_generation, 2);
        assert!(
            engine
                .verify_proof_response(&acceptor.handle_proof(&proof))
                .unwrap()
        );
        let ack = acceptor.handle_commit(&engine.build_commit().unwrap());
        assert!(engine.verify_commit_ack(&ack).unwrap());
    }

    #[test]
    fn invalid_pin_shape_is_rejected_locally() {
        let (mut engine, _acceptor) = offer_accepted();
        for pin in ["12345", "12345a", "1234567", "١٢٣٤٥٦"] {
            assert_eq!(
                engine.build_proof(pin),
                Err(InitiatorError::InvalidArgument("PIN must be 6 digits"))
            );
        }
    }

    #[test]
    fn calls_out_of_order_are_invalid_state() {
        let mut engine = new_engine(&keys());
        assert!(matches!(
            engine.build_proof("123456"),
            Err(InitiatorError::InvalidState(_))
        ));
        assert_eq!(
            engine.create_intent(INITIATOR_ID, "Desktop"),
            Err(InitiatorError::InvalidArgument(
                "invalid target app instance id"
            ))
        );
        engine.create_intent(ACCEPTOR_ID, "Desktop").unwrap();
        assert!(matches!(
            engine.create_intent(ACCEPTOR_ID, "Desktop"),
            Err(InitiatorError::InvalidState(_))
        ));
        assert!(engine.build_cancel().is_none());
        assert!(matches!(
            engine.build_commit(),
            Err(InitiatorError::InvalidState(_))
        ));

        let mut fresh = new_engine(&keys());
        let mut acceptor = ScriptedAcceptor::new(SecureKeyPair::generate());
        let offer = acceptor.handle_intent(&engine.intent().unwrap().clone());
        assert!(matches!(
            fresh.accept_offer(offer),
            Err(InitiatorError::InvalidState(_))
        ));

        let (mut engine, acceptor) = offer_accepted();
        assert!(matches!(
            engine.build_commit(),
            Err(InitiatorError::InvalidState(_))
        ));
        let proof = engine.build_proof(&acceptor.displayed_pin).unwrap();
        assert!(matches!(
            engine.build_commit(),
            Err(InitiatorError::InvalidState(_))
        ));
        let ack = PairingCommitAckV3 {
            session_id: proof.session_id.clone(),
            transcript_hash: proof.transcript_hash.clone(),
            receipt_mac: vec![0; 32],
        };
        assert!(matches!(
            engine.verify_commit_ack(&ack),
            Err(InitiatorError::InvalidState(_))
        ));

        let (mut engine, _acceptor) = offer_accepted();
        assert!(engine.build_cancel().is_some());
        engine.destroy();
        assert!(matches!(
            engine.build_proof("123456"),
            Err(InitiatorError::InvalidState(_))
        ));
    }

    #[test]
    fn display_name_is_truncated_to_128_utf16_units() {
        assert_eq!(take_utf16("abc", 2), "ab");
        assert_eq!(take_utf16("a😀b", 2), "a");
        assert_eq!(take_utf16("a😀b", 3), "a😀");

        let mut engine = new_engine(&keys());
        let long = "😀".repeat(100);
        let intent = engine.create_intent(ACCEPTOR_ID, &long).unwrap();
        assert_eq!(intent.initiator_display_name.encode_utf16().count(), 128);
    }
}
