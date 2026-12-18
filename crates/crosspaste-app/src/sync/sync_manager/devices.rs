//! Peer device mutations: unpaired upsert, explicit refresh, exit/removal notices,
//! send/receive/note settings updates, and trusted `SyncInfo` persistence.

use std::sync::Arc;

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_storage::sync::ConnectInfo;
use tokio::task::JoinSet;

use crate::net::normalize_routable_ipv4;
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::sync::sync_handler::SyncHandler;

use super::{SyncManager, UpsertUnpairedOutcome, lock};

impl SyncManager {
    /// Inserts a newly discovered or manually added peer's `SyncInfo`, or replaces an
    /// existing `UNVERIFIED` (not-yet-paired) record so a peer that changed port before
    /// first pairing can be recovered via manual add.
    ///
    /// Existing paired devices (any state other than `UNVERIFIED`) are never overwritten
    /// with unauthenticated payloads; they must update endpoints via the authenticated
    /// `refresh_endpoint` / heartbeat paths.
    pub async fn upsert_unpaired_sync_info(&self, sync_info: &SyncInfo) -> UpsertUnpairedOutcome {
        if self.is_self_sync_info(sync_info) {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to upsert self SyncInfo"
            );
            return UpsertUnpairedOutcome::Skipped;
        }
        let app_instance_id = &sync_info.app_info.app_instance_id;
        // Serialize with in-flight resolver passes for this peer so a stale probe finishing
        // against the old port cannot overwrite the newly committed endpoint.
        let _peer_guard = self.sync_resolver.lock_device(app_instance_id).await;
        let outcome = {
            let removing = lock(&self.removing_devices);
            if removing.contains(app_instance_id) {
                tracing::info!("Drop SyncInfo upsert for {app_instance_id}: removal in progress");
                return UpsertUnpairedOutcome::Skipped;
            }
            let is_paired = match self.sync_resolver.is_paired(app_instance_id) {
                Ok(paired) => paired,
                Err(e) => {
                    tracing::error!("failed to check pairing key for {app_instance_id}: {e}");
                    return UpsertUnpairedOutcome::Skipped;
                }
            };
            if is_paired {
                tracing::info!(
                    "Skip unauthenticated SyncInfo overwrite for paired device {app_instance_id}"
                );
                return UpsertUnpairedOutcome::AlreadyPaired;
            }
            match self
                .sync_runtime_info_dao
                .replace_unpaired_sync_info(sync_info)
            {
                Ok(true) => UpsertUnpairedOutcome::UpdatedUnverified,
                Ok(false) => UpsertUnpairedOutcome::Inserted,
                Err(e) => {
                    tracing::error!(
                        "failed to upsert unpaired sync info of {app_instance_id}: {e}"
                    );
                    UpsertUnpairedOutcome::Skipped
                }
            }
        };
        drop(_peer_guard);

