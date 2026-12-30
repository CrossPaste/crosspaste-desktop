//! Sans-I/O connection, handshake, Protocol v4 TLS bootstrap, and WebSocket upgrade state machine
//! for [`super::SyncResolver`].
//!
//! Pure synchronous decision functions and state trackers with no async runtime, HTTP/WS I/O,
//! storage, or wall-clock dependencies.

use std::collections::HashMap;
use std::net::SocketAddr;

use crosspaste_core::exception::StandardErrorCode;
use crosspaste_storage::sync::sync_state;

use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};

/// Pure decision for resolving a client-only browser extension peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ExtensionResolveDecision {
    pub(super) target_state: i32,
    pub(super) close_ws: bool,
    pub(super) update_version_equal: bool,
    pub(super) persist_state: bool,
}

/// First dispatch step in `SyncResolver::resolve` based on stored state and host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResolveEntryAction {
    DiscoverAndConnect,
    AuthenticateCurrentHost,
    ResolveUnverified,
    VerifyConnection,
    KeepState(i32),
}

/// Pure decision after probing candidate hosts during `discover_and_connect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiscoverOutcome {
    Unreachable { persist_disconnected: bool },
    Incompatible { log_change: bool },
    ProceedToAuthenticate,
}

/// Pure decision after running a heartbeat during `authenticate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AuthenticateDecision {
    MarkConnectedAndUpgradeWs,
    RevokeKeyAndToUnverified,
    MarkIncompatible,
    MarkDisconnected,
}

/// Pure decision after probing a host during `to_unverified`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToUnverifiedDecision {
    Unverified,
    Incompatible,
    Disconnected { identity_mismatch: bool },
}

/// Pure decision after probing an `UNVERIFIED` host during `resolve_unverified`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResolveUnverifiedDecision {
    KeepUnverified { relation: VersionRelation },
    MarkIncompatible { relation: VersionRelation },
    MarkDisconnected { identity_mismatch: bool },
}

/// Pure decision when `verify_connection` observes an active WebSocket session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConnectedWsVerifyAction {
    CloseWsAndFallbackToHttp,
    CloseRatchetedPlaintextWs { can_upgrade_http_host: bool },
    TryV4BootstrapThenUpgradeWs,
    FlushPendingAdvertise,
    StayConnected,
}

/// Pure decision after running an HTTP heartbeat during `verify_connection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VerifyHeartbeatDecision {
    KeepConnectedAndUpgradeWs,
    RevokeKeyAndToUnverified,
    MarkIncompatible,
    SwitchViaDiscovery,
}

/// Pure classification of one `heartbeat_with_details` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HeartbeatOutcome {
    Response {
        version_relation: VersionRelation,
        remote_ip: Option<String>,
        v4_capable: bool,
        state: i32,
    },
    MissingVersionRelation,
    KeyMismatch,
    Disconnected,
}

/// Pure decision for `attempt_websocket_upgrade`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WsUpgradeDecision {
    AlreadyConnectedCancelFallback,
    ConnectImmediately,
    IgnoreSelf,
    ScheduleReverseFallback,
}

/// Pure decision for handling an incoming `SyncEvent::MarkExit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MarkExitDecision {
    IgnoreStale,
    Proceed { record_exited_session: Option<u64> },
}

/// Decides state transition and cleanup for a client-only extension peer.
pub(super) fn decide_extension_resolve(
    ws_connected: bool,
    has_crypt_key: bool,
    current_state: i32,
) -> ExtensionResolveDecision {
    let (target_state, close_ws, update_version_equal) = if ws_connected && has_crypt_key {
        (sync_state::CONNECTED, false, true)
    } else {
        (sync_state::DISCONNECTED, ws_connected, false)
    };
    ExtensionResolveDecision {
        target_state,
        close_ws,
        update_version_equal,
        persist_state: target_state != current_state,
    }
}

