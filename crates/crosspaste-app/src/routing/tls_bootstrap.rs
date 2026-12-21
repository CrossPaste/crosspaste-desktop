//! Protocol v4 2-Step TLS certificate bootstrap routes for seamlessly upgrading existing v3-paired
//! peers to pinned mTLS (`min_transport_version = 4`) without re-pairing.
//!
//! - `GET /sync/tls/bootstrap/challenge`: TLS-only; requires a client certificate and an existing
//!   `CryptPublicKey` for the caller; binds a single-use 30s challenge to `(caller, client_spki)`.
//!   Idempotently allows replay when the caller already has a pin matching the same `client_spki`,
//!   while refusing any attempt to overwrite an existing pin with a different certificate.
//! - `POST /sync/tls/bootstrap/confirm`: TLS-only; verifies the peer-authenticated HMAC over both
//!   real TLS certificate SPKI fingerprints, atomically persists the peer pin + ratchet (`4`), and
//!   returns the server confirmation MAC.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use crosspaste_core::dto::tls::{
    TLS_BOOTSTRAP_CHALLENGE_PATH, TLS_BOOTSTRAP_CONFIRM_PATH, TlsBootstrapChallengeResponse,
    TlsBootstrapConfirmRequest, TlsBootstrapConfirmResponse,
};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::pairing::key_schedule::constant_time_equals;
use crosspaste_crypto::tls_bootstrap::{
    TLS_BOOTSTRAP_CHALLENGE_ID_SIZE, TLS_BOOTSTRAP_NONCE_SIZE, TlsBootstrapTranscript,
    compute_server_bootstrap_mac, verify_client_bootstrap_mac,
};
use crosspaste_crypto::tls_identity::SPKI_SHA256_LEN;
use crosspaste_crypto::{SpkiSha256, random_bytes};
use tokio::time::Instant;

use crate::device::is_same_app_instance_id;
use crate::net::paste_client::HEADER_TARGET_APP_INSTANCE_ID;
use crate::net::response::{
    AppInstanceId, fail_response, fail_response_with, receive_json, success_json,
};
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::net::tls::TransportContext;
use crate::net::ws::WsSessionManager;
use crate::secure::{MessageProcessorError, SecureStore};

const DEFAULT_CHALLENGE_TTL: Duration = Duration::from_secs(30);
const DEFAULT_MAX_CHALLENGES: usize = 128;
const MAC_SIZE: usize = 32;

struct ChallengeEntry {
    peer_app_instance_id: String,
    client_spki_sha256: SpkiSha256,
    challenge_id: Vec<u8>,
    server_nonce: Vec<u8>,
    created_at: Instant,
}

/// Bounded in-memory store for single-use TLS bootstrap challenges bound to `(peer_id, client_spki)`.
pub struct TlsBootstrapChallengeStore {
    ttl: Duration,
    max_entries: usize,
    entries: Mutex<HashMap<Vec<u8>, ChallengeEntry>>,
}

impl Default for TlsBootstrapChallengeStore {
    fn default() -> Self {
        Self::new(DEFAULT_CHALLENGE_TTL, DEFAULT_MAX_CHALLENGES)
    }
}

