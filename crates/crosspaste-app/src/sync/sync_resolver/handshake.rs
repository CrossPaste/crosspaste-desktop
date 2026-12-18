//! Connection state machine transitions: resolve, discover/authenticate, verify, unverified
//! handling, post-pairing commit grace retries, and 2-Step Protocol v4 TLS bootstrap.

use std::time::Duration;

use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::telnet_helper::FAST_TIMEOUT;
use crate::sync::sync_event::ResolveCallback;

use super::{Result, SyncResolver, port};

/// Grace window after accepting a Pairing v3 commit during which a premature heartbeat
/// `DECRYPT_FAIL` from the initiator (still retrying commit or persisting our key) must retry
/// instead of wiping the freshly paired key. Covers the full automatic `send_commit` retry
/// budget (3 attempts × 3s timeout + retry delays + `COMMIT_ADVERTISE_TIMEOUT` slack).
pub(super) const POST_PAIRING_COMMIT_GRACE_MILLIS: i64 = 15_000;
const POST_PAIRING_HEARTBEAT_RETRY_DELAY: Duration = Duration::from_millis(250);
const POST_PAIRING_HEARTBEAT_MAX_RETRIES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TlsBootstrapOutcome {
    AlreadyUpgraded,
    Upgraded,
    FailedTransient,
}

