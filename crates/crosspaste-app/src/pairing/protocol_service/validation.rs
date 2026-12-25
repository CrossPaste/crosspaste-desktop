//! Pure wire-shape, signature, and error-mapping validators for Pairing v3 messages.

use crosspaste_core::dto::pairing_v3::{
    PairingCommitV3, PairingIntentV3, PairingOfferV3, PairingProofV3, PairingQrIntentV3,
    PairingV3ErrorCode,
};
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::pairing::key_schedule::constant_time_equals;
use crosspaste_crypto::pairing::transcript_codec::encode_offer_signature_payload;
use crosspaste_crypto::pairing::{
    NONCE_SIZE, PAKE_SHARE_SIZE, PAKE_SHARE_UNCOMPRESSED_PREFIX, PROTOCOL_VERSION,
    QR_TOKEN_ID_SIZE, REQUEST_ID_SIZE, SESSION_ID_SIZE, key_fingerprint,
};
use crosspaste_crypto::signature::verify_data;
use crosspaste_crypto::tls_identity::SPKI_SHA256_LEN;

use super::MAX_DISPLAY_NAME_LENGTH;
use crate::device::is_same_app_instance_id;
use crate::net::client_api::ClientApiError;
use crate::pairing::error_mapping::pairing_v3_error_code_of;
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

pub(super) fn validate_intent_shape(
    local_app_instance_id: &str,
    intent: &PairingIntentV3,
    caller_app_instance_id: &str,
) -> Result<(), PairingV3ErrorCode> {
    let initiator_id_len = utf16_len(&intent.initiator_app_instance_id);
    let identity_invalid = intent.target_app_instance_id != local_app_instance_id
        || intent.initiator_app_instance_id != caller_app_instance_id
        || initiator_id_len == 0
        || initiator_id_len > MAX_APP_INSTANCE_ID_LENGTH
        || is_same_app_instance_id(local_app_instance_id, &intent.initiator_app_instance_id)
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

pub(super) fn validate_qr_intent_shape(
    local_app_instance_id: &str,
    intent: &PairingQrIntentV3,
    caller_app_instance_id: &str,
) -> Result<(), PairingV3ErrorCode> {
    if intent.qr_token_id.len() != QR_TOKEN_ID_SIZE {
        return Err(PairingIdentityInvalid);
    }
    let initiator_id_len = utf16_len(&intent.initiator_app_instance_id);
    let identity_invalid = intent.target_app_instance_id != local_app_instance_id
        || intent.initiator_app_instance_id != caller_app_instance_id
        || initiator_id_len == 0
        || initiator_id_len > MAX_APP_INSTANCE_ID_LENGTH
        || is_same_app_instance_id(local_app_instance_id, &intent.initiator_app_instance_id)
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

/// The initiator's checks of an offer answering a [`PairingQrIntentV3`], including constant-time
/// verification of the out-of-band signing public key fingerprint `k` from the scanned QR URI.
pub(super) fn validate_qr_offer(
    intent: &PairingQrIntentV3,
    intent_hash: &[u8; 32],
    expected_sign_key_fingerprint: &[u8; 32],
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
        || offer.token_generation != 1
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
    let observed_sign_fp = key_fingerprint::sha256(&offer.acceptor_sign_public_key);
    if !constant_time_equals(&observed_sign_fp, expected_sign_key_fingerprint) {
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