impl TlsBootstrapChallengeStore {
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries,
            entries: Mutex::default(),
        }
    }

    pub fn issue(
        &self,
        peer_app_instance_id: &str,
        client_spki_sha256: SpkiSha256,
    ) -> TlsBootstrapChallengeResponse {
        let mut entries = self.lock();
        self.evict_expired(&mut entries);
        if entries.len() >= self.max_entries
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.created_at)
                .map(|(id, _)| id.clone())
        {
            entries.remove(&oldest);
        }
        let challenge_id = random_bytes(TLS_BOOTSTRAP_CHALLENGE_ID_SIZE);
        let server_nonce = random_bytes(TLS_BOOTSTRAP_NONCE_SIZE);
        entries.insert(
            challenge_id.clone(),
            ChallengeEntry {
                peer_app_instance_id: peer_app_instance_id.to_owned(),
                client_spki_sha256,
                challenge_id: challenge_id.clone(),
                server_nonce: server_nonce.clone(),
                created_at: Instant::now(),
            },
        );
        TlsBootstrapChallengeResponse {
            challenge_id,
            server_nonce,
        }
    }

    /// Consumes `challenge_id` on any lookup (matched or not) and returns `server_nonce` only when
    /// the challenge is unexpired and bound to `(peer_app_instance_id, client_spki_sha256)`.
    pub fn consume(
        &self,
        peer_app_instance_id: &str,
        client_spki_sha256: &SpkiSha256,
        challenge_id: &[u8],
    ) -> Option<Vec<u8>> {
        let mut entries = self.lock();
        self.evict_expired(&mut entries);
        let entry = entries.remove(challenge_id)?;
        if entry.peer_app_instance_id == peer_app_instance_id
            && entry.client_spki_sha256 == *client_spki_sha256
            && constant_time_equals(&entry.challenge_id, challenge_id)
        {
            Some(entry.server_nonce)
        } else {
            None
        }
    }

    fn evict_expired(&self, entries: &mut HashMap<Vec<u8>, ChallengeEntry>) {
        let now = Instant::now();
        entries.retain(|_, entry| now.duration_since(entry.created_at) < self.ttl);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Vec<u8>, ChallengeEntry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Clone)]
struct BootstrapState {
    local_app_instance_id: String,
    secure_store: Arc<SecureStore>,
    ws_sessions: Arc<WsSessionManager>,
    challenges: Arc<TlsBootstrapChallengeStore>,
}

pub fn tls_bootstrap_routing(
    local_app_instance_id: String,
    secure_store: Arc<SecureStore>,
    ws_sessions: Arc<WsSessionManager>,
) -> Router {
    let state = BootstrapState {
        local_app_instance_id,
        secure_store,
        ws_sessions,
        challenges: Arc::new(TlsBootstrapChallengeStore::default()),
    };
    Router::new()
        .route(TLS_BOOTSTRAP_CHALLENGE_PATH, get(challenge))
        .route(TLS_BOOTSTRAP_CONFIRM_PATH, post(confirm))
        .with_state(state)
}

fn untrusted(message: &str) -> Response {
    fail_response_with(
        StatusCode::UNAUTHORIZED,
        StandardErrorCode::UNTRUSTED_IDENTITY,
        message,
    )
}

fn observed_client_spki(extensions: &Extensions) -> Option<SpkiSha256> {
    extensions
        .get::<TransportContext>()
        .and_then(|ctx| ctx.peer_spki_sha256().copied())
}

fn check_target_and_caller(
    local_app_instance_id: &str,
    caller: &str,
    headers: &HeaderMap,
) -> Result<(), Response> {
    if is_same_app_instance_id(local_app_instance_id, caller) {
        return Err(fail_response(StandardErrorCode::INVALID_PARAMETER));
    }
    let target = headers
        .get(HEADER_TARGET_APP_INSTANCE_ID)
        .and_then(|v| v.to_str().ok());
    if target != Some(local_app_instance_id) {
        return Err(fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID));
    }
    Ok(())
}

/// Enforces idempotency and anti-overwrite rules:
/// - Rejects if `caller` is already pinned to a DIFFERENT SPKI.
/// - Rejects if `observed_spki` is already pinned to a DIFFERENT `appInstanceId`.
/// - Allows first migration (`None`) or idempotent replay with the same `observed_spki`.
fn check_pin_compatibility(
    secure_store: &SecureStore,
    caller: &str,
    observed_spki: &SpkiSha256,
) -> Result<(), Response> {
    match secure_store.get_peer_transport_security(caller) {
        Ok(Some(entry)) => {
            if let Some(existing) = entry.pinned_spki_sha256
                && existing != *observed_spki
            {
                tracing::warn!(
                    peer = %caller,
                    "Rejected TLS bootstrap attempt with mismatched client certificate for already-pinned peer"
                );
                return Err(untrusted("Client certificate does not match pinned peer"));
            }
        }
        Ok(None) => {}
        Err(e) => {
            tracing::error!(peer = %caller, "Failed to read peer transport security: {e}");
            return Err(fail_response(StandardErrorCode::UNKNOWN_ERROR));
        }
    }
    match secure_store.find_peer_by_spki_sha256(observed_spki) {
        Ok(Some(owner)) if owner != caller => {
            tracing::warn!(
                peer = %caller,
                owner = %owner,
                "Rejected TLS bootstrap attempt using another peer's pinned certificate"
            );
            return Err(untrusted(
                "Client certificate already bound to another peer",
            ));
        }
        Ok(_) => {}
        Err(e) => {
            tracing::error!(peer = %caller, "Failed to check reverse SPKI index: {e}");
            return Err(fail_response(StandardErrorCode::UNKNOWN_ERROR));
        }
    }
    Ok(())
}

