//! Authenticated heartbeat execution, return-address advertisement caching, deferred port-0
//! advertisement flushing, and observed outbound IP tracking.
//!
//! Pure advertisement caching, key construction, reactive/post-heartbeat Protocol v4 bootstrap
//! rules, and error classification live in [`super::candidate`] and [`super::state_machine`].

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_storage::sync::sync_state;

use crate::net::HostAndPort;
use crate::net::network_interface::NetworkInterfaceInfo;
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::sync::sync_event::ResolveCallback;

use super::SyncResolver;
use super::candidate::{
    HeartbeatAdvertiseKey, build_heartbeat_advertise_key, subnet_matched_host_info,
};
use super::handshake::TlsBootstrapOutcome;
use super::state_machine::{
    HeartbeatOutcome, classify_heartbeat_result, classify_reactive_bootstrap_error,
    should_trigger_post_heartbeat_v4_bootstrap, should_trigger_reactive_v4_bootstrap,
};

impl SyncResolver {
    /// One heartbeat, as the state it shows: CONNECTED, INCOMPATIBLE, UNMATCHED (the keys
    /// differ), or DISCONNECTED.
    pub(super) async fn heartbeat(
        &self,
        host: &str,
        port: u16,
        target_app_instance_id: &str,
        callback: &ResolveCallback,
    ) -> i32 {
        let to = HostAndPort::new(host, port);
        // Carry this device's return address (on the peer's subnet) — and on first contact /
        // reconnect with a cross-subnet or VPN peer (where subnet-matched hosts are empty),
        // still send one authenticated `POST /sync/heartbeat/syncInfo` so the peer can observe
        // our real TCP source IP. Non-blocking: if the local inbound server port is not bound
        // yet (`port == 0`), fall back to plain `GET` and defer advertisement until ready.
        let (current_interfaces, enumerated_all_interfaces) =
            self.resolve_effective_local_interfaces();
        let has_local_interface = !current_interfaces.is_empty();
        let advertise_host_info = subnet_matched_host_info(host, &current_interfaces);
        let advertise_key = self.build_advertise_key(
            host,
            &current_interfaces,
            &advertise_host_info,
            enumerated_all_interfaces,
        );
        let should_advertise = crate::concurrency::lock(&self.peer_state)
            .heartbeat_advertise()
            .should_advertise(target_app_instance_id, has_local_interface, &advertise_key);
        let advertise_sync_info: Option<SyncInfo> = if should_advertise {
            let ready = self
                .sync_info_factory
                .create_sync_info_if_ready(advertise_host_info);
            if ready.is_none() {
                crate::concurrency::lock(&self.peer_state)
                    .heartbeat_advertise_mut()
                    .mark_pending(target_app_instance_id);
            }
            ready
        } else {
            None
        };

        let mut proactive_bootstrap_tried = false;
        if self.needs_v4_bootstrap(target_app_instance_id) {
            proactive_bootstrap_tried = true;
            if matches!(
                self.try_tls_bootstrap(target_app_instance_id, host, port)
                    .await,
                TlsBootstrapOutcome::Upgraded
            ) {
                self.ws_sessions()
                    .close_plaintext_peer(target_app_instance_id);
            }
        }

        let mut result = self
            .sync_client_api
            .heartbeat_with_details(advertise_sync_info.as_ref(), target_app_instance_id, &to)
            .await;

        let peer_min_version = self
            .secure_store
            .peer_min_transport_version(target_app_instance_id)
            .ok();
        if should_trigger_reactive_v4_bootstrap(&result, peer_min_version) {
            let had_pinned_server_spki = self
                .secure_store
                .get_peer_transport_security(target_app_instance_id)
                .ok()
                .flatten()
                .and_then(|entry| entry.pinned_spki_sha256)
                .is_some();
            self.note_peer_v4_capable(target_app_instance_id);
            tracing::info!(
                peer = %target_app_instance_id,
                endpoint = %to,
                "Peer requires TLS bootstrap before heartbeat; running 2-Step bootstrap"
            );
            match self
                .sync_client_api
                .bootstrap_tls_pin(target_app_instance_id, &to)
                .await
            {
                Ok(_) => {
                    self.ws_sessions()
                        .close_plaintext_peer(target_app_instance_id);
                    result = self
                        .sync_client_api
                        .heartbeat_with_details(
                            advertise_sync_info.as_ref(),
                            target_app_instance_id,
                            &to,
                        )
                        .await;
                }
                Err(err) => {
                    let state = classify_reactive_bootstrap_error(&err, had_pinned_server_spki);
                    if state == sync_state::DISCONNECTED {
                        tracing::info!(
                            peer = %target_app_instance_id,
                            endpoint = %to,
                            "Reactive TLS bootstrap failed transiently ({err:?}); preserving keys"
                        );
                    }
                    let mut state_guard = crate::concurrency::lock(&self.peer_state);
                    let adv = state_guard.heartbeat_advertise_mut();
                    adv.forget_last_advertised(target_app_instance_id);
                    adv.clear_observed_ip(target_app_instance_id);
                    return state;
                }
            }
        }

        let proved_key_possession = crate::concurrency::lock(&self.peer_state)
            .heartbeat_advertise_mut()
            .record_heartbeat_outcome(
                target_app_instance_id,
                result.is_ok(),
                advertise_sync_info.is_some().then_some(advertise_key),
            );
        if proved_key_possession {
            // Only an encrypted `POST /sync/heartbeat/syncInfo` proves the peer holds our current
            // pairing key; a plain `GET /sync/heartbeat` only checks key existence and must not
            // clear unconfirmed Pairing v3 commit protection.
            self.mark_peer_authenticated(target_app_instance_id);
        }

        match classify_heartbeat_result(&result) {
            HeartbeatOutcome::Response {
                version_relation,
                remote_ip,
                v4_capable,
                state,
            } => {
                self.record_observed_outbound_ip(target_app_instance_id, &to, remote_ip.as_deref());
                callback.update_version_relation(version_relation);
                if v4_capable {
                    self.note_peer_v4_capable(target_app_instance_id);
                    let peer_min_version = self
                        .secure_store
                        .peer_min_transport_version(target_app_instance_id)
                        .ok();
                    if should_trigger_post_heartbeat_v4_bootstrap(
                        proactive_bootstrap_tried,
                        v4_capable,
                        version_relation,
                        peer_min_version,
                    ) && matches!(
                        self.try_tls_bootstrap(target_app_instance_id, host, port)
                            .await,
                        TlsBootstrapOutcome::Upgraded
                    ) {
                        self.ws_sessions()
                            .close_plaintext_peer(target_app_instance_id);
                    }
                }
                state
            }
            HeartbeatOutcome::MissingVersionRelation => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat success but versionRelation is null {to}");
                sync_state::DISCONNECTED
            }
            HeartbeatOutcome::KeyMismatch => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat key mismatch, state to unmatched {to}");
                sync_state::UNMATCHED
            }
            HeartbeatOutcome::Disconnected => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat fail, state to disconnected {to}");
                sync_state::DISCONNECTED
            }
        }
    }

    fn build_advertise_key(
        &self,
        peer_host: &str,
        current_interfaces: &[NetworkInterfaceInfo],
        advertised_hosts: &[HostInfo],
        already_enumerated_all: bool,
    ) -> HeartbeatAdvertiseKey {
        let fallback_all = if advertised_hosts.is_empty() && !already_enumerated_all {
            Some(
                self.network_interface_service
                    .get_all_network_interface_info(),
            )
        } else {
            None
        };
        build_heartbeat_advertise_key(
            peer_host,
            current_interfaces,
            advertised_hosts,
            fallback_all.as_deref(),
        )
    }

    pub(super) async fn flush_pending_heartbeat_advertise(
        &self,
        host: &str,
        port: u16,
        target_app_instance_id: &str,
    ) {
        let (current_interfaces, enumerated_all_interfaces) =
            self.resolve_effective_local_interfaces();
        if current_interfaces.is_empty() {
            return;
        }
        let advertise_host_info = subnet_matched_host_info(host, &current_interfaces);
        let advertise_key = self.build_advertise_key(
            host,
            &current_interfaces,
            &advertise_host_info,
            enumerated_all_interfaces,
        );
        if self.last_advertised(target_app_instance_id).as_ref() == Some(&advertise_key) {
            crate::concurrency::lock(&self.peer_state)
                .heartbeat_advertise_mut()
                .clear_pending(target_app_instance_id);
            return;
        }
        let Some(advertise_sync_info) = self
            .sync_info_factory
            .create_sync_info_if_ready(advertise_host_info)
        else {
            return;
        };
        let to = HostAndPort::new(host, port);
        if let Ok((relation, remote_addr, max_transport_version)) = self
            .sync_client_api
            .heartbeat_with_details(Some(&advertise_sync_info), target_app_instance_id, &to)
            .await
        {
            if max_transport_version.is_some_and(|v| v >= MAX_TRANSPORT_VERSION) {
                self.note_peer_v4_capable(target_app_instance_id);
            }
            self.mark_peer_authenticated(target_app_instance_id);
            let mut state_guard = crate::concurrency::lock(&self.peer_state);
            let adv = state_guard.heartbeat_advertise_mut();
            if relation.is_some() {
                let remote_ip = remote_addr.map(|addr| addr.ip().to_string());
                adv.record_observed_ip(target_app_instance_id, &to, remote_ip.as_deref());
            }
            adv.record_heartbeat_outcome(target_app_instance_id, true, Some(advertise_key));
        }
    }

    pub(super) fn is_pending_heartbeat_advertise(&self, app_instance_id: &str) -> bool {
        crate::concurrency::lock(&self.peer_state)
            .heartbeat_advertise()
            .is_pending(app_instance_id)
    }

    pub(super) fn forget_last_advertised(&self, app_instance_id: &str) {
        crate::concurrency::lock(&self.peer_state)
            .heartbeat_advertise_mut()
            .forget_last_advertised(app_instance_id);
    }

    pub(crate) fn record_observed_outbound_ip(
        &self,
        app_instance_id: &str,
        to: &HostAndPort,
        remote_ip: Option<&str>,
    ) {
        crate::concurrency::lock(&self.peer_state)
            .heartbeat_advertise_mut()
            .record_observed_ip(app_instance_id, to, remote_ip);
    }

    pub(crate) fn clear_observed_outbound_ip(&self, app_instance_id: &str) {
        crate::concurrency::lock(&self.peer_state)
            .heartbeat_advertise_mut()
            .clear_observed_ip(app_instance_id);
    }

    pub fn observed_outbound_ip(
        &self,
        app_instance_id: &str,
        host: &str,
        port: u16,
    ) -> Option<String> {
        crate::concurrency::lock(&self.peer_state)
            .heartbeat_advertise()
            .observed_ip(app_instance_id, host, port)
    }

    pub(super) fn last_advertised(&self, app_instance_id: &str) -> Option<HeartbeatAdvertiseKey> {
        crate::concurrency::lock(&self.peer_state)
            .heartbeat_advertise()
            .last_advertised(app_instance_id)
    }
}
