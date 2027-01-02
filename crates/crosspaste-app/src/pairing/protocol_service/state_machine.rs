//! Sans-I/O Pairing v3 protocol decision, cryptographic verification, and scheduling engine.
//!
//! Pure synchronous functions with no async runtime, transport, storage, session-store, or wall
//! clock dependencies. [`super::PairingProtocolV3Service`] orchestrates I/O, locks, persistence,
//! and background timers around these transitions.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::pairing_v3::{
    PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3, PairingProofResponseV3,
    PairingProofV3, PairingQrIntentV3,
    PairingV3ErrorCode::{self, *},
};
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::pairing::key_schedule::{
    acceptor_confirmation, commit_mac, constant_time_equals, derive_session_keys,
    identity_signature_payload, initiator_confirmation, receipt_mac,
};
use crosspaste_crypto::pairing::transcript_codec::{
    encode_intent_signature_payload, encode_qr_intent_signature_payload, intent_hash, offer_hash,
    pairing_v3_qr_capability, qr_intent_hash, transcript_hash,
};
use crosspaste_crypto::pairing::{
    PIN_LENGTH, PROTOCOL_VERSION, PairingSessionKeys, PairingTranscript, PakeRole,
    QR_TOKEN_ID_SIZE, key_fingerprint,
};
use crosspaste_crypto::signature::{sign_data, verify_data};
use crosspaste_crypto::tls_bootstrap::pairing_v3_tls_capability;
use crosspaste_crypto::{SecureKeyPair, SpkiSha256};

use super::NEGOTIATED_CAPABILITIES;
use super::validation::{
    refusal_code, state_refusal_code, validate_intent_shape, validate_offer,
    validate_qr_intent_shape,
};
use crate::device::is_same_app_instance_id;
use crate::net::client_api::ClientApiError;
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::pairing::receipt_cache::Lookup;
use crate::pairing::session::PairingSession;
use crate::pairing::session_state::PairingSessionState::{self, *};
use crate::pairing::session_store::{
    PairingBeginProofResult, PairingCompleteProofResult, PairingRotateResult,
};

/// Local device identity snapshot needed by pure transcript and verification routines.
pub(super) struct LocalPairingIdentity<'a> {
    pub(super) app_instance_id: &'a str,
    pub(super) key_pair: &'a SecureKeyPair,
}

/// Result of querying the reverse SPKI pin index for a peer TLS certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SpkiOwnership {
    Unowned,
    OwnedBy(String),
    LookupFailed,
}

/// Verified cryptographic identity extracted from an accepted [`PairingIntentV3`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct VerifiedAcceptorIntent {
    pub(super) fingerprint: String,
    pub(super) intent_hash: [u8; 32],
}

/// Outputs produced after verifying an incoming initiator [`PairingProofV3`].
pub(super) struct VerifiedAcceptorProof {
    pub(super) response: PairingProofResponseV3,
    pub(super) transcript_hash: [u8; 32],
    pub(super) keys: PairingSessionKeys,
}

/// Pure execution plan for an acceptor handling [`PairingCommitV3`] against a live session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AcceptorCommitPlan {
    LookupCachedAck,
    PersistTrust {
        needs_begin_commit: bool,
        ack: PairingCommitAckV3,
    },
    Refuse(PairingV3ErrorCode),
}

/// Pure scheduling decision for one pass of the acceptor PIN rotation loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RotationDecision {
    Stop,
    WaitMillis(u64),
    Rotate { next_generation: i64 },
}

/// Outputs produced by the initiator when constructing a [`PairingProofV3`] message.
pub(super) struct BuiltInitiatorProof {
    pub(super) proof: PairingProofV3,
    pub(super) transcript_hash: [u8; 32],
    pub(super) keys: PairingSessionKeys,
}

/// Pure retry decision for an initiator commit transport error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommitRetryDecision {
    Stop,
    RetryAfter(Duration),
}

/// Pure error classification for an initiator `refresh_offer` transport failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RefreshErrorDecision {
    NetworkError,
    Refused {
        code: PairingV3ErrorCode,
        fail_session: bool,
    },
}