async fn challenge(
    State(state): State<BootstrapState>,
    AppInstanceId(caller): AppInstanceId,
    extensions: Extensions,
    headers: HeaderMap,
) -> Response {
    let Some(observed_spki) = observed_client_spki(&extensions) else {
        return untrusted("Client TLS certificate required for bootstrap");
    };
    if let Err(resp) = check_target_and_caller(&state.local_app_instance_id, &caller, &headers) {
        return resp;
    }
    match state.secure_store.exist_crypt_public_key(&caller) {
        Ok(true) => {}
        Ok(false) => {
            tracing::info!(
                peer = %caller,
                "TLS bootstrap challenge refused: peer has no existing pairing key"
            );
            return fail_response(StandardErrorCode::DECRYPT_FAIL);
        }
        Err(e) => {
            tracing::error!(peer = %caller, "Failed to check crypt public key: {e}");
            return fail_response(StandardErrorCode::UNKNOWN_ERROR);
        }
    }
    if let Err(resp) = check_pin_compatibility(&state.secure_store, &caller, &observed_spki) {
        return resp;
    }
    let response = state.challenges.issue(&caller, observed_spki);
    success_json(response)
}

async fn confirm(
    State(state): State<BootstrapState>,
    AppInstanceId(caller): AppInstanceId,
    extensions: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(observed_spki) = observed_client_spki(&extensions) else {
        return untrusted("Client TLS certificate required for bootstrap confirmation");
    };
    if let Err(resp) = check_target_and_caller(&state.local_app_instance_id, &caller, &headers) {
        return resp;
    }
    let Some(req) = receive_json::<TlsBootstrapConfirmRequest>(&headers, &body) else {
        return fail_response(StandardErrorCode::INVALID_PARAMETER);
    };
    if req.challenge_id.len() != TLS_BOOTSTRAP_CHALLENGE_ID_SIZE
        || req.client_nonce.len() != TLS_BOOTSTRAP_NONCE_SIZE
        || req.client_spki_sha256.len() != SPKI_SHA256_LEN
        || req.client_mac.len() != MAC_SIZE
    {
        return fail_response(StandardErrorCode::INVALID_PARAMETER);
    }
    if req.client_spki_sha256.as_slice() != observed_spki.as_slice() {
        tracing::warn!(
            peer = %caller,
            "Rejected TLS bootstrap confirm with clientSpkiSha256 mismatching TLS channel certificate"
        );
        return untrusted("Client SPKI mismatch");
    }
    let Some(server_nonce) = state
        .challenges
        .consume(&caller, &observed_spki, &req.challenge_id)
    else {
        tracing::warn!(peer = %caller, "TLS bootstrap challenge missing, expired, or mismatched");
        return untrusted("Invalid or expired TLS bootstrap challenge");
    };
    let processor = match state.secure_store.get_message_processor(&caller) {
        Ok(processor) => processor,
        Err(MessageProcessorError::NotFound) => {
            return fail_response(StandardErrorCode::DECRYPT_FAIL);
        }
        Err(e) => {
            tracing::error!(peer = %caller, "Failed to build processor for bootstrap: {e}");
            return fail_response(StandardErrorCode::ENCRYPT_FAIL);
        }
    };
    if let Err(resp) = check_pin_compatibility(&state.secure_store, &caller, &observed_spki) {
        return resp;
    }

    let local_spki = state.secure_store.tls_identity().spki_sha256();
    let transcript = TlsBootstrapTranscript {
        initiator_app_instance_id: &caller,
        responder_app_instance_id: &state.local_app_instance_id,
        client_spki_sha256: &observed_spki,
        server_spki_sha256: local_spki,
        challenge_id: &req.challenge_id,
        client_nonce: &req.client_nonce,
        server_nonce: &server_nonce,
    };
    if !verify_client_bootstrap_mac(&processor, &transcript, &req.client_mac) {
        tracing::warn!(peer = %caller, "Rejected TLS bootstrap confirm with invalid clientMac");
        return untrusted("Invalid TLS bootstrap confirmation MAC");
    }

    let secure_store = state.secure_store.clone();
    let peer_id = caller.clone();
    let pin_result = tokio::task::spawn_blocking(move || {
        secure_store.save_peer_tls_pin(&peer_id, &observed_spki, MAX_TRANSPORT_VERSION)
    })
    .await;
    match pin_result {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            tracing::warn!(peer = %caller, "Failed to persist peer TLS pin during bootstrap: {e}");
            return untrusted("Failed to persist TLS pin");
        }
        Err(e) => {
            tracing::warn!(peer = %caller, "TLS pin persistence worker failed during bootstrap: {e}");
            return untrusted("Failed to persist TLS pin");
        }
    }

    // Drop any pre-existing plaintext WebSocket for this peer now that the server-side ratchet
    // requires Protocol v4 TLS, even if the confirm response is lost in transit.
    if state.ws_sessions.close_plaintext_peer(&caller) {
        tracing::info!(
            peer = %caller,
            "Closed legacy plaintext WebSocket session after upgrading peer to Protocol v4"
        );
    }

    let server_mac = compute_server_bootstrap_mac(&processor, &transcript);
    tracing::info!(
        peer = %caller,
        min_transport_version = MAX_TRANSPORT_VERSION,
        "Completed TLS bootstrap and pinned paired peer certificate"
    );
    success_json(TlsBootstrapConfirmResponse {
        server_mac: server_mac.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn challenge_is_single_use_and_bound_to_peer_and_spki() {
        let store = TlsBootstrapChallengeStore::default();
        let spki_a = [0x11u8; 32];
        let spki_b = [0x22u8; 32];

        let issued = store.issue("peer-a", spki_a);
        assert_eq!(issued.challenge_id.len(), TLS_BOOTSTRAP_CHALLENGE_ID_SIZE);
        assert_eq!(issued.server_nonce.len(), TLS_BOOTSTRAP_NONCE_SIZE);
        assert_eq!(
            store.consume("peer-a", &spki_a, &issued.challenge_id),
            Some(issued.server_nonce)
        );
        // Replay fails.
        assert_eq!(store.consume("peer-a", &spki_a, &issued.challenge_id), None);

        // Wrong SPKI burns the challenge.
        let issued2 = store.issue("peer-a", spki_a);
        assert_eq!(
            store.consume("peer-a", &spki_b, &issued2.challenge_id),
            None
        );
        assert_eq!(
            store.consume("peer-a", &spki_a, &issued2.challenge_id),
            None
        );

        // Wrong peer burns the challenge.
        let issued3 = store.issue("peer-a", spki_a);
        assert_eq!(
            store.consume("peer-b", &spki_a, &issued3.challenge_id),
            None
        );
        assert_eq!(
            store.consume("peer-a", &spki_a, &issued3.challenge_id),
            None
        );
    }

    #[tokio::test(start_paused = true)]
    async fn challenge_expires_after_ttl_and_evicts_oldest_when_full() {
        let store = TlsBootstrapChallengeStore::new(DEFAULT_CHALLENGE_TTL, 2);
        let spki = [0x33u8; 32];

        let c1 = store.issue("peer", spki);
        tokio::time::advance(Duration::from_millis(1)).await;
        let c2 = store.issue("peer", spki);
        tokio::time::advance(Duration::from_millis(1)).await;
        let c3 = store.issue("peer", spki);
        assert_eq!(store.consume("peer", &spki, &c1.challenge_id), None);
        assert!(store.consume("peer", &spki, &c2.challenge_id).is_some());

        tokio::time::advance(DEFAULT_CHALLENGE_TTL).await;
        assert_eq!(store.consume("peer", &spki, &c3.challenge_id), None);
    }
}