impl SyncResolver {
    pub(super) async fn try_tls_bootstrap(
        &self,
        app_instance_id: &str,
        host: &str,
        port: u16,
    ) -> TlsBootstrapOutcome {
        if self
            .secure_store
            .peer_min_transport_version(app_instance_id)
            .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION)
        {
            return TlsBootstrapOutcome::AlreadyUpgraded;
        }
        let to = HostAndPort::new(host, port);
        match self
            .sync_client_api
            .bootstrap_tls_pin(app_instance_id, &to)
            .await
        {
            Ok(_) => {
                tracing::info!(
                    peer = %app_instance_id,
                    endpoint = %to,
                    "Upgraded paired peer to Protocol v4 mTLS via 2-Step bootstrap"
                );
                TlsBootstrapOutcome::Upgraded
            }
            Err(err) => {
                // Never treat an unauthenticated bootstrap error (including `DECRYPT_FAIL` from
                // an unpinned endpoint) as a confirmed pairing-key mismatch. Keep local pairing
                // keys intact; when no WebSocket is active, the regular heartbeat path decides
                // whether an unratcheted peer truly lost its key.
                tracing::debug!(
                    peer = %app_instance_id,
                    endpoint = %to,
                    "TLS bootstrap did not complete ({err:?}); keeping existing pairing state"
                );
                TlsBootstrapOutcome::FailedTransient
            }
        }
    }

    /// Returns the connect state the pass left the device in.
    pub(super) async fn resolve(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        tracing::debug!(
            "Resolve {} (state={})",
            info.app_instance_id,
            info.connect_state
        );
        // Extensions are client-only and are only reachable over the WebSocket they open.
        if info.platform.is_extension() {
            let connected = self.ws_sessions().is_connected(&info.app_instance_id);
            let state = if connected
                && self
                    .secure_store
                    .exist_crypt_public_key(&info.app_instance_id)?
            {
                callback.update_version_relation(VersionRelation::EqualTo);
                sync_state::CONNECTED
            } else {
                if connected {
                    self.ws_sessions().close_peer(&info.app_instance_id);
                }
                sync_state::DISCONNECTED
            };
            return if state == info.connect_state {
                Ok(state)
            } else {
                self.update_connect_state(info, state)
            };
        }
        // Try normal outbound resolution first so symmetric peers (including cross-subnet /
        // VPN peers whose connect_host_address is not yet populated or changed) still resolve
        // and persist their reachable HTTP endpoint for file pulls and catch-up sync.
        let resolved_state = match info.connect_state {
            sync_state::DISCONNECTED | sync_state::INCOMPATIBLE => {
                self.discover_and_connect(info, callback).await?
            }
            sync_state::CONNECTING | sync_state::UNMATCHED => match &info.connect_host_address {
                Some(host) => {
                    self.authenticate(info, host, info.connect_network_prefix_length, callback)
                        .await?
                }
                None => self.discover_and_connect(info, callback).await?,
            },
            sync_state::UNVERIFIED => self.resolve_unverified(info, callback).await?,
            sync_state::CONNECTED => self.verify_connection(info, callback).await?,
            state => state,
        };

        // When outbound dialing fails (asymmetric firewall / NAT, or a peer whose IP changed)
        // but an authenticated inbound WebSocket is alive (and has not already announced
        // NOTIFY_EXIT), reuse that session as a reverse channel instead of leaving the peer
        // DISCONNECTED.
        if resolved_state == sync_state::DISCONNECTED
            && info.connect_state != sync_state::CONNECTED
            && !self.is_exited_ws_session(&info.app_instance_id)
            && self
                .secure_store
                .exist_crypt_public_key(&info.app_instance_id)?
            && self
                .ws_sessions()
                .is_session_alive(&info.app_instance_id)
                .await
        {
            self.mark_peer_authenticated(&info.app_instance_id);
            self.cancel_ws_fallback(&info.app_instance_id);
            callback.update_version_relation(VersionRelation::EqualTo);
            tracing::info!(
                "{} unreachable outbound, marking CONNECTED via inbound WebSocket",
                info.app_instance_id
            );
            return self.update_connect_state(info, sync_state::CONNECTED);
        }

        Ok(resolved_state)
    }

    /// Finds a reachable address and connects in the same pass (telnet, then heartbeat).
    async fn discover_and_connect(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        // Gate discovery only when the machine is truly offline (no usable interface at all:
        // startup before the network, sleep, cable pulled). The bound discovery selection is
        // empty both when offline and when the user switched discovery off; falling back to all
        // live interfaces lets a discovery-off but online machine keep reconnecting paired peers.
        if self.resolve_effective_local_interfaces().0.is_empty() {
            tracing::debug!(
                "{} offline (no local interface), skipping discovery",
                info.app_instance_id
            );
            if info.connect_state != sync_state::DISCONNECTED {
                self.update_connect_state(info, sync_state::DISCONNECTED)?;
            }
            return Ok(sync_state::DISCONNECTED);
        }

        let Some((host_info, version_relation)) = self.discover_reachable_host(info).await else {
            // Logged and written only on the way into DISCONNECTED: rewriting it every poll
            // would churn the handler and flood the log.
            if info.connect_state != sync_state::DISCONNECTED {
                tracing::info!(
                    "{} no reachable host, hostInfoList: {:?}",
                    info.app_instance_id,
                    info.host_info_list
                );
                self.update_connect_state(info, sync_state::DISCONNECTED)?;
            }
            return Ok(sync_state::DISCONNECTED);
        };
        callback.update_version_relation(version_relation);
        let host = host_info.host_address;
        let prefix = Some(host_info.network_prefix_length);

        if version_relation != VersionRelation::EqualTo {
            if info.connect_state != sync_state::INCOMPATIBLE {
                tracing::info!(
                    "{} version incompatible: {version_relation:?}",
                    info.app_instance_id
                );
            }
            return self.update_connect_state_at(info, sync_state::INCOMPATIBLE, &host, prefix);
        }

        tracing::info!("{} {host} to connecting", info.app_instance_id);
        self.update_connect_state_at(info, sync_state::CONNECTING, &host, prefix)?;
        self.authenticate(info, &host, prefix, callback).await
    }

    /// Heartbeats `host` with the trusted key, or, without one, offers the device for pairing.
    async fn authenticate(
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
        match self
            .heartbeat_with_pairing_grace(host, port(info), app_instance_id, callback)
            .await
        {
            sync_state::CONNECTED => {
                tracing::info!("heartbeat success {app_instance_id} {host} {}", info.port);
                let state =
                    self.update_connect_state_at(info, sync_state::CONNECTED, host, prefix)?;
                self.attempt_websocket_upgrade(info, host);
                Ok(state)
            }
            sync_state::UNMATCHED => {
                tracing::info!("heartbeat key mismatch {app_instance_id}, re-authenticating");
                self.secure_store.delete_crypt_public_key(app_instance_id)?;
                self.to_unverified(info, host, prefix).await
            }
            sync_state::INCOMPATIBLE => {
                self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
            }
            // At the address actually tried: reverting to the snapshot's address would make
            // the address flip within one pass, which the handler reads as a change.
            _ => self.update_connect_state_at(info, sync_state::DISCONNECTED, host, prefix),
        }
    }

    /// Kotlin `tryTokenCacheOrUnverified` without the token cache (v1 QR pairing is not
    /// ported): offer the device for pairing if it still answers with this version.
    async fn to_unverified(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
    ) -> Result<i32> {
        let target_port = port(info);
        if self.is_self_endpoint(host, target_port) {
            return self.update_connect_state(info, sync_state::DISCONNECTED);
        }
        let telnet = self
            .telnet_helper
            .telnet_for_peer(host, target_port, Some(&info.app_instance_id), FAST_TIMEOUT)
            .await;
        match telnet {
            Some(result) if !self.telnet_identity_accepted(&result, &info.app_instance_id) => {
                tracing::info!(
                    "{} to_unverified identity mismatch ({:?}), disconnecting from {host}",
                    info.app_instance_id,
                    result.peer_app_instance_id,
                );
                self.update_connect_state(info, sync_state::DISCONNECTED)
            }
            Some(result) if result.version_relation == VersionRelation::EqualTo => {
                tracing::info!(
                    "{} to unverified {host} {}",
                    info.app_instance_id,
                    info.port
                );
                self.update_connect_state_at(info, sync_state::UNVERIFIED, host, prefix)
            }
            Some(_) => self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix),
            None => self.update_connect_state(info, sync_state::DISCONNECTED),
        }
    }

    /// An UNVERIFIED device on a poll: connect if pairing has since saved its key, otherwise
    /// check it is still there.
    async fn resolve_unverified(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let Some(host) = &info.connect_host_address else {
            return self.update_connect_state(info, sync_state::DISCONNECTED);
        };
        let target_port = port(info);
        if self.is_self_endpoint(host, target_port) {
            return self.update_connect_state(info, sync_state::DISCONNECTED);
        }
        let prefix = info.connect_network_prefix_length;
        // Pairing v3 saves the peer's key outside the resolver; the refresh that follows
        // finds the device still UNVERIFIED.
        if self
            .secure_store
            .exist_crypt_public_key(&info.app_instance_id)?
        {
            return self.authenticate(info, host, prefix, callback).await;
        }
        let telnet = self
            .telnet_helper
            .telnet_for_peer(host, target_port, Some(&info.app_instance_id), FAST_TIMEOUT)
            .await;
        match telnet {
            Some(result) if !self.telnet_identity_accepted(&result, &info.app_instance_id) => {
                tracing::info!(
                    "{} resolve_unverified identity mismatch ({:?}), disconnecting from {host}",
                    info.app_instance_id,
                    result.peer_app_instance_id,
                );
                self.update_connect_state(info, sync_state::DISCONNECTED)
            }
            Some(result) => {
                callback.update_version_relation(result.version_relation);
                if result.version_relation == VersionRelation::EqualTo {
                    // Still UNVERIFIED: nothing to write
                    Ok(info.connect_state)
                } else {
                    self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
                }
            }
            None => self.update_connect_state(info, sync_state::DISCONNECTED),
        }
    }

    /// A CONNECTED device on a poll: heartbeat its current address.
    async fn verify_connection(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        if self.ws_sessions().is_connected(&info.app_instance_id) {
            if self
                .secure_store
                .exist_crypt_public_key(&info.app_instance_id)?
            {
                self.mark_peer_authenticated(&info.app_instance_id);
                self.cancel_ws_fallback(&info.app_instance_id);
                if self.ws_sessions().is_session_tls(&info.app_instance_id) == Some(false) {
                    let already_ratcheted = self
                        .secure_store
                        .peer_min_transport_version(&info.app_instance_id)
                        .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION);
                    if already_ratcheted {
                        if self
                            .ws_sessions()
                            .close_plaintext_peer(&info.app_instance_id)
                            && let Some(host) = &info.connect_host_address
                            && !self.is_self_endpoint(host, port(info))
                        {
                            self.attempt_websocket_upgrade(info, host);
                        }
                        return Ok(info.connect_state);
                    }
                    if self.needs_v4_bootstrap(&info.app_instance_id)
                        && let Some(host) = &info.connect_host_address
                        && !self.is_self_endpoint(host, port(info))
                        && matches!(
                            self.try_tls_bootstrap(&info.app_instance_id, host, port(info))
                                .await,
                            TlsBootstrapOutcome::Upgraded | TlsBootstrapOutcome::AlreadyUpgraded
                        )
                    {
                        if self
                            .ws_sessions()
                            .close_plaintext_peer(&info.app_instance_id)
                        {
                            self.attempt_websocket_upgrade(info, host);
                        }
                        return Ok(info.connect_state);
                    }
                }
                if self.is_pending_heartbeat_advertise(&info.app_instance_id)
                    && let Some(host) = &info.connect_host_address
                {
                    self.flush_pending_heartbeat_advertise(host, port(info), &info.app_instance_id)
                        .await;
                }
                return Ok(info.connect_state);
            }
            self.ws_sessions().close_peer(&info.app_instance_id);
        }
        let Some(host) = &info.connect_host_address else {
            return self.discover_and_connect(info, callback).await;
        };
        if self.is_self_endpoint(host, port(info)) {
            return self.discover_and_connect(info, callback).await;
        }
        let prefix = info.connect_network_prefix_length;
        let app_instance_id = &info.app_instance_id;
        // The address itself, whether or not it is still in the host list: with the list
        // capped, a live connect address can be evicted by newer ones.
        match self
            .heartbeat_with_pairing_grace(host, port(info), app_instance_id, callback)
            .await
        {
            sync_state::CONNECTED => {
                self.attempt_websocket_upgrade(info, host);
                Ok(info.connect_state)
            }
            sync_state::UNMATCHED => {
                tracing::info!("connection key mismatch {app_instance_id}, re-authenticating");
                self.secure_store.delete_crypt_public_key(app_instance_id)?;
                self.to_unverified(info, host, prefix).await
            }
            sync_state::INCOMPATIBLE => {
                self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
            }
            _ => {
                // Switch in the same pass instead of showing a disconnect first: an address
                // change goes CONNECTED → CONNECTING → CONNECTED, and with nothing reachable
                // discovery writes DISCONNECTED itself.
                tracing::info!(
                    "{app_instance_id} heartbeat failed on {host}, switching via discovery"
                );
                self.discover_and_connect(info, callback).await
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
    async fn heartbeat_with_pairing_grace(
        &self,
        host: &str,
        port: u16,
        app_instance_id: &str,
        callback: &ResolveCallback,
    ) -> i32 {
        let mut state = self.heartbeat(host, port, app_instance_id, callback).await;
        if matches!(state, sync_state::UNMATCHED | sync_state::DISCONNECTED)
            && self.is_within_pairing_commit_grace(app_instance_id)
        {
            for attempt in 1..=POST_PAIRING_HEARTBEAT_MAX_RETRIES {
                tracing::info!(
                    "heartbeat returned state={state} for {app_instance_id} during post-pairing commit grace; retrying ({attempt}/{POST_PAIRING_HEARTBEAT_MAX_RETRIES})"
                );
                tokio::time::sleep(POST_PAIRING_HEARTBEAT_RETRY_DELAY).await;
                state = self.heartbeat(host, port, app_instance_id, callback).await;
                if !matches!(state, sync_state::UNMATCHED | sync_state::DISCONNECTED)
                    || !self.is_within_pairing_commit_grace(app_instance_id)
                {
                    break;
                }
            }
        }
        if state == sync_state::UNMATCHED && self.has_unconfirmed_pairing_commit(app_instance_id) {
            tracing::info!(
                "deferring key clear for {app_instance_id} while pairing v3 commit receipt is still retryable"
            );
            sync_state::DISCONNECTED
        } else {
            state
        }
    }
}