/// Pure transcript reconstruction from a local identity and stored session anchors.
pub(super) fn build_transcript(
    local: &LocalPairingIdentity<'_>,
    session: &PairingSession,
    initiator_pake_share: &[u8],
    acceptor_pake_share: &[u8],
) -> PairingTranscript {
    let own = (
        local.app_instance_id.to_owned(),
        session.local_nonce.clone(),
        local.key_pair.sign_public_key_bytes(),
        local.key_pair.crypt_public_key_bytes(),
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

/// Computes the negotiated capability list for either a TLS-bound v4 session or a legacy v3 one.
pub(super) fn negotiated_capabilities(tls_pair: Option<(&SpkiSha256, &SpkiSha256)>) -> Vec<String> {
    match tls_pair {
        Some((initiator_spki, acceptor_spki)) => {
            vec![pairing_v3_tls_capability(initiator_spki, acceptor_spki)]
        }
        None => NEGOTIATED_CAPABILITIES.to_vec(),
    }
}

/// Computes the deterministic capability list for a QR-driven Pairing v3 session:
/// index 0 is `qr_v3:<16-hex>`, followed by `tls_mtls_v4:<init_hex>:<acc_hex>` when TLS-bound.
pub(super) fn qr_negotiated_capabilities(
    qr_token_id: &[u8; QR_TOKEN_ID_SIZE],
    tls_pair: Option<(&SpkiSha256, &SpkiSha256)>,
) -> Vec<String> {
    let mut caps = Vec::with_capacity(if tls_pair.is_some() { 2 } else { 1 });
    caps.push(pairing_v3_qr_capability(qr_token_id));
    if let Some((initiator_spki, acceptor_spki)) = tls_pair {
        caps.push(pairing_v3_tls_capability(initiator_spki, acceptor_spki));
    }
    caps
}

/// Verifies that an observed TLS certificate matches a session's bound SPKI when TLS-bound.
pub(super) fn verify_session_tls_binding(
    bound_spki: Option<SpkiSha256>,
    observed_spki: Option<SpkiSha256>,
) -> Result<(), PairingV3ErrorCode> {
    if bound_spki.is_some() && bound_spki != observed_spki {
        return Err(PairingIdentityInvalid);
    }
    Ok(())
}

/// Checks whether a reverse SPKI ownership lookup permits binding to `peer_app_instance_id`.
pub(super) fn verify_spki_ownership(
    peer_app_instance_id: &str,
    ownership: SpkiOwnership,
) -> Result<(), PairingV3ErrorCode> {
    match ownership {
        SpkiOwnership::OwnedBy(owner) if owner != peer_app_instance_id => {
            Err(PairingIdentityInvalid)
        }
        SpkiOwnership::Unowned | SpkiOwnership::OwnedBy(_) => Ok(()),
        SpkiOwnership::LookupFailed => Err(PairingInvalidState),
    }
}

// ---------------------------------------------------------------------------
// Acceptor pure protocol rules
// ---------------------------------------------------------------------------

/// Runs all acceptor-side intent gates prior to reverse SPKI ownership lookup:
/// feature flag, protocol version, acceptance window, wire shape, ciphersuite, and TLS channel
/// binding / plaintext downgrade protection.
#[allow(clippy::too_many_arguments)]
pub(super) fn validate_acceptor_intent_pre_tls(
    pairing_v3_enabled: bool,
    acceptance_window_open: bool,
    local_app_instance_id: &str,
    local_max_transport_version: Option<i32>,
    supported_ciphersuite: &str,
    intent: &PairingIntentV3,
    caller_app_instance_id: &str,
    observed_client_spki: Option<SpkiSha256>,
    is_tls: bool,
) -> Result<Option<SpkiSha256>, PairingV3ErrorCode> {
    if !pairing_v3_enabled || intent.protocol_version != PROTOCOL_VERSION {
        return Err(PairingVersionUnsupported);
    }
    if !acceptance_window_open {
        return Err(PairingDisabled);
    }
    validate_intent_shape(local_app_instance_id, intent, caller_app_instance_id)?;
    if !intent
        .supported_ciphersuites
        .iter()
        .any(|suite| suite == supported_ciphersuite)
    {
        return Err(PairingCiphersuiteUnsupported);
    }
    if !is_tls {
        // A v4 initiator always attaches `initiatorTlsSpkiSha256`. Rejecting that field over
        // plaintext HTTP on a v4 acceptor prevents two v4 devices from silently downgrading to
        // unpinned v3 on a transient TLS error while keeping legacy v3 initiators compatible.
        if local_max_transport_version.is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
            && intent.initiator_tls_spki_sha256.is_some()
        {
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
    Ok(Some(observed))
}

/// Verifies the initiator's public keys and intent signature, returning the canonical fingerprint
/// and intent hash.
pub(super) fn verify_acceptor_intent_crypto(
    intent: &PairingIntentV3,
) -> Result<VerifiedAcceptorIntent, PairingV3ErrorCode> {
    let initiator_sign_key =
        decode_public_key(&intent.initiator_sign_public_key).map_err(|_| PairingIdentityInvalid)?;
    decode_public_key(&intent.initiator_crypt_public_key).map_err(|_| PairingIdentityInvalid)?;
    if !verify_data(
        &initiator_sign_key,
        &intent.signature,
        &encode_intent_signature_payload(intent),
    ) {
        return Err(PairingIdentityInvalid);
    }
    Ok(VerifiedAcceptorIntent {
        fingerprint: key_fingerprint::of(&intent.initiator_sign_public_key),
        intent_hash: intent_hash(intent),
    })
}

/// Runs all acceptor-side QR intent gates prior to reverse SPKI ownership lookup:
/// feature flag, protocol version, wire shape, ciphersuite, and strict TLS channel binding /
/// plaintext downgrade protection against the QR slot's `tls_spki_bound` flag.
#[allow(clippy::too_many_arguments)]
pub(super) fn validate_acceptor_qr_intent_pre_tls(
    pairing_v3_enabled: bool,
    slot_tls_spki_bound: bool,
    local_app_instance_id: &str,
    supported_ciphersuite: &str,
    intent: &PairingQrIntentV3,
    caller_app_instance_id: &str,
    observed_client_spki: Option<SpkiSha256>,
    is_tls: bool,
) -> Result<Option<SpkiSha256>, PairingV3ErrorCode> {
    if !pairing_v3_enabled || intent.protocol_version != PROTOCOL_VERSION {
        return Err(PairingVersionUnsupported);
    }
    validate_qr_intent_shape(local_app_instance_id, intent, caller_app_instance_id)?;
    if !intent
        .supported_ciphersuites
        .iter()
        .any(|suite| suite == supported_ciphersuite)
    {
        return Err(PairingCiphersuiteUnsupported);
    }
    if !is_tls {
        // When the QR code advertised `t` (TLS SPKI), plaintext downgrade is strictly forbidden.
        if slot_tls_spki_bound || intent.initiator_tls_spki_sha256.is_some() {
            return Err(PairingIdentityInvalid);
        }
        return Ok(None);
    }
    if slot_tls_spki_bound {
        let (Some(claimed), Some(observed)) = (
            intent.initiator_tls_spki_sha256.as_deref(),
            observed_client_spki,
        ) else {
            return Err(PairingIdentityInvalid);
        };
        if claimed != observed.as_slice() {
            return Err(PairingIdentityInvalid);
        }
        return Ok(Some(observed));
    }
    match intent.initiator_tls_spki_sha256.as_deref() {
        Some(claimed) => {
            let Some(observed) = observed_client_spki else {
                return Err(PairingIdentityInvalid);
            };
            if claimed != observed.as_slice() {
                return Err(PairingIdentityInvalid);
            }
            Ok(Some(observed))
        }
        None => Ok(None),
    }
}

/// Verifies the initiator's public keys and QR intent signature under
/// `CrossPaste-Pairing-v3-QR-Intent`, returning the canonical fingerprint and intent hash.
pub(super) fn verify_acceptor_qr_intent_crypto(
    intent: &PairingQrIntentV3,
) -> Result<VerifiedAcceptorIntent, PairingV3ErrorCode> {
    let initiator_sign_key =
        decode_public_key(&intent.initiator_sign_public_key).map_err(|_| PairingIdentityInvalid)?;
    decode_public_key(&intent.initiator_crypt_public_key).map_err(|_| PairingIdentityInvalid)?;
    if !verify_data(
        &initiator_sign_key,
        &intent.signature,
        &encode_qr_intent_signature_payload(intent),
    ) {
        return Err(PairingIdentityInvalid);
    }
    Ok(VerifiedAcceptorIntent {
        fingerprint: key_fingerprint::of(&intent.initiator_sign_public_key),
        intent_hash: qr_intent_hash(intent),
    })
}

/// Maps `PairingSessionStore::begin_proof` outcomes to the acceptor's wire error code.
pub(super) fn map_begin_proof_for_acceptor(
    result: PairingBeginProofResult,
) -> Result<PairingSession, PairingV3ErrorCode> {
    match result {
        PairingBeginProofResult::Proceed(session) => Ok(session),
        PairingBeginProofResult::WrongGeneration
        | PairingBeginProofResult::PinExpired
        | PairingBeginProofResult::AttemptsExhausted
        | PairingBeginProofResult::GenerationNotReady => Err(PairingPinExpired),
        PairingBeginProofResult::InvalidState(state) => Err(state_refusal_code(state)),
        PairingBeginProofResult::NotFound => Err(PairingSessionNotFound),
    }
}

/// Maps `PairingSessionStore::complete_proof` outcomes to the acceptor's wire error code.
pub(super) fn map_complete_proof_for_acceptor(
    result: PairingCompleteProofResult,
) -> Result<(), PairingV3ErrorCode> {
    match result {
        PairingCompleteProofResult::Confirmed(_) => Ok(()),
        PairingCompleteProofResult::WrongGeneration
        | PairingCompleteProofResult::DeadlineExceeded => Err(PairingPinExpired),
        PairingCompleteProofResult::InvalidState(state) => Err(state_refusal_code(state)),
        PairingCompleteProofResult::NotFound => Err(PairingSessionNotFound),
    }
}

/// Verifies an initiator's proof against the locally recomputed transcript, session keys, key
/// confirmation MAC, and identity signature, returning the signed acceptor response on success.
///
/// Returns `None` on any cryptographic mismatch so the caller funnels every failure through its
/// single budgeted proof-failure path.
pub(super) fn verify_acceptor_proof(
    local: &LocalPairingIdentity<'_>,
    negotiating: &PairingSession,
    acceptor_share: &[u8],
    proof: &PairingProofV3,
    shared_secret: &[u8],
) -> Option<VerifiedAcceptorProof> {
    let hash = transcript_hash(&build_transcript(
        local,
        negotiating,
        &proof.initiator_pake_share,
        acceptor_share,
    ));
    if hash.as_slice() != proof.transcript_hash {
        return None;
    }
    let keys = derive_session_keys(&hash, shared_secret);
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
        return None;
    }
    let response = PairingProofResponseV3 {
        session_id: proof.session_id.clone(),
        transcript_hash: hash.to_vec(),
        acceptor_key_confirmation: acceptor_confirmation(&keys, &hash).to_vec(),
        acceptor_identity_signature: sign_data(
            &local.key_pair.sign.secret,
            &identity_signature_payload(PakeRole::Acceptor, &hash),
        ),
    };
    Some(VerifiedAcceptorProof {
        response,
        transcript_hash: hash,
        keys,
    })
}

/// Evaluates an incoming commit against a loaded acceptor session, verifying ownership, TLS
/// binding, state, transcript hash, and constant-time commit MAC.
pub(super) fn plan_acceptor_commit(
    session: &PairingSession,
    caller_app_instance_id: &str,
    observed_client_spki: Option<SpkiSha256>,
    commit: &PairingCommitV3,
) -> AcceptorCommitPlan {
    if session.role != PakeRole::Acceptor || session.peer_app_instance_id != caller_app_instance_id
    {
        return AcceptorCommitPlan::Refuse(PairingSessionNotFound);
    }
    if verify_session_tls_binding(session.peer_tls_spki_sha256, observed_client_spki).is_err() {
        return AcceptorCommitPlan::Refuse(PairingIdentityInvalid);
    }
    match session.state {
        Trusted => AcceptorCommitPlan::LookupCachedAck,
        PeerConfirmed | Committing => {
            let (Some(keys), Some(transcript_hash)) =
                (&session.session_keys, &session.transcript_hash)
            else {
                return AcceptorCommitPlan::Refuse(PairingInvalidState);
            };
            if *transcript_hash != commit.transcript_hash
                || !constant_time_equals(&commit_mac(keys, transcript_hash), &commit.commit_mac)
            {
                return AcceptorCommitPlan::Refuse(PairingProofInvalid);
            }
            let ack = PairingCommitAckV3 {
                session_id: commit.session_id.clone(),
                transcript_hash: transcript_hash.clone(),
                receipt_mac: receipt_mac(keys, transcript_hash).to_vec(),
            };
            AcceptorCommitPlan::PersistTrust {
                needs_begin_commit: session.state == PeerConfirmed,
                ack,
            }
        }
        state => AcceptorCommitPlan::Refuse(state_refusal_code(state)),
    }
}

/// Resolves a receipt-cache lookup outcome into a wire commit result.
pub(super) fn resolve_commit_receipt_lookup(
    lookup: Lookup,
    miss_code: PairingV3ErrorCode,
) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
    match lookup {
        Lookup::Hit(ack) => Ok(ack),
        Lookup::Conflict => Err(PairingSessionConsumed),
        Lookup::Miss => Err(miss_code),
    }
}

/// Maps the final observed session state after a lost commit race when no receipt matched.
pub(super) fn resolve_commit_race_state(
    current_state: Option<PairingSessionState>,
) -> PairingV3ErrorCode {
    match current_state {
        Some(Trusted) => PairingSessionConsumed,
        Some(state) => state_refusal_code(state),
        None => PairingInvalidState,
    }
}

/// Decides the next step for an acceptor's PIN rotation loop at `now_epoch_millis`.
pub(super) fn decide_rotation_step(
    state: PairingSessionState,
    token_generation: i64,
    pin_expires_at: i64,
    generation_frozen_until: i64,
    now_epoch_millis: i64,
) -> RotationDecision {
    if !matches!(state, PinAvailable | PakeNegotiating) {
        return RotationDecision::Stop;
    }
    let due_at = pin_expires_at.max(generation_frozen_until);
    if now_epoch_millis < due_at {
        RotationDecision::WaitMillis((due_at - now_epoch_millis) as u64)
    } else {
        RotationDecision::Rotate {
            next_generation: token_generation + 1,
        }
    }
}

/// Whether the rotation loop should continue after a `rotate_generation` result.
pub(super) fn should_continue_rotation(result: &PairingRotateResult) -> bool {
    matches!(
        result,
        PairingRotateResult::Rotated(_)
            | PairingRotateResult::Frozen
            | PairingRotateResult::StaleGeneration
    )
}

// ---------------------------------------------------------------------------
// Initiator pure protocol rules
// ---------------------------------------------------------------------------

/// Validates initiator preconditions before creating and transmitting a [`PairingIntentV3`].
pub(super) fn validate_start_pairing(
    pairing_v3_enabled: bool,
    local_app_instance_id: &str,
    target_app_instance_id: &str,
) -> Result<(), PairingV3ErrorCode> {
    if !pairing_v3_enabled {
        return Err(PairingVersionUnsupported);
    }
    if target_app_instance_id.is_empty()
        || is_same_app_instance_id(local_app_instance_id, target_app_instance_id)
    {
        return Err(PairingIdentityInvalid);
    }
    Ok(())
}

/// Validates TLS SPKI binding between the observed TLS server certificate and the signed offer,
/// prior to checking reverse SPKI ownership in the local store.
pub(super) fn validate_initiator_offer_tls_binding(
    observed_server_spki: Option<SpkiSha256>,
    claimed_server_spki: Option<&[u8]>,
) -> Result<Option<SpkiSha256>, PairingV3ErrorCode> {
    match (observed_server_spki, claimed_server_spki) {
        (Some(observed), Some(claimed)) => {
            if claimed != observed.as_slice() {
                return Err(PairingIdentityInvalid);
            }
            Ok(Some(observed))
        }
        (Some(_), None) => {
            // Initiator always offers `initiatorTlsSpkiSha256` over TLS; missing acceptor SPKI on
            // a TLS offer indicates tampering or stripping.
            Err(PairingTranscriptMismatch)
        }
        (None, Some(_)) => {
            // Cannot bind a TLS SPKI received over plaintext without an observed TLS channel.
            Err(PairingIdentityInvalid)
        }
        (None, None) => Ok(None),
    }
}

/// Validates that a user-entered PIN matches the canonical ASCII digit format.
pub(super) fn validate_pin_format(pin: &str) -> Result<(), PairingV3ErrorCode> {
    if pin.len() != PIN_LENGTH || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PairingProofInvalid);
    }
    Ok(())
}

