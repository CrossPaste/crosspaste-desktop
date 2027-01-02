//! Periodic verification of `CONNECTED` peers (WebSocket TLS upgrade, v4 bootstrap, and HTTP heartbeat).

use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::sync::sync_event::ResolveCallback;

use super::super::state_machine::{
    ConnectedWsVerifyAction, VerifyHeartbeatDecision, decide_connected_ws_verify,
    decide_verify_heartbeat_outcome,
};
use super::super::{Result, SyncResolver, port};
use super::TlsBootstrapOutcome;

impl SyncResolver {
    /// A CONNECTED device on a poll: heartbeat its current address.
    pub(super) async fn verify_connection(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        if self.ws_sessions().is_connected(&info.app_instance_id) {
            let has_key = self
                .secure_store
                .exist_crypt_public_key(&info.app_instance_id)?;
            if has_key {
                self.mark_peer_authenticated(&info.app_instance_id);
                self.cancel_ws_fallback(&info.app_instance_id);
            }
            let ws_is_tls = self.ws_sessions().is_session_tls(&info.app_instance_id);
            let (min_transport_version, needs_bootstrap, non_self_http_host) =
                if has_key && ws_is_tls == Some(false) {
                    let min_transport_version = self
                        .secure_store
                        .peer_min_transport_version(&info.app_instance_id)
                        .ok();
                    let needs_bootstrap = super::super::state_machine::needs_v4_bootstrap(
                        self.is_peer_v4_capable(&info.app_instance_id),
                        min_transport_version,
                        has_key,
                    );
                    let upgrade_possible = min_transport_version
                        .is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
                        || needs_bootstrap;
                    let non_self_http_host = if upgrade_possible {
                        info.connect_host_address
                            .as_deref()
                            .filter(|host| !self.is_self_endpoint(host, port(info)))
                    } else {
                        None
                    };
                    (min_transport_version, needs_bootstrap, non_self_http_host)
                } else {
                    (None, false, None)
                };
            let action = decide_connected_ws_verify(
                has_key,
                ws_is_tls,
                min_transport_version,
                needs_bootstrap,
                info.connect_host_address.is_some(),
                non_self_http_host.is_some(),
                self.is_pending_heartbeat_advertise(&info.app_instance_id),
            );
            match action {
                ConnectedWsVerifyAction::CloseWsAndFallbackToHttp => {
                    self.ws_sessions().close_peer(&info.app_instance_id);
                }
                ConnectedWsVerifyAction::CloseRatchetedPlaintextWs {
                    can_upgrade_http_host,
                } => {
                    if self
                        .ws_sessions()
                        .close_plaintext_peer(&info.app_instance_id)
                        && can_upgrade_http_host
                        && let Some(host) = non_self_http_host
                    {
                        self.attempt_websocket_upgrade(info, host);
                    }
                    return Ok(info.connect_state);
                }
                ConnectedWsVerifyAction::TryV4BootstrapThenUpgradeWs => {
                    if let Some(host) = non_self_http_host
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
                    if self.is_pending_heartbeat_advertise(&info.app_instance_id)
                        && let Some(host) = &info.connect_host_address
                    {
                        self.flush_pending_heartbeat_advertise(
                            host,
                            port(info),
                            &info.app_instance_id,
                        )
                        .await;
                    }
                    return Ok(info.connect_state);
                }
                ConnectedWsVerifyAction::FlushPendingAdvertise => {
                    if let Some(host) = &info.connect_host_address {
                        self.flush_pending_heartbeat_advertise(
                            host,
                            port(info),
                            &info.app_instance_id,
                        )
                        .await;
                    }
                    return Ok(info.connect_state);
                }
                ConnectedWsVerifyAction::StayConnected => {
                    return Ok(info.connect_state);
                }
            }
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
        let heartbeat_state = self
            .heartbeat_with_pairing_grace(host, port(info), app_instance_id, callback)
            .await;
        match decide_verify_heartbeat_outcome(heartbeat_state) {
            VerifyHeartbeatDecision::KeepConnectedAndUpgradeWs => {
                self.attempt_websocket_upgrade(info, host);
                Ok(info.connect_state)
            }
            VerifyHeartbeatDecision::RevokeKeyAndToUnverified => {
                tracing::info!("connection key mismatch {app_instance_id}, re-authenticating");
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
                self.clear_peer(app_instance_id);
                self.to_unverified(info, host, prefix).await
            }
            VerifyHeartbeatDecision::MarkIncompatible => {
                self.update_connect_state_at_async(info, sync_state::INCOMPATIBLE, host, prefix)
                    .await
            }
            VerifyHeartbeatDecision::SwitchViaDiscovery => {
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
}
