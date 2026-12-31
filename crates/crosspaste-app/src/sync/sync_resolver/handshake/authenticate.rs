//! Peer authentication, endpoint persistence, pairing-grace heartbeats, and unverified transitions.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_crypto::SecureMessageProcessor;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT};
use crate::net::ws::VerifiedEndpoint;
use crate::sync::sync_event::ResolveCallback;

use super::super::candidate::CandidateEndpoint;
use super::super::state_machine::{
    AuthenticateDecision, PinMismatchBootstrapOutcome, ToUnverifiedDecision,
    apply_unconfirmed_commit_protection, classify_pin_mismatch_bootstrap,
    decide_authenticate_outcome, decide_to_unverified_outcome, should_retry_post_pairing_heartbeat,
};
use super::super::{Result, SyncResolver, port};

const POST_PAIRING_HEARTBEAT_RETRY_DELAY: Duration = Duration::from_millis(250);
const POST_PAIRING_HEARTBEAT_MAX_RETRIES: usize = 3;

impl SyncResolver {
    async fn persist_authenticated_discovery_endpoint(
        &self,
        info: &SyncRuntimeInfo,
        endpoint: &CandidateEndpoint,
    ) -> Result<i32> {
        let dao = self.sync_runtime_info_dao.clone();
        let expected_create_time = info.create_time;
        let peer_id = info.app_instance_id.clone();
        let host_for_update = endpoint.host_info.clone();
        let endpoint_port = endpoint.port;
        tokio::task::spawn_blocking(move || {
            let Some(current) = dao.get_sync_runtime_info(&peer_id)? else {
                return Ok(sync_state::DISCONNECTED);
            };
            if current.create_time != expected_create_time {
                return Ok(current.connect_state);
            }
            let updated =
                dao.update_discovered_endpoint(&current, &host_for_update, endpoint_port)?;
            if updated {
                Ok(sync_state::CONNECTED)
            } else {
                Ok(dao
                    .get_sync_runtime_info(&peer_id)?
                    .map(|row| row.connect_state)
                    .unwrap_or(sync_state::DISCONNECTED))
            }
        })
        .await
        .map_err(|e| super::super::blocking_join_error("authenticated endpoint update failed", e))?
    }

    pub(super) async fn authenticate_endpoint(
        &self,
        info: &SyncRuntimeInfo,
        endpoint: &CandidateEndpoint,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        self.authenticate_endpoint_with_ws(info, endpoint, None, callback)
            .await
    }