/// Selects the initial resolution path from the peer's persisted state.
pub(super) fn decide_resolve_entry(
    connect_state: i32,
    has_connect_host: bool,
) -> ResolveEntryAction {
    match connect_state {
        sync_state::DISCONNECTED | sync_state::INCOMPATIBLE => {
            ResolveEntryAction::DiscoverAndConnect
        }
        sync_state::CONNECTING | sync_state::UNMATCHED => {
            if has_connect_host {
                ResolveEntryAction::AuthenticateCurrentHost
            } else {
                ResolveEntryAction::DiscoverAndConnect
            }
        }
        sync_state::UNVERIFIED => ResolveEntryAction::ResolveUnverified,
        sync_state::CONNECTED => ResolveEntryAction::VerifyConnection,
        state => ResolveEntryAction::KeepState(state),
    }
}

/// Fast pre-check before inspecting WebSocket/key state for reverse-channel fallback.
pub(super) fn should_check_inbound_ws_reverse_channel(
    resolved_state: i32,
    initial_state: i32,
) -> bool {
    resolved_state == sync_state::DISCONNECTED && initial_state != sync_state::CONNECTED
}

/// Whether an outbound-unreachable peer should instead be marked `CONNECTED` over a live
/// authenticated inbound WebSocket reverse channel.
pub(super) fn should_use_inbound_ws_reverse_channel(
    resolved_state: i32,
    initial_state: i32,
    is_exited_ws: bool,
    has_crypt_key: bool,
    ws_session_alive: bool,
) -> bool {
    should_check_inbound_ws_reverse_channel(resolved_state, initial_state)
        && !is_exited_ws
        && has_crypt_key
        && ws_session_alive
}

/// Decides the next step after candidate host discovery completes.
pub(super) fn decide_discover_outcome(
    version_relation: Option<VersionRelation>,
    current_state: i32,
) -> DiscoverOutcome {
    match version_relation {
        None => DiscoverOutcome::Unreachable {
            persist_disconnected: current_state != sync_state::DISCONNECTED,
        },
        Some(rel) if rel != VersionRelation::EqualTo => DiscoverOutcome::Incompatible {
            log_change: current_state != sync_state::INCOMPATIBLE,
        },
        Some(_) => DiscoverOutcome::ProceedToAuthenticate,
    }
}

/// Decides the state transition following `authenticate`'s heartbeat.
pub(super) fn decide_authenticate_outcome(heartbeat_state: i32) -> AuthenticateDecision {
    match heartbeat_state {
        sync_state::CONNECTED => AuthenticateDecision::MarkConnectedAndUpgradeWs,
        sync_state::UNMATCHED => AuthenticateDecision::RevokeKeyAndToUnverified,
        sync_state::INCOMPATIBLE => AuthenticateDecision::MarkIncompatible,
        _ => AuthenticateDecision::MarkDisconnected,
    }
}

/// Decides the state transition following `to_unverified`'s telnet probe.
pub(super) fn decide_to_unverified_outcome(
    version_relation: Option<VersionRelation>,
    identity_accepted: bool,
) -> ToUnverifiedDecision {
    match version_relation {
        Some(_) if !identity_accepted => ToUnverifiedDecision::Disconnected {
            identity_mismatch: true,
        },
        Some(VersionRelation::EqualTo) => ToUnverifiedDecision::Unverified,
        Some(_) => ToUnverifiedDecision::Incompatible,
        None => ToUnverifiedDecision::Disconnected {
            identity_mismatch: false,
        },
    }
}

/// Decides the state transition following `resolve_unverified`'s telnet probe.
pub(super) fn decide_resolve_unverified_outcome(
    version_relation: Option<VersionRelation>,
    identity_accepted: bool,
) -> ResolveUnverifiedDecision {
    match version_relation {
        Some(_) if !identity_accepted => ResolveUnverifiedDecision::MarkDisconnected {
            identity_mismatch: true,
        },
        Some(relation) if relation == VersionRelation::EqualTo => {
            ResolveUnverifiedDecision::KeepUnverified { relation }
        }
        Some(relation) => ResolveUnverifiedDecision::MarkIncompatible { relation },
        None => ResolveUnverifiedDecision::MarkDisconnected {
            identity_mismatch: false,
        },
    }
}

