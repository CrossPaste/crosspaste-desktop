//! Port of Kotlin `PairingProtocolV3Service` and `PairingProtocolV3Results`.
//!
//! Acceptor role (server side): `handle_intent`, `handle_proof`, `handle_commit`,
//! `handle_cancel` back the `/sync/pairing/v3/...` endpoints; the service rotates PIN
//! generations and expires sessions. Kotlin `PairingV3ServerResult` becomes
//! `Result<T, PairingV3ErrorCode>`: `Err` carries the wire error code exactly as the peer must
//! see it. Every proof-stage rejection (wrong PIN, transcript, confirmation, or identity
//! mismatch, and a malformed share) collapses to `PairingProofInvalid` and spends the same
//! budgets.
//!
//! Initiator role (client side): `start_pairing`, then the user enters the PIN, then
//! `submit_pin`; `refresh_offer` adopts a rotated generation and `retry_commit` finishes an
//! interrupted commit.
//!
//! Neither role adopts a transcript hash from the peer: each recomputes it from its own session.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3, PairingV3ErrorCode,
};
use crosspaste_core::text::take_utf16;
use crosspaste_crypto::SpkiSha256;
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::pairing::key_schedule::{
    acceptor_confirmation, commit_mac, constant_time_equals, derive_session_keys,
    identity_signature_payload, initiator_confirmation, receipt_mac,
};
use crosspaste_crypto::pairing::pin_generator::derive_pin;
use crosspaste_crypto::pairing::transcript_codec::{
    encode_intent_signature_payload, encode_offer_signature_payload, encode_pin_context,
    intent_hash, offer_hash, transcript_hash,
};
use crosspaste_crypto::pairing::{
    NONCE_SIZE, PAKE_SHARE_SIZE, PAKE_SHARE_UNCOMPRESSED_PREFIX, PIN_LENGTH, PIN_SECRET_SIZE,
    PROTOCOL_VERSION, PairingTranscript, PakeContext, PakeError, PakeRole, REQUEST_ID_SIZE,
    SESSION_ID_SIZE, Spake2PakeProvider, Spake2Session, key_fingerprint,
};
use crosspaste_crypto::random_bytes;
use crosspaste_crypto::signature::{sign_data, verify_data};
use crosspaste_crypto::tls_bootstrap::pairing_v3_tls_capability;
use crosspaste_crypto::tls_identity::SPKI_SHA256_LEN;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::acceptance_window::{PairingAcceptanceWindow, ProofAttempt};
use super::error_mapping::pairing_v3_error_code_of;
use super::rate_limiter::{PairingAttemptSource, PairingRateLimiter};
use super::receipt_cache::{Lookup, PairingReceiptCache, Record};
use super::session::PairingSession;
use super::session_state::PairingSessionState::{self, *};
use super::session_store::{
    NewGeneration, PairingBeginProofResult, PairingCompleteProofResult, PairingRotateResult,
    PairingSessionCreateResult, PairingSessionStore, PairingSessionTransitionResult,
};
use super::{
    Clock, DEFAULT_GENERATION_GRACE_MILLIS, DEFAULT_PIN_LIFETIME_MILLIS,
    DEFAULT_SESSION_TTL_MILLIS, lock,
};
use crate::device::is_same_app_instance_id;
use crate::net::HostAndPort;
use crate::net::client_api::pairing_v3::PairingV3Transport;
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::secure::SecureStore;

use PairingV3ErrorCode::*;

/// Frozen as empty until the first capability negotiation ships.
const NEGOTIATED_CAPABILITIES: [String; 0] = [];
const MAX_SESSION_ID_COLLISION_RETRIES: u32 = 3;
const COMMIT_ATTEMPTS: u32 = 3;
const COMMIT_RETRY_DELAY: Duration = Duration::from_millis(300);
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(1);
const TERMINAL_RETENTION_MILLIS: i64 = 5 * 60 * 1000;
const HASH_SIZE: usize = 32;
const MAC_SIZE: usize = 32;
const MAX_KEY_SIZE: usize = 256;
const MAX_SIGNATURE_SIZE: usize = 256;
/// Lengths in UTF-16 code units, as Kotlin's `String.length`.
const MAX_DISPLAY_NAME_LENGTH: usize = 128;
const MAX_APP_INSTANCE_ID_LENGTH: usize = 64;
const MAX_CIPHERSUITES: usize = 8;
const MAX_CIPHERSUITE_LENGTH: usize = 64;

/// Kotlin's `pinLifetime`, `generationGrace`, and `sessionTtl` constructor defaults.
#[derive(Debug, Clone, Copy)]
pub struct PairingV3Timings {
    pub pin_lifetime_millis: i64,
    pub generation_grace_millis: i64,
    pub session_ttl_millis: i64,
}

impl Default for PairingV3Timings {
    fn default() -> Self {
        Self {
            pin_lifetime_millis: DEFAULT_PIN_LIFETIME_MILLIS,
            generation_grace_millis: DEFAULT_GENERATION_GRACE_MILLIS,
            session_ttl_millis: DEFAULT_SESSION_TTL_MILLIS,
        }
    }
}

