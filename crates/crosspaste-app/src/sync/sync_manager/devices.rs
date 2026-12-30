//! Peer device mutations: unpaired upsert, explicit refresh, exit/removal notices,
//! send/receive/note settings updates, and trusted `SyncInfo` persistence.

use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::{EndpointInfo, SyncInfo};
use crosspaste_core::platform::Platform;
use crosspaste_storage::sync::{ConnectInfo, SyncRuntimeInfo, sync_state};
use tokio::task::JoinSet;

use crate::net::HostAndPort;
use crate::sync::sync_handler::SyncHandler;
use crate::sync::sync_resolver::ManualPairedProbeResult;

use super::policy::plan_trust_sync_info;
use super::{
    ManualPairedOutcome, ManualPairedTargetMode, SyncManager, UpsertUnpairedOutcome, lock,
};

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
        let app_instance_id = sync_info.app_info.app_instance_id.clone();
        let observed_removal_gen = {
            let removing = lock(&self.removing_devices);
            if removing.in_flight.contains(&app_instance_id) {
                tracing::info!("Drop SyncInfo upsert for {app_instance_id}: removal in progress");
                return UpsertUnpairedOutcome::Skipped;
            }
            removing.generation(&app_instance_id)
        };
        // Serialize with in-flight resolver passes for this peer so a stale probe finishing
        // against the old port cannot overwrite the newly committed endpoint.
        let _peer_guard = self.sync_resolver.lock_device(&app_instance_id).await;
        let removing_devices = self.removing_devices.clone();
        let peer_write_gate = self.sync_resolver.peer_write_gate();
        let sync_resolver = self.sync_resolver.clone();
        let dao = self.sync_runtime_info_dao.clone();
        let sync_info_owned = sync_info.clone();
        let peer_id_for_blocking = app_instance_id.clone();
        let outcome = match tokio::task::spawn_blocking(move || {
            let _write_gate = lock(&peer_write_gate);
            {
                let removing = lock(&removing_devices);
                if removing.in_flight.contains(&peer_id_for_blocking)
                    || removing.generation(&peer_id_for_blocking) != observed_removal_gen
                {
                    tracing::info!(
                        "Drop SyncInfo upsert for {peer_id_for_blocking}: removal in progress or superseded"
                    );
                    return UpsertUnpairedOutcome::Skipped;
                }
            }
            let is_paired = match sync_resolver.is_paired(&peer_id_for_blocking) {
                Ok(paired) => paired,
                Err(e) => {
                    tracing::error!(
                        "failed to check pairing key for {peer_id_for_blocking}: {e}"
                    );
                    return UpsertUnpairedOutcome::Skipped;
                }
            };
            if is_paired {
                tracing::info!(
                    "Skip unauthenticated SyncInfo overwrite for paired device {peer_id_for_blocking}"
                );
                return UpsertUnpairedOutcome::AlreadyPaired;
            }
            match dao.replace_unpaired_sync_info(&sync_info_owned) {
                Ok(true) => UpsertUnpairedOutcome::UpdatedUnverified,
                Ok(false) => UpsertUnpairedOutcome::Inserted,
                Err(e) => {
                    tracing::error!(
                        "failed to upsert unpaired sync info of {peer_id_for_blocking}: {e}"
                    );
                    UpsertUnpairedOutcome::Skipped
                }
            }
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                tracing::error!(
                    "unpaired SyncInfo upsert worker failed for {app_instance_id}: {err}"
                );
                UpsertUnpairedOutcome::Skipped
            }
        };
        drop(_peer_guard);

        if outcome == UpsertUnpairedOutcome::UpdatedUnverified
            && let Some(handler) = self.get_sync_handler(&app_instance_id)
        {
            let dao = self.sync_runtime_info_dao.clone();
            let peer_id = app_instance_id.clone();
            if let Ok(Ok(Some(fresh))) =
                tokio::task::spawn_blocking(move || dao.get_sync_runtime_info(&peer_id)).await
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
            lock(&self.removing_devices).begin_removal(app_instance_id);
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

    /// Reconciles a manually dialed `<host>[:port]` target against an already-paired peer without
    /// persisting unauthenticated `/sync/syncInfo` payloads or revoking existing pairing keys.
    ///
    /// - First probes `target` cryptographically (pinned mTLS + endpoint proof, ECDH-authenticated
    ///   2-Step TLS bootstrap/rotation, or v3 endpoint proof). Only upon cryptographic verification
    ///   is the verified endpoint persisted and marked `CONNECTED`.
    /// - If authentication fails, never overwrites SQLite `port`/`host_info_list`/`deviceName` and
    ///   never deletes `CryptPublicKey`. Only when the peer is already `UNVERIFIED` (for
    ///   [`ManualPairedTargetMode::AddOrReconnect`]) or non-`CONNECTED` during an explicit
    ///   re-pairing flow ([`ManualPairedTargetMode::ExplicitRepair`]) and `target` is eligible for
    ///   Pairing v3 does this clear stale discovery mismatches and stage `target` as the in-memory
    ///   provisional `UNVERIFIED` re-pairing target.
    pub async fn reconcile_paired_manual_endpoint(
        &self,
        sync_info: &SyncInfo,
        target: &HostAndPort,
        mode: ManualPairedTargetMode,
    ) -> ManualPairedOutcome {
        if self.is_self_sync_info(sync_info)
            || self
                .sync_resolver
                .is_self_endpoint(&target.host, target.port)
        {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                endpoint = %target,
                "Refusing to reconcile self manual target"
            );
            return ManualPairedOutcome::Skipped;
        }
        let app_instance_id = sync_info.app_info.app_instance_id.clone();
        let observed_removal_gen = {
            let removing = lock(&self.removing_devices);
            if removing.in_flight.contains(&app_instance_id) {
                tracing::info!(
                    "Drop manual paired probe for {app_instance_id}: removal in progress"
                );
                return ManualPairedOutcome::Skipped;
            }
            removing.generation(&app_instance_id)
        };

        let _peer_guard = self.sync_resolver.lock_device(&app_instance_id).await;
        {
            let removing = lock(&self.removing_devices);
            if removing.in_flight.contains(&app_instance_id)
                || removing.generation(&app_instance_id) != observed_removal_gen
            {
                return ManualPairedOutcome::Skipped;
            }
        }

        let dao = self.sync_runtime_info_dao.clone();
        let peer_id_lookup = app_instance_id.clone();
        let current_info =
            match tokio::task::spawn_blocking(move || dao.get_sync_runtime_info(&peer_id_lookup))
                .await
            {
                Ok(Ok(info)) => info,
                Ok(Err(e)) => {
                    tracing::error!("failed to read sync runtime info for {app_instance_id}: {e}");
                    return ManualPairedOutcome::Skipped;
                }
                Err(e) => {
                    tracing::error!(
                        "manual paired lookup worker failed for {app_instance_id}: {e}"
                    );
                    return ManualPairedOutcome::Skipped;
                }
            };

        if mode == ManualPairedTargetMode::ExplicitRepair
            && current_info
                .as_ref()
                .is_some_and(|info| info.connect_state == sync_state::CONNECTED)
        {
            return ManualPairedOutcome::AlreadyConnected;
        }

        let (key, is_ratcheted) = match self.sync_resolver.pairing_key_snapshot(&app_instance_id) {
            Ok(Some(pair)) => pair,
            Ok(None) => return ManualPairedOutcome::Skipped,
            Err(e) => {
                tracing::error!("failed to load pairing key snapshot for {app_instance_id}: {e}");
                return ManualPairedOutcome::Skipped;
            }
        };

        let probe_result = self
            .sync_resolver
            .probe_paired_manual_target(&app_instance_id, sync_info, target, key, is_ratcheted)
            .await;

        match probe_result {
            ManualPairedProbeResult::Authenticated(authenticated) => {
                let crate::sync::sync_resolver::AuthenticatedManualTarget {
                    candidate,
                    authenticated_sync_info,
                    verified_ws,
                    key,
                } = *authenticated;
                let removing_devices = self.removing_devices.clone();
                let peer_write_gate = self.sync_resolver.peer_write_gate();
                let sync_resolver = self.sync_resolver.clone();
                let dao = self.sync_runtime_info_dao.clone();
                let peer_id_write = app_instance_id.clone();
                let host_info = candidate.host_info.clone();
                let verified_port = candidate.port;
                let expected_create_time = current_info.as_ref().map(|info| info.create_time);
                let persisted = tokio::task::spawn_blocking(move || {
                    let _write_gate = lock(&peer_write_gate);
                    {
                        let removing = lock(&removing_devices);
                        if removing.in_flight.contains(&peer_id_write)
                            || removing.generation(&peer_id_write) != observed_removal_gen
                        {
                            return None;
                        }
                    }
                    if !sync_resolver.pairing_key_still_matches(&peer_id_write, &key) {
                        return None;
                    }
                    let existing = match dao.get_sync_runtime_info(&peer_id_write) {
                        Ok(row) => row,
                        Err(e) => {
                            tracing::error!(
                                "failed to re-read sync runtime info for {peer_id_write}: {e}"
                            );
                            return None;
                        }
                    };
                    let connect_info = ConnectInfo {
                        network_prefix_length: host_info.network_prefix_length,
                        host_address: host_info.host_address.clone(),
                    };
                    let write_ok = match (expected_create_time, existing) {
                        (Some(expected_ct), Some(current)) if current.create_time == expected_ct => {
                            if let Some(auth_info) = authenticated_sync_info {
                                match dao.insert_or_update_sync_info(&auth_info, Some(&connect_info))
                                {
                                    Ok(()) => true,
                                    Err(e) => {
                                        tracing::error!(
                                            "failed to save authenticated SyncInfo for {peer_id_write}: {e}"
                                        );
                                        false
                                    }
                                }
                            } else {
                                match dao.update_discovered_endpoint(
                                    &current,
                                    &host_info,
                                    verified_port,
                                ) {
                                    Ok(updated) => updated,
                                    Err(e) => {
                                        tracing::error!(
                                            "failed to save verified endpoint for {peer_id_write}: {e}"
                                        );
                                        false
                                    }
                                }
                            }
                        }
                        // A paired key can exist without a `SyncRuntimeInfo` row (e.g. pairing
                        // completed without nearby discovery or a `crosspaste-sync-info` header).
                        // Once the target cryptographically proves key possession, recreate the
                        // row from mTLS-authenticated `SyncInfo` when available; otherwise insert
                        // ONLY the verified identity + endpoint with neutral placeholder metadata
                        // (never copying unauthenticated fields from the initial `/sync/syncInfo`),
                        // letting subsequent authenticated heartbeats populate real metadata.
                        (None, None) => {
                            let to_insert = authenticated_sync_info.unwrap_or_else(|| SyncInfo {
                                app_info: AppInfo {
                                    app_instance_id: peer_id_write.clone(),
                                    app_version: String::new(),
                                    app_revision: String::new(),
                                    user_name: String::new(),
                                    pairing_version: None,
                                    max_transport_version: None,
                                    tls_cert_spki_sha256: None,
                                },
                                endpoint_info: EndpointInfo {
                                    device_id: "Unknown".to_owned(),
                                    device_name: peer_id_write.clone(),
                                    platform: Platform {
                                        name: Platform::UNKNOWN_OS.to_owned(),
                                        arch: String::new(),
                                        bit_mode: 0,
                                        version: String::new(),
                                    },
                                    host_info_list: vec![host_info.clone()],
                                    port: i32::from(verified_port),
                                },
                            });
                            match dao.insert_or_update_sync_info(&to_insert, Some(&connect_info)) {
                                Ok(()) => true,
                                Err(e) => {
                                    tracing::error!(
                                        "failed to recreate SyncRuntimeInfo for paired {peer_id_write}: {e}"
                                    );
                                    false
                                }
                            }
                        }
                        (None, Some(current)) => {
                            if let Some(auth_info) = authenticated_sync_info {
                                match dao.insert_or_update_sync_info(&auth_info, Some(&connect_info))
                                {
                                    Ok(()) => true,
                                    Err(e) => {
                                        tracing::error!(
                                            "failed to save authenticated SyncInfo for {peer_id_write}: {e}"
                                        );
                                        false
                                    }
                                }
                            } else {
                                match dao.update_discovered_endpoint(
                                    &current,
                                    &host_info,
                                    verified_port,
                                ) {
                                    Ok(updated) => updated,
                                    Err(e) => {
                                        tracing::error!(
                                            "failed to save verified endpoint for {peer_id_write}: {e}"
                                        );
                                        false
                                    }
                                }
                            }
                        }
                        _ => return None,
                    };
                    if !write_ok {
                        return None;
                    }
                    Some(dao.get_sync_runtime_info(&peer_id_write).ok().flatten())
                })
                .await
                .ok()
                .flatten();

                let Some(fresh_opt) = persisted else {
                    return ManualPairedOutcome::Skipped;
                };

                self.sync_resolver
                    .complete_authenticated_manual_target(&app_instance_id, verified_ws);
                drop(_peer_guard);

                if let Some(handler) = self.get_sync_handler(&app_instance_id) {
                    if let Some(fresh_info) = fresh_opt {
                        handler.update_sync_runtime_info(fresh_info);
                    }
                    handler.fast_reconnect();
                }
                ManualPairedOutcome::AuthenticatedConnected
            }
            ManualPairedProbeResult::UnauthenticatedEligibleForRepair {
                candidate,
                observed_server_spki,
            } => {
                let Some(current_info) = current_info else {
                    tracing::warn!(
                        peer = %app_instance_id,
                        endpoint = %target,
                        ?mode,
                        "Rejected unauthenticated manual target for paired key with no runtime row"
                    );
                    return ManualPairedOutcome::AuthenticationFailed;
                };
                let allow_provisional = match mode {
                    ManualPairedTargetMode::AddOrReconnect => {
                        current_info.connect_state == sync_state::UNVERIFIED
                    }
                    ManualPairedTargetMode::ExplicitRepair => {
                        current_info.connect_state != sync_state::CONNECTED
                    }
                };
                if !allow_provisional {
                    tracing::warn!(
                        peer = %app_instance_id,
                        endpoint = %target,
                        state = current_info.connect_state,
                        ?mode,
                        "Rejected unauthenticated manual target for paired device"
                    );
                    return ManualPairedOutcome::AuthenticationFailed;
                }

                self.sync_resolver.stage_provisional_manual_repair_target(
                    &app_instance_id,
                    target,
                    candidate,
                    observed_server_spki,
                );

                let fresh_unverified = if current_info.connect_state != sync_state::UNVERIFIED {
                    let removing_devices = self.removing_devices.clone();
                    let peer_write_gate = self.sync_resolver.peer_write_gate();
                    let sync_resolver = self.sync_resolver.clone();
                    let dao = self.sync_runtime_info_dao.clone();
                    let peer_id_write = app_instance_id.clone();
                    let expected_create_time = current_info.create_time;
                    let persisted = tokio::task::spawn_blocking(move || {
                        let _write_gate = lock(&peer_write_gate);
                        {
                            let removing = lock(&removing_devices);
                            if removing.in_flight.contains(&peer_id_write)
                                || removing.generation(&peer_id_write) != observed_removal_gen
                            {
                                return None;
                            }
                        }
                        if !sync_resolver.is_paired(&peer_id_write).unwrap_or(false) {
                            return None;
                        }
                        let current = match dao.get_sync_runtime_info(&peer_id_write) {
                            Ok(Some(row)) if row.create_time == expected_create_time => row,
                            _ => return None,
                        };
                        let updated = SyncRuntimeInfo {
                            connect_state: sync_state::UNVERIFIED,
                            ..current
                        };
                        match dao.update_connect_info(&updated) {
                            Ok(_) => Some(dao.get_sync_runtime_info(&peer_id_write).ok().flatten()),
                            Err(e) => {
                                tracing::error!(
                                    "failed to stage UNVERIFIED state for {peer_id_write}: {e}"
                                );
                                None
                            }
                        }
                    })
                    .await
                    .ok()
                    .flatten();
                    let Some(fresh_opt) = persisted else {
                        return ManualPairedOutcome::Skipped;
                    };
                    fresh_opt
                } else {
                    None
                };

                drop(_peer_guard);
                if let Some(fresh_info) = fresh_unverified
                    && let Some(handler) = self.get_sync_handler(&app_instance_id)
                {
                    handler.update_sync_runtime_info(fresh_info);
                }
                ManualPairedOutcome::ProvisionalRepairReady
            }
            ManualPairedProbeResult::Failed => {
                tracing::warn!(
                    peer = %app_instance_id,
                    endpoint = %target,
                    ?mode,
                    "Manual target failed identity verification for paired device; preserving existing pairing"
                );
                ManualPairedOutcome::AuthenticationFailed
            }
        }
    }

    /// Async counterpart to [`Self::trust_sync_info`] that runs the guarded SQLite upsert on
    /// Tokio's blocking pool so axum request workers never block on the SQLite mutex or
    /// `removing_devices` lock.
    pub async fn trust_sync_info_async(
        &self,
        sync_info: &SyncInfo,
        host: Option<&str>,
        observed_remote_address: Option<&str>,
    ) {
        let app_instance_id = &sync_info.app_info.app_instance_id;
        let existing_handler = self.get_sync_handler(app_instance_id);
        let existing_runtime = existing_handler
            .as_ref()
            .map(|handler| handler.current_sync_runtime_info());
        let Some(plan) = plan_trust_sync_info(
            self.local_app_instance_id(),
            &self.local_device_id(),
            sync_info,
            host,
            observed_remote_address,
            existing_runtime.as_ref(),
        ) else {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to trust self SyncInfo"
            );
            return;
        };

        let effective_sync_info = plan.effective_sync_info.into_owned();
        let connect_info = plan.connect_info;
        let peer_id = effective_sync_info.app_info.app_instance_id.clone();
        let observed_removal_gen = {
            let removing = lock(&self.removing_devices);
            if removing.in_flight.contains(&peer_id) {
                tracing::info!("Drop SyncInfo write for {peer_id}: removal in progress");
                return;
            }
            removing.generation(&peer_id)
        };
        let removing_devices = self.removing_devices.clone();
        let peer_write_gate = self.sync_resolver.peer_write_gate();
        let sync_resolver = self.sync_resolver.clone();
        let dao = self.sync_runtime_info_dao.clone();
        let peer_id_for_blocking = peer_id.clone();
        let write_outcome = tokio::task::spawn_blocking(move || {
            persist_trusted_sync_info_guarded(
                &peer_write_gate,
                &removing_devices,
                &sync_resolver,
                &dao,
                &peer_id_for_blocking,
                observed_removal_gen,
                &effective_sync_info,
                connect_info.as_ref(),
            )
        })
        .await;
        let written = match write_outcome {
            Ok(Some(written)) => written,
            Ok(None) => return,
            Err(err) => {
                tracing::error!("trust SyncInfo worker failed for {peer_id}: {err}");
                false
            }
        };
        let newly_noted_v4 = plan.v4_capable && self.sync_resolver.note_peer_v4_capable(&peer_id);
        if written
            && let Some(handler) = existing_handler
            && (plan.should_fast_reconnect
                || (newly_noted_v4 && self.sync_resolver.needs_v4_bootstrap(&peer_id)))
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
        let app_instance_id = &sync_info.app_info.app_instance_id;
        let existing_handler = self.get_sync_handler(app_instance_id);
        let existing_runtime = existing_handler
            .as_ref()
            .map(|handler| handler.current_sync_runtime_info());
        let Some(plan) = plan_trust_sync_info(
            self.local_app_instance_id(),
            &self.local_device_id(),
            sync_info,
            host,
            observed_remote_address,
            existing_runtime.as_ref(),
        ) else {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to trust self SyncInfo"
            );
            return;
        };

        let app_instance_id = &plan.effective_sync_info.app_info.app_instance_id;
        let observed_removal_gen = {
            let removing = lock(&self.removing_devices);
            if removing.in_flight.contains(app_instance_id) {
                tracing::info!("Drop SyncInfo write for {app_instance_id}: removal in progress");
                return;
            }
            removing.generation(app_instance_id)
        };
        let peer_write_gate = self.sync_resolver.peer_write_gate();
        let written = {
            let _write_gate = lock(&peer_write_gate);
            {
                let removing = lock(&self.removing_devices);
                if removing.in_flight.contains(app_instance_id)
                    || removing.generation(app_instance_id) != observed_removal_gen
                {
                    tracing::info!(
                        "Drop SyncInfo write for {app_instance_id}: removal in progress or superseded"
                    );
                    return;
                }
            }
            match self
                .sync_runtime_info_dao
                .insert_or_update_sync_info(&plan.effective_sync_info, plan.connect_info.as_ref())
            {
                Ok(()) => true,
                Err(e) => {
                    tracing::error!(
                        "failed to save the sync info of {}: {e}",
                        plan.effective_sync_info.app_info.app_instance_id
                    );
                    false
                }
            }
        };
        let newly_noted_v4 =
            plan.v4_capable && self.sync_resolver.note_peer_v4_capable(app_instance_id);
        if written
            && let Some(handler) = existing_handler
            && (plan.should_fast_reconnect
                || (newly_noted_v4 && self.sync_resolver.needs_v4_bootstrap(app_instance_id)))
        {
            handler.fast_reconnect();
        }
    }
}