/// Decides how `verify_connection` handles a peer that currently has an open WebSocket session.
pub(super) fn decide_connected_ws_verify(
    has_crypt_key: bool,
    ws_is_tls: Option<bool>,
    peer_min_transport_version: Option<i32>,
    needs_v4_bootstrap: bool,
    has_http_host: bool,
    has_non_self_http_host: bool,
    pending_heartbeat_advertise: bool,
) -> ConnectedWsVerifyAction {
    if !has_crypt_key {
        return ConnectedWsVerifyAction::CloseWsAndFallbackToHttp;
    }
    if ws_is_tls == Some(false) {
        let already_ratcheted =
            peer_min_transport_version.is_some_and(|v| v >= MAX_TRANSPORT_VERSION);
        if already_ratcheted {
            return ConnectedWsVerifyAction::CloseRatchetedPlaintextWs {
                can_upgrade_http_host: has_non_self_http_host,
            };
        }
        if needs_v4_bootstrap && has_non_self_http_host {
            return ConnectedWsVerifyAction::TryV4BootstrapThenUpgradeWs;
        }
    }
    if pending_heartbeat_advertise && has_http_host {
        return ConnectedWsVerifyAction::FlushPendingAdvertise;
    }
    ConnectedWsVerifyAction::StayConnected
}

/// Decides the state transition following `verify_connection`'s HTTP heartbeat.
pub(super) fn decide_verify_heartbeat_outcome(heartbeat_state: i32) -> VerifyHeartbeatDecision {
    match heartbeat_state {
        sync_state::CONNECTED => VerifyHeartbeatDecision::KeepConnectedAndUpgradeWs,
        sync_state::UNMATCHED => VerifyHeartbeatDecision::RevokeKeyAndToUnverified,
        sync_state::INCOMPATIBLE => VerifyHeartbeatDecision::MarkIncompatible,
        _ => VerifyHeartbeatDecision::SwitchViaDiscovery,
    }
}

/// Whether a heartbeat returning `state` should enter/continue the short post-pairing commit grace
/// retry loop.
pub(super) fn should_retry_post_pairing_heartbeat(state: i32, within_commit_grace: bool) -> bool {
    matches!(state, sync_state::UNMATCHED | sync_state::DISCONNECTED) && within_commit_grace
}

/// Defers key deletion by mapping `UNMATCHED` to `DISCONNECTED` while an unconfirmed Pairing v3
/// commit receipt is still retryable.
pub(super) fn apply_unconfirmed_commit_protection(state: i32, has_unconfirmed_commit: bool) -> i32 {
    if state == sync_state::UNMATCHED && has_unconfirmed_commit {
        sync_state::DISCONNECTED
    } else {
        state
    }
}

/// Whether an already-paired peer needs a proactive Protocol v4 2-Step TLS bootstrap.
pub(super) fn needs_v4_bootstrap(
    is_peer_v4_capable: bool,
    peer_min_transport_version: Option<i32>,
    has_crypt_key: bool,
) -> bool {
    is_peer_v4_capable
        && peer_min_transport_version.is_some_and(|v| v < MAX_TRANSPORT_VERSION)
        && has_crypt_key
}

/// Whether a failed heartbeat response demands an immediate reactive 2-Step TLS bootstrap.
pub(super) fn should_trigger_reactive_v4_bootstrap(
    result: &ClientApiResult<(Option<VersionRelation>, Option<SocketAddr>, Option<i32>)>,
    peer_min_transport_version: Option<i32>,
) -> bool {
    match result {
        Err(ClientApiError::Failure(fail))
            if fail.error_code == StandardErrorCode::TLS_BOOTSTRAP_REQUIRED.code() =>
        {
            true
        }
        Err(ClientApiError::Failure(fail))
            if fail.error_code == StandardErrorCode::UNTRUSTED_IDENTITY.code()
                && peer_min_transport_version.is_some_and(|v| v < MAX_TRANSPORT_VERSION) =>
        {
            true
        }
        _ => false,
    }
}

