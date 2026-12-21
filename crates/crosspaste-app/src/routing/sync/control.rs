use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use crosspaste_core::dto::sync::{AuthenticatedControlRequest, ControlOperation, SyncInfo};
use crosspaste_core::exception::StandardErrorCode;

use super::policy::{is_authenticated_channel, is_control_request_targeted};
use super::{Routing, SyncRouting, request_host, version_for};
use crate::net::paste_client::HEADER_SECURE;
use crate::net::plugin::server_encryption::{ReceiveError, receive_body};
use crate::net::response::{
    AppInstanceId, fail_response, receive_json, success_json, success_response,
};
use crate::net::sync_api;
use crate::net::tls::TransportContext;

pub(super) async fn heartbeat(
    State(routing): Routing,
    AppInstanceId(app_instance_id): AppInstanceId,
    headers: HeaderMap,
) -> Response {
    match routing.validate_heartbeat(&app_instance_id, &headers) {
        Ok(()) => version_for(&routing.app_info),
        Err(code) => fail_response(code),
    }
}

pub(super) async fn endpoint_proof(
    State(routing): Routing,
    AppInstanceId(app_instance_id): AppInstanceId,
    headers: HeaderMap,
    Path(nonce): Path<String>,
) -> Response {
    if let Err(code) = routing.validate_heartbeat(&app_instance_id, &headers) {
        return fail_response(code);
    }
    let Ok(nonce) = uuid::Uuid::parse_str(&nonce) else {
        return fail_response(StandardErrorCode::INVALID_PARAMETER);
    };
    let Ok(key) = routing.secure_store.get_message_processor(&app_instance_id) else {
        return fail_response(StandardErrorCode::DECRYPT_FAIL);
    };
    let message = sync_api::endpoint_proof_message(
        &app_instance_id,
        &routing.app_info.app_instance_id,
        nonce,
    );
    key.authentication_code(&message).to_vec().into_response()
}

/// A heartbeat that also tells this device the peer's current addresses. Only an encrypted
/// one is believed: the decryption is what proves the sender. As in Kotlin, the body is read
/// only once the heartbeat is valid and encrypted, so an unauthenticated caller cannot make
/// this device read (or decrypt) anything.
pub(super) async fn heartbeat_sync_info(
    State(routing): Routing,
    AppInstanceId(app_instance_id): AppInstanceId,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let remote_address = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| peer.0.ip().to_string());
    if let Err(code) = routing.validate_heartbeat(&app_instance_id, &headers) {
        return fail_response(code);
    }
    let tls_peer = request
        .extensions()
        .get::<TransportContext>()
        .and_then(TransportContext::authenticated_peer);
    let secure_header = headers.get(HEADER_SECURE).map(HeaderValue::as_bytes) == Some(b"1");
    if !is_authenticated_channel(tls_peer, &app_instance_id, secure_header) {
        tracing::warn!("Ignoring unauthenticated SyncInfo heartbeat from {app_instance_id}");
        return version_for(&routing.app_info);
    }
    let body = match receive_body(request).await {
        Ok(body) => body,
        Err(ReceiveError::DecryptFail) => {
            // A key mismatch is an expected state: the peer re-pairs on DECRYPT_FAIL.
            tracing::warn!("{app_instance_id} heartbeat fail: decrypt fail");
            return fail_response(StandardErrorCode::DECRYPT_FAIL);
        }
        Err(e) => {
            tracing::error!("{app_instance_id} heartbeat fail: {e:?}");
            return fail_response(StandardErrorCode::UNKNOWN_ERROR);
        }
    };
    let Some(mut sync_info) = receive_json::<SyncInfo>(&headers, &body) else {
        return fail_response(StandardErrorCode::UNKNOWN_ERROR);
    };
    if sync_info.app_info.app_instance_id != app_instance_id {
        tracing::warn!(
            "Binding mismatched SyncInfo identity to authenticated peer {app_instance_id}"
        );
        sync_info.app_info.app_instance_id = app_instance_id.clone();
    }
    routing
        .sync_manager
        .trust_sync_info_async(
            &sync_info,
            request_host(&headers).as_deref(),
            remote_address.as_deref(),
        )
        .await;
    tracing::info!(
        "{app_instance_id} heartbeat to {} success",
        routing.app_info.app_instance_id
    );
    version_for(&routing.app_info)
}

