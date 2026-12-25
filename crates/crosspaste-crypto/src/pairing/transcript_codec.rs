//! Port of Kotlin `PairingTranscriptCodec`: canonical encodings for every byte sequence that
//! pairing v3 signs, MACs, or hashes.
//!
//! Field ids, field order, and domain strings are frozen by the golden vectors; changing any
//! of them is a wire-breaking protocol change.

use crosspaste_core::dto::pairing_v3::{PairingIntentV3, PairingOfferV3, PairingQrIntentV3};
use sha2::{Digest, Sha256};

use super::canonical::u32_be;
use super::{
    CanonicalWriter, DOMAIN_INTENT, DOMAIN_OFFER, DOMAIN_PIN, DOMAIN_QR_INTENT, DOMAIN_TRANSCRIPT,
    PAIRING_V3_QR_CAPABILITY_PREFIX, PROTOCOL_VERSION, PairingTranscript, QR_TOKEN_ID_SIZE,
};

/// Payload covered by the intent signature: every intent field except the signature.
pub fn encode_intent_signature_payload(intent: &PairingIntentV3) -> Vec<u8> {
    CanonicalWriter::new(DOMAIN_INTENT)
        .int(0, intent.protocol_version)
        .bytes(1, &intent.request_id)
        .string(2, &intent.initiator_app_instance_id)
        .string(3, &intent.target_app_instance_id)
        .string(4, &intent.initiator_display_name)
        .bytes(5, &intent.initiator_sign_public_key)
        .bytes(6, &intent.initiator_crypt_public_key)
        .bytes(7, &intent.initiator_nonce)
        .strings(8, &intent.supported_ciphersuites)
        .build()
}

/// Payload covered by the offer signature: every offer field except the signature.
pub fn encode_offer_signature_payload(offer: &PairingOfferV3) -> Vec<u8> {
    CanonicalWriter::new(DOMAIN_OFFER)
        .int(0, offer.protocol_version)
        .string(1, &offer.selected_ciphersuite)
        .bytes(2, &offer.session_id)
        .bytes(3, &offer.request_hash)
        .long(4, offer.token_generation)
        .long(5, offer.pin_expires_at)
        .string(6, &offer.initiator_app_instance_id)
        .string(7, &offer.acceptor_app_instance_id)
        .bytes(8, &offer.acceptor_sign_public_key)
        .bytes(9, &offer.acceptor_crypt_public_key)
        .bytes(10, &offer.acceptor_nonce)
        .bytes(11, &offer.acceptor_pake_share)
        .build()
}

/// PIN derivation context. Binding the PIN to the session, generation, and both identities
/// gives concurrent peers unrelated PINs; security still rests on the PAKE transcript.
#[allow(clippy::too_many_arguments)]
pub fn encode_pin_context(
    session_id: &[u8],
    token_generation: i64,
    acceptor_app_instance_id: &str,
    initiator_app_instance_id: &str,
    acceptor_sign_public_key: &[u8],
    acceptor_crypt_public_key: &[u8],
    initiator_sign_public_key: &[u8],
    initiator_crypt_public_key: &[u8],
) -> Vec<u8> {
    CanonicalWriter::new(DOMAIN_PIN)
        .int(0, PROTOCOL_VERSION)
        .bytes(1, session_id)
        .long(2, token_generation)
        .string(3, acceptor_app_instance_id)
        .string(4, initiator_app_instance_id)
        .bytes(5, acceptor_sign_public_key)
        .bytes(6, acceptor_crypt_public_key)
        .bytes(7, initiator_sign_public_key)
        .bytes(8, initiator_crypt_public_key)
        .build()
}

