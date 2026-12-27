//! Shared channel-authorization extractors for paired LAN sync routes.
//!
//! Enforces target identity, `enableEncryptSync` transport confidentiality (reusing
//! `AuthorizedPull` semantics: mTLS authenticated as `caller`, or `secure: 1` on legacy v3
//! plaintext transport), and paired peer / direction permissions consistently across pull, paste,
//! and push endpoints.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{FromRequestParts, Request};
use axum::http::HeaderValue;
use axum::http::request::Parts;
use axum::response::Response;
use crosspaste_core::exception::StandardErrorCode;
use futures_util::StreamExt;

use crate::net::paste_client::{HEADER_SECURE, HEADER_TARGET_APP_INSTANCE_ID};
use crate::net::plugin::encrypted_http_body::request_ciphertext_limit;
use crate::net::response::{AppInstanceId, fail_response};
use crate::net::tls::TransportContext;
use crate::sync::sync_manager::SyncManager;

/// Maximum time spent draining a rejected unencrypted body from an already-authorized peer/session
/// before returning `400 DECRYPT_FAIL` so HTTP/1.1 does not trigger TCP RST mid-upload.
const REJECTED_BODY_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// State interface shared by paired route groups (`PullRouting`, `PasteRouting`).
pub(crate) trait PairedRoutingState: Send + Sync {
    fn app_instance_id(&self) -> &str;
    fn require_encrypt_sync(&self) -> bool;
    fn sync_manager(&self) -> &SyncManager;

    fn is_paired(&self, peer: &str) -> Result<bool, crosspaste_storage::Error> {
        self.sync_manager().is_paired(peer)
    }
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
}

/// Drains a rejected plaintext request body in O(1) memory (bounded by the route's ciphertext
/// limit and [`REJECTED_BODY_DRAIN_TIMEOUT`]) before returning `400 DECRYPT_FAIL`. This prevents
/// HTTP/1.1 from closing a socket with unread bytes in the kernel receive buffer (which emits TCP
/// RST and can hide `DECRYPT_FAIL` from large-body clients retrying under `#5355`).
pub(crate) async fn drain_rejected_body(body: Body, path: &str) {
    let max_bytes = request_ciphertext_limit(path).max(0) as u64;
    let mut stream = body.into_data_stream();
    let mut drained: u64 = 0;
    let _ = tokio::time::timeout(REJECTED_BODY_DRAIN_TIMEOUT, async {
        while let Some(frame) = stream.next().await {
            let Ok(frame) = frame else {
                break;
            };
            drained = drained.saturating_add(frame.len() as u64);
            if drained > max_bytes {
                break;
            }
        }
    })
    .await;
}

/// Pre-parsed channel authorization context for body-bearing paired POST routes (`POST /sync/paste`,
/// `POST /sync/file/push`, `POST /sync/icon/push/{source}`).
///
/// Guarantees by construction that the caller has a matching `targetAppInstanceId`, a live
/// `SyncHandler`, AND real pairing credentials (mTLS authenticated as `peer`, or a persisted ECDH
/// crypt public key in `SecureStore`). Lets routes drain a rejected unencrypted body *only* after
/// confirming the caller is an authorized paired peer/session while still rejecting
/// unauthenticated, unverified, or invalid-session requests with zero body reads.
pub(crate) struct PairedChannelContext {
    pub peer: String,
    pub encrypt_satisfied: bool,
    pub allow_receive: bool,
}

