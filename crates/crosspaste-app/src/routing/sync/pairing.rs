use std::net::SocketAddr;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::Response;
use crosspaste_core::dto::secure::{PairingResponse, TrustRequest, TrustResponse};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::sync_info_header;
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::signature::{sign_pairing_response, verify_pairing_request};
use crosspaste_crypto::tls_bootstrap::verify_qr_tls_binding;
use crosspaste_crypto::tls_identity::SPKI_SHA256_LEN;

use super::{MAX_DISCOVERY_HEADER_BYTES, Routing, request_host};
use crate::device::is_same_app_instance_id;
use crate::net::paste_client::HEADER_APP_INSTANCE_ID;
use crate::net::response::{
    AppInstanceId, fail_response, fail_response_with, receive_json, success_json, success_response,
};
use crate::net::sync_api;
use crate::net::tls::TransportContext;
use crate::pairing::acceptance_window::{DEFAULT_WINDOW_DURATION_MILLIS, WindowOpenSource};
use crate::pairing::rate_limiter::PairingAttemptSource;

/// Kotlin `get("/sync/showPairingCode")`: a pairing v3 initiator asks this device to accept
/// pairing. Kotlin then calls `appTokenApi.showPairingCode()` to bring its window forward;
/// there is no UI yet, so the headless service shows a session's PIN once its intent arrives
/// (see `pin_display`).
pub(super) async fn show_pairing_code(State(routing): Routing, headers: HeaderMap) -> Response {
    if headers
        .get(HEADER_APP_INSTANCE_ID)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|caller| is_same_app_instance_id(&routing.app_info.app_instance_id, caller))
    {
        tracing::warn!("Rejecting self showPairingCode request");
        return fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
    }
    let host = request_host(&headers).unwrap_or_default();
    if !routing.allow_remote_show_pairing_code() {
        tracing::info!("show pairing code rejected (disabled) from {host}");
        return fail_response(StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED);
    }
    if !routing
        .acceptance_window
        .open(WindowOpenSource::Remote, DEFAULT_WINDOW_DURATION_MILLIS)
    {
        tracing::info!("show pairing code rejected (window locked) from {host}");
        return fail_response(StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED);
    }
    if let Some(tx) = &routing.show_pairing_code_tx {
        tx.send_modify(|seq| *seq = seq.wrapping_add(1));
    }
    tracing::info!("show pairing code requested from {host}");
    success_response()
}

