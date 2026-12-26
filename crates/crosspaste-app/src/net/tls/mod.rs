//! Protocol v4 TLS 1.3 / mTLS server and client configuration, connection context, and transport
//! authorization middleware.

pub mod client_config;
pub mod context;
pub mod server_config;
pub mod verifier;

#[cfg(test)]
mod bootstrap_pairing_tests;
#[cfg(test)]
mod client_tests;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use crosspaste_core::dto::pull::{FILE_PULL_PATH, ICON_PULL_PREFIX};
use crosspaste_core::dto::push::{
    FILE_PUSH_PATH, ICON_PUSH_PREFIX, PUSH_COMPLETE_PATH, PUSH_PREPARE_PATH,
};
use crosspaste_core::dto::tls::{TLS_BOOTSTRAP_CHALLENGE_PATH, TLS_BOOTSTRAP_CONFIRM_PATH};
use crosspaste_core::exception::StandardErrorCode;

use crate::net::paste_client::HEADER_APP_INSTANCE_ID;
use crate::net::response::{fail_response, fail_response_with};
use crate::net::sync_api::{ENDPOINT_PROOF_PREFIX, MAX_TRANSPORT_VERSION};
use crate::secure::SecureStore;

pub use client_config::{
    PinnedSpkiServerVerifier, RecordingSpkiServerVerifier, build_pinned_client_config,
    build_unpinned_client_config, tls_server_name,
};
pub use context::{AuthenticatedPeer, TransportContext};
pub use server_config::build_server_config;

/// Classification of LAN sync routes for transport security enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RoutePolicy {
    /// Discovery and pre-pairing routes: allowed over plaintext and anonymous/self-signed TLS.
    PublicDualStack,
    /// TLS certificate bootstrap routes: TLS only (`426 Upgrade Required` on plaintext).
    TlsBootstrapOnly,
    /// Legacy unauthenticated GET exit/remove notices: no-op for non-ratcheted plaintext peers
    /// only; rejected over TLS and for ratcheted peers.
    LegacyUnauthenticatedNotice,
    /// Paired control-plane, data-plane, and WebSocket routes: require mTLS peer binding over
    /// TLS and enforce the anti-downgrade ratchet (`min_transport_version >= 4` -> `426`) over
    /// plaintext.
    ProtectedPaired,
}

/// Exact paths classified as [`RoutePolicy::ProtectedPaired`]. Exposed to security policy tests
/// so every protected route is verified exhaustively.
pub(crate) const PROTECTED_PAIRED_EXACT_PATHS: &[&str] = &[
    "/sync/heartbeat",
    "/sync/heartbeat/syncInfo",
    "/sync/control/challenge",
    "/sync/control/notifyExit",
    "/sync/control/notifyRemove",
    PUSH_PREPARE_PATH,
    FILE_PUSH_PATH,
    PUSH_COMPLETE_PATH,
    "/pull/paste",
    "/pull/pasteBatch",
    "/pull/pasteBatchById",
    FILE_PULL_PATH,
    "/ws/sync",
];

/// Path prefixes classified as [`RoutePolicy::ProtectedPaired`].
pub(crate) const PROTECTED_PAIRED_PREFIXES: &[&str] =
    &[ENDPOINT_PROOF_PREFIX, ICON_PUSH_PREFIX, ICON_PULL_PREFIX];

pub(crate) fn classify_route(path: &str) -> RoutePolicy {
    match path {
        "/sync/telnet"
        | "/sync/syncInfo"
        | "/sync/showPairingCode"
        | "/sync/trust"
        | "/sync/pairing/v3/intent"
        | "/sync/pairing/v3/qr/intent"
        | "/sync/pairing/v3/proof"
        | "/sync/pairing/v3/commit"
        | "/sync/pairing/v3/cancel" => RoutePolicy::PublicDualStack,
        TLS_BOOTSTRAP_CHALLENGE_PATH | TLS_BOOTSTRAP_CONFIRM_PATH => RoutePolicy::TlsBootstrapOnly,
        "/sync/notifyExit" | "/sync/notifyRemove" => RoutePolicy::LegacyUnauthenticatedNotice,
        _ if PROTECTED_PAIRED_EXACT_PATHS.contains(&path)
            || PROTECTED_PAIRED_PREFIXES
                .iter()
                .any(|prefix| path.starts_with(prefix)) =>
        {
            RoutePolicy::ProtectedPaired
        }
        // Fail closed for any unrecognized route added in the future unless explicitly classified
        // as public.
        _ => RoutePolicy::ProtectedPaired,
    }
}