impl<S: PairedRoutingState> FromRequestParts<Arc<S>> for PairedChannelContext {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<S>,
    ) -> Result<Self, Self::Rejection> {
        let AppInstanceId(peer) = AppInstanceId::from_request_parts(parts, state).await?;
        let target_ok = parts
            .headers
            .get(HEADER_TARGET_APP_INSTANCE_ID)
            .and_then(|value| value.to_str().ok())
            == Some(state.app_instance_id());
        if !target_ok {
            return Err(fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID));
        }
        let Some(handler) = state.sync_manager().get_sync_handler(&peer) else {
            return Err(fail_response(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID));
        };
        if !has_pairing_credential(parts, state.as_ref(), &peer)? {
            tracing::warn!(
                caller = %peer,
                path = %parts.uri.path(),
                "Rejected paired sync request from unverified/unpaired peer without pairing credentials"
            );
            return Err(fail_response(StandardErrorCode::DECRYPT_FAIL));
        }
        let encrypt_satisfied =
            is_encrypt_sync_satisfied(parts, &peer, state.require_encrypt_sync());
        let allow_receive = handler.current_sync_runtime_info().allow_receive;
        Ok(Self {
            peer,
            encrypt_satisfied,
            allow_receive,
        })
    }
}

/// Enforces `enableEncryptSync` + `allow_receive` for body-bearing receive routes
/// (`POST /sync/paste`, `POST /sync/icon/push/{source}`), draining the body in O(1) memory before
/// replying `DECRYPT_FAIL` only when the caller is a paired peer permitted to send.
pub(crate) async fn enforce_receive_channel(
    ctx: PairedChannelContext,
    request: Request,
) -> Result<(String, Request), Response> {
    if !ctx.encrypt_satisfied {
        let path = request.uri().path().to_owned();
        tracing::warn!(
            caller = %ctx.peer,
            %path,
            "Rejected unencrypted paired sync request while enableEncryptSync is enabled"
        );
        if ctx.allow_receive {
            drain_rejected_body(request.into_body(), &path).await;
        }
        return Err(fail_response(StandardErrorCode::DECRYPT_FAIL));
    }
    if !ctx.allow_receive {
        return Err(fail_response(
            StandardErrorCode::SYNC_NOT_ALLOW_RECEIVE_BY_USER,
        ));
    }
    Ok((ctx.peer, request))
}

fn is_authenticated_tls(parts: &Parts, caller: &str) -> bool {
    parts
        .extensions
        .get::<TransportContext>()
        .is_some_and(|ctx| ctx.authenticated_peer() == Some(caller))
}

/// Verifies that `caller` holds real pairing credentials — either authenticated over mTLS via a
/// pinned peer certificate or carrying a persisted ECDH crypt public key in `SecureStore`.
///
/// A nearby or manually-added device already has a `SyncRuntimeInfo` row and `SyncHandler` in
/// `UNVERIFIED` state before pairing finishes (and a peer whose keys were revoked returns to
/// `UNVERIFIED` while retaining its handler), so checking `SyncHandler` alone does not prove
/// pairing.
fn has_pairing_credential<S: PairedRoutingState>(
    parts: &Parts,
    state: &S,
    caller: &str,
) -> Result<bool, Response> {
    if is_authenticated_tls(parts, caller) {
        return Ok(true);
    }
    state.is_paired(caller).map_err(|error| {
        tracing::error!(
            caller,
            path = %parts.uri.path(),
            %error,
            "Failed to verify peer pairing credentials"
        );
        fail_response(StandardErrorCode::UNKNOWN_ERROR)
    })
}

