//! Kotlin `PushRouting`'s file chunk upload and completion routes.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use crosspaste_core::dto::push::{
    FILE_PUSH_PATH, ICON_PUSH_PATH, PUSH_COMPLETE_PATH, PushCompleteResponse, headers,
};
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_core::paste::file_transfer_limits::{MAX_ICON_SIZE, MAX_SESSION_TOKEN_LENGTH};
use crosspaste_storage::paste::SourceIcon;

use super::paste::PasteRouting;
use crate::net::paste_client::HEADER_TARGET_APP_INSTANCE_ID;
use crate::net::plugin::server_encryption::{ReceiveError, receive_body};
use crate::net::response::{
    AppInstanceId, fail_response, fail_response_with, success_json, success_response,
};
use crate::sync::push_session_manager::PushSessionManager;

pub(super) fn push_routes() -> Router<Arc<PasteRouting>> {
    Router::new()
        .route(FILE_PUSH_PATH, post(upload_chunk))
        .route(PUSH_COMPLETE_PATH, post(complete))
        .route(ICON_PUSH_PATH, post(upload_icon))
}

pub(super) async fn prepare(
    sessions: Arc<PushSessionManager>,
    paste: PasteData,
    seen: BTreeSet<String>,
) -> Response {
    match tokio::task::spawn_blocking(move || sessions.prepare_with_seen(paste, seen)).await {
        Ok(Ok(response)) => success_json(response),
        Ok(Err(code)) => fail_response(code),
        Err(error) => {
            tracing::warn!(%error, "Push prepare worker failed");
            fail_response(Code::PUSH_SESSION_REJECTED)
        }
    }
}

async fn upload_chunk(
    State(routing): State<Arc<PasteRouting>>,
    AppInstanceId(peer): AppInstanceId,
    request: Request,
) -> Response {
    if !matches_target(request.headers(), &routing) {
        return fail_response(Code::NOT_MATCH_APP_INSTANCE_ID);
    }
    // Once prepared, the session token authorizes upload even if receive was disabled.
    if routing.sync_manager.get_sync_handler(&peer).is_none() {
        return fail_response(Code::NOT_FOUND_APP_INSTANCE_ID);
    }
    let (id, token) = match session_headers(request.headers()) {
        Ok(session) => session,
        Err(code) => return fail_response(code),
    };
    let Some(index) = request
        .headers()
        .get(headers::CHUNK_INDEX)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
    else {
        return fail_response(Code::INVALID_PARAMETER);
    };
    let token = token.to_owned();
    let check = {
        let sessions = routing.push_sessions.clone();
        let peer = peer.clone();
        let token = token.clone();
        tokio::task::spawn_blocking(move || sessions.check_chunk(id, &peer, &token, index)).await
    };
    match check {
        Ok(Ok(())) => {}
        Ok(Err(code)) => return fail_response(code),
        Err(error) => {
            tracing::warn!(id, %error, "Push chunk authorization worker failed");
            return fail_response(Code::UNKNOWN_ERROR);
        }
    }
    let body = match receive_body(request).await {
        Ok(body) => body,
        Err(ReceiveError::DecryptFail) => return fail_response(Code::DECRYPT_FAIL),
        Err(ReceiveError::EncryptFail) => return fail_response(Code::ENCRYPT_FAIL),
        Err(ReceiveError::Unreadable) => return fail_response(Code::UNKNOWN_ERROR),
        Err(ReceiveError::TooLarge) => {
            return fail_response_with(
                StatusCode::PAYLOAD_TOO_LARGE,
                Code::INVALID_PARAMETER,
                "Chunk payload exceeds route limit",
            );
        }
    };
    match tokio::task::spawn_blocking(move || {
        routing
            .push_sessions
            .upload_chunk(id, &peer, &token, index, &body)
    })
    .await
    {
        Ok(Ok(())) => success_response(),
        Ok(Err(code)) => fail_response(code),
        Err(error) => {
            tracing::warn!(id, %error, "Push chunk worker failed");
            fail_response(Code::UNKNOWN_ERROR)
        }
    }
}

