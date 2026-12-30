//! Port of Kotlin `PairingSession` and `PairingSessionUiState`: one isolated pairing attempt.
//!
//! Instances are values; the session store serializes transitions per session and replaces the
//! stored instance. The runtime attachments (`pake_session`, `session_keys`) are shared by
//! `Arc` and zeroize themselves when the last holder drops them; the store drops its own
//! references on every terminal transition (Kotlin zeroes them in place).
//!
//! The transcript anchors (`intent_hash`, `offer_hash`, both PAKE shares,
//! `negotiated_capabilities`) let each endpoint rebuild the full transcript from its own
//! session: an endpoint never adopts a transcript hash from the peer, it recomputes and compares.

use std::fmt;
use std::sync::Arc;

use crosspaste_crypto::SpkiSha256;
use crosspaste_crypto::pairing::{
    PairingSessionKeys, PakeRole, QR_TOKEN_ID_SIZE, Spake2Session, key_fingerprint,
};
use zeroize::Zeroizing;

use super::session_state::PairingSessionState;

/// How a Pairing v3 session was initiated: manual 6-digit PIN card or QR-driven secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PairingMode {
    #[default]
    ManualPin,
    Qr,
}

#[derive(Clone)]
pub struct PairingSession {
    pub session_id: String,
    pub session_id_bytes: Vec<u8>,
    pub role: PakeRole,
    pub mode: PairingMode,
    /// Present for [`PairingMode::Qr`] sessions: the 8-byte `qid` bound into `negotiated_capabilities`.
    pub qr_token_id: Option<[u8; QR_TOKEN_ID_SIZE]>,
    /// Present for acceptor-role [`PairingMode::Qr`] sessions: the `QrTokenService` generation
    /// that issued `qr_token_id`, used to reject sessions across stop/restart cycles.
    pub qr_generation: Option<u64>,
    pub request_id: String,
    pub peer_app_instance_id: String,
    pub peer_display_name: String,
    pub peer_sign_public_key: Vec<u8>,
    pub peer_crypt_public_key: Vec<u8>,
    /// The full canonical fingerprint (`key_fingerprint::of`), never a display prefix.
    pub peer_key_fingerprint: String,
    pub local_nonce: Vec<u8>,
    pub peer_nonce: Vec<u8>,
    pub selected_ciphersuite: String,
    pub negotiated_capabilities: Vec<String>,
    /// Peer TLS certificate SPKI SHA-256 bound to this session when pairing over Protocol v4 TLS.
    pub peer_tls_spki_sha256: Option<SpkiSha256>,
    /// Hash of the complete signed intent (`transcript_codec::intent_hash`).
    pub intent_hash: Option<Vec<u8>>,
    /// Hash of the complete signed offer (`transcript_codec::offer_hash`).
    pub offer_hash: Option<Vec<u8>>,
    pub local_pake_share: Option<Vec<u8>>,
    pub peer_pake_share: Option<Vec<u8>>,
    pub token_generation: i64,
    pub pin: Option<Zeroizing<String>>,
    pub pin_expires_at: i64,
    pub pin_expires_at_mono: i64,
    pub generation_frozen_until: i64,
    pub generation_frozen_until_mono: i64,
    pub proof_attempts: u32,
    pub pake_session: Option<Arc<Spake2Session>>,
    pub session_keys: Option<Arc<PairingSessionKeys>>,
    pub transcript_hash: Option<Vec<u8>>,
    pub state: PairingSessionState,
    pub created_at: i64,
    pub created_at_mono: i64,
    pub expires_at: i64,
    pub expires_at_mono: i64,
}

impl PairingSession {
    pub fn is_active(&self) -> bool {
        !self.state.is_terminal()
    }

    /// Whether the current PIN generation is usable at monotonic `now_mono_millis`: within its
    /// lifetime, or within the grace freeze a PAKE first message obtained before it expired.
    pub fn is_pin_usable(&self, now_mono_millis: i64) -> bool {
        now_mono_millis < self.pin_expires_at_mono
            || now_mono_millis < self.generation_frozen_until_mono
    }

    /// Detaches the secret material (PIN, session keys, PAKE session).
    pub(crate) fn clear_secrets(self) -> Self {
        Self {
            pin: None,
            session_keys: None,
            pake_session: None,
            ..self
        }
    }

    /// Sanitized projection for the UI: no keys, PAKE state, or raw key bytes.
    pub fn to_ui_state(&self) -> PairingSessionUiState {
        PairingSessionUiState {
            session_id: self.session_id.clone(),
            role: self.role,
            peer_display_name: self.peer_display_name.clone(),
            peer_app_instance_id: self.peer_app_instance_id.clone(),
            peer_key_fingerprint_display: key_fingerprint::display(&self.peer_key_fingerprint)
                .to_owned(),
            pin: self.pin.as_ref().map(|pin| pin.to_string()),
            pin_expires_at: self.pin_expires_at,
            token_generation: self.token_generation,
            state: self.state,
            created_at: self.created_at,
        }
    }
}

/// Identifies the session without printing secrets.
impl fmt::Debug for PairingSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingSession")
            .field("session_id", &self.session_id)
            .field("role", &self.role)
            .field("mode", &self.mode)
            .field("peer_app_instance_id", &self.peer_app_instance_id)
            .field("token_generation", &self.token_generation)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// What the UI may see of a session. The PIN is included because the acceptor shows it on
/// screen anyway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingSessionUiState {
    pub session_id: String,
    pub role: PakeRole,
    pub peer_display_name: String,
    pub peer_app_instance_id: String,
    pub peer_key_fingerprint_display: String,
    pub pin: Option<String>,
    pub pin_expires_at: i64,
    pub token_generation: i64,
    pub state: PairingSessionState,
    pub created_at: i64,
}