/// Pure classification of an anonymous unpinned TLS 1.3 `/sync/telnet` probe during SPKI pin
/// mismatch recovery (rejecting Ghost IP reuse, missing identities, and Protocol v4 downgrades).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PinMismatchIdentityVerdict {
    /// Identity matches expected peer, advertises Protocol v4, and protocol version is equal.
    EligibleV4Peer,
    /// Identity matches expected peer and advertises Protocol v4, but protocol version differs.
    IncompatibleV4Peer(VersionRelation),
    /// Different or missing `appInstanceId` (Ghost IP reuse).
    GhostIp,
    /// Advertised `maxTransportVersion` is missing or below Protocol v4 (downgrade attempt).
    DowngradeRefused,
}

/// Evaluates an anonymous unpinned TLS `/sync/telnet` probe against the expected ratcheted peer.
pub(super) fn classify_unpinned_v4_identity(
    expected_app_instance_id: &str,
    peer_app_instance_id: Option<&str>,
    max_transport_version: Option<i32>,
    version_relation: VersionRelation,
) -> PinMismatchIdentityVerdict {
    if peer_app_instance_id != Some(expected_app_instance_id) {
        return PinMismatchIdentityVerdict::GhostIp;
    }
    if max_transport_version.unwrap_or(0) < MAX_TRANSPORT_VERSION {
        return PinMismatchIdentityVerdict::DowngradeRefused;
    }
    if version_relation == VersionRelation::EqualTo {
        PinMismatchIdentityVerdict::EligibleV4Peer
    } else {
        PinMismatchIdentityVerdict::IncompatibleV4Peer(version_relation)
    }
}

/// Pure classification of a 2-Step TLS Bootstrap result executed against a candidate rotated SPKI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PinMismatchBootstrapOutcome {
    /// Peer proved possession of our shared ECDH keypair (`serverMac` verified): pin rotated.
    Rotated,
    /// Peer reported `DECRYPT_FAIL` (wiped/reinstalled): enter `UNVERIFIED` preserving local keys.
    PeerNotPaired,
    /// Any other failure (invalid MAC, SPKI conflict, network/TLS error): keep checking/disconnect.
    Failed,
}

/// Classifies the outcome of `bootstrap_tls_pin_with_override` during SPKI pin mismatch recovery.
pub(super) fn classify_pin_mismatch_bootstrap(
    result: &ClientApiResult<crosspaste_crypto::SpkiSha256>,
) -> PinMismatchBootstrapOutcome {
    match result {
        Ok(_) => PinMismatchBootstrapOutcome::Rotated,
        Err(ClientApiError::Failure(fail))
            if fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() =>
        {
            PinMismatchBootstrapOutcome::PeerNotPaired
        }
        Err(_) => PinMismatchBootstrapOutcome::Failed,
    }
}

/// Whether `resolve_unverified` Priority 3 should attempt ECDH-authenticated TLS certificate
/// rotation against `current_target` after confirming `EligibleV4Peer`.
///
/// Always retries on explicit `ForceResolve` (user Refresh) so a peer that restored its old
/// ECDH key without rotating its certificate again still self-heals; on periodic `Resolve` polls,
/// retries whenever `(current_endpoint, observed_spki)` differs from the last `PeerNotPaired`
/// observation (covering transient MITM departure, backup restoration with a new cert, or the
/// first poll after restart).
pub(super) fn should_retry_unverified_pin_rotation(
    force_resolve: bool,
    last_checked: Option<&(HostAndPort, crosspaste_crypto::SpkiSha256)>,
    current_endpoint: &HostAndPort,
    observed_spki: &crosspaste_crypto::SpkiSha256,
) -> bool {
    force_resolve
        || last_checked.is_none_or(|(last_endpoint, last_spki)| {
            last_endpoint != current_endpoint || last_spki != observed_spki
        })
}