/// Maps `PairingSessionStore::begin_proof` outcomes for the initiator role.
pub(super) fn map_begin_proof_for_initiator(
    result: PairingBeginProofResult,
) -> Result<PairingSession, PairingV3ErrorCode> {
    match result {
        PairingBeginProofResult::Proceed(session) => Ok(session),
        PairingBeginProofResult::WrongGeneration
        | PairingBeginProofResult::PinExpired
        | PairingBeginProofResult::GenerationNotReady
        | PairingBeginProofResult::AttemptsExhausted => Err(PairingPinExpired),
        PairingBeginProofResult::InvalidState(_) => Err(PairingInvalidState),
        PairingBeginProofResult::NotFound => Err(PairingSessionNotFound),
    }
}

/// Builds the initiator's signed [`PairingProofV3`] and derived session keys from the PAKE shared
/// secret.
pub(super) fn build_initiator_proof(
    local: &LocalPairingIdentity<'_>,
    negotiating: &PairingSession,
    local_share: Vec<u8>,
    peer_share: &[u8],
    shared_secret: &[u8],
) -> BuiltInitiatorProof {
    let hash = transcript_hash(&build_transcript(
        local,
        negotiating,
        &local_share,
        peer_share,
    ));
    let keys = derive_session_keys(&hash, shared_secret);
    let proof = PairingProofV3 {
        session_id: negotiating.session_id_bytes.clone(),
        token_generation: negotiating.token_generation,
        initiator_pake_share: local_share,
        transcript_hash: hash.to_vec(),
        initiator_key_confirmation: initiator_confirmation(&keys, &hash).to_vec(),
        initiator_identity_signature: sign_data(
            &local.key_pair.sign.secret,
            &identity_signature_payload(PakeRole::Initiator, &hash),
        ),
    };
    BuiltInitiatorProof {
        proof,
        transcript_hash: hash,
        keys,
    }
}

