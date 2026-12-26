use std::net::SocketAddr;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::Response;
use crosspaste_core::dto::secure::{PairingResponse, TrustRequest, TrustResponse};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::sync_info_header;
use crosspaste_crypto::signature::sign_pairing_response;

use super::policy::{
    QrSpkiOwnership, QrTrustRejection, check_show_pairing_code_window,
    validate_show_pairing_code_preconditions, verify_qr_spki_ownership, verify_qr_trust_request,
};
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
    let caller = headers
        .get(HEADER_APP_INSTANCE_ID)
        .and_then(|value| value.to_str().ok());
    let host = request_host(&headers).unwrap_or_default();
    if let Err(code) = validate_show_pairing_code_preconditions(
        &routing.app_info.app_instance_id,
        caller,
        routing.allow_remote_show_pairing_code(),
    ) {
        tracing::info!("show pairing code rejected ({code:?}) from {host}");
        return fail_response(code);
    }
    let window_opened = routing
        .acceptance_window
        .open(WindowOpenSource::Remote, DEFAULT_WINDOW_DURATION_MILLIS);
    if let Err(code) = check_show_pairing_code_window(window_opened) {
        tracing::info!("show pairing code rejected (window locked) from {host}");
        return fail_response(code);
    }
    if let Some(tx) = &routing.show_pairing_code_tx {
        tx.send_modify(|seq| *seq = seq.wrapping_add(1));
    }
    tracing::info!("show pairing code requested from {host}");
    success_response()
}

fn qr_rejection_response(rejection: QrTrustRejection) -> Response {
    match rejection {
        QrTrustRejection::Standard(code) => fail_response(code),
        QrTrustRejection::Unauthorized(message) => fail_response_with(
            StatusCode::UNAUTHORIZED,
            StandardErrorCode::UNTRUSTED_IDENTITY,
            message,
        ),
    }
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

    let same_token = routing
        .qr_token_service
        .as_ref()
        .is_some_and(|qr| qr.same_token(trust_request.pairing_request.token));
    let observed_client_spki = extensions
        .get::<TransportContext>()
        .and_then(|ctx| ctx.peer_spki_sha256().copied());
    let bound_client_spki = match verify_qr_trust_request(
        &trust_request,
        same_token,
        observed_client_spki,
    ) {
        Ok(Some(observed_spki)) => {
            let ownership = match routing
                .secure_store
                .find_peer_by_spki_sha256(&observed_spki)
            {
                Ok(Some(owner)) => QrSpkiOwnership::OwnedBy(owner),
                Ok(None) => QrSpkiOwnership::Unowned,
                Err(e) => {
                    tracing::error!(
                        "trustRequest failed checking reverse SPKI index for {app_instance_id}: {e}"
                    );
                    QrSpkiOwnership::LookupFailed
                }
            };
            if let Err(rejection) = verify_qr_spki_ownership(&app_instance_id, ownership) {
                return qr_rejection_response(rejection);
            }
            Some(observed_spki)
        }
        Ok(None) => match routing
            .secure_store
            .peer_min_transport_version(&app_instance_id)
        {
            Ok(min_version) if min_version >= sync_api::MAX_TRANSPORT_VERSION => {
                tracing::warn!(
                    "trustRequest rejected for ratcheted peer {app_instance_id}: missing client TLS SPKI binding"
                );
                return fail_response_with(
                    StatusCode::UNAUTHORIZED,
                    StandardErrorCode::UNTRUSTED_IDENTITY,
                    "Ratcheted peer requires client TLS SPKI binding",
                );
            }
            Ok(_) => None,
            Err(e) => {
                tracing::error!(
                    "trustRequest failed checking transport ratchet for {app_instance_id}: {e}"
                );
                return fail_response(StandardErrorCode::TRUST_FAIL);
            }
        },
        Err(rejection) => return qr_rejection_response(rejection),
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

    let secure_store = routing.secure_store.clone();
    let peer_id = app_instance_id.clone();
    let crypt_public_key = trust_request.pairing_request.crypt_public_key.clone();
    let save_result = tokio::task::spawn_blocking(move || match bound_client_spki {
        Some(spki) => secure_store
            .save_crypt_public_key_with_tls_pin(
                &peer_id,
                &crypt_public_key,
                &spki,
                sync_api::MAX_TRANSPORT_VERSION,
            )
            .map(drop),
        None => secure_store.save_crypt_public_key(&peer_id, &crypt_public_key),
    })
    .await;
    match save_result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::error!("Trust request failed saving key for {app_instance_id}: {e}");
            return fail_response(StandardErrorCode::TRUST_FAIL);
        }
        Err(e) => {
            tracing::error!("Trust request key save worker failed for {app_instance_id}: {e}");
            return fail_response(StandardErrorCode::TRUST_FAIL);
        }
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
    routing
        .trust_peer_from_pairing_async(
            &app_instance_id,
            host,
            pre_registered,
            remote_address.as_deref(),
        )
        .await;

    success_json(trust_response)
}
