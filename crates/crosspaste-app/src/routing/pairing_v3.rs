//! Port of Kotlin `PairingV3Routing`: the `/sync/pairing/v3/...` endpoints. A thin transport
//! layer: every protocol and cryptographic decision lives in `PairingProtocolV3Service`; the
//! routes decode the DTOs, extract the caller identity, serialize protocol selection per peer
//! via [`PairingVersionCoordinator`], and map refusals to `FailResponse`.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{Extensions, HeaderMap};
use axum::response::Response;
use axum::routing::post;
use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitV3, PairingIntentV3, PairingProofV3, PairingQrIntentV3,
    PairingV3ErrorCode,
};
use crosspaste_core::net::sync_info_header;
use serde::Serialize;

use crate::net::response::{
    AppInstanceId, fail_response, receive_json, success_json, success_response,
};
use crate::net::tls::TransportContext;
use crate::pairing::error_mapping::to_standard_error_code;
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::pairing::version_coordinator::PairingVersionCoordinator;
use crate::routing::ResponseFlushHandle;
use crate::routing::sync::SyncRouting;

const MAX_SYNC_INFO_HEADER_BYTES: usize = 8192;

#[derive(Clone)]
struct RoutingState {
    service: Arc<PairingProtocolV3Service>,
    version_coordinator: Arc<PairingVersionCoordinator>,
    sync_routing: Option<Arc<SyncRouting>>,
}

type Peer = ConnectInfo<SocketAddr>;

pub fn pairing_v3_routing(
    service: Arc<PairingProtocolV3Service>,
    version_coordinator: Arc<PairingVersionCoordinator>,
) -> Router {
    pairing_v3_routing_with_sync(service, version_coordinator, None)
}

pub fn pairing_v3_routing_with_sync(
    service: Arc<PairingProtocolV3Service>,
    version_coordinator: Arc<PairingVersionCoordinator>,
    sync_routing: Option<Arc<SyncRouting>>,
) -> Router {
    let state = RoutingState {
        service,
        version_coordinator,
        sync_routing,
    };
    Router::new()
        .route("/sync/pairing/v3/intent", post(intent))
        .route("/sync/pairing/v3/qr/intent", post(qr_intent))
        .route("/sync/pairing/v3/proof", post(proof))
        .route("/sync/pairing/v3/commit", post(commit))
        .route("/sync/pairing/v3/cancel", post(cancel))
        .with_state(state)
}

async fn intent(
    State(state): State<RoutingState>,
    ConnectInfo(peer): Peer,
    AppInstanceId(caller): AppInstanceId,
    extensions: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(intent) = receive_json::<PairingIntentV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingIdentityInvalid);
    };
    if state
        .sync_routing
        .as_ref()
        .is_some_and(|sync_routing| sync_routing.is_self_pairing_peer(&caller, None))
    {
        tracing::warn!("Rejecting pairing v3 intent from same-machine peer {caller}");
        return refused(PairingV3ErrorCode::PairingIdentityInvalid);
    }
    let (is_tls, observed_client_spki) = extract_tls_peer(&extensions);
    // The IP only: Kotlin uses `origin.remoteAddress`, never a reverse lookup.
    let remote_address = peer.ip().to_string();
    let _peer_guard = state.version_coordinator.lock_peer(&caller).await;
    respond(
        state
            .service
            .handle_intent_with_tls(
                &intent,
                &caller,
                Some(&remote_address),
                observed_client_spki,
                is_tls,
            )
            .await,
    )
}

async fn qr_intent(
    State(state): State<RoutingState>,
    ConnectInfo(peer): Peer,
    AppInstanceId(caller): AppInstanceId,
    extensions: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(intent) = receive_json::<PairingQrIntentV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingIdentityInvalid);
    };
    if state
        .sync_routing
        .as_ref()
        .is_some_and(|sync_routing| sync_routing.is_self_pairing_peer(&caller, None))
    {
        tracing::warn!("Rejecting pairing v3 QR intent from same-machine peer {caller}");
        return refused(PairingV3ErrorCode::PairingIdentityInvalid);
    }
    let (is_tls, observed_client_spki) = extract_tls_peer(&extensions);
    let remote_address = peer.ip().to_string();
    let _peer_guard = state.version_coordinator.lock_peer(&caller).await;
    respond(
        state
            .service
            .handle_qr_intent_with_tls(
                &intent,
                &caller,
                Some(&remote_address),
                observed_client_spki,
                is_tls,
            )
            .await,
    )
}