/// Kotlin `post("/sync/trust")`: QR bearer-token trust endpoint scanned by CrossPaste mobile.
/// Refuses requests during an active pairing v3 session for the same peer, validates the peer's
/// signature and the live 30-second QR bearer token, persists the peer's crypt public key, and
/// returns this device's signed `TrustResponse`.
pub(super) async fn trust(
    State(routing): Routing,
    AppInstanceId(app_instance_id): AppInstanceId,
    extensions: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if is_same_app_instance_id(&routing.app_info.app_instance_id, &app_instance_id) {
        tracing::warn!("Rejecting self QR trust request from {app_instance_id}");
        return fail_response(StandardErrorCode::TRUST_FAIL);
    }
    let remote_address = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| peer.0.ip().to_string());
    if let Some(limiter) = &routing.qr_rate_limiter {
        // Rate-limit unauthenticated QR requests only by connection IP and global quota so a
        // spoofed `appInstanceId` header cannot exhaust another device's pairing budget.
        let source = PairingAttemptSource {
            peer_key_fingerprint: None,
            peer_app_instance_id: None,
            remote_address: remote_address.clone(),
        };
        if !limiter.try_acquire(&source) {
            tracing::warn!("QR trust rate-limited for {app_instance_id}");
            return fail_response(StandardErrorCode::PAIRING_RATE_LIMITED);
        }
    }

    let Some(trust_request) = receive_json::<TrustRequest>(&headers, &body) else {
        tracing::error!("Trust request body decode failed for {app_instance_id}");
        return fail_response(StandardErrorCode::TRUST_FAIL);
    };

    // Serialize protocol selection per peer with `/sync/pairing/v3/intent` (Kotlin `withPeerLock`).
    let _peer_guard = match &routing.version_coordinator {
        Some(coordinator) => Some(coordinator.lock_peer(&app_instance_id).await),
        None => None,
    };

    if routing
        .pairing_v3_service
        .as_ref()
        .is_some_and(|svc| svc.has_active_session(&app_instance_id))
    {
        tracing::warn!(
            "refusing QR bearer trust during active pairing v3 session for {app_instance_id}"
        );
        return fail_response(StandardErrorCode::PAIRING_VERSION_UNSUPPORTED);
    }

    let Ok(receive_sign_public_key) =
        decode_public_key(&trust_request.pairing_request.sign_public_key)
    else {
        tracing::warn!("trustRequest invalid sign public key for {app_instance_id}");
        return fail_response(StandardErrorCode::TRUST_FAIL);
    };
    if !verify_pairing_request(
        &receive_sign_public_key,
        &trust_request.pairing_request,
        &trust_request.signature,
    ) {
        tracing::warn!("trustRequest verify fail for {app_instance_id}");
        return fail_response(StandardErrorCode::SIGN_INVALID);
    }

    let same_token = routing
        .qr_token_service
        .as_ref()
        .is_some_and(|qr| qr.same_token(trust_request.pairing_request.token));
    if !same_token {
        return fail_response(StandardErrorCode::TOKEN_INVALID);
    }

    if decode_public_key(&trust_request.pairing_request.crypt_public_key).is_err() {
        tracing::warn!("trustRequest invalid crypt public key for {app_instance_id}");
        return fail_response(StandardErrorCode::TRUST_FAIL);
    }

    let bound_client_spki = match (
        trust_request.client_tls_spki_sha256.as_deref(),
        trust_request.client_tls_spki_signature.as_deref(),
    ) {
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => {
            tracing::warn!(
                "trustRequest has incomplete TLS SPKI binding fields for {app_instance_id}"
            );
            return fail_response(StandardErrorCode::TRUST_FAIL);
        }
        (Some(claimed_spki), Some(spki_signature)) => {
            let observed_client_spki = extensions
                .get::<TransportContext>()
                .and_then(|ctx| ctx.peer_spki_sha256().copied());
            let Some(observed_spki) = observed_client_spki else {
                tracing::warn!(
                    "trustRequest carries clientTlsSpkiSha256 without a TLS client certificate for {app_instance_id}"
                );
                return fail_response_with(
                    StatusCode::UNAUTHORIZED,
                    StandardErrorCode::UNTRUSTED_IDENTITY,
                    "Client TLS certificate required for QR TLS binding",
                );
            };
            if claimed_spki.len() != SPKI_SHA256_LEN || claimed_spki != observed_spki.as_slice() {
                tracing::warn!(
                    "trustRequest clientTlsSpkiSha256 does not match TLS connection certificate for {app_instance_id}"
                );
                return fail_response_with(
                    StatusCode::UNAUTHORIZED,
                    StandardErrorCode::UNTRUSTED_IDENTITY,
                    "Client TLS SPKI mismatch",
                );
            }
            if !verify_qr_tls_binding(
                &receive_sign_public_key,
                trust_request.pairing_request.token,
                trust_request.pairing_request.timestamp,
                &observed_spki,
                spki_signature,
            ) {
                tracing::warn!("trustRequest clientTlsSpkiSignature invalid for {app_instance_id}");
                return fail_response(StandardErrorCode::SIGN_INVALID);
            }
            match routing
                .secure_store
                .find_peer_by_spki_sha256(&observed_spki)
            {
                Ok(Some(owner)) if owner != app_instance_id => {
                    tracing::warn!(
                        peer = %app_instance_id,
                        owner = %owner,
                        "trustRequest client TLS certificate already bound to another peer"
                    );
                    return fail_response_with(
                        StatusCode::UNAUTHORIZED,
                        StandardErrorCode::UNTRUSTED_IDENTITY,
                        "Client TLS certificate already bound to another peer",
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::error!(
                        "trustRequest failed checking reverse SPKI index for {app_instance_id}: {e}"
                    );
                    return fail_response(StandardErrorCode::TRUST_FAIL);
                }
            }
            Some(observed_spki)
        }
    };

    let pre_registered = headers
        .get(sync_info_header::HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|encoded| encoded.len() <= MAX_DISCOVERY_HEADER_BYTES)
        .and_then(|encoded| sync_info_header::decode(encoded).ok());
    if routing.is_self_pairing_peer(&app_instance_id, pre_registered.as_ref()) {
        tracing::warn!("Rejecting QR trust request from same-machine peer {app_instance_id}");
        return fail_response(StandardErrorCode::TRUST_FAIL);
    }

    let save_result = match bound_client_spki {
        Some(spki) => routing
            .secure_store
            .save_crypt_public_key_with_tls_pin(
                &app_instance_id,
                &trust_request.pairing_request.crypt_public_key,
                &spki,
                sync_api::MAX_TRANSPORT_VERSION,
            )
            .map(drop),
        None => routing.secure_store.save_crypt_public_key(
            &app_instance_id,
            &trust_request.pairing_request.crypt_public_key,
        ),
    };
    if let Err(e) = save_result {
        tracing::error!("Trust request failed saving key for {app_instance_id}: {e}");
        return fail_response(StandardErrorCode::TRUST_FAIL);
    }
    if bound_client_spki.is_some() {
        routing.sync_manager.close_plaintext_ws(&app_instance_id);
    }

    let current_timestamp = crosspaste_core::time::now_epoch_millis();
    let key_pair = routing.secure_store.secure_key_pair();
    let pairing_response = PairingResponse {
        sign_public_key: key_pair.sign_public_key_bytes(),
        crypt_public_key: key_pair.crypt_public_key_bytes(),
        timestamp: current_timestamp,
    };
    let signature = sign_pairing_response(&key_pair.sign.secret, &pairing_response);
    let trust_response = TrustResponse {
        pairing_response,
        signature,
    };

    let host = headers
        .get("crosspaste-host")
        .and_then(|value| value.to_str().ok());
    routing.trust_peer_from_pairing(
        &app_instance_id,
        host,
        pre_registered,
        remote_address.as_deref(),
    );

    success_json(trust_response)
}