/// Verifies the acceptor's proof response (session id, transcript hash, constant-time key
/// confirmation MAC, and acceptor identity signature).
pub(super) fn verify_initiator_proof_response(
    session: &PairingSession,
    expected_hash: &[u8; 32],
    keys: &PairingSessionKeys,
    response: &PairingProofResponseV3,
) -> bool {
    response.session_id == session.session_id_bytes
        && response.transcript_hash == expected_hash
        && constant_time_equals(
            &acceptor_confirmation(keys, expected_hash),
            &response.acceptor_key_confirmation,
        )
        && decode_public_key(&session.peer_sign_public_key).is_ok_and(|key| {
            verify_data(
                &key,
                &response.acceptor_identity_signature,
                &identity_signature_payload(PakeRole::Acceptor, expected_hash),
            )
        })
}

/// Validates initiator commit state and constructs the deterministic [`PairingCommitV3`] message.
pub(super) fn prepare_initiator_commit(
    session: &PairingSession,
) -> Result<(PairingCommitV3, Vec<u8>, Arc<PairingSessionKeys>), PairingV3ErrorCode> {
    let (PeerConfirmed | Committing, Some(keys), Some(transcript_hash)) = (
        session.state,
        &session.session_keys,
        &session.transcript_hash,
    ) else {
        return Err(PairingInvalidState);
    };
    let commit = PairingCommitV3 {
        session_id: session.session_id_bytes.clone(),
        transcript_hash: transcript_hash.clone(),
        commit_mac: commit_mac(keys, transcript_hash).to_vec(),
    };
    Ok((commit, transcript_hash.clone(), keys.clone()))
}