async fn proof(
    State(state): State<RoutingState>,
    ConnectInfo(peer): Peer,
    AppInstanceId(caller): AppInstanceId,
    extensions: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(proof) = receive_json::<PairingProofV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingProofInvalid);
    };
    let (_, observed_client_spki) = extract_tls_peer(&extensions);
    let remote_address = peer.ip().to_string();
    respond(
        state
            .service
            .handle_proof_with_tls(&proof, &caller, Some(&remote_address), observed_client_spki)
            .await,
    )
}

async fn commit(
    State(state): State<RoutingState>,
    AppInstanceId(caller): AppInstanceId,
    extensions: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(commit) = receive_json::<PairingCommitV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingProofInvalid);
    };
    let client_sync_info = headers
        .get(sync_info_header::HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|encoded| encoded.len() <= MAX_SYNC_INFO_HEADER_BYTES)
        .and_then(|encoded| match sync_info_header::decode(encoded) {
            Ok(info) => Some(info),
            Err(e) => {
                tracing::warn!("Failed to parse {} header: {e:?}", sync_info_header::HEADER);
                None
            }
        });
    if state.sync_routing.as_ref().is_some_and(|sync_routing| {
        sync_routing.is_self_pairing_peer(&caller, client_sync_info.as_ref())
    }) {
        tracing::warn!("Rejecting pairing v3 commit from same-machine peer {caller}");
        let _ = state
            .service
            .handle_cancel(
                &PairingCancelV3 {
                    session_id: commit.session_id.clone(),
                },
                &caller,
            )
            .await;
        return refused(PairingV3ErrorCode::PairingIdentityInvalid);
    }
    let (_, observed_client_spki) = extract_tls_peer(&extensions);
    let result = state
        .service
        .handle_commit_with_tls(&commit, &caller, observed_client_spki)
        .await;
    match result {
        Ok(ack) => {
            tracing::info!("pairing v3 commit accepted, trusting {caller}");
            if let Some(sync_routing) = state.sync_routing.clone() {
                if observed_client_spki.is_some() {
                    sync_routing.sync_manager.close_plaintext_ws(&caller);
                }
                let remote_address = extensions
                    .get::<ConnectInfo<SocketAddr>>()
                    .map(|peer| peer.0.ip().to_string());
                let flushed = extensions
                    .get::<ResponseFlushHandle>()
                    .map(ResponseFlushHandle::wait_for_response_flush);
                // Keep peer registration (and its SQLite write + immediate SyncHandler startup)
                // completely off the HTTP writer path and wait for the transport flush signal so
                // the initiator receives the commit ACK before our verification heartbeat fires.
                // If the transport closes/errors before flush, `flushed` still resolves on Drop
                // so an idempotent commit retry converges (Kotlin `#5385`).
                tokio::spawn(async move {
                    if let Some(rx) = flushed {
                        let _ = rx.await;
                    }
                    sync_routing
                        .trust_peer_from_pairing_async(
                            &caller,
                            remote_address.as_deref(),
                            client_sync_info,
                            remote_address.as_deref(),
                        )
                        .await;
                });
            }
            success_json(ack)
        }
        Err(code) => refused(code),
    }
}

async fn cancel(
    State(state): State<RoutingState>,
    AppInstanceId(caller): AppInstanceId,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(cancel) = receive_json::<PairingCancelV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingSessionNotFound);
    };
    match state.service.handle_cancel(&cancel, &caller).await {
        Ok(()) => success_response(),
        Err(code) => refused(code),
    }
}

fn extract_tls_peer(extensions: &Extensions) -> (bool, Option<crosspaste_crypto::SpkiSha256>) {
    match extensions.get::<TransportContext>() {
        Some(TransportContext::Tls {
            peer_spki_sha256, ..
        }) => (true, *peer_spki_sha256),
        _ => (false, None),
    }
}

fn respond<T: Serialize>(result: Result<T, PairingV3ErrorCode>) -> Response {
    match result {
        Ok(value) => success_json(value),
        Err(code) => refused(code),
    }
}

fn refused(code: PairingV3ErrorCode) -> Response {
    fail_response(to_standard_error_code(code))
}
