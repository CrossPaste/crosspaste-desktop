/// Port of Kotlin `PairingTranscript`: every security-relevant field of one pairing session.
///
/// Both roles must build byte-identical transcripts; its hash anchors PAKE key confirmation,
/// identity signatures, and commit MACs. Roles are explicit, never sorted or swapped. Kotlin
/// defines equality as equality of the canonical encoding, which is injective, so the derived
/// field-by-field `PartialEq` is the same relation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingTranscript {
    pub protocol_version: i32,
    pub selected_ciphersuite: String,
    pub session_id: Vec<u8>,
    pub token_generation: i64,
    pub initiator_app_instance_id: String,
    pub acceptor_app_instance_id: String,
    pub initiator_nonce: Vec<u8>,
    pub acceptor_nonce: Vec<u8>,
    pub initiator_sign_public_key: Vec<u8>,
    pub initiator_crypt_public_key: Vec<u8>,
    pub acceptor_sign_public_key: Vec<u8>,
    pub acceptor_crypt_public_key: Vec<u8>,
    pub initiator_pake_share: Vec<u8>,
    pub acceptor_pake_share: Vec<u8>,
    pub intent_hash: Vec<u8>,
    pub offer_hash: Vec<u8>,
    pub negotiated_capabilities: Vec<String>,
}