        if outcome == UpsertUnpairedOutcome::UpdatedUnverified
            && let Some(handler) = self.get_sync_handler(app_instance_id)
        {
            if let Ok(Some(fresh)) = self
                .sync_runtime_info_dao
                .get_sync_runtime_info(app_instance_id)
            {
                handler.update_sync_runtime_info(fresh);
            }
            handler.fast_reconnect();
        }
        outcome
    }

    /// Forces an immediate sync resolve for `ids` (or all known handlers when `ids` is empty)
    /// and waits for all resolves to finish (Kotlin `SyncManager.refresh`).
    pub async fn refresh(&self, ids: &[String]) {
        let handlers: Vec<Arc<SyncHandler>> = if ids.is_empty() {
            self.get_sync_handlers().into_values().collect()
        } else {
            let map = self.get_sync_handlers();
            ids.iter().filter_map(|id| map.get(id).cloned()).collect()
        };
        let mut set = JoinSet::new();
        for handler in handlers {
            set.spawn(async move {
                let _ = handler.refresh_resolve().await;
            });
        }
        while set.join_next().await.is_some() {}
    }

    /// Refreshes a single device and reports whether the resolve completed in a
    /// non-disconnected state (returns `false` when the handler is missing, the resolve
    /// was skipped/errored/cancelled, or the peer remained `DISCONNECTED`).
    pub async fn refresh_one(&self, app_instance_id: &str) -> bool {
        let Some(handler) = self.get_sync_handler(app_instance_id) else {
            return false;
        };
        let Some(final_state) = handler.refresh_resolve().await else {
            return false;
        };
        final_state != crosspaste_storage::sync::sync_state::DISCONNECTED
    }

    /// The peer said it is going offline (e.g. via HTTP `/sync/notifyExit`). Captures any
    /// currently active WS session ID at arrival time so a queued notice cannot poison a newer
    /// reconnect session.
    pub fn mark_exit(&self, app_instance_id: &str) {
        let session_id = self
            .sync_resolver
            .ws_sessions()
            .current_session_id(app_instance_id);
        self.mark_exit_for_session(app_instance_id, session_id);
    }

    pub(super) fn mark_exit_for_session(&self, app_instance_id: &str, ws_session_id: Option<u64>) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            handler.mark_exit(ws_session_id);
        }
    }

    /// Forgets a device, telling it first: asked by the user, or by the peer itself.
    pub fn remove_sync_handler(&self, app_instance_id: &str) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            lock(&self.removing_devices).insert(app_instance_id.to_owned());
            handler.remove_device();
        }
    }

    pub fn update_allow_send(&self, app_instance_id: &str, allow_send: bool) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            handler.update_allow_send(allow_send);
        }
    }

    pub fn update_allow_receive(&self, app_instance_id: &str, allow_receive: bool) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            handler.update_allow_receive(allow_receive);
        }
    }

    pub fn update_note_name(&self, app_instance_id: &str, note_name: String) {
        if let Some(handler) = self.get_sync_handler(app_instance_id) {
            handler.update_note_name(note_name);
        }
    }

    /// Persists an updated `SyncInfo` (merging candidate hosts without forcing `CONNECTED`)
    /// and immediately triggers `fast_reconnect()` if the peer already has a `DISCONNECTED`
    /// handler (Kotlin `GeneralSyncManager.updateSyncInfoAndReconnect`, used by Add Device).
    pub fn update_sync_info_and_reconnect(&self, sync_info: &SyncInfo) {
        if self.is_self_sync_info(sync_info) {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to update self SyncInfo"
            );
            return;
        }
        let app_instance_id = &sync_info.app_info.app_instance_id;
        let written = {
            let removing = lock(&self.removing_devices);
            if removing.contains(app_instance_id) {
                tracing::info!("Drop SyncInfo write for {app_instance_id}: removal in progress");
                false
            } else {
                match self
                    .sync_runtime_info_dao
                    .insert_or_update_sync_info(sync_info, None)
                {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::error!("failed to save the sync info of {app_instance_id}: {e}");
                        false
                    }
                }
            }
        };
        if written
            && let Some(handler) = self.get_sync_handler(app_instance_id)
            && handler.current_sync_runtime_info().connect_state
                == crosspaste_storage::sync::sync_state::DISCONNECTED
        {
            handler.fast_reconnect();
        }
    }

    /// Records a trusted peer's `SyncInfo`. With the `host` it reached us at, the peer is
    /// marked connected on its own address in that subnet. When `observed_remote_address` is a
    /// routable non-loopback IPv4 address (e.g. across a VPN/Tailscale link), it is recorded as
    /// a `/32` candidate host without forcing `CONNECTED`, and triggers `fast_reconnect()` if a
    /// `DISCONNECTED` peer just learned a new candidate address.
    ///
    /// Port of Kotlin `GeneralSyncManager.trustSyncInfo` (#5350).
    pub fn trust_sync_info(
        &self,
        sync_info: &SyncInfo,
        host: Option<&str>,
        observed_remote_address: Option<&str>,
    ) {
        if self.is_self_sync_info(sync_info) {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to trust self SyncInfo"
            );
            return;
        }
        let connect_info = host.and_then(|host| {
            sync_info
                .endpoint_info
                .host_info_list
                .iter()
                .find(|host_info| host_info.filter(host))
                .map(|host_info| ConnectInfo {
                    network_prefix_length: host_info.network_prefix_length,
                    host_address: host_info.host_address.clone(),
                })
        });
        let normalized_remote = normalize_routable_ipv4(observed_remote_address);
        let effective_sync_info = if let Some(ref remote) = normalized_remote
            && !sync_info.endpoint_info.platform.is_extension()
            && sync_info.endpoint_info.port > 0
            && !sync_info
                .endpoint_info
                .host_info_list
                .iter()
                .any(|h| h.host_address == *remote)
        {
            let observed_host = HostInfo {
                network_prefix_length: 32,
                host_address: remote.clone(),
                last_seen: 0,
            };
            let mut merged_hosts =
                Vec::with_capacity(sync_info.endpoint_info.host_info_list.len() + 1);
            if connect_info.is_none() {
                merged_hosts.push(observed_host);
                merged_hosts.extend(sync_info.endpoint_info.host_info_list.iter().cloned());
            } else {
                merged_hosts.extend(sync_info.endpoint_info.host_info_list.iter().cloned());
                merged_hosts.push(observed_host);
            }
            let mut copy = sync_info.clone();
            copy.endpoint_info.host_info_list = merged_hosts;
            std::borrow::Cow::Owned(copy)
        } else {
            std::borrow::Cow::Borrowed(sync_info)
        };

        let app_instance_id = &effective_sync_info.app_info.app_instance_id;
        let existing_handler = self.get_sync_handler(app_instance_id);
        let should_fast_reconnect = existing_handler.as_ref().is_some_and(|handler| {
            let current = handler.current_sync_runtime_info();
            current.connect_state == crosspaste_storage::sync::sync_state::DISCONNECTED
                && connect_info.is_none()
                && normalized_remote.as_ref().is_some_and(|remote| {
                    effective_sync_info
                        .endpoint_info
                        .host_info_list
                        .iter()
                        .any(|h| h.host_address == *remote)
                        && !current
                            .host_info_list
                            .iter()
                            .any(|h| h.host_address == *remote)
                })
        });

        let written = {
            let removing = lock(&self.removing_devices);
            if removing.contains(app_instance_id) {
                tracing::info!("Drop SyncInfo write for {app_instance_id}: removal in progress");
                return;
            }
            match self
                .sync_runtime_info_dao
                .insert_or_update_sync_info(&effective_sync_info, connect_info.as_ref())
            {
                Ok(()) => true,
                Err(e) => {
                    tracing::error!(
                        "failed to save the sync info of {}: {e}",
                        effective_sync_info.app_info.app_instance_id
                    );
                    false
                }
            }
        };
        let v4_capable = effective_sync_info
            .app_info
            .max_transport_version
            .is_some_and(|v| v >= MAX_TRANSPORT_VERSION);
        let newly_noted_v4 = v4_capable && self.sync_resolver.note_peer_v4_capable(app_instance_id);
        if written
            && let Some(handler) = existing_handler
            && (should_fast_reconnect
                || (newly_noted_v4 && self.sync_resolver.needs_v4_bootstrap(app_instance_id)))
        {
            handler.fast_reconnect();
        }
    }
}