/// Classifies a reactive TLS bootstrap failure into `UNMATCHED` (authenticated key mismatch) or
/// `DISCONNECTED` (transient / unpinned error preserving keys).
pub(super) fn classify_reactive_bootstrap_error(
    err: &ClientApiError,
    had_pinned_server_spki: bool,
) -> i32 {
    match err {
        ClientApiError::Failure(fail)
            if had_pinned_server_spki
                && fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() =>
        {
            sync_state::UNMATCHED
        }
        ClientApiError::EncryptFail => sync_state::UNMATCHED,
        _ => sync_state::DISCONNECTED,
    }
}

/// Classifies a completed `heartbeat_with_details` result into a connection state outcome.
pub(super) fn classify_heartbeat_result(
    result: &ClientApiResult<(Option<VersionRelation>, Option<SocketAddr>, Option<i32>)>,
) -> HeartbeatOutcome {
    match result {
        Ok((Some(version_relation), remote_addr, max_transport_version)) => {
            let v4_capable = max_transport_version.is_some_and(|v| v >= MAX_TRANSPORT_VERSION);
            let state = if *version_relation == VersionRelation::EqualTo {
                sync_state::CONNECTED
            } else {
                sync_state::INCOMPATIBLE
            };
            HeartbeatOutcome::Response {
                version_relation: *version_relation,
                remote_ip: remote_addr.map(|addr| addr.ip().to_string()),
                v4_capable,
                state,
            }
        }
        Ok((None, _, _)) => HeartbeatOutcome::MissingVersionRelation,
        Err(ClientApiError::Failure(fail))
            if fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() =>
        {
            HeartbeatOutcome::KeyMismatch
        }
        Err(ClientApiError::EncryptFail | ClientApiError::DecryptFail) => {
            HeartbeatOutcome::KeyMismatch
        }
        Err(_) => HeartbeatOutcome::Disconnected,
    }
}

/// Whether a peer whose heartbeat newly advertised Protocol v4 should immediately run a
/// post-heartbeat 2-Step TLS bootstrap.
pub(super) fn should_trigger_post_heartbeat_v4_bootstrap(
    proactive_bootstrap_tried: bool,
    v4_capable: bool,
    version_relation: VersionRelation,
    peer_min_transport_version: Option<i32>,
) -> bool {
    v4_capable
        && !proactive_bootstrap_tried
        && version_relation == VersionRelation::EqualTo
        && peer_min_transport_version.is_some_and(|v| v < MAX_TRANSPORT_VERSION)
}

/// Decides how to initiate or schedule a WebSocket upgrade after an authenticated HTTP heartbeat.
pub(super) fn decide_ws_upgrade(
    ws_connected: bool,
    should_initiate: bool,
    is_self: bool,
) -> WsUpgradeDecision {
    if ws_connected {
        WsUpgradeDecision::AlreadyConnectedCancelFallback
    } else if should_initiate {
        WsUpgradeDecision::ConnectImmediately
    } else if is_self {
        WsUpgradeDecision::IgnoreSelf
    } else {
        WsUpgradeDecision::ScheduleReverseFallback
    }
}

/// Evaluates whether a woken reverse-channel WebSocket fallback timer should still dial out.
pub(super) fn should_fire_ws_fallback(
    is_latest_token: bool,
    accepting_sessions: bool,
    ws_connected: bool,
    latest_connect_state: Option<i32>,
    latest_endpoint: Option<&HostAndPort>,
    scheduled_endpoint: &HostAndPort,
) -> bool {
    is_latest_token
        && accepting_sessions
        && !ws_connected
        && latest_connect_state == Some(sync_state::CONNECTED)
        && latest_endpoint == Some(scheduled_endpoint)
}

/// Decides whether a `MarkExit` event is stale (from a replaced WebSocket session) or active.
pub(super) fn decide_mark_exit(
    current_ws_session: Option<u64>,
    exited_ws_session: Option<u64>,
) -> MarkExitDecision {
    if let Some(exited_id) = exited_ws_session
        && current_ws_session.is_some_and(|current_id| current_id != exited_id)
    {
        return MarkExitDecision::IgnoreStale;
    }
    let record_exited_session = match (exited_ws_session, current_ws_session) {
        (Some(exited_id), Some(current_id)) if exited_id == current_id => Some(exited_id),
        _ => None,
    };
    MarkExitDecision::Proceed {
        record_exited_session,
    }
}