/// Extracts the peer `appInstanceId` claimed by the request (query parameter for `/ws/sync`,
/// `appInstanceId` header for HTTP routes). Rejects conflicting duplicate parameters/headers or
/// non-UTF-8 header values to prevent parameter-smuggling mismatches with downstream extractors.
fn claimed_app_instance_id(request: &Request) -> Result<Option<String>, ()> {
    if request.uri().path() == "/ws/sync" {
        let mut claimed: Option<String> = None;
        if let Some(query) = request.uri().query() {
            for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                if key == "appInstanceId" {
                    if value.is_empty() || claimed.is_some() {
                        return Err(());
                    }
                    claimed = Some(value.into_owned());
                }
            }
        }
        return Ok(claimed);
    }
    let mut claimed: Option<String> = None;
    for raw in request.headers().get_all(HEADER_APP_INSTANCE_ID) {
        let value = raw.to_str().map_err(|_| ())?;
        if value.is_empty() {
            return Err(());
        }
        if let Some(existing) = &claimed {
            if existing != value {
                return Err(());
            }
        } else {
            claimed = Some(value.to_owned());
        }
    }
    Ok(claimed)
}

fn upgrade_required_response() -> Response {
    let mut response = fail_response_with(
        StatusCode::UPGRADE_REQUIRED,
        StandardErrorCode::UNTRUSTED_IDENTITY,
        "TLS transport required",
    );
    response
        .headers_mut()
        .insert(header::UPGRADE, HeaderValue::from_static("TLS/1.3"));
    response
}

fn untrusted_tls_response() -> Response {
    fail_response_with(
        StatusCode::UNAUTHORIZED,
        StandardErrorCode::UNTRUSTED_IDENTITY,
        StandardErrorCode::UNTRUSTED_IDENTITY.name(),
    )
}

fn bootstrap_required_response() -> Response {
    fail_response_with(
        StatusCode::PRECONDITION_REQUIRED,
        StandardErrorCode::TLS_BOOTSTRAP_REQUIRED,
        StandardErrorCode::TLS_BOOTSTRAP_REQUIRED.name(),
    )
}

