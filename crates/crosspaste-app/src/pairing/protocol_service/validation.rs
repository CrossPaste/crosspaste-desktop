use crosspaste_core::dto::pairing_v3::{
    PairingCommitV3, PairingIntentV3, PairingOfferV3, PairingProofV3, PairingV3ErrorCode,
};
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::pairing::transcript_codec::encode_offer_signature_payload;
use crosspaste_crypto::pairing::{
    NONCE_SIZE, PAKE_SHARE_SIZE, PAKE_SHARE_UNCOMPRESSED_PREFIX, PROTOCOL_VERSION,
    PairingTranscript, PakeRole, REQUEST_ID_SIZE, SESSION_ID_SIZE,
};
use crosspaste_crypto::signature::verify_data;
use crosspaste_crypto::tls_identity::SPKI_SHA256_LEN;

use super::{MAX_DISPLAY_NAME_LENGTH, PairingProtocolV3Service};
use crate::device::is_same_app_instance_id;
use crate::net::client_api::ClientApiError;
use crate::pairing::error_mapping::pairing_v3_error_code_of;
use crate::pairing::session::PairingSession;
use crate::pairing::session_state::PairingSessionState::{self, *};

use PairingV3ErrorCode::*;

const HASH_SIZE: usize = 32;
const MAC_SIZE: usize = 32;
const MAX_KEY_SIZE: usize = 256;
const MAX_SIGNATURE_SIZE: usize = 256;
/// Lengths in UTF-16 code units, as Kotlin's `String.length`.
const MAX_APP_INSTANCE_ID_LENGTH: usize = 64;
const MAX_CIPHERSUITES: usize = 8;
const MAX_CIPHERSUITE_LENGTH: usize = 64;

impl PairingProtocolV3Service {
    pub(super) fn build_transcript(
        &self,
        session: &PairingSession,
        initiator_pake_share: &[u8],
        acceptor_pake_share: &[u8],
    ) -> PairingTranscript {
        let key_pair = self.secure_store.secure_key_pair();
        let own = (
            self.app_info.app_instance_id.clone(),
            session.local_nonce.clone(),
            key_pair.sign_public_key_bytes(),
            key_pair.crypt_public_key_bytes(),
        );
        let peer = (
            session.peer_app_instance_id.clone(),
            session.peer_nonce.clone(),
            session.peer_sign_public_key.clone(),
            session.peer_crypt_public_key.clone(),
        );
        let (initiator, acceptor) = match session.role {
            PakeRole::Acceptor => (peer, own),
            PakeRole::Initiator => (own, peer),
        };
        PairingTranscript {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: session.selected_ciphersuite.clone(),
            session_id: session.session_id_bytes.clone(),
            token_generation: session.token_generation,
            initiator_app_instance_id: initiator.0,
            acceptor_app_instance_id: acceptor.0,
            initiator_nonce: initiator.1,
            acceptor_nonce: acceptor.1,
            initiator_sign_public_key: initiator.2,
            initiator_crypt_public_key: initiator.3,
            acceptor_sign_public_key: acceptor.2,
            acceptor_crypt_public_key: acceptor.3,
            initiator_pake_share: initiator_pake_share.to_vec(),
            acceptor_pake_share: acceptor_pake_share.to_vec(),
            intent_hash: session
                .intent_hash
                .clone()
                .expect("session without intent hash"),
            offer_hash: session
                .offer_hash
                .clone()
                .expect("session without offer hash"),
            negotiated_capabilities: session.negotiated_capabilities.clone(),
        }
    }

    pub(super) fn validate_intent_shape(
        &self,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
    ) -> Result<(), PairingV3ErrorCode> {
        let initiator_id_len = utf16_len(&intent.initiator_app_instance_id);
        let identity_invalid = intent.target_app_instance_id != self.app_info.app_instance_id
            || intent.initiator_app_instance_id != caller_app_instance_id
            || initiator_id_len == 0
            || initiator_id_len > MAX_APP_INSTANCE_ID_LENGTH
            || is_same_app_instance_id(
                &self.app_info.app_instance_id,
                &intent.initiator_app_instance_id,
            )
            || intent.request_id.len() != REQUEST_ID_SIZE
            || intent.initiator_nonce.len() != NONCE_SIZE
            || utf16_len(&intent.initiator_display_name) > MAX_DISPLAY_NAME_LENGTH
            || !(1..=MAX_KEY_SIZE).contains(&intent.initiator_sign_public_key.len())
            || !(1..=MAX_KEY_SIZE).contains(&intent.initiator_crypt_public_key.len())
            || !(1..=MAX_SIGNATURE_SIZE).contains(&intent.signature.len())
            || intent
                .initiator_tls_spki_sha256
                .as_ref()
                .is_some_and(|spki| spki.len() != SPKI_SHA256_LEN);
        if identity_invalid {
            return Err(PairingIdentityInvalid);
        }
        if intent.supported_ciphersuites.is_empty()
            || intent.supported_ciphersuites.len() > MAX_CIPHERSUITES
            || intent
                .supported_ciphersuites
                .iter()
                .any(|suite| utf16_len(suite) > MAX_CIPHERSUITE_LENGTH)
        {
            return Err(PairingCiphersuiteUnsupported);
        }
        Ok(())
    }
}