/// Pure tracker for WebSocket session IDs that already announced `NOTIFY_EXIT`, preventing an
/// immediate resolve from resurrecting a departing peer over its dying socket.
#[derive(Debug, Default)]
pub(super) struct ExitedWsSessionTracker {
    exited_sessions: HashMap<String, u64>,
}

impl ExitedWsSessionTracker {
    pub(super) fn record(&mut self, peer: String, session_id: u64) {
        self.exited_sessions.insert(peer, session_id);
    }

    pub(super) fn remove(&mut self, peer: &str) {
        self.exited_sessions.remove(peer);
    }

    /// Returns `true` if `current_session` is the exact session that already announced exit;
    /// prunes stale entries once the session changes or closes.
    pub(super) fn is_exited_and_prune(&mut self, peer: &str, current_session: Option<u64>) -> bool {
        match (current_session, self.exited_sessions.get(peer).copied()) {
            (Some(current_id), Some(exited_id)) if current_id == exited_id => true,
            (_, Some(_)) => {
                self.exited_sessions.remove(peer);
                false
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_entry_extension_and_reverse_channel_rules() {
        let ext_ok = decide_extension_resolve(true, true, sync_state::DISCONNECTED);
        assert_eq!(ext_ok.target_state, sync_state::CONNECTED);
        assert!(!ext_ok.close_ws);
        assert!(ext_ok.update_version_equal);
        assert!(ext_ok.persist_state);

        let ext_unpaired = decide_extension_resolve(true, false, sync_state::DISCONNECTED);
        assert_eq!(ext_unpaired.target_state, sync_state::DISCONNECTED);
        assert!(ext_unpaired.close_ws);
        assert!(!ext_unpaired.persist_state);

        assert_eq!(
            decide_resolve_entry(sync_state::CONNECTING, true),
            ResolveEntryAction::AuthenticateCurrentHost
        );
        assert_eq!(
            decide_resolve_entry(sync_state::CONNECTING, false),
            ResolveEntryAction::DiscoverAndConnect
        );
        assert_eq!(
            decide_resolve_entry(sync_state::UNVERIFIED, true),
            ResolveEntryAction::ResolveUnverified
        );
        assert_eq!(
            decide_resolve_entry(sync_state::CONNECTED, true),
            ResolveEntryAction::VerifyConnection
        );

        assert!(should_use_inbound_ws_reverse_channel(
            sync_state::DISCONNECTED,
            sync_state::DISCONNECTED,
            false,
            true,
            true,
        ));
        assert!(!should_use_inbound_ws_reverse_channel(
            sync_state::DISCONNECTED,
            sync_state::DISCONNECTED,
            true,
            true,
            true,
        ));
        assert!(!should_use_inbound_ws_reverse_channel(
            sync_state::DISCONNECTED,
            sync_state::CONNECTED,
            false,
            true,
            true,
        ));
    }

    #[test]
    fn connected_ws_verify_and_v4_bootstrap_decisions() {
        assert_eq!(
            decide_connected_ws_verify(false, Some(true), Some(4), false, true, true, false),
            ConnectedWsVerifyAction::CloseWsAndFallbackToHttp
        );
        assert_eq!(
            decide_connected_ws_verify(true, Some(false), Some(4), false, true, true, false),
            ConnectedWsVerifyAction::CloseRatchetedPlaintextWs {
                can_upgrade_http_host: true,
            }
        );
        assert_eq!(
            decide_connected_ws_verify(true, Some(false), Some(3), true, true, true, false),
            ConnectedWsVerifyAction::TryV4BootstrapThenUpgradeWs
        );
        assert_eq!(
            decide_connected_ws_verify(true, Some(true), Some(4), false, true, true, true),
            ConnectedWsVerifyAction::FlushPendingAdvertise
        );
        assert_eq!(
            decide_connected_ws_verify(true, Some(true), Some(4), false, true, true, false),
            ConnectedWsVerifyAction::StayConnected
        );

        // Reactive bootstrap triggers on TLS_BOOTSTRAP_REQUIRED always, and on UNTRUSTED_IDENTITY
        // only when peer has not yet ratcheted to v4.
        let req_err: ClientApiResult<(Option<VersionRelation>, Option<SocketAddr>, Option<i32>)> =
            Err(ClientApiError::with_code(
                StandardErrorCode::TLS_BOOTSTRAP_REQUIRED,
                "upgrade",
            ));
        assert!(should_trigger_reactive_v4_bootstrap(&req_err, Some(4)));

        let untrusted_err: ClientApiResult<(
            Option<VersionRelation>,
            Option<SocketAddr>,
            Option<i32>,
        )> = Err(ClientApiError::with_code(
            StandardErrorCode::UNTRUSTED_IDENTITY,
            "untrusted",
        ));
        assert!(should_trigger_reactive_v4_bootstrap(
            &untrusted_err,
            Some(3)
        ));
        assert!(!should_trigger_reactive_v4_bootstrap(
            &untrusted_err,
            Some(4)
        ));

        // Unpinned DECRYPT_FAIL during reactive bootstrap stays DISCONNECTED to preserve keys;
        // pinned DECRYPT_FAIL is authenticated -> UNMATCHED.
        let decrypt_err =
            ClientApiError::with_code(StandardErrorCode::DECRYPT_FAIL, "decrypt fail");
        assert_eq!(
            classify_reactive_bootstrap_error(&decrypt_err, false),
            sync_state::DISCONNECTED
        );
        assert_eq!(
            classify_reactive_bootstrap_error(&decrypt_err, true),
            sync_state::UNMATCHED
        );
        assert_eq!(
            classify_reactive_bootstrap_error(&ClientApiError::EncryptFail, false),
            sync_state::UNMATCHED
        );

        // Post-pairing commit grace protects UNMATCHED until receipt expires.
        assert!(should_retry_post_pairing_heartbeat(
            sync_state::UNMATCHED,
            true
        ));
        assert!(!should_retry_post_pairing_heartbeat(
            sync_state::CONNECTED,
            true
        ));
        assert_eq!(
            apply_unconfirmed_commit_protection(sync_state::UNMATCHED, true),
            sync_state::DISCONNECTED
        );
        assert_eq!(
            apply_unconfirmed_commit_protection(sync_state::UNMATCHED, false),
            sync_state::UNMATCHED
        );
    }

    #[test]
    fn ws_upgrade_fallback_and_exited_session_tracker() {
        assert_eq!(
            decide_ws_upgrade(true, false, false),
            WsUpgradeDecision::AlreadyConnectedCancelFallback
        );
        assert_eq!(
            decide_ws_upgrade(false, true, false),
            WsUpgradeDecision::ConnectImmediately
        );
        assert_eq!(
            decide_ws_upgrade(false, false, true),
            WsUpgradeDecision::IgnoreSelf
        );
        assert_eq!(
            decide_ws_upgrade(false, false, false),
            WsUpgradeDecision::ScheduleReverseFallback
        );

        let ep_a = HostAndPort::new("10.0.0.2", 13129);
        let ep_b = HostAndPort::new("10.0.0.3", 13129);
        assert!(should_fire_ws_fallback(
            true,
            true,
            false,
            Some(sync_state::CONNECTED),
            Some(&ep_a),
            &ep_a,
        ));
        assert!(!should_fire_ws_fallback(
            true,
            true,
            false,
            Some(sync_state::CONNECTED),
            Some(&ep_b),
            &ep_a,
        ));
        assert!(!should_fire_ws_fallback(
            true,
            true,
            false,
            Some(sync_state::DISCONNECTED),
            Some(&ep_a),
            &ep_a,
        ));

        // Stale MarkExit from an older session is ignored; matching session is recorded & pruned on replacement.
        assert_eq!(
            decide_mark_exit(Some(2), Some(1)),
            MarkExitDecision::IgnoreStale
        );
        assert_eq!(
            decide_mark_exit(Some(2), Some(2)),
            MarkExitDecision::Proceed {
                record_exited_session: Some(2),
            }
        );
        let mut tracker = ExitedWsSessionTracker::default();
        tracker.record("peer".into(), 2);
        assert!(tracker.is_exited_and_prune("peer", Some(2)));
        assert!(!tracker.is_exited_and_prune("peer", Some(3)));
        assert!(!tracker.is_exited_and_prune("peer", Some(2)));
    }

    #[test]
    fn pin_mismatch_identity_and_bootstrap_classification_rules() {
        assert_eq!(
            classify_unpinned_v4_identity(
                "peer-b",
                Some("peer-b"),
                Some(4),
                VersionRelation::EqualTo
            ),
            PinMismatchIdentityVerdict::EligibleV4Peer
        );
        assert_eq!(
            classify_unpinned_v4_identity(
                "peer-b",
                Some("peer-b"),
                Some(4),
                VersionRelation::LowerThan
            ),
            PinMismatchIdentityVerdict::IncompatibleV4Peer(VersionRelation::LowerThan)
        );
        // Different or missing identity -> Ghost IP.
        assert_eq!(
            classify_unpinned_v4_identity(
                "peer-b",
                Some("peer-c"),
                Some(4),
                VersionRelation::EqualTo
            ),
            PinMismatchIdentityVerdict::GhostIp
        );
        assert_eq!(
            classify_unpinned_v4_identity("peer-b", None, Some(4), VersionRelation::EqualTo),
            PinMismatchIdentityVerdict::GhostIp
        );
        // Missing or < 4 transport version -> downgrade refused.
        assert_eq!(
            classify_unpinned_v4_identity("peer-b", Some("peer-b"), None, VersionRelation::EqualTo),
            PinMismatchIdentityVerdict::DowngradeRefused
        );
        assert_eq!(
            classify_unpinned_v4_identity(
                "peer-b",
                Some("peer-b"),
                Some(3),
                VersionRelation::EqualTo
            ),
            PinMismatchIdentityVerdict::DowngradeRefused
        );

        assert_eq!(
            classify_pin_mismatch_bootstrap(&Ok([0x11; 32])),
            PinMismatchBootstrapOutcome::Rotated
        );
        assert_eq!(
            classify_pin_mismatch_bootstrap(&Err(ClientApiError::with_code(
                StandardErrorCode::DECRYPT_FAIL,
                "not paired"
            ))),
            PinMismatchBootstrapOutcome::PeerNotPaired
        );
        assert_eq!(
            classify_pin_mismatch_bootstrap(&Err(ClientApiError::with_code(
                StandardErrorCode::UNTRUSTED_IDENTITY,
                "bad mac"
            ))),
            PinMismatchBootstrapOutcome::Failed
        );
        assert_eq!(
            classify_pin_mismatch_bootstrap(&Err(ClientApiError::TlsPinMismatch)),
            PinMismatchBootstrapOutcome::Failed
        );

        // Priority 3 UNVERIFIED current-target rotation retry rules:
        // - Always retries on ForceResolve (Refresh) even when (endpoint, spki) is unchanged.
        // - On background Resolve, retries when never checked or when endpoint/SPKI changes;
        //   skips redundant challenges when (endpoint, spki) is unchanged.
        let ep_a = HostAndPort::new("10.0.0.2", 13129);
        let ep_b = HostAndPort::new("10.0.0.2", 13130);
        let spki_1 = [0x11; 32];
        let spki_2 = [0x22; 32];
        let last = (ep_a.clone(), spki_1);
        assert!(should_retry_unverified_pin_rotation(
            false, None, &ep_a, &spki_1
        ));
        assert!(!should_retry_unverified_pin_rotation(
            false,
            Some(&last),
            &ep_a,
            &spki_1
        ));
        assert!(should_retry_unverified_pin_rotation(
            true,
            Some(&last),
            &ep_a,
            &spki_1
        ));
        assert!(should_retry_unverified_pin_rotation(
            false,
            Some(&last),
            &ep_a,
            &spki_2
        ));
        assert!(should_retry_unverified_pin_rotation(
            false,
            Some(&last),
            &ep_b,
            &spki_1
        ));
    }
}