async fn complete(
    State(routing): State<Arc<PasteRouting>>,
    AppInstanceId(peer): AppInstanceId,
    headers: HeaderMap,
) -> Response {
    if !matches_target(&headers, &routing) {
        return fail_response(Code::NOT_MATCH_APP_INSTANCE_ID);
    }
    let (id, token) = match session_headers(&headers) {
        Ok(session) => session,
        Err(code) => return fail_response(code),
    };
    let token = token.to_owned();
    let sessions = routing.push_sessions.clone();
    let completion_peer = peer.clone();
    match tokio::task::spawn_blocking(move || sessions.complete(id, &completion_peer, &token)).await
    {
        Ok(Ok((missing_chunks, source))) => {
            if let (Some(pull), Some(source)) = (&routing.file_pull, source) {
                pull.schedule_pushed_icon(&peer, source);
            }
            success_json(PushCompleteResponse { missing_chunks })
        }
        Ok(Err(code)) => fail_response(code),
        Err(error) => {
            tracing::warn!(id, %error, "Push complete worker failed");
            fail_response(Code::PUSH_COMPLETE_FAIL)
        }
    }
}

async fn upload_icon(
    State(routing): State<Arc<PasteRouting>>,
    AppInstanceId(peer): AppInstanceId,
    Path(source): Path<String>,
    request: Request,
) -> Response {
    if !matches_target(request.headers(), &routing) {
        return fail_response(Code::NOT_MATCH_APP_INSTANCE_ID);
    }
    let Some(handler) = routing.sync_manager.get_sync_handler(&peer) else {
        return fail_response(Code::NOT_FOUND_APP_INSTANCE_ID);
    };
    // Chunks carry a token proving the receiver already allowed the transfer. The Kotlin
    // icon request carries no such proof, so apply the current receive policy to this POST.
    if !handler.current_sync_runtime_info().allow_receive {
        return fail_response(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER);
    }
    let Some(icon) = SourceIcon::new(routing.paste_dao.user_data_path_provider(), &peer, &source)
    else {
        return fail_response(Code::NOT_FOUND_SOURCE);
    };
    let body = match receive_body(request).await {
        Ok(body) if body.len() <= MAX_ICON_SIZE as usize => body,
        Ok(_) | Err(ReceiveError::TooLarge) => {
            return fail_response_with(
                StatusCode::PAYLOAD_TOO_LARGE,
                Code::INVALID_PARAMETER,
                "Icon payload exceeds route limit",
            );
        }
        Err(ReceiveError::DecryptFail) => return fail_response(Code::DECRYPT_FAIL),
        Err(ReceiveError::EncryptFail) => return fail_response(Code::ENCRYPT_FAIL),
        Err(ReceiveError::Unreadable) => return fail_response(Code::UNKNOWN_ERROR),
    };
    if body.is_empty() {
        return fail_response(Code::INVALID_PARAMETER);
    }
    match tokio::task::spawn_blocking(move || icon.store(&body)).await {
        Ok(Ok(())) => success_response(),
        Ok(Err(error)) => {
            tracing::warn!(%peer, %source, %error, "Could not store pushed source icon");
            fail_response(Code::UNKNOWN_ERROR)
        }
        Err(error) => {
            tracing::warn!(%peer, %source, %error, "Source icon write worker failed");
            fail_response(Code::UNKNOWN_ERROR)
        }
    }
}

fn matches_target(headers: &HeaderMap, routing: &PasteRouting) -> bool {
    headers
        .get(HEADER_TARGET_APP_INSTANCE_ID)
        .is_some_and(|target| target == routing.app_instance_id.as_str())
}

fn session_headers(headers: &HeaderMap) -> Result<(i64, &str), Code> {
    let id = headers
        .get(headers::PASTE_ID)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .ok_or(Code::INVALID_PARAMETER)?;
    let token = headers
        .get(headers::SESSION_TOKEN)
        .and_then(|value| value.to_str().ok())
        .ok_or(Code::INVALID_PARAMETER)?;
    if token.is_empty() || token.len() > MAX_SESSION_TOKEN_LENGTH {
        return Err(Code::NOT_FOUND_PUSH_SESSION);
    }
    Ok((id, token))
}

#[cfg(test)]
mod tests;
