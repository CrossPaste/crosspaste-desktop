//! Shared channel-authorization extractors for paired LAN sync routes.
//!
//! Enforces target identity, `enableEncryptSync` transport confidentiality (reusing
//! `AuthorizedPull` semantics: mTLS authenticated as `caller`, or `secure: 1` on legacy v3
//! plaintext transport), and paired peer / direction permissions consistently across pull, paste,
//! and push endpoints.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::HeaderValue;
use axum::http::request::Parts;
use axum::response::Response;
use crosspaste_core::exception::StandardErrorCode;

use crate::net::paste_client::{HEADER_SECURE, HEADER_TARGET_APP_INSTANCE_ID};
use crate::net::response::{AppInstanceId, fail_response};
use crate::net::tls::TransportContext;
use crate::sync::sync_manager::SyncManager;

/// State interface shared by paired route groups (`PullRouting`, `PasteRouting`).
pub(crate) trait PairedRoutingState: Send + Sync {
    fn app_instance_id(&self) -> &str;
    fn require_encrypt_sync(&self) -> bool;
    fn sync_manager(&self) -> &SyncManager;
}

#[derive(Clone, Copy)]
enum TargetHeaderMode {
    Required,
    /// Kotlin `PullClientApi` omits `targetAppInstanceId` on `GET /pull/icon/{source}`; reject
    /// only when present and mismatched.
    Optional,
}

#[derive(Clone, Copy)]
enum PeerPermission {
    /// Peer must exist in `SyncManager`; `allow_send`/`allow_receive` is not re-checked
    /// (used for mid-session push chunks and completion authorized by a session token).
    PairedOnly,
    /// Peer must exist and have `allow_send == true`.
    AllowSend,
    /// Peer must exist and have `allow_receive == true`.
    AllowReceive,
}

/// Returns whether a paired request satisfies the local `enableEncryptSync` policy:
/// either encryption is disabled, the request arrived over mTLS authenticated for `caller`,
/// or it carries `secure: 1` for legacy v3 application-layer encryption.
pub(crate) fn is_encrypt_sync_satisfied(
    parts: &Parts,
    caller: &str,
    require_encrypt_sync: bool,
) -> bool {
    if !require_encrypt_sync {
        return true;
    }
    let authenticated_tls = parts
        .extensions
        .get::<TransportContext>()
        .is_some_and(|ctx| ctx.authenticated_peer() == Some(caller));
    authenticated_tls || parts.headers.get(HEADER_SECURE).map(HeaderValue::as_bytes) == Some(b"1")
}

async fn authorize_paired_channel<S: PairedRoutingState>(
    parts: &mut Parts,
    state: &Arc<S>,
    target_mode: TargetHeaderMode,
    permission: PeerPermission,
) -> Result<String, Response> {
    let AppInstanceId(caller) = AppInstanceId::from_request_parts(parts, state).await?;
    let target_ok = match target_mode {
        TargetHeaderMode::Required => {
            parts
                .headers
                .get(HEADER_TARGET_APP_INSTANCE_ID)
                .and_then(|value| value.to_str().ok())
                == Some(state.app_instance_id())
        }
        TargetHeaderMode::Optional => !parts
            .headers
            .get(HEADER_TARGET_APP_INSTANCE_ID)
            .is_some_and(|target| target.as_bytes() != state.app_instance_id().as_bytes()),
    };
    if !target_ok {
        return Err(fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID));
    }
    if !is_encrypt_sync_satisfied(parts, &caller, state.require_encrypt_sync()) {
        tracing::warn!(
            caller,
            path = %parts.uri.path(),
            "Rejected unencrypted paired sync request while enableEncryptSync is enabled"
        );
        return Err(fail_response(StandardErrorCode::DECRYPT_FAIL));
    }
    let Some(handler) = state.sync_manager().get_sync_handler(&caller) else {
        return Err(fail_response(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID));
    };
    match permission {
        PeerPermission::PairedOnly => {}
        PeerPermission::AllowSend => {
            if !handler.current_sync_runtime_info().allow_send {
                return Err(fail_response(
                    StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
                ));
            }
        }
        PeerPermission::AllowReceive => {
            if !handler.current_sync_runtime_info().allow_receive {
                return Err(fail_response(
                    StandardErrorCode::SYNC_NOT_ALLOW_RECEIVE_BY_USER,
                ));
            }
        }
    }
    Ok(caller)
}

/// Authorized paired pull request (`GET /pull/paste*`, `POST /pull/file`): requires target
/// header, encryption channel policy, paired peer, and `allow_send`.
pub(crate) struct AuthorizedPull(pub String);

impl<S: PairedRoutingState> FromRequestParts<Arc<S>> for AuthorizedPull {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<S>,
    ) -> Result<Self, Self::Rejection> {
        authorize_paired_channel(
            parts,
            state,
            TargetHeaderMode::Required,
            PeerPermission::AllowSend,
        )
        .await
        .map(Self)
    }
}

/// Authorized paired icon pull request (`GET /pull/icon/{source}`): optional target header
/// (Kotlin `PullClientApi` omits it), encryption channel policy, paired peer, and `allow_send`.
pub(crate) struct AuthorizedIconPull;

impl<S: PairedRoutingState> FromRequestParts<Arc<S>> for AuthorizedIconPull {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<S>,
    ) -> Result<Self, Self::Rejection> {
        authorize_paired_channel(
            parts,
            state,
            TargetHeaderMode::Optional,
            PeerPermission::AllowSend,
        )
        .await
        .map(|_| Self)
    }
}

/// Authorized paired receive request (`POST /sync/paste`, `POST /sync/icon/push/{source}`):
/// requires target header, encryption channel policy, paired peer, and `allow_receive`.
pub(crate) struct AuthorizedReceive(pub String);

impl<S: PairedRoutingState> FromRequestParts<Arc<S>> for AuthorizedReceive {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<S>,
    ) -> Result<Self, Self::Rejection> {
        authorize_paired_channel(
            parts,
            state,
            TargetHeaderMode::Required,
            PeerPermission::AllowReceive,
        )
        .await
        .map(Self)
    }
}

/// Authorized paired push-session request (`POST /sync/file/push`,
/// `POST /sync/paste/push/complete`): requires target header, encryption channel policy, and
/// paired peer without re-checking `allow_receive` mid-session.
pub(crate) struct AuthorizedPushSession(pub String);

impl<S: PairedRoutingState> FromRequestParts<Arc<S>> for AuthorizedPushSession {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<S>,
    ) -> Result<Self, Self::Rejection> {
        authorize_paired_channel(
            parts,
            state,
            TargetHeaderMode::Required,
            PeerPermission::PairedOnly,
        )
        .await
        .map(Self)
    }
}