/// Verifies the acceptor's [`PairingCommitAckV3`] receipt MAC and transcript anchors.
pub(super) fn verify_initiator_commit_ack(
    session: &PairingSession,
    expected_hash: &[u8],
    keys: &PairingSessionKeys,
    ack: &PairingCommitAckV3,
) -> bool {
    ack.session_id == session.session_id_bytes
        && ack.transcript_hash == expected_hash
        && constant_time_equals(&receipt_mac(keys, expected_hash), &ack.receipt_mac)
}

/// Decides whether an initiator commit transport error should be retried after `retry_delay`.
pub(super) fn decide_commit_retry(
    attempt: u32,
    max_attempts: u32,
    retry_delay: Duration,
    failure: &ClientApiError,
) -> CommitRetryDecision {
    match failure {
        ClientApiError::Failure(_) => CommitRetryDecision::Stop,
        _ if attempt < max_attempts => CommitRetryDecision::RetryAfter(retry_delay),
        _ => CommitRetryDecision::Stop,
    }
}

/// Maps a non-success `complete_trust` transition state on the initiator side to a wire error code.
pub(super) fn map_initiator_commit_transition_error(
    current_state: Option<PairingSessionState>,
) -> PairingV3ErrorCode {
    match current_state {
        Some(state @ (Rejected | Cancelled | Expired)) => state_refusal_code(state),
        _ => PairingInvalidState,
    }
}