pub(super) fn validate_proof_shape(proof: &PairingProofV3) -> Result<(), PairingV3ErrorCode> {
    if proof.session_id.len() != SESSION_ID_SIZE {
        return Err(PairingSessionNotFound);
    }
    if proof.token_generation < 1 {
        return Err(PairingPinExpired);
    }
    if !is_canonical_pake_share(&proof.initiator_pake_share)
        || proof.transcript_hash.len() != HASH_SIZE
        || proof.initiator_key_confirmation.len() != MAC_SIZE
        || !(1..=MAX_SIGNATURE_SIZE).contains(&proof.initiator_identity_signature.len())
    {
        return Err(PairingProofInvalid);
    }
    Ok(())
}

pub(super) fn validate_commit_shape(commit: &PairingCommitV3) -> Result<(), PairingV3ErrorCode> {
    if commit.session_id.len() != SESSION_ID_SIZE {
        return Err(PairingSessionNotFound);
    }
    if commit.transcript_hash.len() != HASH_SIZE || commit.commit_mac.len() != MAC_SIZE {
        return Err(PairingProofInvalid);
    }
    Ok(())
}

fn is_canonical_pake_share(share: &[u8]) -> bool {
    share.len() == PAKE_SHARE_SIZE && share[0] == PAKE_SHARE_UNCOMPRESSED_PREFIX
}

/// The v3 error code the acceptor answered with, if any. Without one the failure is a
/// transport failure.
pub(super) fn refusal_code(failure: &ClientApiError) -> Option<PairingV3ErrorCode> {
    failure.error_code().and_then(pairing_v3_error_code_of)
}

/// The initiator's checks of an offer against the intent it answers.
pub(super) fn validate_offer(
    intent: &PairingIntentV3,
    intent_hash: &[u8; 32],
    offer: &PairingOfferV3,
) -> Result<(), PairingV3ErrorCode> {
    if offer.protocol_version != PROTOCOL_VERSION {
        return Err(PairingVersionUnsupported);
    }
    if !intent
        .supported_ciphersuites
        .contains(&offer.selected_ciphersuite)
    {
        return Err(PairingCiphersuiteUnsupported);
    }
    if offer.session_id.len() != SESSION_ID_SIZE
        || offer.acceptor_nonce.len() != NONCE_SIZE
        || offer.token_generation < 1
        || !is_canonical_pake_share(&offer.acceptor_pake_share)
        || offer.request_hash != intent_hash
        || offer.initiator_app_instance_id != intent.initiator_app_instance_id
        || offer.acceptor_app_instance_id != intent.target_app_instance_id
    {
        return Err(PairingTranscriptMismatch);
    }
    if !(1..=MAX_KEY_SIZE).contains(&offer.acceptor_sign_public_key.len())
        || !(1..=MAX_KEY_SIZE).contains(&offer.acceptor_crypt_public_key.len())
        || !(1..=MAX_SIGNATURE_SIZE).contains(&offer.signature.len())
    {
        return Err(PairingIdentityInvalid);
    }
    let signature_valid = decode_public_key(&offer.acceptor_crypt_public_key).is_ok()
        && decode_public_key(&offer.acceptor_sign_public_key).is_ok_and(|key| {
            verify_data(
                &key,
                &offer.signature,
                &encode_offer_signature_payload(offer),
            )
        });
    if !signature_valid {
        return Err(PairingIdentityInvalid);
    }
    Ok(())
}

pub(super) fn state_refusal_code(state: PairingSessionState) -> PairingV3ErrorCode {
    match state {
        Rejected => PairingRejected,
        Cancelled => PairingCancelled,
        Expired => PairingSessionExpired,
        Trusted | Failed => PairingSessionConsumed,
        _ => PairingInvalidState,
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}