pub fn encode_transcript(transcript: &PairingTranscript) -> Vec<u8> {
    CanonicalWriter::new(DOMAIN_TRANSCRIPT)
        .int(0, transcript.protocol_version)
        .string(1, &transcript.selected_ciphersuite)
        .bytes(2, &transcript.session_id)
        .long(3, transcript.token_generation)
        .string(4, &transcript.initiator_app_instance_id)
        .string(5, &transcript.acceptor_app_instance_id)
        .bytes(6, &transcript.initiator_nonce)
        .bytes(7, &transcript.acceptor_nonce)
        .bytes(8, &transcript.initiator_sign_public_key)
        .bytes(9, &transcript.initiator_crypt_public_key)
        .bytes(10, &transcript.acceptor_sign_public_key)
        .bytes(11, &transcript.acceptor_crypt_public_key)
        .bytes(12, &transcript.initiator_pake_share)
        .bytes(13, &transcript.acceptor_pake_share)
        .bytes(14, &transcript.intent_hash)
        .bytes(15, &transcript.offer_hash)
        .strings(16, &transcript.negotiated_capabilities)
        .build()
}

pub fn transcript_hash(transcript: &PairingTranscript) -> [u8; 32] {
    Sha256::digest(encode_transcript(transcript)).into()
}

/// Payload covered by the QR intent signature (`POST /sync/pairing/v3/qr/intent`): domain
/// `CrossPaste-Pairing-v3-QR-Intent`, fields 0..=8 matching [`PairingIntentV3`] plus field 9
/// (`qr_token_id`). Strictly domain-separated from manual PIN intents.
pub fn encode_qr_intent_signature_payload(intent: &PairingQrIntentV3) -> Vec<u8> {
    CanonicalWriter::new(DOMAIN_QR_INTENT)
        .int(0, intent.protocol_version)
        .bytes(1, &intent.request_id)
        .string(2, &intent.initiator_app_instance_id)
        .string(3, &intent.target_app_instance_id)
        .string(4, &intent.initiator_display_name)
        .bytes(5, &intent.initiator_sign_public_key)
        .bytes(6, &intent.initiator_crypt_public_key)
        .bytes(7, &intent.initiator_nonce)
        .strings(8, &intent.supported_ciphersuites)
        .bytes(9, &intent.qr_token_id)
        .build()
}