/// Enforces Protocol v4 transport security policies across all LAN sync routes:
/// - Plaintext requests from peers ratcheted to `min_transport_version >= 4` receive `426 Upgrade Required`.
/// - TLS requests on paired routes require a pinned client certificate whose bound `appInstanceId`
///   matches the request's claimed `appInstanceId` (preventing cross-peer impersonation).
/// - TLS requests carrying an unpinned client certificate for an existing non-ratcheted paired peer
///   receive `TLS_BOOTSTRAP_REQUIRED` (`428`) so the peer can bootstrap without discarding its keys.
pub async fn transport_policy_middleware(
    State(secure_store): State<Arc<SecureStore>>,
    request: Request,
    next: Next,
) -> Response {
    let policy = classify_route(request.uri().path());
    let transport = request
        .extensions()
        .get::<TransportContext>()
        .cloned()
        .unwrap_or(TransportContext::Plaintext);

    match policy {
        RoutePolicy::PublicDualStack => next.run(request).await,
        RoutePolicy::TlsBootstrapOnly => {
            if transport.is_tls() {
                next.run(request).await
            } else {
                upgrade_required_response()
            }
        }
        RoutePolicy::LegacyUnauthenticatedNotice => match transport {
            TransportContext::Tls { .. } => fail_response(StandardErrorCode::NOT_FOUND_API),
            TransportContext::Plaintext => {
                let claimed_id = match claimed_app_instance_id(&request) {
                    Ok(id) => id,
                    Err(()) => return fail_response(StandardErrorCode::INVALID_PARAMETER),
                };
                if let Some(claimed_id) = claimed_id {
                    match secure_store.peer_min_transport_version(&claimed_id) {
                        Ok(min_version) if min_version >= MAX_TRANSPORT_VERSION => {
                            tracing::warn!(
                                peer = %claimed_id,
                                min_version,
                                path = %request.uri().path(),
                                "Rejected plaintext legacy notice from ratcheted peer"
                            );
                            return upgrade_required_response();
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::error!(
                                peer = %claimed_id,
                                "Failed to check transport ratchet: {e}"
                            );
                            return fail_response(StandardErrorCode::UNKNOWN_ERROR);
                        }
                    }
                }
                next.run(request).await
            }
        },
        RoutePolicy::ProtectedPaired => match transport {
            TransportContext::Plaintext => {
                let claimed_id = match claimed_app_instance_id(&request) {
                    Ok(id) => id,
                    Err(()) => return fail_response(StandardErrorCode::INVALID_PARAMETER),
                };
                if let Some(claimed_id) = claimed_id {
                    match secure_store.peer_min_transport_version(&claimed_id) {
                        Ok(min_version) if min_version >= MAX_TRANSPORT_VERSION => {
                            tracing::warn!(
                                peer = %claimed_id,
                                min_version,
                                path = %request.uri().path(),
                                "Rejected plaintext request from TLS-ratcheted peer"
                            );
                            return upgrade_required_response();
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::error!(
                                peer = %claimed_id,
                                "Failed to check transport ratchet: {e}"
                            );
                            return fail_response(StandardErrorCode::UNKNOWN_ERROR);
                        }
                    }
                }
                next.run(request).await
            }
            TransportContext::Tls {
                peer_spki_sha256,
                authenticated_peer,
            } => {
                let claimed_id = match claimed_app_instance_id(&request) {
                    Ok(id) => id,
                    Err(()) => return fail_response(StandardErrorCode::INVALID_PARAMETER),
                };
                if let Some(peer_id) = authenticated_peer {
                    if claimed_id.as_deref() != Some(peer_id.as_str()) {
                        tracing::warn!(
                            authenticated_peer = %peer_id,
                            claimed_peer = ?claimed_id,
                            path = %request.uri().path(),
                            "Rejected mTLS request with mismatched appInstanceId"
                        );
                        return fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
                    }
                    return next.run(request).await;
                }

                // Unauthenticated TLS connection on a paired route: distinguish an existing v3
                // paired peer awaiting bootstrap from an untrusted/impersonating client.
                if peer_spki_sha256.is_some()
                    && let Some(ref peer_id) = claimed_id
                {
                    let has_legacy_key = match secure_store.exist_crypt_public_key(peer_id) {
                        Ok(exists) => exists,
                        Err(e) => {
                            tracing::error!(
                                peer = %peer_id,
                                "Failed to check paired key during TLS auth: {e}"
                            );
                            return fail_response(StandardErrorCode::UNKNOWN_ERROR);
                        }
                    };
                    if has_legacy_key {
                        match secure_store.peer_min_transport_version(peer_id) {
                            Ok(min_version) if min_version < MAX_TRANSPORT_VERSION => {
                                tracing::info!(
                                    peer = %peer_id,
                                    path = %request.uri().path(),
                                    "Paired v3 peer connected over TLS before bootstrap; signaling TLS_BOOTSTRAP_REQUIRED"
                                );
                                return bootstrap_required_response();
                            }
                            Ok(_) => {
                                // Peer is already pinned to a different certificate at v4+.
                                tracing::warn!(
                                    peer = %peer_id,
                                    path = %request.uri().path(),
                                    "Rejected unpinned TLS certificate for already-ratcheted peer"
                                );
                                return untrusted_tls_response();
                            }
                            Err(e) => {
                                tracing::error!(
                                    peer = %peer_id,
                                    "Failed to check peer transport version: {e}"
                                );
                                return fail_response(StandardErrorCode::UNKNOWN_ERROR);
                            }
                        }
                    }
                }

                tracing::warn!(
                    claimed_peer = ?claimed_id,
                    has_client_cert = peer_spki_sha256.is_some(),
                    path = %request.uri().path(),
                    "Rejected unauthenticated TLS request on protected route"
                );
                untrusted_tls_response()
            }
        },
    }
}