    pub(super) async fn authenticate_endpoint_with_ws(
        &self,
        info: &SyncRuntimeInfo,
        endpoint: &CandidateEndpoint,
        verified_ws: Option<VerifiedEndpoint>,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let host = &endpoint.host_info.host_address;
        let prefix = Some(endpoint.host_info.network_prefix_length);
        if !endpoint.from_discovery {
            let state = self.authenticate(info, host, prefix, callback).await?;
            if state == sync_state::CONNECTED
                && let Some(socket) = verified_ws
                && !self.ws_sessions().is_connected(&info.app_instance_id)
            {
                self.ws_connector
                    .use_verified_endpoint(&info.app_instance_id, socket);
            }
            return Ok(state);
        }
        let app_instance_id = &info.app_instance_id;
        if !self.secure_store.exist_crypt_public_key(app_instance_id)? {
            tracing::info!("{app_instance_id} no public key");
            self.clear_provisional_unverified_target(app_instance_id);
            self.clear_unverified_observed_spki(app_instance_id);
            return self
                .update_connect_state_async(info, sync_state::DISCONNECTED)
                .await;
        }
        let heartbeat_state = self
            .heartbeat_with_pairing_grace(host, endpoint.port, app_instance_id, callback)
            .await;
        match decide_authenticate_outcome(heartbeat_state) {
            AuthenticateDecision::MarkConnectedAndUpgradeWs => {
                tracing::info!(
                    "heartbeat success {app_instance_id} {host} {} (from discovery)",
                    endpoint.port
                );
                let state = self
                    .persist_authenticated_discovery_endpoint(info, endpoint)
                    .await?;
                if state == sync_state::CONNECTED {
                    self.clear_discovered_pin_mismatches(app_instance_id);
                    self.clear_provisional_unverified_target(app_instance_id);
                    self.clear_unverified_observed_spki(app_instance_id);
                    if let Some(socket) = verified_ws
                        && !self.ws_sessions().is_connected(app_instance_id)
                    {
                        self.ws_connector
                            .use_verified_endpoint(app_instance_id, socket);
                    } else {
                        let connected_info = SyncRuntimeInfo {
                            port: i32::from(endpoint.port),
                            connect_host_address: Some(host.clone()),
                            connect_network_prefix_length: prefix,
                            connect_state: sync_state::CONNECTED,
                            ..info.clone()
                        };
                        self.attempt_websocket_upgrade(&connected_info, host);
                    }
                }
                Ok(state)
            }
            AuthenticateDecision::RevokeKeyAndToUnverified => {
                // Only a pinned mTLS transport cryptographically authenticated the server on a
                // provisional endpoint; never revoke a legacy v3 pairing key on an unauthenticated
                // plaintext `DECRYPT_FAIL` response.
                let authenticated_by_mtls = self
                    .secure_store
                    .peer_min_transport_version(app_instance_id)
                    .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION);
                if authenticated_by_mtls {
                    if info.connect_state == sync_state::UNVERIFIED {
                        // A ratcheted peer that kept its TLS certificate after unilaterally
                        // unpairing us stays UNVERIFIED while awaiting Pairing v3 re-verification,
                        // preserving local credentials and the provisional target.
                        return Ok(info.connect_state);
                    }
                    tracing::info!(
                        "heartbeat key mismatch {app_instance_id} on pinned provisional endpoint {host}:{}, re-authenticating",
                        endpoint.port
                    );
                    let store = self.secure_store.clone();
                    let peer_id = app_instance_id.to_owned();
                    tokio::task::spawn_blocking(move || store.delete_crypt_public_key(&peer_id))
                        .await
                        .map_err(|e| {
                            super::super::blocking_join_error(
                                "delete_crypt_public_key worker failed",
                                e,
                            )
                        })??;
                } else {
                    tracing::warn!(
                        "ignoring unauthenticated heartbeat key mismatch for {app_instance_id} on provisional plaintext endpoint {host}:{}",
                        endpoint.port
                    );
                }
                self.clear_provisional_unverified_target(app_instance_id);
                self.clear_unverified_observed_spki(app_instance_id);
                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await
            }
            AuthenticateDecision::MarkIncompatible => {
                self.clear_provisional_unverified_target(app_instance_id);
                self.clear_unverified_observed_spki(app_instance_id);
                self.update_connect_state_async(info, sync_state::INCOMPATIBLE)
                    .await
            }
            AuthenticateDecision::MarkDisconnected => {
                if info.connect_state == sync_state::UNVERIFIED
                    && self
                        .secure_store
                        .peer_min_transport_version(app_instance_id)
                        .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION)
                {
                    // When a ratcheted peer kept its TLS cert after unilaterally unpairing us,
                    // `/sync/heartbeat` returns 401 UNTRUSTED_IDENTITY (mapped to DISCONNECTED).
                    // Probe pinned `/sync/tls/bootstrap/challenge`: if it confirms `DECRYPT_FAIL`,
                    // stay UNVERIFIED and preserve the provisional target until Pairing v3 runs.
                    let bootstrap_result = self
                        .sync_client_api
                        .bootstrap_tls_pin(app_instance_id, &endpoint.host_and_port())
                        .await;
                    if matches!(
                        classify_pin_mismatch_bootstrap(&bootstrap_result),
                        PinMismatchBootstrapOutcome::PeerNotPaired
                    ) {
                        return Ok(info.connect_state);
                    }
                }
                self.clear_provisional_unverified_target(app_instance_id);
                self.clear_unverified_observed_spki(app_instance_id);
                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await
            }
        }
    }

    pub(super) async fn verify_v3_endpoint_with_ws_or_http(
        &self,
        peer_id: &str,
        target: &HostAndPort,
        key: &Arc<SecureMessageProcessor>,
    ) -> (bool, Option<VerifiedEndpoint>) {
        let socket = if self.ws_sessions().is_connected(peer_id) {
            None
        } else {
            tokio::time::timeout(
                SLOW_TIMEOUT,
                self.ws_connector
                    .verify_endpoint(peer_id, target, key.clone()),
            )
            .await
            .ok()
            .flatten()
        };
        if socket.is_some() {
            return (true, socket);
        }
        let http_ok = self
            .sync_client_api
            .verify_endpoint(peer_id, target, key)
            .await;
        (http_ok, None)
    }

    /// Heartbeats `host` with the trusted key, or, without one, offers the device for pairing.
    pub(super) async fn authenticate(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let app_instance_id = &info.app_instance_id;
        if !self.secure_store.exist_crypt_public_key(app_instance_id)? {
            tracing::info!("{app_instance_id} no public key");
            return self.to_unverified(info, host, prefix).await;
        }
        let heartbeat_state = self
            .heartbeat_with_pairing_grace(host, port(info), app_instance_id, callback)
            .await;
        match decide_authenticate_outcome(heartbeat_state) {
            AuthenticateDecision::MarkConnectedAndUpgradeWs => {
                tracing::info!("heartbeat success {app_instance_id} {host} {}", info.port);
                let state = self
                    .update_connect_state_at_async(info, sync_state::CONNECTED, host, prefix)
                    .await?;
                self.clear_discovered_pin_mismatches(app_instance_id);
                self.clear_provisional_unverified_target(app_instance_id);
                self.clear_unverified_observed_spki(app_instance_id);
                self.attempt_websocket_upgrade(info, host);
                Ok(state)
            }
            AuthenticateDecision::RevokeKeyAndToUnverified => {
                tracing::info!("heartbeat key mismatch {app_instance_id}, re-authenticating");
                let store = self.secure_store.clone();
                let peer_id = app_instance_id.to_owned();
                tokio::task::spawn_blocking(move || store.delete_crypt_public_key(&peer_id))
                    .await
                    .map_err(|e| {
                        super::super::blocking_join_error(
                            "delete_crypt_public_key worker failed",
                            e,
                        )
                    })??;
                self.to_unverified(info, host, prefix).await
            }
            AuthenticateDecision::MarkIncompatible => {
                self.update_connect_state_at_async(info, sync_state::INCOMPATIBLE, host, prefix)
                    .await
            }
            // At the address actually tried: reverting to the snapshot's address would make
            // the address flip within one pass, which the handler reads as a change.
            AuthenticateDecision::MarkDisconnected => {
                self.update_connect_state_at_async(info, sync_state::DISCONNECTED, host, prefix)
                    .await
            }
        }
    }

    /// Kotlin `tryTokenCacheOrUnverified` without the token cache (v1 QR pairing is not
    /// ported): offer the device for pairing if it still answers with this version.
    pub(super) async fn to_unverified(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
    ) -> Result<i32> {
        let target_port = port(info);
        if self.is_self_endpoint(host, target_port) {
            return self
                .update_connect_state_async(info, sync_state::DISCONNECTED)
                .await;
        }
        let telnet = self
            .telnet_helper
            .telnet_for_peer(host, target_port, Some(&info.app_instance_id), FAST_TIMEOUT)
            .await;
        let identity_accepted = telnet
            .as_ref()
            .is_some_and(|r| self.telnet_identity_accepted(r, &info.app_instance_id));
        match decide_to_unverified_outcome(
            telnet.as_ref().map(|r| r.version_relation),
            identity_accepted,
        ) {
            ToUnverifiedDecision::Disconnected { identity_mismatch } => {
                if identity_mismatch {
                    tracing::info!(
                        "{} to_unverified identity mismatch ({:?}), disconnecting from {host}",
                        info.app_instance_id,
                        telnet.and_then(|r| r.peer_app_instance_id),
                    );
                }
                self.update_connect_state_async(info, sync_state::DISCONNECTED)
                    .await
            }
            ToUnverifiedDecision::Unverified => {
                tracing::info!(
                    "{} to unverified {host} {}",
                    info.app_instance_id,
                    info.port
                );
                self.update_connect_state_at_async(info, sync_state::UNVERIFIED, host, prefix)
                    .await
            }
            ToUnverifiedDecision::Incompatible => {
                self.update_connect_state_at_async(info, sync_state::INCOMPATIBLE, host, prefix)
                    .await
            }
        }
    }

    /// Runs [`Self::heartbeat`] with post-commit protection for newly paired v3 peers:
    /// - During the short burst-retry grace immediately after accepting/re-serving a commit,
    ///   retries transient `UNMATCHED` / `DISCONNECTED` responses while the initiator finishes
    ///   validating the ACK and persisting our key.
    /// - For as long as the unconfirmed commit receipt remains retryable (receipt TTL), defers
    ///   key deletion by returning `DISCONNECTED` instead of `UNMATCHED`. Normal mismatch cleanup
    ///   resumes immediately once the peer completes an authenticated exchange or the receipt
    ///   expires (Kotlin `#5385`).
    pub(super) async fn heartbeat_with_pairing_grace(
        &self,
        host: &str,
        port: u16,
        app_instance_id: &str,
        callback: &ResolveCallback,
    ) -> i32 {
        let mut state = self.heartbeat(host, port, app_instance_id, callback).await;
        if should_retry_post_pairing_heartbeat(
            state,
            self.is_within_pairing_commit_grace(app_instance_id),
        ) {
            for attempt in 1..=POST_PAIRING_HEARTBEAT_MAX_RETRIES {
                tracing::info!(
                    "heartbeat returned state={state} for {app_instance_id} during post-pairing commit grace; retrying ({attempt}/{POST_PAIRING_HEARTBEAT_MAX_RETRIES})"
                );
                tokio::time::sleep(POST_PAIRING_HEARTBEAT_RETRY_DELAY).await;
                state = self.heartbeat(host, port, app_instance_id, callback).await;
                if !should_retry_post_pairing_heartbeat(
                    state,
                    self.is_within_pairing_commit_grace(app_instance_id),
                ) {
                    break;
                }
            }
        }
        let protected = apply_unconfirmed_commit_protection(
            state,
            self.has_unconfirmed_pairing_commit(app_instance_id),
        );
        if protected != state {
            tracing::info!(
                "deferring key clear for {app_instance_id} while pairing v3 commit receipt is still retryable"
            );
        }
        protected
    }
}
