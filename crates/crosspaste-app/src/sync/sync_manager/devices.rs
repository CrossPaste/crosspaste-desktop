//! Peer device mutations: unpaired upsert, explicit refresh, exit/removal notices,
//! send/receive/note settings updates, and trusted `SyncInfo` persistence.

use std::sync::Arc;

use crosspaste_core::dto::sync::SyncInfo;
use tokio::task::JoinSet;

use crate::sync::sync_handler::SyncHandler;

use super::policy::plan_trust_sync_info;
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
                .insert_or_update_sync_info(sync_info, None)
            {
                Ok(()) => true,
                Err(e) => {
                    tracing::error!("failed to save the sync info of {app_instance_id}: {e}");
                    false
                }
            }
        };
        if written && let Some(handler) = self.get_sync_handler(app_instance_id) {
            if let Ok(Some(fresh)) = self
                .sync_runtime_info_dao
                .get_sync_runtime_info(app_instance_id)
            {
                handler.update_sync_runtime_info(fresh);
            }
            if handler.current_sync_runtime_info().connect_state
                == crosspaste_storage::sync::sync_state::DISCONNECTED
            {
                handler.fast_reconnect();
            }
        }
    }

    /// Async counterpart to [`Self::update_sync_info_and_reconnect`] that executes the SQLite
    /// upsert and refresh read on Tokio's blocking pool so async callers (e.g. `/cli/*` routes)
    /// do not block Tokio worker threads.
    pub async fn update_sync_info_and_reconnect_async(&self, sync_info: &SyncInfo) {
        if self.is_self_sync_info(sync_info) {
            tracing::warn!(
                peer = %sync_info.app_info.app_instance_id,
                device_id = %sync_info.endpoint_info.device_id,
                "Refusing to update self SyncInfo"
            );
            return;
        }
        let app_instance_id = sync_info.app_info.app_instance_id.clone();
        let observed_removal_gen = {
            let removing = lock(&self.removing_devices);
            if removing.in_flight.contains(&app_instance_id) {
                tracing::info!("Drop SyncInfo write for {app_instance_id}: removal in progress");
                return;
            }
            removing.generation(&app_instance_id)
        };
        let removing_devices = self.removing_devices.clone();
        let peer_write_gate = self.sync_resolver.peer_write_gate();
        let dao = self.sync_runtime_info_dao.clone();
        let sync_info_owned = sync_info.clone();
        let peer_id_for_blocking = app_instance_id.clone();
        let fresh = tokio::task::spawn_blocking(move || {
            let _write_gate = lock(&peer_write_gate);
            {
                let removing = lock(&removing_devices);
                if removing.in_flight.contains(&peer_id_for_blocking)
                    || removing.generation(&peer_id_for_blocking) != observed_removal_gen
                {
                    tracing::info!(
                        "Drop SyncInfo write for {peer_id_for_blocking}: removal in progress or superseded"
                    );
                    return None;
                }
            }
            match dao.insert_or_update_sync_info(&sync_info_owned, None) {
                Ok(()) => Some(dao.get_sync_runtime_info(&peer_id_for_blocking).ok().flatten()),
                Err(e) => {
                    tracing::error!(
                        "failed to save the sync info of {peer_id_for_blocking}: {e}"
                    );
                    None
                }
            }
        })
        .await
        .ok()
        .flatten();

        if let Some(maybe_fresh) = fresh
            && let Some(handler) = self.get_sync_handler(&app_instance_id)
        {
            if let Some(fresh_info) = maybe_fresh {
                handler.update_sync_runtime_info(fresh_info);
            }
            if handler.current_sync_runtime_info().connect_state
                == crosspaste_storage::sync::sync_state::DISCONNECTED
            {
                handler.fast_reconnect();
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