/// The unauthenticated notices of older peers. Anyone on the network could send them, so
/// they are acknowledged and ignored.
pub(super) async fn legacy_notify_exit(AppInstanceId(app_instance_id): AppInstanceId) -> Response {
    tracing::warn!("Ignoring unauthenticated legacy notifyExit from {app_instance_id}");
    success_response()
}

pub(super) async fn legacy_notify_remove(
    AppInstanceId(app_instance_id): AppInstanceId,
) -> Response {
    tracing::warn!("Ignoring unauthenticated legacy notifyRemove from {app_instance_id}");
    success_response()
}

/// A single-use challenge the paired peer must echo, encrypted, in its next notice.
pub(super) async fn control_challenge(
    State(routing): Routing,
    AppInstanceId(app_instance_id): AppInstanceId,
    headers: HeaderMap,
) -> Response {
    match routing.validate_heartbeat(&app_instance_id, &headers) {
        Ok(()) => success_json(routing.control_challenge_store.issue(&app_instance_id)),
        Err(code) => fail_response(code),
    }
}

pub(super) async fn notify_exit(
    State(routing): Routing,
    AppInstanceId(app_instance_id): AppInstanceId,
    request: Request,
) -> Response {
    authenticated_control(
        &routing,
        app_instance_id,
        request,
        ControlOperation::NotifyExit,
    )
    .await
}

pub(super) async fn notify_remove(
    State(routing): Routing,
    AppInstanceId(app_instance_id): AppInstanceId,
    request: Request,
) -> Response {
    authenticated_control(
        &routing,
        app_instance_id,
        request,
        ControlOperation::NotifyRemove,
    )
    .await
}

/// Kotlin `handleAuthenticatedControl`: the notice must be encrypted with the peer's key,
/// name this device and the route's operation, and carry a live challenge issued to the
/// peer. Every failure answers `DECRYPT_FAIL`, as in Kotlin.
async fn authenticated_control(
    routing: &SyncRouting,
    app_instance_id: String,
    request: Request,
    expected: ControlOperation,
) -> Response {
    let tls_peer = request
        .extensions()
        .get::<TransportContext>()
        .and_then(TransportContext::authenticated_peer);
    let secure_header = request
        .headers()
        .get(HEADER_SECURE)
        .map(HeaderValue::as_bytes)
        == Some(b"1");
    if !is_authenticated_channel(tls_peer, &app_instance_id, secure_header) {
        return fail_response(StandardErrorCode::DECRYPT_FAIL);
    }
    let headers = request.headers().clone();
    if let Err(code) = routing.validate_heartbeat(&app_instance_id, &headers) {
        return fail_response(code);
    }
    let control = match receive_body(request).await {
        Ok(body) => receive_json::<AuthenticatedControlRequest>(&headers, &body),
        Err(e) => {
            tracing::warn!("Authenticated control request failed for {app_instance_id}: {e:?}");
            None
        }
    };
    let valid = control.is_some_and(|control| {
        is_control_request_targeted(&routing.app_info.app_instance_id, expected, &control)
            && routing.control_challenge_store.consume(
                &app_instance_id,
                &control.challenge_id,
                &control.challenge_nonce,
            )
    });
    if !valid {
        return fail_response(StandardErrorCode::DECRYPT_FAIL);
    }
    match expected {
        ControlOperation::NotifyExit => routing.sync_manager.mark_exit(&app_instance_id),
        ControlOperation::NotifyRemove => {
            routing.sync_manager.remove_sync_handler(&app_instance_id)
        }
    }
    success_response()
}