struct AcceptorRuntime {
    /// The exact signed offer of the current generation, replayed on intent retries. The lock
    /// also serializes generation publication (store rotation and offer replacement) against
    /// offer reads, so a retry never sees an offer older than the stored generation.
    current_offer: tokio::sync::Mutex<PairingOfferV3>,
    /// Wakes the rotation task early, e.g. when a failed proof killed the generation.
    rotation_nudge: Notify,
    rotation_task: Mutex<Option<JoinHandle<()>>>,
}

/// One prepared PIN generation (Kotlin `GenerationMaterial`); dropping it destroys it.
struct GenerationMaterial {
    pin: Zeroizing<String>,
    pake_session: Arc<Spake2Session>,
    local_pake_share: Vec<u8>,
    offer: PairingOfferV3,
    offer_hash: Vec<u8>,
    pin_expires_at: i64,
}

impl GenerationMaterial {
    fn into_new_generation(self) -> (NewGeneration, PairingOfferV3) {
        (
            NewGeneration {
                pin: self.pin,
                pin_expires_at: self.pin_expires_at,
                pake_session: self.pake_session,
                local_pake_share: self.local_pake_share,
                offer_hash: self.offer_hash,
            },
            self.offer,
        )
    }
}

/// Outcome of the initiator-side intent → offer exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingV3StartResult {
    /// The session is created locally and waits for the user-entered PIN.
    Started {
        session_id: String,
        token_generation: i64,
        pin_expires_at: i64,
        peer_key_fingerprint_display: String,
    },
    Refused(PairingV3ErrorCode),
    /// Transport failure without a v3 error code; the caller may retry.
    NetworkError(ClientApiError),
}

/// Outcome of the initiator-side proof → commit sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingV3PinResult {
    /// Both peers committed; the peer's crypt key is persisted locally.
    Paired {
        peer_app_instance_id: String,
    },
    Refused(PairingV3ErrorCode),
    /// Transport failure. With `commit_pending` the session holds a verified transcript in
    /// `Committing` and `retry_commit` can finish without a new PIN. Otherwise the proof
    /// response was lost: the acceptor may have verified the proof, so this session cannot be
    /// proven again and the caller must cancel it and start a fresh one.
    NetworkError {
        failure: ClientApiError,
        commit_pending: bool,
    },
}

/// Outcome of re-fetching the acceptor's current offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingV3RefreshResult {
    Refreshed {
        token_generation: i64,
        pin_expires_at: i64,
    },
    Refused(PairingV3ErrorCode),
    NetworkError(ClientApiError),
}

struct InitiatorRuntime {
    /// Kept for a byte-identical resend: a changed intent would open a second session.
    intent: PairingIntentV3,
    intent_hash: [u8; 32],
}

pub struct PairingProtocolV3Service {
    app_info: AppInfo,
    transport: Arc<dyn PairingV3Transport>,
    pake_provider: Arc<Spake2PakeProvider>,
    receipt_cache: Arc<PairingReceiptCache>,
    rate_limiter: Arc<PairingRateLimiter>,
    secure_store: Arc<SecureStore>,
    session_store: Arc<PairingSessionStore>,
    acceptance_window: Arc<PairingAcceptanceWindow>,
    is_pairing_v3_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    timings: PairingV3Timings,
    now_epoch_millis: Clock,
    acceptor_runtimes: Mutex<HashMap<String, Arc<AcceptorRuntime>>>,
    initiator_runtimes: Mutex<HashMap<String, Arc<InitiatorRuntime>>>,
    maintenance_task: Mutex<Option<JoinHandle<()>>>,
}

