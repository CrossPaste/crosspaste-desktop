//! Authenticated heartbeat execution, return-address advertisement caching, deferred port-0
//! advertisement flushing, and observed outbound IP tracking.

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_storage::sync::sync_state;

use crate::net::client_api::ClientApiError;
use crate::net::network_interface::NetworkInterfaceInfo;
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::{HostAndPort, normalize_routable_ipv4};
use crate::sync::sync_event::ResolveCallback;

use super::SyncResolver;
use super::handshake::TlsBootstrapOutcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeartbeatAdvertiseKey {
    pub(super) peer_host: String,
    pub(super) advertised_hosts: Vec<HostInfo>,
    pub(super) local_addresses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ObservedOutboundIp {
    host_lower: String,
    port: u16,
    ip: String,
}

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
        let advertise_key = self.build_heartbeat_advertise_key(
            host,
            &current_interfaces,
            &advertise_host_info,
            enumerated_all_interfaces,
        );
        let advertise_sync_info: Option<SyncInfo> = if has_local_interface
            && self.last_advertised(target_app_instance_id).as_ref() != Some(&advertise_key)
        {
            let ready = self
                .sync_info_factory
                .create_sync_info_if_ready(advertise_host_info);
            if ready.is_none() {
                self.pending_heartbeat_advertise
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(target_app_instance_id.to_owned());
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

        let should_reactive_bootstrap = match &result {
            Err(ClientApiError::Failure(fail))
                if fail.error_code == StandardErrorCode::TLS_BOOTSTRAP_REQUIRED.code() =>
            {
                true
            }
            Err(ClientApiError::Failure(fail))
                if fail.error_code == StandardErrorCode::UNTRUSTED_IDENTITY.code()
                    && self
                        .secure_store
                        .peer_min_transport_version(target_app_instance_id)
                        .is_ok_and(|v| v < MAX_TRANSPORT_VERSION) =>
            {
                true
            }
            _ => false,
        };
        if should_reactive_bootstrap {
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
                Err(ClientApiError::Failure(fail))
                    if had_pinned_server_spki
                        && fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() =>
                {
                    // `bootstrap_tls_pin` verified the server certificate against the local pin
                    // before parsing the response, so `DECRYPT_FAIL` is authenticated by the
                    // pinned peer itself.
                    self.forget_last_advertised(target_app_instance_id);
                    self.clear_observed_outbound_ip(target_app_instance_id);
                    return sync_state::UNMATCHED;
                }
                Err(ClientApiError::EncryptFail) => {
                    self.forget_last_advertised(target_app_instance_id);
                    self.clear_observed_outbound_ip(target_app_instance_id);
                    return sync_state::UNMATCHED;
                }
                Err(err) => {
                    tracing::info!(
                        peer = %target_app_instance_id,
                        endpoint = %to,
                        "Reactive TLS bootstrap failed transiently ({err:?}); preserving keys"
                    );
                    self.forget_last_advertised(target_app_instance_id);
                    self.clear_observed_outbound_ip(target_app_instance_id);
                    return sync_state::DISCONNECTED;
                }
            }
        }

        {
            let mut advertised = self
                .last_heartbeat_advertised
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if result.is_ok() {
                if advertise_sync_info.is_some() {
                    // Only an encrypted `POST /sync/heartbeat/syncInfo` proves the peer holds our
                    // current pairing key; a plain `GET /sync/heartbeat` only checks key existence
                    // and must not clear unconfirmed Pairing v3 commit protection.
                    self.mark_peer_authenticated(target_app_instance_id);
                    advertised.insert(target_app_instance_id.to_owned(), advertise_key);
                    self.pending_heartbeat_advertise
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(target_app_instance_id);
                }
            } else {
                advertised.remove(target_app_instance_id);
            }
        }

        match result {
            Ok((Some(version_relation), remote_addr, max_transport_version)) => {
                let remote_ip = remote_addr.map(|addr| addr.ip().to_string());
                self.record_observed_outbound_ip(target_app_instance_id, &to, remote_ip.as_deref());
                callback.update_version_relation(version_relation);
                if max_transport_version.is_some_and(|v| v >= MAX_TRANSPORT_VERSION) {
                    self.note_peer_v4_capable(target_app_instance_id);
                    if !proactive_bootstrap_tried
                        && version_relation == VersionRelation::EqualTo
                        && self
                            .secure_store
                            .peer_min_transport_version(target_app_instance_id)
                            .is_ok_and(|v| v < MAX_TRANSPORT_VERSION)
                        && matches!(
                            self.try_tls_bootstrap(target_app_instance_id, host, port)
                                .await,
                            TlsBootstrapOutcome::Upgraded
                        )
                    {
                        self.ws_sessions()
                            .close_plaintext_peer(target_app_instance_id);
                    }
                }
                if version_relation == VersionRelation::EqualTo {
                    sync_state::CONNECTED
                } else {
                    sync_state::INCOMPATIBLE
                }
            }
            Ok((None, _, _)) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat success but versionRelation is null {to}");
                sync_state::DISCONNECTED
            }
            Err(ClientApiError::Failure(fail)) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                if fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() {
                    tracing::info!("heartbeat decrypt fail, state to unmatched {to}");
                    sync_state::UNMATCHED
                } else {
                    // NOT_MATCH_APP_INSTANCE_ID included: another device holds the address
                    tracing::info!("heartbeat fail, errorCode: {} {to}", fail.error_code);
                    sync_state::DISCONNECTED
                }
            }
            Err(ClientApiError::EncryptFail) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat encrypt fail {to}");
                sync_state::UNMATCHED
            }
            Err(ClientApiError::DecryptFail) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat decrypt fail {to}");
                sync_state::UNMATCHED
            }
            Err(_) => {
                self.clear_observed_outbound_ip(target_app_instance_id);
                tracing::info!("heartbeat connect fail, state to disconnected {to}");
                sync_state::DISCONNECTED
            }
        }
    }

    fn build_heartbeat_advertise_key(
        &self,
        peer_host: &str,
        current_interfaces: &[NetworkInterfaceInfo],
        advertised_hosts: &[HostInfo],
        already_enumerated_all: bool,
    ) -> HeartbeatAdvertiseKey {
        let local_addresses = if advertised_hosts.is_empty() {
            let mut addrs: Vec<String> = if already_enumerated_all {
                current_interfaces
                    .iter()
                    .map(|i| i.host_address.clone())
                    .collect()
            } else {
                let all = self
                    .network_interface_service
                    .get_all_network_interface_info();
                if all.is_empty() {
                    current_interfaces
                        .iter()
                        .map(|i| i.host_address.clone())
                        .collect()
                } else {
                    all.into_iter().map(|i| i.host_address).collect()
                }
            };
            addrs.sort();
            addrs
        } else {
            Vec::new()
        };
        HeartbeatAdvertiseKey {
            peer_host: peer_host.to_owned(),
            advertised_hosts: advertised_hosts.to_vec(),
            local_addresses,
        }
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
        let advertise_key = self.build_heartbeat_advertise_key(
            host,
            &current_interfaces,
            &advertise_host_info,
            enumerated_all_interfaces,
        );
        if self.last_advertised(target_app_instance_id).as_ref() == Some(&advertise_key) {
            self.pending_heartbeat_advertise
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(target_app_instance_id);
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
            if relation.is_some() {
                let remote_ip = remote_addr.map(|addr| addr.ip().to_string());
                self.record_observed_outbound_ip(target_app_instance_id, &to, remote_ip.as_deref());
            }
            self.last_heartbeat_advertised
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(target_app_instance_id.to_owned(), advertise_key);
            self.pending_heartbeat_advertise
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(target_app_instance_id);
        }
    }

    pub(super) fn is_pending_heartbeat_advertise(&self, app_instance_id: &str) -> bool {
        self.pending_heartbeat_advertise
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(app_instance_id)
    }

    pub(super) fn forget_last_advertised(&self, app_instance_id: &str) {
        self.last_heartbeat_advertised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(app_instance_id);
    }

    pub(crate) fn record_observed_outbound_ip(
        &self,
        app_instance_id: &str,
        to: &HostAndPort,
        remote_ip: Option<&str>,
    ) {
        let mut observed = self
            .observed_remote_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ip) = normalize_routable_ipv4(remote_ip) {
            observed.insert(
                app_instance_id.to_owned(),
                ObservedOutboundIp {
                    host_lower: to.host.trim().to_ascii_lowercase(),
                    port: to.port,
                    ip,
                },
            );
        } else {
            observed.remove(app_instance_id);
        }
    }

    pub(crate) fn clear_observed_outbound_ip(&self, app_instance_id: &str) {
        self.observed_remote_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(app_instance_id);
    }

    pub fn observed_outbound_ip(
        &self,
        app_instance_id: &str,
        host: &str,
        port: u16,
    ) -> Option<String> {
        let expected_host = host.trim().to_ascii_lowercase();
        self.observed_remote_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(app_instance_id)
            .filter(|entry| entry.host_lower == expected_host && entry.port == port)
            .map(|entry| entry.ip.clone())
    }

    pub(super) fn forget_advertised(&self, app_instance_id: &str) {
        self.forget_last_advertised(app_instance_id);
        self.clear_observed_outbound_ip(app_instance_id);
        self.pending_heartbeat_advertise
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(app_instance_id);
    }

    pub(super) fn last_advertised(&self, app_instance_id: &str) -> Option<HeartbeatAdvertiseKey> {
        self.last_heartbeat_advertised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(app_instance_id)
            .cloned()
    }
}

fn subnet_matched_host_info(host: &str, interfaces: &[NetworkInterfaceInfo]) -> Vec<HostInfo> {
    interfaces
        .iter()
        .map(NetworkInterfaceInfo::to_host_info)
        .filter(|host_info| host_info.filter(host))
        .collect()
}