/// Persists a trusted peer's `SyncInfo` inside a `spawn_blocking` worker only if:
/// 1. No removal is currently in flight for `peer_id`,
/// 2. No removal started after the caller captured `observed_removal_gen`, and
/// 3. The peer's pairing key is still present in `SecureStore` (prevents a delayed pre-removal
///    heartbeat from recreating a deleted device row after removal clears `in_flight`).
///
/// Serializes against `SyncDeviceManager::remove_device` via `peer_write_gate` while holding
/// `removing_devices` only for an in-memory nanosecond check so Tokio async workers calling
/// `trust_sync_info_async` / `upsert_unpaired_sync_info` never stall behind SQLite I/O.
#[allow(clippy::too_many_arguments)]
pub(super) fn persist_trusted_sync_info_guarded(
    peer_write_gate: &std::sync::Mutex<()>,
    removing_devices: &std::sync::Mutex<super::RemovalState>,
    sync_resolver: &crate::sync::sync_resolver::SyncResolver,
    dao: &crosspaste_storage::sync::SqlSyncRuntimeInfoDao,
    peer_id: &str,
    observed_removal_gen: u64,
    effective_sync_info: &SyncInfo,
    connect_info: Option<&crosspaste_storage::sync::ConnectInfo>,
) -> Option<bool> {
    let _write_gate = lock(peer_write_gate);
    {
        let removing = lock(removing_devices);
        if removing.in_flight.contains(peer_id)
            || removing.generation(peer_id) != observed_removal_gen
        {
            tracing::info!("Drop SyncInfo write for {peer_id}: removal in progress or superseded");
            return None;
        }
    }
    match sync_resolver.is_paired(peer_id) {
        Ok(true) => {}
        Ok(false) => {
            tracing::info!("Drop SyncInfo write for {peer_id}: peer is no longer paired");
            return None;
        }
        Err(e) => {
            tracing::error!("failed to verify pairing key for {peer_id}: {e}");
            return Some(false);
        }
    }
    match dao.insert_or_update_sync_info(effective_sync_info, connect_info) {
        Ok(()) => Some(true),
        Err(e) => {
            tracing::error!("failed to save the sync info of {peer_id}: {e}");
            Some(false)
        }
    }
}