/// Classifies a transport error returned during `refresh_offer`, deciding whether the local
/// initiator session must also be transitioned to `Failed`.
pub(super) fn classify_refresh_error(failure: &ClientApiError) -> RefreshErrorDecision {
    let Some(code) = refusal_code(failure) else {
        return RefreshErrorDecision::NetworkError;
    };
    let fail_session = matches!(
        code,
        PairingSessionConsumed | PairingSessionNotFound | PairingRejected | PairingCancelled
    );
    RefreshErrorDecision::Refused { code, fail_session }
}

/// Validates a refreshed acceptor offer against the original intent, pinned TLS identity, and
/// active session id, returning its canonical offer hash.
pub(super) fn validate_refreshed_offer(
    session: &PairingSession,
    intent: &PairingIntentV3,
    intent_hash: &[u8; 32],
    offer: &PairingOfferV3,
    observed_server_spki: Option<SpkiSha256>,
) -> Result<[u8; 32], PairingV3ErrorCode> {
    validate_offer(intent, intent_hash, offer)?;
    if let Some(expected_spki) = session.peer_tls_spki_sha256
        && (observed_server_spki != Some(expected_spki)
            || offer.acceptor_tls_spki_sha256.as_deref() != Some(expected_spki.as_slice()))
    {
        return Err(PairingIdentityInvalid);
    }
    if offer.session_id != session.session_id_bytes {
        // The acceptor no longer knows this session and opened a new one; adopting it silently
        // would detach the store from the runtime intent.
        return Err(PairingTranscriptMismatch);
    }
    Ok(offer_hash(offer))
}

