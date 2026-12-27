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

use super::auth::{
    AuthorizedPushSession, PairedChannelContext, drain_rejected_body, enforce_receive_channel,
};
use super::paste::PasteRouting;
use crate::net::plugin::server_encryption::{ReceiveError, receive_body};
use crate::net::response::{fail_response, fail_response_with, success_json, success_response};
use crate::sync::push_session_manager::PushSessionManager;
use crate::sync::remote_paste_ingest::RemoteOrigin;

pub(super) fn push_routes() -> Router<Arc<PasteRouting>> {
    Router::new()
        .route(FILE_PUSH_PATH, post(upload_chunk))
        .route(PUSH_COMPLETE_PATH, post(complete))
        .route(ICON_PUSH_PATH, post(upload_icon))
}

pub(super) async fn prepare_with_origin(
    sessions: Arc<PushSessionManager>,
    paste: PasteData,
    origin: RemoteOrigin,
    seen: BTreeSet<String>,
) -> Response {
    match tokio::task::spawn_blocking(move || sessions.prepare_with_origin(paste, origin, seen))
        .await
    {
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
    ctx: PairedChannelContext,
    request: Request,
) -> Response {
    if !ctx.encrypt_satisfied {
        tracing::warn!(
            caller = %ctx.peer,
            path = FILE_PUSH_PATH,
            "Rejected unencrypted push chunk while enableEncryptSync is enabled"
        );
        // Only drain the body when the caller holds a valid active push session token so
        // invalid-token uploads still read zero bytes. (`PairedChannelContext` already verified
        // the caller has a live `SyncHandler` and real pairing credentials.)
        if let Ok((id, token)) = session_headers(request.headers())
            && let Some(index) = request
                .headers()
                .get(headers::CHUNK_INDEX)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse().ok())
        {
            let sessions = routing.push_sessions.clone();
            let peer = ctx.peer.clone();
            let token = token.to_owned();
            let valid_session =
                tokio::task::spawn_blocking(move || sessions.check_chunk(id, &peer, &token, index))
                    .await
                    .is_ok_and(|res| res.is_ok());
            if valid_session {
                drain_rejected_body(request.into_body(), FILE_PUSH_PATH).await;
            }
        }
        return fail_response(Code::DECRYPT_FAIL);
    }
    let peer = ctx.peer;
    // Once prepared, the session token authorizes upload even if receive was disabled.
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
    AuthorizedPushSession(peer): AuthorizedPushSession,
    headers: HeaderMap,
) -> Response {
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
    ctx: PairedChannelContext,
    Path(source): Path<String>,
    request: Request,
) -> Response {
    // Chunks carry a token proving the receiver already allowed the transfer. The Kotlin
    // icon request carries no such proof, so `enforce_receive_channel` enforces the current
    // receive policy on this POST.
    let (peer, request) = match enforce_receive_channel(ctx, request).await {
        Ok(authorized) => authorized,
        Err(response) => return response,
    };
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