/// Returns whether a paired request satisfies the local `enableEncryptSync` policy:
/// either encryption is disabled, the request arrived over mTLS authenticated for `caller`,
/// or (on non-TLS legacy v3 transport only) it carries `secure: 1` for application-layer
/// encryption. Unauthenticated TLS can never satisfy encryption via a spoofed `secure: 1` header.
pub(crate) fn is_encrypt_sync_satisfied(
    parts: &Parts,
    caller: &str,
    require_encrypt_sync: bool,
) -> bool {
    if !require_encrypt_sync {
        return true;
    }
    if let Some(transport) = parts.extensions.get::<TransportContext>()
        && transport.is_tls()
    {
        return transport.authenticated_peer() == Some(caller);
    }
    parts.headers.get(HEADER_SECURE).map(HeaderValue::as_bytes) == Some(b"1")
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
    let Some(handler) = state.sync_manager().get_sync_handler(&caller) else {
        return Err(fail_response(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID));
    };
    if !has_pairing_credential(parts, state.as_ref(), &caller)? {
        tracing::warn!(
            caller,
            path = %parts.uri.path(),
            "Rejected paired sync request from unverified/unpaired peer without pairing credentials"
        );
        return Err(fail_response(StandardErrorCode::DECRYPT_FAIL));
    }
    if !is_encrypt_sync_satisfied(parts, &caller, state.require_encrypt_sync()) {
        tracing::warn!(
            caller,
            path = %parts.uri.path(),
            "Rejected unencrypted paired sync request while enableEncryptSync is enabled"
        );
        return Err(fail_response(StandardErrorCode::DECRYPT_FAIL));
    }
    match permission {
        PeerPermission::PairedOnly => {}
        PeerPermission::AllowSend => {
            if !handler.current_sync_runtime_info().allow_send {
                return Err(fail_response(
                    StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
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

/// Authorized paired push-session request (`POST /sync/paste/push/complete`): requires target
/// header, encryption channel policy, and paired peer without re-checking `allow_receive`
/// mid-session.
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

#[cfg(test)]
mod tests {
    use axum::http::Request;

    use super::*;

    #[test]
    fn encrypt_sync_policy_rejects_spoofed_secure_header_on_unauthenticated_tls() {
        let mut plain_no_hdr = Request::get("/pull/paste").body(()).unwrap().into_parts().0;
        plain_no_hdr.extensions.insert(TransportContext::Plaintext);
        assert!(is_encrypt_sync_satisfied(&plain_no_hdr, "peer-a", false));
        assert!(!is_encrypt_sync_satisfied(&plain_no_hdr, "peer-a", true));

        let mut plain_secure = Request::get("/pull/paste")
            .header(HEADER_SECURE, "1")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        plain_secure.extensions.insert(TransportContext::Plaintext);
        assert!(is_encrypt_sync_satisfied(&plain_secure, "peer-a", true));

        let mut plain_secure_zero = Request::get("/pull/paste")
            .header(HEADER_SECURE, "0")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        plain_secure_zero
            .extensions
            .insert(TransportContext::Plaintext);
        assert!(!is_encrypt_sync_satisfied(
            &plain_secure_zero,
            "peer-a",
            true
        ));

        let mut auth_tls = Request::get("/pull/paste").body(()).unwrap().into_parts().0;
        auth_tls.extensions.insert(TransportContext::Tls {
            peer_spki_sha256: Some([0x11; 32]),
            authenticated_peer: Some("peer-a".into()),
        });
        assert!(is_encrypt_sync_satisfied(&auth_tls, "peer-a", true));
        assert!(!is_encrypt_sync_satisfied(&auth_tls, "peer-b", true));

        // Defense-in-depth: an unauthenticated TLS connection (or TLS authenticated for a
        // different peer) must NEVER satisfy enableEncryptSync via a spoofed `secure: 1` header.
        let mut unauth_tls_spoofed = Request::get("/pull/paste")
            .header(HEADER_SECURE, "1")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        unauth_tls_spoofed.extensions.insert(TransportContext::Tls {
            peer_spki_sha256: None,
            authenticated_peer: None,
        });
        assert!(!is_encrypt_sync_satisfied(
            &unauth_tls_spoofed,
            "peer-a",
            true
        ));

        let mut wrong_peer_tls_spoofed = Request::get("/pull/paste")
            .header(HEADER_SECURE, "1")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        wrong_peer_tls_spoofed
            .extensions
            .insert(TransportContext::Tls {
                peer_spki_sha256: Some([0x22; 32]),
                authenticated_peer: Some("peer-b".into()),
            });
        assert!(!is_encrypt_sync_satisfied(
            &wrong_peer_tls_spoofed,
            "peer-a",
            true
        ));
    }
}