/// Builds the updated initiator [`PairingSession`] adopting a newly refreshed offer generation.
pub(super) fn build_refreshed_initiator_session(
    current: &PairingSession,
    offer: &PairingOfferV3,
    offer_hash: Vec<u8>,
    pin_expires_at: i64,
    pin_expires_at_mono: i64,
) -> PairingSession {
    PairingSession {
        state: PinAvailable,
        token_generation: offer.token_generation,
        pin_expires_at,
        pin_expires_at_mono,
        generation_frozen_until: 0,
        generation_frozen_until_mono: 0,
        proof_attempts: 0,
        local_pake_share: None,
        peer_pake_share: Some(offer.acceptor_pake_share.clone()),
        offer_hash: Some(offer_hash),
        transcript_hash: None,
        ..current.clone().clear_secrets()
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::exception::StandardErrorCode;
    use crosspaste_crypto::pairing::{
        CIPHERSUITE_SPAKE2_P256, NONCE_SIZE, REQUEST_ID_SIZE, SESSION_ID_SIZE,
    };

    use super::*;

    fn sample_intent(
        initiator_id: &str,
        target_id: &str,
        key_pair: &SecureKeyPair,
        tls_spki: Option<SpkiSha256>,
    ) -> PairingIntentV3 {
        let mut intent = PairingIntentV3 {
            protocol_version: PROTOCOL_VERSION,
            request_id: vec![0x01; REQUEST_ID_SIZE],
            initiator_app_instance_id: initiator_id.into(),
            target_app_instance_id: target_id.into(),
            initiator_display_name: "Phone".into(),
            initiator_sign_public_key: key_pair.sign_public_key_bytes(),
            initiator_crypt_public_key: key_pair.crypt_public_key_bytes(),
            initiator_nonce: vec![0x02; NONCE_SIZE],
            supported_ciphersuites: vec![CIPHERSUITE_SPAKE2_P256.into()],
            signature: Vec::new(),
            initiator_tls_spki_sha256: tls_spki.map(|s| s.to_vec()),
        };
        intent.signature = sign_data(
            &key_pair.sign.secret,
            &encode_intent_signature_payload(&intent),
        );
        intent
    }

    fn sample_acceptor_session(
        state: PairingSessionState,
        tls_spki: Option<SpkiSha256>,
        keys: Option<Arc<PairingSessionKeys>>,
        transcript: Option<Vec<u8>>,
    ) -> PairingSession {
        PairingSession {
            session_id: "aa".repeat(SESSION_ID_SIZE),
            session_id_bytes: vec![0xAA; SESSION_ID_SIZE],
            role: PakeRole::Acceptor,
            mode: crate::pairing::session::PairingMode::ManualPin,
            qr_token_id: None,
            qr_generation: None,
            request_id: "req".into(),
            peer_app_instance_id: "initiator".into(),
            peer_display_name: "Phone".into(),
            peer_sign_public_key: vec![1; 8],
            peer_crypt_public_key: vec![2; 8],
            peer_key_fingerprint: "fp".into(),
            local_nonce: vec![0; NONCE_SIZE],
            peer_nonce: vec![0; NONCE_SIZE],
            selected_ciphersuite: CIPHERSUITE_SPAKE2_P256.into(),
            negotiated_capabilities: Vec::new(),
            peer_tls_spki_sha256: tls_spki,
            intent_hash: Some(vec![0x11; 32]),
            offer_hash: Some(vec![0x22; 32]),
            local_pake_share: None,
            peer_pake_share: None,
            token_generation: 1,
            pin: None,
            pin_expires_at: 30_000,
            pin_expires_at_mono: 30_000,
            generation_frozen_until: 0,
            generation_frozen_until_mono: 0,
            proof_attempts: 0,
            pake_session: None,
            session_keys: keys,
            transcript_hash: transcript,
            state,
            created_at: 1_000,
            created_at_mono: 1_000,
            expires_at: 600_000,
            expires_at_mono: 600_000,
        }
    }

    #[test]
    fn acceptor_intent_blocks_v4_plaintext_downgrade_and_validates_tls_binding() {
        let key_pair = SecureKeyPair::generate();
        let spki_a = [0x11; 32];
        let spki_b = [0x22; 32];
        let v4_intent = sample_intent("phone", "desktop", &key_pair, Some(spki_a));

        // Disabled or closed window refuses early.
        assert_eq!(
            validate_acceptor_intent_pre_tls(
                false,
                true,
                "desktop",
                Some(MAX_TRANSPORT_VERSION),
                CIPHERSUITE_SPAKE2_P256,
                &v4_intent,
                "phone",
                Some(spki_a),
                true,
            ),
            Err(PairingVersionUnsupported)
        );
        assert_eq!(
            validate_acceptor_intent_pre_tls(
                true,
                false,
                "desktop",
                Some(MAX_TRANSPORT_VERSION),
                CIPHERSUITE_SPAKE2_P256,
                &v4_intent,
                "phone",
                Some(spki_a),
                true,
            ),
            Err(PairingDisabled)
        );

        // Plaintext downgrade carrying initiator_tls_spki_sha256 is rejected on v4 acceptor,
        // while allowed as unbound on a v3-only acceptor.
        assert_eq!(
            validate_acceptor_intent_pre_tls(
                true,
                true,
                "desktop",
                Some(MAX_TRANSPORT_VERSION),
                CIPHERSUITE_SPAKE2_P256,
                &v4_intent,
                "phone",
                None,
                false,
            ),
            Err(PairingIdentityInvalid)
        );
        assert_eq!(
            validate_acceptor_intent_pre_tls(
                true,
                true,
                "desktop",
                Some(3),
                CIPHERSUITE_SPAKE2_P256,
                &v4_intent,
                "phone",
                None,
                false,
            ),
            Ok(None)
        );

        // TLS channel SPKI mismatch is rejected; exact match succeeds.
        assert_eq!(
            validate_acceptor_intent_pre_tls(
                true,
                true,
                "desktop",
                Some(MAX_TRANSPORT_VERSION),
                CIPHERSUITE_SPAKE2_P256,
                &v4_intent,
                "phone",
                Some(spki_b),
                true,
            ),
            Err(PairingIdentityInvalid)
        );
        assert_eq!(
            validate_acceptor_intent_pre_tls(
                true,
                true,
                "desktop",
                Some(MAX_TRANSPORT_VERSION),
                CIPHERSUITE_SPAKE2_P256,
                &v4_intent,
                "phone",
                Some(spki_a),
                true,
            ),
            Ok(Some(spki_a))
        );
    }

    #[test]
    fn initiator_offer_tls_binding_and_spki_ownership_cover_all_cases() {
        let spki_a = [0x11; 32];
        let spki_b = [0x22; 32];

        assert_eq!(
            validate_initiator_offer_tls_binding(Some(spki_a), Some(&spki_a)),
            Ok(Some(spki_a))
        );
        assert_eq!(
            validate_initiator_offer_tls_binding(Some(spki_a), Some(&spki_b)),
            Err(PairingIdentityInvalid)
        );
        assert_eq!(
            validate_initiator_offer_tls_binding(Some(spki_a), None),
            Err(PairingTranscriptMismatch)
        );
        assert_eq!(
            validate_initiator_offer_tls_binding(None, Some(&spki_a)),
            Err(PairingIdentityInvalid)
        );
        assert_eq!(validate_initiator_offer_tls_binding(None, None), Ok(None));

        assert_eq!(
            verify_spki_ownership("peer-a", SpkiOwnership::Unowned),
            Ok(())
        );
        assert_eq!(
            verify_spki_ownership("peer-a", SpkiOwnership::OwnedBy("peer-a".into())),
            Ok(())
        );
        assert_eq!(
            verify_spki_ownership("peer-a", SpkiOwnership::OwnedBy("peer-b".into())),
            Err(PairingIdentityInvalid)
        );
        assert_eq!(
            verify_spki_ownership("peer-a", SpkiOwnership::LookupFailed),
            Err(PairingInvalidState)
        );
    }

    #[test]
    fn plan_acceptor_commit_verifies_mac_tls_and_state() {
        let spki = [0x33; 32];
        let hash = vec![0x44; 32];
        let keys = Arc::new(derive_session_keys(&[0x44; 32], &[0x55; 32]));
        let valid_commit = PairingCommitV3 {
            session_id: vec![0xAA; SESSION_ID_SIZE],
            transcript_hash: hash.clone(),
            commit_mac: commit_mac(&keys, &hash).to_vec(),
        };

        let session = sample_acceptor_session(
            PeerConfirmed,
            Some(spki),
            Some(keys.clone()),
            Some(hash.clone()),
        );

        // Wrong caller or mismatched TLS cert is refused.
        assert_eq!(
            plan_acceptor_commit(&session, "other", Some(spki), &valid_commit),
            AcceptorCommitPlan::Refuse(PairingSessionNotFound)
        );
        assert_eq!(
            plan_acceptor_commit(&session, "initiator", Some([0x99; 32]), &valid_commit),
            AcceptorCommitPlan::Refuse(PairingIdentityInvalid)
        );

        // Tampered MAC is refused with PairingProofInvalid.
        let mut bad_commit = valid_commit.clone();
        bad_commit.commit_mac[0] ^= 0xFF;
        assert_eq!(
            plan_acceptor_commit(&session, "initiator", Some(spki), &bad_commit),
            AcceptorCommitPlan::Refuse(PairingProofInvalid)
        );

        // Valid PeerConfirmed needs begin_commit; Committing proceeds directly.
        match plan_acceptor_commit(&session, "initiator", Some(spki), &valid_commit) {
            AcceptorCommitPlan::PersistTrust {
                needs_begin_commit,
                ack,
            } => {
                assert!(needs_begin_commit);
                assert_eq!(ack.receipt_mac, receipt_mac(&keys, &hash).to_vec());
            }
            other => panic!("unexpected plan: {other:?}"),
        }
        let committing = sample_acceptor_session(Committing, Some(spki), Some(keys), Some(hash));
        assert!(matches!(
            plan_acceptor_commit(&committing, "initiator", Some(spki), &valid_commit),
            AcceptorCommitPlan::PersistTrust {
                needs_begin_commit: false,
                ..
            }
        ));

        // Trusted replays cached ACK; Rejected maps to PairingRejected.
        let trusted = sample_acceptor_session(Trusted, Some(spki), None, None);
        assert_eq!(
            plan_acceptor_commit(&trusted, "initiator", Some(spki), &valid_commit),
            AcceptorCommitPlan::LookupCachedAck
        );
        let rejected = sample_acceptor_session(Rejected, Some(spki), None, None);
        assert_eq!(
            plan_acceptor_commit(&rejected, "initiator", Some(spki), &valid_commit),
            AcceptorCommitPlan::Refuse(PairingRejected)
        );
    }

    #[test]
    fn rotation_retry_and_refresh_error_decisions_are_deterministic() {
        // Rotation respects max(pin_expires_at, generation_frozen_until) and stops outside PIN states.
        assert_eq!(
            decide_rotation_step(PeerConfirmed, 1, 30_000, 0, 50_000),
            RotationDecision::Stop
        );
        assert_eq!(
            decide_rotation_step(PakeNegotiating, 2, 30_000, 45_000, 35_000),
            RotationDecision::WaitMillis(10_000)
        );
        assert_eq!(
            decide_rotation_step(PinAvailable, 2, 30_000, 0, 30_000),
            RotationDecision::Rotate { next_generation: 3 }
        );

        // Commit retry stops on peer failure responses and retries transient failures up to max.
        let delay = Duration::from_millis(300);
        let peer_err = ClientApiError::with_code(StandardErrorCode::PAIRING_PROOF_INVALID, "bad");
        assert_eq!(
            decide_commit_retry(1, 3, delay, &peer_err),
            CommitRetryDecision::Stop
        );
        assert_eq!(
            decide_commit_retry(1, 3, delay, &ClientApiError::RequestTimeout),
            CommitRetryDecision::RetryAfter(delay)
        );
        assert_eq!(
            decide_commit_retry(3, 3, delay, &ClientApiError::RequestTimeout),
            CommitRetryDecision::Stop
        );

        // Refresh error classification marks terminal acceptor errors as fail_session=true.
        assert_eq!(
            classify_refresh_error(&ClientApiError::ConnectionRefused),
            RefreshErrorDecision::NetworkError
        );
        assert_eq!(
            classify_refresh_error(&ClientApiError::with_code(
                StandardErrorCode::PAIRING_REJECTED,
                "rejected"
            )),
            RefreshErrorDecision::Refused {
                code: PairingRejected,
                fail_session: true,
            }
        );
        assert_eq!(
            classify_refresh_error(&ClientApiError::with_code(
                StandardErrorCode::PAIRING_RATE_LIMITED,
                "slow down"
            )),
            RefreshErrorDecision::Refused {
                code: PairingRateLimited,
                fail_session: false,
            }
        );
    }
}
