//! Pairing protocol v3 messages (see the desktop repo's `ai/docs/PAIRING_PROTOCOL_V3.md`).
//! Byte fields are Base64. Signatures and MACs are computed over the v3 canonical codec,
//! not over this JSON.

use serde::{Deserialize, Serialize};

use crate::codec::{base64_bytes, base64_bytes_opt};

/// First message, initiator to acceptor. The signature proves possession of the sign key
/// but does not make it trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingIntentV3 {
    pub protocol_version: i32,
    #[serde(with = "base64_bytes")]
    pub request_id: Vec<u8>,
    pub initiator_app_instance_id: String,
    pub target_app_instance_id: String,
    pub initiator_display_name: String,
    #[serde(with = "base64_bytes")]
    pub initiator_sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_crypt_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_nonce: Vec<u8>,
    pub supported_ciphersuites: Vec<String>,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
    /// Optional 32-byte SHA-256 fingerprint of the initiator's TLS certificate SPKI.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "base64_bytes_opt"
    )]
    pub initiator_tls_spki_sha256: Option<Vec<u8>>,
}

/// First message for QR-driven Pairing v3 (`POST /sync/pairing/v3/qr/intent`).
/// Signed under `CrossPaste-Pairing-v3-QR-Intent` with `qr_token_id` included so manual PIN
/// intents and QR intents are strictly domain-separated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingQrIntentV3 {
    pub protocol_version: i32,
    #[serde(with = "base64_bytes")]
    pub request_id: Vec<u8>,
    pub initiator_app_instance_id: String,
    pub target_app_instance_id: String,
    pub initiator_display_name: String,
    #[serde(with = "base64_bytes")]
    pub initiator_sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_crypt_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_nonce: Vec<u8>,
    pub supported_ciphersuites: Vec<String>,
    #[serde(with = "base64_bytes")]
    pub qr_token_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
    /// Optional 32-byte SHA-256 fingerprint of the initiator's TLS certificate SPKI.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "base64_bytes_opt"
    )]
    pub initiator_tls_spki_sha256: Option<Vec<u8>>,
}

/// Acceptor reply; the PIN is displayed locally and never sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingOfferV3 {
    pub protocol_version: i32,
    pub selected_ciphersuite: String,
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub request_hash: Vec<u8>,
    pub token_generation: i64,
    pub pin_expires_at: i64,
    pub initiator_app_instance_id: String,
    pub acceptor_app_instance_id: String,
    #[serde(with = "base64_bytes")]
    pub acceptor_sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_crypt_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_nonce: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_pake_share: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
    /// Optional 32-byte SHA-256 fingerprint of the acceptor's TLS certificate SPKI.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "base64_bytes_opt"
    )]
    pub acceptor_tls_spki_sha256: Option<Vec<u8>>,
}

/// Initiator proof after the user typed the PIN (the PIN is only the PAKE password).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingProofV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    pub token_generation: i64,
    #[serde(with = "base64_bytes")]
    pub initiator_pake_share: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub transcript_hash: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_key_confirmation: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_identity_signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingProofResponseV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub transcript_hash: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_key_confirmation: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_identity_signature: Vec<u8>,
}

/// Explicit initiator commit; lets the acceptor persist the initiator's key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCommitV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub transcript_hash: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub commit_mac: Vec<u8>,
}

/// Acceptor receipt; the initiator persists the acceptor's key only after verifying it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCommitAckV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub transcript_hash: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub receipt_mac: Vec<u8>,
}

/// Advisory cancel of one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCancelV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingErrorV3 {
    pub code: PairingV3ErrorCode,
}

/// Error codes never reveal how close a PIN guess was or which sub-proof failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PairingV3ErrorCode {
    PairingDisabled,
    PairingVersionUnsupported,
    PairingCiphersuiteUnsupported,
    PairingCapacityExceeded,
    PairingRateLimited,
    PairingSessionNotFound,
    PairingSessionExpired,
    PairingSessionConsumed,
    PairingPinExpired,
    PairingProofInvalid,
    PairingTranscriptMismatch,
    PairingIdentityInvalid,
    PairingInvalidState,
    PairingRejected,
    PairingCancelled,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    #[test]
    fn intent_and_offer_tls_spki_fields_are_optional_and_forward_compatible() {
        let spki = vec![0x7A; 32];
        let mut intent = PairingIntentV3 {
            protocol_version: 3,
            request_id: vec![1; 16],
            initiator_app_instance_id: "init".into(),
            target_app_instance_id: "target".into(),
            initiator_display_name: "Alice".into(),
            initiator_sign_public_key: vec![2; 32],
            initiator_crypt_public_key: vec![3; 32],
            initiator_nonce: vec![4; 32],
            supported_ciphersuites: vec!["P256-SPAKE2-HKDF-SHA256".into()],
            signature: vec![5; 64],
            initiator_tls_spki_sha256: None,
        };
        let legacy_intent_json = serde_json::to_string(&intent).unwrap();
        assert!(!legacy_intent_json.contains("initiatorTlsSpkiSha256"));
        assert_eq!(
            serde_json::from_str::<PairingIntentV3>(&legacy_intent_json).unwrap(),
            intent
        );

        intent.initiator_tls_spki_sha256 = Some(spki.clone());
        let v4_intent_json = serde_json::to_string(&intent).unwrap();
        let intent_val: serde_json::Value = serde_json::from_str(&v4_intent_json).unwrap();
        assert_eq!(
            intent_val["initiatorTlsSpkiSha256"],
            codec::base64_encode(&spki)
        );
        assert_eq!(
            serde_json::from_str::<PairingIntentV3>(&v4_intent_json).unwrap(),
            intent
        );

        let mut offer = PairingOfferV3 {
            protocol_version: 3,
            selected_ciphersuite: "P256-SPAKE2-HKDF-SHA256".into(),
            session_id: vec![6; 16],
            request_hash: vec![7; 32],
            token_generation: 1,
            pin_expires_at: 1_765_000_000_000,
            initiator_app_instance_id: "init".into(),
            acceptor_app_instance_id: "acc".into(),
            acceptor_sign_public_key: vec![8; 32],
            acceptor_crypt_public_key: vec![9; 32],
            acceptor_nonce: vec![10; 32],
            acceptor_pake_share: vec![11; 32],
            signature: vec![12; 64],
            acceptor_tls_spki_sha256: None,
        };
        let legacy_offer_json = serde_json::to_string(&offer).unwrap();
        assert!(!legacy_offer_json.contains("acceptorTlsSpkiSha256"));
        assert_eq!(
            serde_json::from_str::<PairingOfferV3>(&legacy_offer_json).unwrap(),
            offer
        );

        offer.acceptor_tls_spki_sha256 = Some(spki.clone());
        let mut offer_val: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&offer).unwrap()).unwrap();
        assert_eq!(
            offer_val["acceptorTlsSpkiSha256"],
            codec::base64_encode(&spki)
        );
        offer_val["unknownField"] = serde_json::json!("ignored");
        assert_eq!(
            serde_json::from_value::<PairingOfferV3>(offer_val).unwrap(),
            offer
        );
    }
}
