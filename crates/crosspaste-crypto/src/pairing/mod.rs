//! Pairing protocol v3: the canonical codec, transcript, PIN derivation, key fingerprint, and
//! key schedule. Ports of `core/.../pairing/v3/*` in crosspaste-desktop.
//!
//! Every constant here is part of the frozen v3 wire specification shared with the mobile
//! apps (Kotlin `PairingV3`); changing one breaks interoperability.

mod canonical;
pub mod initiator_engine;
pub mod key_fingerprint;
pub mod key_schedule;
pub mod pin_generator;
pub mod spake2;
mod transcript;
pub mod transcript_codec;

#[cfg(test)]
mod golden_vectors;

pub use canonical::CanonicalWriter;
pub use initiator_engine::{InitiatorError, PairingV3InitiatorEngine};
pub use key_schedule::PairingSessionKeys;
pub use spake2::{PakeContext, PakeError, Spake2PakeProvider, Spake2Session};
pub use transcript::PairingTranscript;

pub const PROTOCOL_VERSION: i32 = 3;

/// The mandatory v3 ciphersuite: RFC 9382 SPAKE2 over P-256 with SHA-256, HKDF-SHA256, and
/// HMAC-SHA256.
pub const CIPHERSUITE_SPAKE2_P256: &str = "SPAKE2-P256-SHA256-HKDF-SHA256-HMAC-SHA256";

pub const DOMAIN_INTENT: &str = "CrossPaste-Pairing-v3-Intent";
pub const DOMAIN_QR_INTENT: &str = "CrossPaste-Pairing-v3-QR-Intent";
pub const DOMAIN_OFFER: &str = "CrossPaste-Pairing-v3-Offer";
pub const DOMAIN_PIN: &str = "CrossPaste-Pairing-v3-PIN";
pub const DOMAIN_TRANSCRIPT: &str = "CrossPaste-Pairing-v3-Transcript";

/// Prefix for the Pairing v3 `negotiated_capabilities` entry binding a QR-driven session to its
/// displayed QR slot (`qr_v3:<16-char lowercase hex of qr_token_id>`).
pub const PAIRING_V3_QR_CAPABILITY_PREFIX: &str = "qr_v3:";

pub const LABEL_CONFIRM_INITIATOR: &str = "crosspaste-v3-confirm-initiator";
pub const LABEL_CONFIRM_ACCEPTOR: &str = "crosspaste-v3-confirm-acceptor";
pub const LABEL_HANDSHAKE_AEAD: &str = "crosspaste-v3-handshake-aead";
pub const LABEL_COMMIT_RECEIPT: &str = "crosspaste-v3-commit-receipt";

pub const CONTEXT_INITIATOR_CONFIRM: &str = "INITIATOR-CONFIRM";
pub const CONTEXT_ACCEPTOR_CONFIRM: &str = "ACCEPTOR-CONFIRM";
pub const CONTEXT_INITIATOR_IDENTITY: &str = "INITIATOR-IDENTITY";
pub const CONTEXT_ACCEPTOR_IDENTITY: &str = "ACCEPTOR-IDENTITY";
pub const CONTEXT_INITIATOR_COMMIT: &str = "INITIATOR-COMMIT";
pub const CONTEXT_ACCEPTOR_COMMIT_ACK: &str = "ACCEPTOR-COMMIT-ACK";

pub const SESSION_ID_SIZE: usize = 16;
pub const REQUEST_ID_SIZE: usize = 16;
pub const QR_TOKEN_ID_SIZE: usize = 8;
pub const NONCE_SIZE: usize = 16;
pub const PIN_SECRET_SIZE: usize = 32;
pub const PIN_LENGTH: usize = 6;
pub const DERIVED_KEY_SIZE: usize = 32;
pub const PAKE_SHARE_SIZE: usize = 65;
pub const PAKE_SHARE_UNCOMPRESSED_PREFIX: u8 = 0x04;

/// RFC 9382 party A (`Initiator`, constant M) or party B (`Acceptor`, constant N). Roles are
/// never sorted or swapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PakeRole {
    Initiator,
    Acceptor,
}

#[cfg(test)]
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
pub(crate) fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