impl PairingProtocolV3Service {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_info: AppInfo,
        transport: Arc<dyn PairingV3Transport>,
        pake_provider: Arc<Spake2PakeProvider>,
        receipt_cache: Arc<PairingReceiptCache>,
        rate_limiter: Arc<PairingRateLimiter>,
        secure_store: Arc<SecureStore>,
        session_store: Arc<PairingSessionStore>,
        acceptance_window: Arc<PairingAcceptanceWindow>,
        is_pairing_v3_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
        timings: PairingV3Timings,
        now_epoch_millis: Clock,
    ) -> Self {
        Self {
            app_info,
            transport,
            pake_provider,
            receipt_cache,
            rate_limiter,
            secure_store,
            session_store,
            acceptance_window,
            is_pairing_v3_enabled,
            timings,
            now_epoch_millis,
            acceptor_runtimes: Mutex::default(),
            initiator_runtimes: Mutex::default(),
            maintenance_task: Mutex::default(),
        }
    }

    pub fn acceptance_window(&self) -> &Arc<PairingAcceptanceWindow> {
        &self.acceptance_window
    }

    pub fn session_store(&self) -> &Arc<PairingSessionStore> {
        &self.session_store
    }

    /// Downgrade guard: legacy trust is refused while either v3 role is active for the peer.
    pub fn has_active_session(&self, app_instance_id: &str) -> bool {
        self.session_store
            .active_sessions()
            .iter()
            .any(|session| session.peer_app_instance_id == app_instance_id)
    }

    /// True when this device recently accepted a Pairing v3 commit for `app_instance_id`
    /// within `grace_millis` and the peer has not yet completed an authenticated exchange.
    pub fn is_within_commit_grace(&self, app_instance_id: &str, grace_millis: i64) -> bool {
        self.receipt_cache
            .has_recent_commit_for_peer(app_instance_id, grace_millis)
    }

    /// True while an unexpired commit receipt for `app_instance_id` is still retryable and the
    /// peer has not yet completed an authenticated exchange.
    pub fn has_unconfirmed_commit(&self, app_instance_id: &str) -> bool {
        self.receipt_cache
            .has_unconfirmed_commit_for_peer(app_instance_id)
    }

    /// Clears post-commit protection for `app_instance_id` once the peer proves key possession.
    pub fn mark_peer_authenticated(&self, app_instance_id: &str) {
        self.receipt_cache.mark_peer_authenticated(app_instance_id);
    }

    // Acceptor role

    pub async fn handle_intent(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        self.handle_intent_with_tls(intent, caller_app_instance_id, remote_address, None, false)
            .await
    }

    pub async fn handle_intent_with_tls(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
        observed_client_spki: Option<SpkiSha256>,
        is_tls: bool,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        if !(self.is_pairing_v3_enabled)() || intent.protocol_version != PROTOCOL_VERSION {
            return Err(PairingVersionUnsupported);
        }
        if !self.acceptance_window.is_open() {
            return Err(PairingDisabled);
        }
        self.validate_intent_shape(intent, caller_app_instance_id)?;
        if !intent
            .supported_ciphersuites
            .iter()
            .any(|suite| suite == self.pake_provider.ciphersuite())
        {
            return Err(PairingCiphersuiteUnsupported);
        }
        let bound_client_spki = self.resolve_acceptor_tls_binding(
            intent,
            caller_app_instance_id,
            observed_client_spki,
            is_tls,
        )?;
        let initiator_sign_key = decode_public_key(&intent.initiator_sign_public_key)
            .map_err(|_| PairingIdentityInvalid)?;
        decode_public_key(&intent.initiator_crypt_public_key)
            .map_err(|_| PairingIdentityInvalid)?;
        if !verify_data(
            &initiator_sign_key,
            &intent.signature,
            &encode_intent_signature_payload(intent),
        ) {
            return Err(PairingIdentityInvalid);
        }
        let fingerprint = key_fingerprint::of(&intent.initiator_sign_public_key);
        let intent_hash = intent_hash(intent);
        if let Some(duplicate) = self.session_store.find_active_acceptor_session_for_intent(
            &fingerprint,
            &hex(&intent.request_id),
            &intent_hash,
        ) && let Some(runtime) = self.runtime(&duplicate.session_id)
        {
            if duplicate.peer_tls_spki_sha256.is_some()
                && duplicate.peer_tls_spki_sha256 != observed_client_spki
            {
                return Err(PairingIdentityInvalid);
            }
            return Ok(runtime.current_offer.lock().await.clone());
        }
        let source = PairingAttemptSource {
            peer_key_fingerprint: Some(fingerprint.clone()),
            peer_app_instance_id: Some(intent.initiator_app_instance_id.clone()),
            remote_address: remote_address.map(Into::into),
        };
        if !self.rate_limiter.try_acquire(&source) {
            return Err(PairingRateLimited);
        }
        self.create_acceptor_session(intent, &intent_hash, fingerprint, bound_client_spki)
            .await
    }

    fn resolve_acceptor_tls_binding(
        &self,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
        observed_client_spki: Option<SpkiSha256>,
        is_tls: bool,
    ) -> Result<Option<SpkiSha256>, PairingV3ErrorCode> {
        if !is_tls {
            // A v4 initiator always attaches `initiatorTlsSpkiSha256`. Rejecting that field over
            // plaintext HTTP on a v4 acceptor prevents two v4 devices from silently downgrading to
            // unpinned v3 on a transient TLS error while keeping legacy v3 initiators compatible.
            if self
                .app_info
                .max_transport_version
                .is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
                && intent.initiator_tls_spki_sha256.is_some()
            {
                tracing::warn!(
                    caller = %caller_app_instance_id,
                    "Rejected plaintext pairing v3 intent carrying initiatorTlsSpkiSha256 on v4 acceptor"
                );
                return Err(PairingIdentityInvalid);
            }
            return Ok(None);
        }
        let Some(claimed) = intent.initiator_tls_spki_sha256.as_deref() else {
            return Ok(None);
        };
        let Some(observed) = observed_client_spki else {
            return Err(PairingIdentityInvalid);
        };
        if claimed != observed.as_slice() {
            return Err(PairingIdentityInvalid);
        }
        match self.secure_store.find_peer_by_spki_sha256(&observed) {
            Ok(Some(owner)) if owner != caller_app_instance_id => {
                tracing::warn!(
                    caller = %caller_app_instance_id,
                    owner = %owner,
                    "Rejected pairing v3 intent whose client TLS cert is pinned to another peer"
                );
                return Err(PairingIdentityInvalid);
            }
            Ok(_) => {}
            Err(e) => {
                tracing::error!("Failed to check SPKI ownership during pairing v3 intent: {e}");
                return Err(PairingInvalidState);
            }
        }
        Ok(Some(observed))
    }

    async fn create_acceptor_session(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        intent_hash: &[u8; 32],
        fingerprint: String,
        bound_client_spki: Option<SpkiSha256>,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        let negotiated_capabilities = match bound_client_spki {
            Some(client_spki) => vec![pairing_v3_tls_capability(
                &client_spki,
                self.secure_store.tls_identity().spki_sha256(),
            )],
            None => NEGOTIATED_CAPABILITIES.to_vec(),
        };
        let include_acceptor_tls_spki = bound_client_spki.is_some();
        let mut replaced_peer_session = false;
        let mut session_id_collisions = 0;
        loop {
            let session_id_bytes = random_bytes(SESSION_ID_SIZE);
            let session_id = hex(&session_id_bytes);
            let acceptor_nonce = random_bytes(NONCE_SIZE);
            let material = self
                .prepare_generation(
                    &session_id_bytes,
                    1,
                    &intent.initiator_app_instance_id,
                    &intent.initiator_sign_public_key,
                    &intent.initiator_crypt_public_key,
                    intent_hash,
                    &acceptor_nonce,
                    include_acceptor_tls_spki,
                )
                .map_err(|_| PairingInvalidState)?;
            let now = (self.now_epoch_millis)();
            let session = PairingSession {
                session_id: session_id.clone(),
                session_id_bytes,
                role: PakeRole::Acceptor,
                request_id: hex(&intent.request_id),
                peer_app_instance_id: intent.initiator_app_instance_id.clone(),
                peer_display_name: intent.initiator_display_name.clone(),
                peer_sign_public_key: intent.initiator_sign_public_key.clone(),
                peer_crypt_public_key: intent.initiator_crypt_public_key.clone(),
                peer_key_fingerprint: fingerprint.clone(),
                local_nonce: acceptor_nonce,
                peer_nonce: intent.initiator_nonce.clone(),
                selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
                negotiated_capabilities: negotiated_capabilities.clone(),
                peer_tls_spki_sha256: bound_client_spki,
                intent_hash: Some(intent_hash.to_vec()),
                offer_hash: Some(material.offer_hash.clone()),
                local_pake_share: Some(material.local_pake_share.clone()),
                peer_pake_share: None,
                token_generation: 1,
                pin: Some(material.pin.clone()),
                pin_expires_at: material.pin_expires_at,
                generation_frozen_until: 0,
                proof_attempts: 0,
                pake_session: Some(material.pake_session.clone()),
                session_keys: None,
                transcript_hash: None,
                state: PinAvailable,
                created_at: now,
                expires_at: now + self.timings.session_ttl_millis,
            };
            match self.session_store.create(session) {
                PairingSessionCreateResult::Created(_) => {
                    let offer = material.offer.clone();
                    self.start_acceptor_runtime(&session_id, material.offer);
                    self.ensure_maintenance();
                    tracing::info!(
                        "pairing v3 session created session={} peerKey={} tlsBound={}",
                        short_id(&session_id),
                        key_fingerprint::display(&fingerprint),
                        include_acceptor_tls_spki
                    );
                    return Ok(offer);
                }
                PairingSessionCreateResult::Duplicate(existing) => {
                    if existing.peer_tls_spki_sha256.is_some()
                        && existing.peer_tls_spki_sha256 != bound_client_spki
                    {
                        return Err(PairingIdentityInvalid);
                    }
                    return match self.runtime(&existing.session_id) {
                        Some(runtime) => Ok(runtime.current_offer.lock().await.clone()),
                        None => Err(PairingInvalidState),
                    };
                }
                PairingSessionCreateResult::PeerAlreadyActive(existing) => {
                    if replaced_peer_session {
                        return Err(PairingInvalidState);
                    }
                    // A fresh intent signed by the same key means the peer restarted its
                    // attempt: the old session can never complete, so it is replaced.
                    tracing::info!(
                        "pairing v3 replacing stale session={}",
                        short_id(&existing.session_id)
                    );
                    self.session_store.cancel(&existing.session_id).await;
                    self.cleanup_runtime(&existing.session_id);
                    replaced_peer_session = true;
                }
                PairingSessionCreateResult::IdentityConflict(_) => {
                    return Err(PairingIdentityInvalid);
                }
                PairingSessionCreateResult::IntentConsumed => return Err(PairingSessionConsumed),
                PairingSessionCreateResult::SessionIdCollision => {
                    session_id_collisions += 1;
                    if session_id_collisions >= MAX_SESSION_ID_COLLISION_RETRIES {
                        return Err(PairingInvalidState);
                    }
                }
                PairingSessionCreateResult::CapacityExceeded => {
                    return Err(PairingCapacityExceeded);
                }
            }
        }
    }

    pub async fn handle_proof(
        &self,
        proof: &PairingProofV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
    ) -> Result<PairingProofResponseV3, PairingV3ErrorCode> {
        self.handle_proof_with_tls(proof, caller_app_instance_id, remote_address, None)
            .await
    }

    pub async fn handle_proof_with_tls(
        &self,
        proof: &PairingProofV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
        observed_client_spki: Option<SpkiSha256>,
    ) -> Result<PairingProofResponseV3, PairingV3ErrorCode> {
        validate_proof_shape(proof)?;
        let session_id = hex(&proof.session_id);
        let session = self
            .session_store
            .get(&session_id)
            .filter(|s| {
                s.role == PakeRole::Acceptor && s.peer_app_instance_id == caller_app_instance_id
            })
            .ok_or(PairingSessionNotFound)?;
        if session.peer_tls_spki_sha256.is_some()
            && session.peer_tls_spki_sha256 != observed_client_spki
        {
            tracing::warn!(
                session = %short_id(&session_id),
                peer = %caller_app_instance_id,
                "Rejected pairing v3 proof with mismatched TLS client certificate"
            );
            return Err(PairingIdentityInvalid);
        }
        let source = PairingAttemptSource {
            peer_key_fingerprint: Some(session.peer_key_fingerprint.clone()),
            peer_app_instance_id: Some(session.peer_app_instance_id.clone()),
            remote_address: remote_address.map(Into::into),
        };
        if !self.rate_limiter.try_acquire(&source) {
            return Err(PairingRateLimited);
        }
        let Some(proof_attempt) = self.acceptance_window.try_begin_proof_attempt() else {
            return Err(if self.acceptance_window.is_locked() {
                PairingDisabled
            } else {
                PairingRateLimited
            });
        };
        // From here on, dropping `proof_attempt` releases it; `proof_failure` spends it.
        let negotiating = match self
            .session_store
            .begin_proof(
                &session_id,
                proof.token_generation,
                self.timings.generation_grace_millis,
            )
            .await
        {
            PairingBeginProofResult::Proceed(session) => session,
            PairingBeginProofResult::WrongGeneration
            | PairingBeginProofResult::PinExpired
            | PairingBeginProofResult::AttemptsExhausted
            | PairingBeginProofResult::GenerationNotReady => return Err(PairingPinExpired),
            PairingBeginProofResult::InvalidState(state) => return Err(state_refusal_code(state)),
            PairingBeginProofResult::NotFound => return Err(PairingSessionNotFound),
        };
        let (Some(pake_session), Some(acceptor_share)) = (
            negotiating.pake_session.clone(),
            negotiating.local_pake_share.clone(),
        ) else {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        };
        let Ok(shared_secret) = pake_session.derive_shared_secret(&proof.initiator_pake_share)
        else {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        };
        let hash = transcript_hash(&self.build_transcript(
            &negotiating,
            &proof.initiator_pake_share,
            &acceptor_share,
        ));
        if hash.as_slice() != proof.transcript_hash {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        }
        let keys = derive_session_keys(&hash, shared_secret.as_slice());
        drop(shared_secret);
        let confirmation_valid = constant_time_equals(
            &initiator_confirmation(&keys, &hash),
            &proof.initiator_key_confirmation,
        );
        let identity_valid = confirmation_valid
            && decode_public_key(&negotiating.peer_sign_public_key).is_ok_and(|key| {
                verify_data(
                    &key,
                    &proof.initiator_identity_signature,
                    &identity_signature_payload(PakeRole::Initiator, &hash),
                )
            });
        if !identity_valid {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        }
        let response = PairingProofResponseV3 {
            session_id: proof.session_id.clone(),
            transcript_hash: hash.to_vec(),
            acceptor_key_confirmation: acceptor_confirmation(&keys, &hash).to_vec(),
            acceptor_identity_signature: sign_data(
                &self.secure_store.secure_key_pair().sign.secret,
                &identity_signature_payload(PakeRole::Acceptor, &hash),
            ),
        };
        match self
            .session_store
            .complete_proof(
                &session_id,
                proof.token_generation,
                hash.to_vec(),
                keys,
                proof.initiator_pake_share.clone(),
            )
            .await
        {
            PairingCompleteProofResult::Confirmed(_) => {}
            PairingCompleteProofResult::WrongGeneration
            | PairingCompleteProofResult::DeadlineExceeded => return Err(PairingPinExpired),
            PairingCompleteProofResult::InvalidState(state) => {
                return Err(state_refusal_code(state));
            }
            PairingCompleteProofResult::NotFound => return Err(PairingSessionNotFound),
        }
        drop(proof_attempt);
        tracing::info!(
            "pairing v3 proof accepted session={}",
            short_id(&session_id)
        );
        Ok(response)
    }

    pub async fn handle_commit(
        &self,
        commit: &PairingCommitV3,
        caller_app_instance_id: &str,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        self.handle_commit_with_tls(commit, caller_app_instance_id, None)
            .await
    }

    pub async fn handle_commit_with_tls(
        &self,
        commit: &PairingCommitV3,
        caller_app_instance_id: &str,
        observed_client_spki: Option<SpkiSha256>,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        validate_commit_shape(commit)?;
        let session_id = hex(&commit.session_id);
        let commit_mac_hex = hex(&commit.commit_mac);
        let Some(session) = self.session_store.get(&session_id) else {
            // The card may be pruned already; the receipt cache still resolves retries, but
            // only for the peer (and matching pinned TLS certificate, if any) that earned it.
            if let Ok(Some(entry)) = self
                .secure_store
                .get_peer_transport_security(caller_app_instance_id)
                && entry.pinned_spki_sha256.is_some()
                && entry.pinned_spki_sha256 != observed_client_spki
            {
                return Err(PairingIdentityInvalid);
            }
            return match self.receipt_cache.lookup(
                &session_id,
                caller_app_instance_id,
                &commit_mac_hex,
            ) {
                Lookup::Hit(ack) => Ok(ack),
                Lookup::Conflict => Err(PairingSessionConsumed),
                Lookup::Miss => Err(PairingSessionNotFound),
            };
        };
        if session.role != PakeRole::Acceptor
            || session.peer_app_instance_id != caller_app_instance_id
        {
            return Err(PairingSessionNotFound);
        }
        if session.peer_tls_spki_sha256.is_some()
            && session.peer_tls_spki_sha256 != observed_client_spki
        {
            tracing::warn!(
                session = %short_id(&session_id),
                peer = %caller_app_instance_id,
                "Rejected pairing v3 commit with mismatched TLS client certificate"
            );
            return Err(PairingIdentityInvalid);
        }
        match session.state {
            Trusted => match self.receipt_cache.lookup(
                &session_id,
                caller_app_instance_id,
                &commit_mac_hex,
            ) {
                Lookup::Hit(ack) => Ok(ack),
                _ => Err(PairingSessionConsumed),
            },
            PeerConfirmed | Committing => {
                self.accept_commit(&session, commit, &session_id, &commit_mac_hex)
                    .await
            }
            state => Err(state_refusal_code(state)),
        }
    }

    async fn accept_commit(
        &self,
        session: &PairingSession,
        commit: &PairingCommitV3,
        session_id: &str,
        commit_mac_hex: &str,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        let (Some(keys), Some(transcript_hash)) = (&session.session_keys, &session.transcript_hash)
        else {
            return Err(PairingInvalidState);
        };
        if *transcript_hash != commit.transcript_hash
            || !constant_time_equals(&commit_mac(keys, transcript_hash), &commit.commit_mac)
        {
            return Err(PairingProofInvalid);
        }
        if session.state == PeerConfirmed {
            match self.session_store.begin_commit(session_id).await {
                PairingSessionTransitionResult::Success(_)
                | PairingSessionTransitionResult::InvalidState(Committing) => {}
                _ => return Err(PairingInvalidState),
            }
        }
        let ack = PairingCommitAckV3 {
            session_id: commit.session_id.clone(),
            transcript_hash: transcript_hash.clone(),
            receipt_mac: receipt_mac(keys, transcript_hash).to_vec(),
        };
        let peer = session.peer_app_instance_id.as_str();
        let mut canonical_ack = None;
        let mut persistence_failed = false;
        let completed = self
            .session_store
            .complete_trust(session_id, async |_| {
                match self.receipt_cache.lookup(session_id, peer, commit_mac_hex) {
                    Lookup::Hit(cached) => {
                        canonical_ack = Some(cached);
                        true
                    }
                    Lookup::Conflict => false,
                    Lookup::Miss => {
                        let persist_result = match session.peer_tls_spki_sha256 {
                            Some(peer_spki) => self
                                .secure_store
                                .save_crypt_public_key_with_tls_pin(
                                    peer,
                                    &session.peer_crypt_public_key,
                                    &peer_spki,
                                    MAX_TRANSPORT_VERSION,
                                )
                                .map(drop),
                            None => self
                                .secure_store
                                .save_crypt_public_key(peer, &session.peer_crypt_public_key),
                        };
                        if let Err(e) = persist_result {
                            tracing::error!(
                                "pairing v3 key persistence failed session={}: {e}",
                                short_id(session_id)
                            );
                            persistence_failed = true;
                            return false;
                        }
                        match self.receipt_cache.record_or_lookup(
                            session_id,
                            peer,
                            commit_mac_hex,
                            &ack,
                        ) {
                            Record::Inserted(recorded) | Record::Hit(recorded) => {
                                canonical_ack = Some(recorded);
                                true
                            }
                            Record::Conflict => false,
                        }
                    }
                }
            })
            .await;
        if persistence_failed {
            return Err(PairingInvalidState);
        }
        if let PairingSessionTransitionResult::Success(_) = completed {
            self.cleanup_runtime(session_id);
            tracing::info!(
                "pairing v3 session completed session={}",
                short_id(session_id)
            );
            return Ok(canonical_ack.expect("a successful trust guard records the receipt"));
        }
        // Concurrent byte-identical commits wait for the first finalization and then resolve to
        // its original receipt.
        match self.receipt_cache.lookup(session_id, peer, commit_mac_hex) {
            Lookup::Hit(cached) => return Ok(cached),
            Lookup::Conflict => return Err(PairingSessionConsumed),
            Lookup::Miss => {}
        }
        Err(match self.session_store.get(session_id).map(|s| s.state) {
            Some(Trusted) => PairingSessionConsumed,
            Some(state) => state_refusal_code(state),
            None => PairingInvalidState,
        })
    }

    /// Advisory and idempotent: only the calling peer's own active session is cancelled.
    pub async fn handle_cancel(
        &self,
        cancel: &PairingCancelV3,
        caller_app_instance_id: &str,
    ) -> Result<(), PairingV3ErrorCode> {
        if cancel.session_id.len() != SESSION_ID_SIZE {
            return Err(PairingSessionNotFound);
        }
        let session_id = hex(&cancel.session_id);
        let is_callers_active_session = self
            .session_store
            .get(&session_id)
            .is_some_and(|s| s.peer_app_instance_id == caller_app_instance_id && s.is_active());
        // Gate on the atomic transition, not the read above: the session may reach a terminal
        // state in between, and that path already cleaned up.
        if is_callers_active_session
            && let PairingSessionTransitionResult::Success(_) =
                self.session_store.cancel(&session_id).await
        {
            self.cleanup_runtime(&session_id);
            tracing::info!(
                "pairing v3 session cancelled by peer session={}",
                short_id(&session_id)
            );
        }
        Ok(())
    }

    /// Local reject; wins over any session that has not entered trust finalization.
    pub async fn reject_session(&self, session_id: &str) -> bool {
        let rejected = matches!(
            self.session_store.reject(session_id).await,
            PairingSessionTransitionResult::Success(_)
        );
        if rejected {
            self.cleanup_runtime(session_id);
        }
        rejected
    }

    /// Removes a terminal session card (UI dismiss).
    pub fn dismiss_session(&self, session_id: &str) -> bool {
        self.session_store.remove_terminal(session_id)
    }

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

    // Shared internals

    #[allow(clippy::too_many_arguments)]
    fn prepare_generation(
        &self,
        session_id_bytes: &[u8],
        token_generation: i64,
        initiator_app_instance_id: &str,
        initiator_sign_public_key: &[u8],
        initiator_crypt_public_key: &[u8],
        intent_hash: &[u8],
        acceptor_nonce: &[u8],
        include_acceptor_tls_spki: bool,
    ) -> Result<GenerationMaterial, PakeError> {
        let key_pair = self.secure_store.secure_key_pair();
        let own_sign_public_key = key_pair.sign_public_key_bytes();
        let own_crypt_public_key = key_pair.crypt_public_key_bytes();
        let pin_context = encode_pin_context(
            session_id_bytes,
            token_generation,
            &self.app_info.app_instance_id,
            initiator_app_instance_id,
            &own_sign_public_key,
            &own_crypt_public_key,
            initiator_sign_public_key,
            initiator_crypt_public_key,
        );
        let pin_secret = Zeroizing::new(random_bytes(PIN_SECRET_SIZE));
        let pin = derive_pin(&pin_secret, &pin_context);
        let context = PakeContext::new(
            session_id_bytes,
            initiator_app_instance_id.to_owned(),
            self.app_info.app_instance_id.clone(),
            pin_context,
        )?;
        let pake_session = self
            .pake_provider
            .create_session(PakeRole::Acceptor, &pin, &context)?;
        let local_pake_share = pake_session.local_share().to_vec();
        let pin_expires_at = (self.now_epoch_millis)() + self.timings.pin_lifetime_millis;
        let mut offer = PairingOfferV3 {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
            session_id: session_id_bytes.to_vec(),
            request_hash: intent_hash.to_vec(),
            token_generation,
            pin_expires_at,
            initiator_app_instance_id: initiator_app_instance_id.to_owned(),
            acceptor_app_instance_id: self.app_info.app_instance_id.clone(),
            acceptor_sign_public_key: own_sign_public_key,
            acceptor_crypt_public_key: own_crypt_public_key,
            acceptor_nonce: acceptor_nonce.to_vec(),
            acceptor_pake_share: local_pake_share.clone(),
            signature: Vec::new(),
            acceptor_tls_spki_sha256: include_acceptor_tls_spki
                .then(|| self.secure_store.tls_identity().spki_sha256().to_vec()),
        };
        offer.signature = sign_data(
            &key_pair.sign.secret,
            &encode_offer_signature_payload(&offer),
        );
        Ok(GenerationMaterial {
            pin,
            pake_session: Arc::new(pake_session),
            local_pake_share,
            offer_hash: offer_hash(&offer).to_vec(),
            offer,
            pin_expires_at,
        })
    }

    fn runtime(&self, session_id: &str) -> Option<Arc<AcceptorRuntime>> {
        lock(&self.acceptor_runtimes).get(session_id).cloned()
    }

    fn start_acceptor_runtime(self: &Arc<Self>, session_id: &str, offer: PairingOfferV3) {
        let runtime = Arc::new(AcceptorRuntime {
            current_offer: tokio::sync::Mutex::new(offer),
            rotation_nudge: Notify::new(),
            rotation_task: Mutex::default(),
        });
        lock(&self.acceptor_runtimes).insert(session_id.to_owned(), runtime.clone());
        let task = tokio::spawn(rotation_loop(Arc::downgrade(self), session_id.to_owned()));
        *lock(&runtime.rotation_task) = Some(task);
    }

    /// One rotation step. `None` ends the loop.
    async fn rotate_once(&self, session_id: &str) -> Option<RotationStep> {
        let session = self.session_store.get(session_id)?;
        if !matches!(session.state, PinAvailable | PakeNegotiating) {
            return None;
        }
        let runtime = self.runtime(session_id)?;
        let now = (self.now_epoch_millis)();
        let due_at = session.pin_expires_at.max(session.generation_frozen_until);
        if now < due_at {
            let wait = Duration::from_millis((due_at - now) as u64);
            return Some(RotationStep::Wait(wait, runtime));
        }
        let material = self
            .prepare_generation(
                &session.session_id_bytes,
                session.token_generation + 1,
                &session.peer_app_instance_id,
                &session.peer_sign_public_key,
                &session.peer_crypt_public_key,
                session.intent_hash.as_deref()?,
                &session.local_nonce,
                session.peer_tls_spki_sha256.is_some(),
            )
            .ok()?;
        let (generation, offer) = material.into_new_generation();
        // Store rotation and offer replacement publish atomically with respect to retries.
        let mut current_offer = runtime.current_offer.lock().await;
        match self
            .session_store
            .rotate_generation(session_id, session.token_generation, generation)
            .await
        {
            PairingRotateResult::Rotated(rotated) => {
                *current_offer = offer;
                tracing::info!(
                    "pairing v3 generation rotated session={} generation={}",
                    short_id(session_id),
                    rotated.token_generation
                );
                Some(RotationStep::Again)
            }
            PairingRotateResult::Frozen | PairingRotateResult::StaleGeneration => {
                Some(RotationStep::Again)
            }
            PairingRotateResult::InvalidState(_) | PairingRotateResult::NotFound => None,
        }
    }

    fn ensure_maintenance(self: &Arc<Self>) {
        let mut task = lock(&self.maintenance_task);
        if task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        *task = Some(tokio::spawn(maintenance_loop(Arc::downgrade(self))));
    }

    /// One maintenance pass. Returns false when the loop should stop.
    async fn maintain_once(&self) -> bool {
        for expired in self.session_store.expire_due_sessions().await {
            self.cleanup_runtime(&expired.session_id);
        }
        self.session_store.prune_terminal(TERMINAL_RETENTION_MILLIS);
        // Stop only under the lock, re-checking emptiness: a session created after an
        // unlocked check saw this task as running and did not start a new one.
        let mut task = lock(&self.maintenance_task);
        if self.session_store.is_empty() {
            *task = None;
            return false;
        }
        true
    }

    fn cleanup_runtime(&self, session_id: &str) {
        let runtime = lock(&self.acceptor_runtimes).remove(session_id);
        if let Some(task) = runtime.and_then(|r| lock(&r.rotation_task).take()) {
            task.abort();
        }
        lock(&self.initiator_runtimes).remove(session_id);
    }

    /// The single funnel for every acceptor-side proof rejection. Each spends the same budgets:
    /// the per-generation attempt (via `record_proof_failure`) and the window-wide failure
    /// budget, so no rejection path is an extra, unbudgeted guess.
    async fn proof_failure(
        &self,
        session_id: &str,
        proof_attempt: ProofAttempt<'_>,
    ) -> PairingV3ErrorCode {
        self.session_store.record_proof_failure(session_id).await;
        if proof_attempt.record_failure() {
            tracing::warn!(
                "pairing v3 acceptance window locked after too many proof failures; \
                 a local Add Device gesture is required to resume"
            );
        }
        // The failed proof invalidated the generation: rotate a fresh PIN right away.
        if let Some(runtime) = self.runtime(session_id) {
            runtime.rotation_nudge.notify_one();
        }
        tracing::info!(
            "pairing v3 proof rejected session={} reason=proof_invalid",
            short_id(session_id)
        );
        PairingProofInvalid
    }

    fn build_transcript(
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

    fn validate_intent_shape(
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

/// Runs until the session leaves the PIN states, its runtime is cleaned up (which aborts this
/// task), or the service is dropped.
impl Drop for PairingProtocolV3Service {
    /// Background tasks hold only `Weak` references; abort them so none outlives the service.
    fn drop(&mut self) {
        for runtime in lock(&self.acceptor_runtimes).values() {
            if let Some(task) = lock(&runtime.rotation_task).take() {
                task.abort();
            }
        }
        if let Some(task) = lock(&self.maintenance_task).take() {
            task.abort();
        }
    }
}

async fn rotation_loop(service: Weak<PairingProtocolV3Service>, session_id: String) {
    loop {
        let Some(strong) = service.upgrade() else {
            return;
        };
        let step = strong.rotate_once(&session_id).await;
        // Wait without keeping the service alive.
        drop(strong);
        match step {
            None => return,
            Some(RotationStep::Again) => {}
            Some(RotationStep::Wait(wait, runtime)) => {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = runtime.rotation_nudge.notified() => {}
                }
            }
        }
    }
}

enum RotationStep {
    /// Re-check at once.
    Again,
    /// Sleep until the PIN is due, or until a failed proof nudges the runtime.
    Wait(Duration, Arc<AcceptorRuntime>),
}

async fn maintenance_loop(service: Weak<PairingProtocolV3Service>) {
    loop {
        tokio::time::sleep(MAINTENANCE_INTERVAL).await;
        let Some(service) = service.upgrade() else {
            return;
        };
        if !service.maintain_once().await {
            return;
        }
    }
}

fn validate_proof_shape(proof: &PairingProofV3) -> Result<(), PairingV3ErrorCode> {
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

fn validate_commit_shape(commit: &PairingCommitV3) -> Result<(), PairingV3ErrorCode> {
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
fn refusal_code(failure: &ClientApiError) -> Option<PairingV3ErrorCode> {
    failure.error_code().and_then(pairing_v3_error_code_of)
}

/// The initiator's checks of an offer against the intent it answers.
fn validate_offer(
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

fn state_refusal_code(state: PairingSessionState) -> PairingV3ErrorCode {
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn short_id(session_id: &str) -> &str {
    session_id.get(..8).unwrap_or(session_id)
}

#[cfg(test)]
mod tests;