/// Formats the Pairing v3 `negotiated_capabilities` capability string binding a QR-driven session
/// to the scanned QR slot (`qr_v3:<16-char lowercase hex>`).
pub fn pairing_v3_qr_capability(qr_token_id: &[u8; QR_TOKEN_ID_SIZE]) -> String {
    let mut hex =
        String::with_capacity(PAIRING_V3_QR_CAPABILITY_PREFIX.len() + QR_TOKEN_ID_SIZE * 2);
    hex.push_str(PAIRING_V3_QR_CAPABILITY_PREFIX);
    for b in qr_token_id {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Parses a Pairing v3 QR capability string back into its 8-byte `qr_token_id`.
pub fn parse_pairing_v3_qr_capability(capability: &str) -> Option<[u8; QR_TOKEN_ID_SIZE]> {
    let hex = capability.strip_prefix(PAIRING_V3_QR_CAPABILITY_PREFIX)?;
    if hex.len() != QR_TOKEN_ID_SIZE * 2
        || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut out = [0u8; QR_TOKEN_ID_SIZE];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Hash of the complete intent including its signature; the offer's `requestHash`.
pub fn intent_hash(intent: &PairingIntentV3) -> [u8; 32] {
    signed_hash(&encode_intent_signature_payload(intent), &intent.signature)
}

/// Hash of the complete QR intent including its signature; the offer's `requestHash`.
pub fn qr_intent_hash(intent: &PairingQrIntentV3) -> [u8; 32] {
    signed_hash(
        &encode_qr_intent_signature_payload(intent),
        &intent.signature,
    )
}

/// Hash of the complete offer including its signature, bound into the transcript.
pub fn offer_hash(offer: &PairingOfferV3) -> [u8; 32] {
    signed_hash(&encode_offer_signature_payload(offer), &offer.signature)
}

fn signed_hash(payload: &[u8], signature: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(payload)
        .chain_update(u32_be(signature.len()))
        .chain_update(signature)
        .finalize()
        .into()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::pairing::{CIPHERSUITE_SPAKE2_P256, NONCE_SIZE, SESSION_ID_SIZE};

    fn sample_transcript() -> PairingTranscript {
        PairingTranscript {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: CIPHERSUITE_SPAKE2_P256.into(),
            session_id: vec![0x11; SESSION_ID_SIZE],
            token_generation: 1,
            initiator_app_instance_id: "initiator-app".into(),
            acceptor_app_instance_id: "acceptor-app".into(),
            initiator_nonce: vec![0x22; NONCE_SIZE],
            acceptor_nonce: vec![0x33; NONCE_SIZE],
            initiator_sign_public_key: vec![0x44; 8],
            initiator_crypt_public_key: vec![0x55; 8],
            acceptor_sign_public_key: vec![0x66; 8],
            acceptor_crypt_public_key: vec![0x77; 8],
            initiator_pake_share: vec![0x88; 8],
            acceptor_pake_share: vec![0x99; 8],
            intent_hash: vec![0xAA; 32],
            offer_hash: vec![0xBB; 32],
            negotiated_capabilities: vec!["cap-a".into(), "cap-b".into()],
        }
    }

    #[test]
    fn every_transcript_field_changes_the_hash() {
        let base = sample_transcript();
        let base_hash = transcript_hash(&base);
        let mutations: Vec<fn(&mut PairingTranscript)> = vec![
            |t| t.protocol_version = 4,
            |t| t.selected_ciphersuite = "other-suite".into(),
            |t| t.session_id = vec![0x12; SESSION_ID_SIZE],
            |t| t.token_generation = 2,
            |t| t.initiator_app_instance_id = "initiator-app2".into(),
            |t| t.acceptor_app_instance_id = "acceptor-app2".into(),
            |t| t.initiator_nonce = vec![0x23; NONCE_SIZE],
            |t| t.acceptor_nonce = vec![0x34; NONCE_SIZE],
            |t| t.initiator_sign_public_key = vec![0x45; 8],
            |t| t.initiator_crypt_public_key = vec![0x56; 8],
            |t| t.acceptor_sign_public_key = vec![0x67; 8],
            |t| t.acceptor_crypt_public_key = vec![0x78; 8],
            |t| t.initiator_pake_share = vec![0x89; 8],
            |t| t.acceptor_pake_share = vec![0x9A; 8],
            |t| t.intent_hash = vec![0xAB; 32],
            |t| t.offer_hash = vec![0xBC; 32],
            |t| t.negotiated_capabilities = vec!["cap-a".into()],
        ];

        let hashes: HashSet<[u8; 32]> = mutations
            .iter()
            .map(|mutate| {
                let mut t = base.clone();
                mutate(&mut t);
                transcript_hash(&t)
            })
            .collect();

        assert!(!hashes.contains(&base_hash));
        assert_eq!(hashes.len(), mutations.len());
    }

    #[test]
    fn role_swap_changes_the_hash() {
        let base = sample_transcript();
        let swapped = PairingTranscript {
            initiator_app_instance_id: base.acceptor_app_instance_id.clone(),
            acceptor_app_instance_id: base.initiator_app_instance_id.clone(),
            initiator_nonce: base.acceptor_nonce.clone(),
            acceptor_nonce: base.initiator_nonce.clone(),
            initiator_sign_public_key: base.acceptor_sign_public_key.clone(),
            initiator_crypt_public_key: base.acceptor_crypt_public_key.clone(),
            acceptor_sign_public_key: base.initiator_sign_public_key.clone(),
            acceptor_crypt_public_key: base.initiator_crypt_public_key.clone(),
            initiator_pake_share: base.acceptor_pake_share.clone(),
            acceptor_pake_share: base.initiator_pake_share.clone(),
            ..base.clone()
        };
        assert_ne!(transcript_hash(&base), transcript_hash(&swapped));
    }
}
