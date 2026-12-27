//! Authoritative registry of devices belonging to the signed-in CrossPaste Cloud account.
//!
//! - Full-syncs `/v1/devices` into SQLite `CloudAccountDeviceEntity` on sign-in and WS reconnect,
//!   preserving user-configured local `allowReceive` flags.
//! - Responds to `/v1/sync/ws` `device` and `presence` frames in real time.
//! - Exposes a live [`CloudDevicesSnapshot`] watch channel for `DevicesService` (`DeviceUiModel`
//!   merging into `LAN` / `CLOUD` / `DUAL` rows) and `PeerRouter`.
//! - Supports cold-start [`Self::find_device`] lookups directly against SQLite without opening
//!   any network connections.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::cloud::{CloudAccountDeviceRecord, SqlCloudSyncStore};
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};
use tokio::task::JoinHandle;
use tracing::warn;

use crate::account::cloud_link::{CloudDeviceEventKind, CloudLink, CloudLinkEvent, CloudLinkState};
use crate::account::session::{CloudSession, CloudSessionState};
use crate::account::types::{CloudDevice, CloudResult};
use crate::concurrency::lock;

/// Domain projection of one device registered under the signed-in CrossPaste Cloud account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAccountDevice {
    pub account_id: String,
    pub app_instance_id: String,
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub last_seen_at: i64,
    pub is_current: bool,
    pub is_owner: bool,
    pub allow_receive: bool,
}

impl From<CloudAccountDeviceRecord> for CloudAccountDevice {
    fn from(r: CloudAccountDeviceRecord) -> Self {
        Self {
            account_id: r.account_id,
            app_instance_id: r.app_instance_id,
            device_id: r.device_id,
            device_name: r.device_name,
            platform: r.platform,
            last_seen_at: r.last_seen_at,
            is_current: r.is_current,
            is_owner: r.is_owner,
            allow_receive: r.allow_receive,
        }
    }
}

/// Live snapshot of account devices, cloud WebSocket link state, and online `app_instance_id`s.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudDevicesSnapshot {
    pub devices: Vec<CloudAccountDevice>,
    pub link_state: CloudLinkState,
    pub presence: HashSet<String>,
}

struct RegistryMemoryState {
    active_account_id: Option<String>,
    presence_version: u64,
    pending_online_device_ids: HashSet<String>,
    devices: Vec<CloudAccountDevice>,
    presence: HashSet<String>,
}

struct RegistryLifecycle {
    session_task: Option<JoinHandle<()>>,
    link_event_task: Option<JoinHandle<()>>,
    link_state_task: Option<JoinHandle<()>>,
    background_refresh_task: Option<JoinHandle<()>>,
    scheduled_refresh_account_id: Option<String>,
    refresh_again_requested: bool,
    self_revocation_task: Option<JoinHandle<()>>,
    self_revocation_account_id: Option<String>,
}

/// Authoritative registry of devices registered under the active CrossPaste Cloud account.
pub struct AccountDeviceRegistry {
    cloud_session: Arc<CloudSession>,
    cloud_link: Arc<CloudLink>,
    cloud_sync_store: Arc<SqlCloudSyncStore>,
    local_app_instance_id: String,
    clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    lifecycle: Mutex<RegistryLifecycle>,
    state_mutex: AsyncMutex<RegistryMemoryState>,
    refresh_mutex: AsyncMutex<()>,
    snapshot_tx: watch::Sender<CloudDevicesSnapshot>,
}

impl AccountDeviceRegistry {
    pub fn new(
        cloud_session: Arc<CloudSession>,
        cloud_link: Arc<CloudLink>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        local_app_instance_id: impl Into<String>,
    ) -> Arc<Self> {
        Self::with_clock(
            cloud_session,
            cloud_link,
            cloud_sync_store,
            local_app_instance_id,
            Arc::new(now_epoch_millis),
        )
    }

    pub fn with_clock(
        cloud_session: Arc<CloudSession>,
        cloud_link: Arc<CloudLink>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        local_app_instance_id: impl Into<String>,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        let initial_link_state = cloud_link.current_state();
        let (snapshot_tx, _) = watch::channel(CloudDevicesSnapshot {
            devices: Vec::new(),
            link_state: initial_link_state,
            presence: HashSet::new(),
        });
        Arc::new(Self {
            cloud_session,
            cloud_link,
            cloud_sync_store,
            local_app_instance_id: local_app_instance_id.into(),
            clock_ms,
            lifecycle: Mutex::new(RegistryLifecycle {
                session_task: None,
                link_event_task: None,
                link_state_task: None,
                background_refresh_task: None,
                scheduled_refresh_account_id: None,
                refresh_again_requested: false,
                self_revocation_task: None,
                self_revocation_account_id: None,
            }),
            state_mutex: AsyncMutex::new(RegistryMemoryState {
                active_account_id: None,
                presence_version: 0,
                pending_online_device_ids: HashSet::new(),
                devices: Vec::new(),
                presence: HashSet::new(),
            }),
            refresh_mutex: AsyncMutex::new(()),
            snapshot_tx,
        })
    }

    pub fn current_snapshot(&self) -> CloudDevicesSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<CloudDevicesSnapshot> {
        self.snapshot_tx.subscribe()
    }

    /// Returns all non-revoked peer devices on the current cloud account excluding this device.
    pub fn active_account_peers(&self) -> Vec<CloudAccountDevice> {
        self.snapshot_tx
            .borrow()
            .devices
            .iter()
            .filter(|d| !d.is_current && d.app_instance_id != self.local_app_instance_id)
            .cloned()
            .collect()
    }

    /// Returns the set of `app_instance_id`s registered under `account_id` (checking live memory
    /// first and falling back to SQLite `CloudAccountDeviceEntity`).
    pub fn account_device_app_instance_ids(&self, account_id: &str) -> HashSet<String> {
        let snapshot = self.snapshot_tx.borrow();
        let in_mem: HashSet<String> = snapshot
            .devices
            .iter()
            .filter(|d| d.account_id == account_id)
            .map(|d| d.app_instance_id.clone())
            .collect();
        if !in_mem.is_empty() {
            return in_mem;
        }
        self.cloud_sync_store
            .account_devices()
            .list_by_account(account_id)
            .unwrap_or_default()
            .into_iter()
            .map(|r| r.app_instance_id)
            .collect()
    }

    /// Starts observing [`CloudSession`], [`CloudLink::subscribe_events`], and
    /// [`CloudLink::subscribe_state`]. Idempotent.
    pub fn start(self: &Arc<Self>) {
        let mut lc = lock(&self.lifecycle);
        if lc.session_task.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }

        let this_session = Arc::clone(self);
        lc.session_task = Some(tokio::spawn(async move {
            let mut rx = this_session.cloud_session.subscribe();
            let mut current_account: Option<String> = None;
            loop {
                let next_account = match &rx.borrow_and_update().state {
                    CloudSessionState::SignedIn { account_id, .. } => Some(account_id.clone()),
                    CloudSessionState::SignedOut => None,
                };
                if next_account != current_account {
                    if let Some(prev) = current_account.as_deref() {
                        this_session.cancel_background_tasks(Some(prev));
                    }
                    current_account = next_account.clone();
                    match next_account {
                        None => this_session.reset_in_memory_state().await,
                        Some(acc) => this_session.bind_account(acc).await,
                    }
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        }));

        let this_events = Arc::clone(self);
        lc.link_event_task = Some(tokio::spawn(async move {
            let mut rx = this_events.cloud_link.subscribe_events();
            loop {
                match rx.recv().await {
                    Ok(event) => this_events.handle_link_event(event).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(acc) = this_events.current_signed_in_account_id() {
                            this_events.schedule_refresh_devices(acc);
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }));

        let this_state = Arc::clone(self);
        lc.link_state_task = Some(tokio::spawn(async move {
            let mut rx = this_state.cloud_link.subscribe_state();
            let mut previous_state = *rx.borrow_and_update();
            loop {
                if rx.changed().await.is_err() {
                    break;
                }
                let next_state = *rx.borrow_and_update();
                match next_state {
                    CloudLinkState::Connected => {
                        {
                            let state = this_state.state_mutex.lock().await;
                            this_state.publish_locked(&state, next_state);
                        }
                        if previous_state != CloudLinkState::Connected
                            && let Some(acc) = this_state.current_signed_in_account_id()
                        {
                            this_state.schedule_refresh_devices(acc);
                        }
                    }
                    CloudLinkState::Disconnected => {
                        let mut state = this_state.state_mutex.lock().await;
                        state.presence_version = state.presence_version.wrapping_add(1);
                        state.pending_online_device_ids.clear();
                        state.presence.clear();
                        this_state.publish_locked(&state, next_state);
                    }
                    CloudLinkState::Connecting => {
                        let state = this_state.state_mutex.lock().await;
                        this_state.publish_locked(&state, next_state);
                    }
                }
                previous_state = next_state;
            }
        }));
    }

    /// Stops background observers and clears in-memory presence. Idempotent.
    pub async fn stop(&self) {
        let tasks = {
            let mut lc = lock(&self.lifecycle);
            lc.scheduled_refresh_account_id = None;
            lc.refresh_again_requested = false;
            lc.self_revocation_account_id = None;
            [
                lc.session_task.take(),
                lc.link_event_task.take(),
                lc.link_state_task.take(),
                lc.background_refresh_task.take(),
                lc.self_revocation_task.take(),
            ]
        };
        for handle in tasks.into_iter().flatten() {
            handle.abort();
            let _ = handle.await;
        }
        let mut state = self.state_mutex.lock().await;
        state.presence_version = state.presence_version.wrapping_add(1);
        state.pending_online_device_ids.clear();
        state.presence.clear();
        self.publish_locked(&state, CloudLinkState::Disconnected);
    }

    /// Triggers an asynchronous, coalesced `/v1/devices` refresh for the active signed-in account.
    pub fn trigger_refresh_now(self: &Arc<Self>) {
        if let Some(account_id) = self.current_signed_in_account_id() {
            self.schedule_refresh_devices(account_id);
        }
    }

    /// Fetches `/v1/devices` via [`CloudSession::refresh_devices`], persists the active set into
    /// `CloudAccountDeviceEntity` (preserving local `allowReceive`), and reconciles online presence.
    pub async fn refresh_devices(&self) -> CloudResult<Vec<CloudAccountDevice>> {
        let _refresh_guard = self.refresh_mutex.lock().await;
        let Some(target_account_id) = self.current_signed_in_account_id() else {
            return CloudResult::SignedOut {
                code: "no_session".to_owned(),
            };
        };
        let version_before = { self.state_mutex.lock().await.presence_version };

        let remote_list = match self.cloud_session.refresh_devices().await {
            CloudResult::Ok(list) => list,
            CloudResult::SignedOut { code } => return CloudResult::SignedOut { code },
            CloudResult::ClockSkew { server_time } => {
                return CloudResult::ClockSkew { server_time };
            }
            CloudResult::Failed(f) => return CloudResult::Failed(f),
        };

        let now_ms = (self.clock_ms)();
        let mut records = Vec::with_capacity(remote_list.devices.len());
        let mut server_online_app_ids = HashSet::new();

        for device in &remote_list.devices {
            let Some(record) = device_to_record(
                device,
                &target_account_id,
                &self.local_app_instance_id,
                now_ms,
            ) else {
                warn!(
                    device_id = %device.device_id,
                    "Skipping /v1/devices entry with blank appInstanceId, deviceId, or platform"
                );
                continue;
            };
            if device.online {
                server_online_app_ids.insert(record.app_instance_id.clone());
            }
            records.push(record);
        }

        let mut state = self.state_mutex.lock().await;
        if self.current_signed_in_account_id().as_deref() != Some(target_account_id.as_str()) {
            return CloudResult::SignedOut {
                code: "account_changed".to_owned(),
            };
        }
        state.active_account_id = Some(target_account_id.clone());

        let store = Arc::clone(&self.cloud_sync_store);
        let acc_clone = target_account_id.clone();
        let persisted = tokio::task::spawn_blocking(move || {
            store
                .account_devices()
                .replace_devices_for_account(&acc_clone, &records, now_ms)?;
            store.account_devices().list_by_account(&acc_clone)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

        let domain_devices: Vec<CloudAccountDevice> = persisted
            .into_iter()
            .map(CloudAccountDevice::from)
            .collect();
        let valid_app_ids: HashSet<String> = domain_devices
            .iter()
            .map(|d| d.app_instance_id.clone())
            .collect();
        let device_id_to_app_id: HashMap<String, String> = domain_devices
            .iter()
            .map(|d| (d.device_id.clone(), d.app_instance_id.clone()))
            .collect();

        let resolved_pending: HashSet<String> = state
            .pending_online_device_ids
            .iter()
            .filter_map(|dev_id| device_id_to_app_id.get(dev_id).cloned())
            .collect();
        state
            .pending_online_device_ids
            .retain(|dev_id| !device_id_to_app_id.contains_key(dev_id));

        let next_presence: HashSet<String> = if state.presence_version == version_before {
            server_online_app_ids
                .union(&resolved_pending)
                .filter(|id| valid_app_ids.contains(*id))
                .cloned()
                .collect()
        } else {
            state
                .presence
                .union(&resolved_pending)
                .filter(|id| valid_app_ids.contains(*id))
                .cloned()
                .collect()
        };

        state.devices = domain_devices.clone();
        state.presence = next_presence;
        self.publish_locked(&state, self.cloud_link.current_state());
        CloudResult::Ok(domain_devices)
    }

    /// Updates the per-peer inbound `allowReceive` flag in `CloudAccountDeviceEntity` and
    /// publishes the updated snapshot.
    pub async fn set_allow_receive(&self, app_instance_id: &str, allow_receive: bool) -> bool {
        let Some(account_id) = self.current_signed_in_account_id() else {
            return false;
        };
        let mut state = self.state_mutex.lock().await;
        let now_ms = (self.clock_ms)();
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.clone();
        let peer = app_instance_id.to_owned();
        let res = tokio::task::spawn_blocking(move || {
            let updated =
                store
                    .account_devices()
                    .update_allow_receive(&acc, &peer, allow_receive, now_ms)?;
            let list = if updated {
                Some(store.account_devices().list_by_account(&acc)?)
            } else {
                None
            };
            Ok::<_, crosspaste_storage::Error>((updated, list))
        })
        .await
        .ok()
        .and_then(Result::ok);

        if let Some((true, Some(rows))) = res {
            if self.current_signed_in_account_id().as_deref() == Some(account_id.as_str()) {
                state.devices = rows.into_iter().map(CloudAccountDevice::from).collect();
                self.publish_locked(&state, self.cloud_link.current_state());
            }
            true
        } else {
            false
        }
    }

    /// Removes all persisted cloud device rows for `account_id` (e.g. on account deletion).
    pub async fn clear_account(&self, account_id: &str) {
        if account_id.trim().is_empty() {
            return;
        }
        let mut state = self.state_mutex.lock().await;
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let _ =
            tokio::task::spawn_blocking(move || store.account_devices().delete_by_account(&acc))
                .await;
        if state.active_account_id.as_deref() == Some(account_id)
            || self.current_signed_in_account_id().as_deref() == Some(account_id)
        {
            state.presence_version = state.presence_version.wrapping_add(1);
            state.pending_online_device_ids.clear();
            state.devices.clear();
            state.presence.clear();
            self.publish_locked(&state, self.cloud_link.current_state());
        }
    }

    /// Cold-start safe lookup by `app_instance_id`: checks live memory first, then falls back
    /// to SQLite for the current account or any historical account row so origin labels resolve
    /// without starting network tasks.
    pub fn find_device(&self, app_instance_id: &str) -> Option<CloudAccountDevice> {
        if app_instance_id.trim().is_empty() {
            return None;
        }
        if let Some(found) = self
            .snapshot_tx
            .borrow()
            .devices
            .iter()
            .find(|d| d.app_instance_id == app_instance_id)
            .cloned()
        {
            return Some(found);
        }
        if let Some(account_id) = self.current_signed_in_account_id()
            && let Ok(Some(record)) = self
                .cloud_sync_store
                .account_devices()
                .get(&account_id, app_instance_id)
        {
            return Some(CloudAccountDevice::from(record));
        }
        self.cloud_sync_store
            .account_devices()
            .find_any_by_app_instance_id(app_instance_id)
            .ok()
            .flatten()
            .map(CloudAccountDevice::from)
    }

    pub(crate) async fn handle_link_event(self: &Arc<Self>, event: CloudLinkEvent) {
        let Some(signed_in_account) = self.current_signed_in_account_id() else {
            return;
        };
        if event.account_id() != signed_in_account {
            return;
        }
        match event {
            CloudLinkEvent::Device {
                event,
                device_id,
                app_instance_id,
                name,
                platform,
                online,
                last_seen_at,
                ..
            } => {
                self.handle_device_event(
                    &signed_in_account,
                    event,
                    device_id,
                    app_instance_id,
                    name,
                    platform,
                    online,
                    last_seen_at,
                )
                .await;
            }
            CloudLinkEvent::PresenceSnapshot {
                online_device_ids,
                online_app_instance_ids,
                ..
            } => {
                self.handle_presence_snapshot(
                    &signed_in_account,
                    online_device_ids,
                    online_app_instance_ids,
                )
                .await;
            }
            CloudLinkEvent::PresenceDelta {
                device_id,
                app_instance_id,
                online,
                last_seen_at,
                ..
            } => {
                self.apply_presence_delta(
                    &signed_in_account,
                    device_id.as_deref(),
                    app_instance_id.as_deref(),
                    online,
                    last_seen_at,
                )
                .await;
            }
            CloudLinkEvent::Seq { .. } | CloudLinkEvent::PlanChanged { .. } => {}
        }
    }

    async fn bind_account(self: &Arc<Self>, account_id: String) {
        {
            let mut state = self.state_mutex.lock().await;
            if state.active_account_id.as_deref() != Some(account_id.as_str()) {
                state.active_account_id = Some(account_id.clone());
                state.presence_version = state.presence_version.wrapping_add(1);
                state.pending_online_device_ids.clear();
                state.presence.clear();
            }
            let store = Arc::clone(&self.cloud_sync_store);
            let acc = account_id.clone();
            let cached =
                tokio::task::spawn_blocking(move || store.account_devices().list_by_account(&acc))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
            state.devices = cached.into_iter().map(CloudAccountDevice::from).collect();
            self.publish_locked(&state, self.cloud_link.current_state());
        }
        self.schedule_refresh_devices(account_id);
    }

    async fn reset_in_memory_state(&self) {
        self.cancel_background_tasks(None);
        let mut state = self.state_mutex.lock().await;
        state.active_account_id = None;
        state.presence_version = state.presence_version.wrapping_add(1);
        state.pending_online_device_ids.clear();
        state.devices.clear();
        state.presence.clear();
        self.publish_locked(&state, CloudLinkState::Disconnected);
    }

    fn schedule_refresh_devices(self: &Arc<Self>, account_id: String) {
        let mut lc = lock(&self.lifecycle);
        if lc
            .background_refresh_task
            .as_ref()
            .is_some_and(|h| !h.is_finished())
            && lc.scheduled_refresh_account_id.as_deref() == Some(account_id.as_str())
        {
            lc.refresh_again_requested = true;
            return;
        }
        if let Some(prev) = lc.background_refresh_task.take() {
            prev.abort();
        }
        lc.scheduled_refresh_account_id = Some(account_id.clone());
        lc.refresh_again_requested = false;
        let this = Arc::clone(self);
        lc.background_refresh_task = Some(tokio::spawn(async move {
            loop {
                if this.current_signed_in_account_id().as_deref() != Some(account_id.as_str()) {
                    break;
                }
                let _ = this.refresh_devices().await;
                let repeat = {
                    let mut lc = lock(&this.lifecycle);
                    if lc.scheduled_refresh_account_id.as_deref() == Some(account_id.as_str())
                        && lc.refresh_again_requested
                    {
                        lc.refresh_again_requested = false;
                        true
                    } else {
                        if lc.scheduled_refresh_account_id.as_deref() == Some(account_id.as_str()) {
                            lc.scheduled_refresh_account_id = None;
                            lc.refresh_again_requested = false;
                        }
                        false
                    }
                };
                if !repeat {
                    break;
                }
            }
        }));
    }

    fn schedule_self_revocation_check(self: &Arc<Self>, account_id: String) {
        let mut lc = lock(&self.lifecycle);
        if lc
            .self_revocation_task
            .as_ref()
            .is_some_and(|h| !h.is_finished())
            && lc.self_revocation_account_id.as_deref() == Some(account_id.as_str())
        {
            return;
        }
        if let Some(prev) = lc.self_revocation_task.take() {
            prev.abort();
        }
        lc.self_revocation_account_id = Some(account_id.clone());
        let this = Arc::clone(self);
        lc.self_revocation_task = Some(tokio::spawn(async move {
            if this.current_signed_in_account_id().as_deref() == Some(account_id.as_str()) {
                let _ = this.cloud_session.force_refresh_access_token().await;
            }
            let mut lc = lock(&this.lifecycle);
            if lc.self_revocation_account_id.as_deref() == Some(account_id.as_str()) {
                lc.self_revocation_account_id = None;
            }
        }));
    }

    fn cancel_background_tasks(&self, only_for_account_id: Option<&str>) {
        let mut lc = lock(&self.lifecycle);
        if only_for_account_id.is_none()
            || lc.scheduled_refresh_account_id.as_deref() == only_for_account_id
        {
            if let Some(h) = lc.background_refresh_task.take() {
                h.abort();
            }
            lc.scheduled_refresh_account_id = None;
            lc.refresh_again_requested = false;
        }
        if only_for_account_id.is_none()
            || lc.self_revocation_account_id.as_deref() == only_for_account_id
        {
            if let Some(h) = lc.self_revocation_task.take() {
                h.abort();
            }
            lc.self_revocation_account_id = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_device_event(
        self: &Arc<Self>,
        account_id: &str,
        event: CloudDeviceEventKind,
        device_id: String,
        app_instance_id: Option<String>,
        name: Option<String>,
        platform: Option<String>,
        online: Option<bool>,
        last_seen_at: Option<i64>,
    ) {
        match event {
            CloudDeviceEventKind::Added => {
                let now_ms = (self.clock_ms)();
                if let (Some(app_id), Some(dev_name), Some(plat)) =
                    (app_instance_id, name, platform)
                {
                    let mut state = self.state_mutex.lock().await;
                    if self.current_signed_in_account_id().as_deref() != Some(account_id) {
                        return;
                    }
                    let record = CloudAccountDeviceRecord {
                        account_id: account_id.to_owned(),
                        app_instance_id: app_id.clone(),
                        device_id,
                        device_name: dev_name,
                        platform: plat,
                        last_seen_at: last_seen_at.unwrap_or(now_ms / 1000).max(0),
                        is_current: app_id == self.local_app_instance_id,
                        is_owner: false,
                        allow_receive: true,
                        updated_at: now_ms,
                    };
                    let store = Arc::clone(&self.cloud_sync_store);
                    let acc = account_id.to_owned();
                    let list = tokio::task::spawn_blocking(move || {
                        store.account_devices().upsert(&record)?;
                        store.account_devices().list_by_account(&acc)
                    })
                    .await
                    .ok()
                    .and_then(Result::ok);
                    if let Some(rows) = list {
                        state.devices = rows.into_iter().map(CloudAccountDevice::from).collect();
                    }
                    if let Some(is_online) = online {
                        state.presence_version = state.presence_version.wrapping_add(1);
                        if is_online {
                            state.presence.insert(app_id);
                        } else {
                            state.presence.remove(&app_id);
                        }
                    }
                    self.publish_locked(&state, self.cloud_link.current_state());
                }
                self.schedule_refresh_devices(account_id.to_owned());
            }
            CloudDeviceEventKind::Renamed => {
                let now_ms = (self.clock_ms)();
                let needs_refresh = {
                    let mut state = self.state_mutex.lock().await;
                    if self.current_signed_in_account_id().as_deref() != Some(account_id) {
                        return;
                    }
                    let existing = self
                        .find_stored_record(
                            account_id,
                            Some(&device_id),
                            app_instance_id.as_deref(),
                        )
                        .await;
                    if let (Some(mut rec), Some(new_name)) =
                        (existing, name.filter(|n| !n.trim().is_empty()))
                    {
                        let target_app_id = rec.app_instance_id.clone();
                        rec.device_name = new_name;
                        if let Some(seen) = last_seen_at {
                            rec.last_seen_at = seen.max(0);
                        }
                        rec.updated_at = now_ms;
                        let store = Arc::clone(&self.cloud_sync_store);
                        let acc = account_id.to_owned();
                        if let Some(rows) = tokio::task::spawn_blocking(move || {
                            store.account_devices().upsert(&rec)?;
                            store.account_devices().list_by_account(&acc)
                        })
                        .await
                        .ok()
                        .and_then(Result::ok)
                        {
                            state.devices =
                                rows.into_iter().map(CloudAccountDevice::from).collect();
                            if let Some(is_online) = online {
                                state.presence_version = state.presence_version.wrapping_add(1);
                                if is_online {
                                    state.presence.insert(target_app_id);
                                } else {
                                    state.presence.remove(&target_app_id);
                                }
                            }
                            self.publish_locked(&state, self.cloud_link.current_state());
                        }
                        false
                    } else {
                        true
                    }
                };
                if needs_refresh {
                    self.schedule_refresh_devices(account_id.to_owned());
                }
            }
            CloudDeviceEventKind::Revoked => {
                let is_self_revoked = {
                    let mut state = self.state_mutex.lock().await;
                    if self.current_signed_in_account_id().as_deref() != Some(account_id) {
                        return;
                    }
                    let existing = self
                        .find_stored_record(
                            account_id,
                            Some(&device_id),
                            app_instance_id.as_deref(),
                        )
                        .await;
                    let revoked_app_id = app_instance_id
                        .clone()
                        .or_else(|| existing.as_ref().map(|r| r.app_instance_id.clone()));
                    let store = Arc::clone(&self.cloud_sync_store);
                    let acc = account_id.to_owned();
                    let dev_id = device_id.clone();
                    let app_id_clone = revoked_app_id.clone();
                    let rows = tokio::task::spawn_blocking(move || {
                        let _ = store.account_devices().delete_by_device_id(&acc, &dev_id);
                        if let Some(ref aid) = app_id_clone {
                            let _ = store.account_devices().delete_by_app_instance_id(&acc, aid);
                        }
                        store.account_devices().list_by_account(&acc)
                    })
                    .await
                    .ok()
                    .and_then(Result::ok);
                    state.presence_version = state.presence_version.wrapping_add(1);
                    state.pending_online_device_ids.remove(&device_id);
                    if let Some(ref aid) = revoked_app_id {
                        state.presence.remove(aid);
                    }
                    if let Some(rows) = rows {
                        state.devices = rows.into_iter().map(CloudAccountDevice::from).collect();
                    }
                    self.publish_locked(&state, self.cloud_link.current_state());
                    existing.as_ref().is_some_and(|r| r.is_current)
                        || revoked_app_id.as_deref() == Some(self.local_app_instance_id.as_str())
                };
                if is_self_revoked {
                    self.schedule_self_revocation_check(account_id.to_owned());
                }
            }
            CloudDeviceEventKind::Online => {
                self.apply_presence_delta(
                    account_id,
                    Some(&device_id),
                    app_instance_id.as_deref(),
                    true,
                    last_seen_at,
                )
                .await;
            }
            CloudDeviceEventKind::Offline => {
                self.apply_presence_delta(
                    account_id,
                    Some(&device_id),
                    app_instance_id.as_deref(),
                    false,
                    last_seen_at,
                )
                .await;
            }
            CloudDeviceEventKind::Unknown => {}
        }
    }

    async fn handle_presence_snapshot(
        self: &Arc<Self>,
        account_id: &str,
        online_device_ids: HashSet<String>,
        online_app_instance_ids: HashSet<String>,
    ) {
        let needs_refresh = {
            let mut state = self.state_mutex.lock().await;
            if self.current_signed_in_account_id().as_deref() != Some(account_id) {
                return;
            }
            let store = Arc::clone(&self.cloud_sync_store);
            let acc = account_id.to_owned();
            let persisted =
                tokio::task::spawn_blocking(move || store.account_devices().list_by_account(&acc))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
            let device_id_to_app_id: HashMap<String, String> = persisted
                .iter()
                .map(|r| (r.device_id.clone(), r.app_instance_id.clone()))
                .collect();
            let known_app_ids: HashSet<String> = persisted
                .iter()
                .map(|r| r.app_instance_id.clone())
                .collect();

            let mut resolved_online = HashSet::new();
            let mut missing_known = false;

            for app_id in online_app_instance_ids {
                if !known_app_ids.contains(&app_id) {
                    missing_known = true;
                }
                resolved_online.insert(app_id);
            }
            state.pending_online_device_ids.clear();
            for dev_id in online_device_ids {
                if let Some(mapped) = device_id_to_app_id.get(&dev_id) {
                    resolved_online.insert(mapped.clone());
                } else {
                    state.pending_online_device_ids.insert(dev_id);
                    missing_known = true;
                }
            }
            state.presence_version = state.presence_version.wrapping_add(1);
            state.presence = resolved_online;
            self.publish_locked(&state, self.cloud_link.current_state());
            missing_known
        };
        if needs_refresh {
            self.schedule_refresh_devices(account_id.to_owned());
        }
    }

    async fn apply_presence_delta(
        self: &Arc<Self>,
        account_id: &str,
        device_id: Option<&str>,
        app_instance_id: Option<&str>,
        online: bool,
        last_seen_at: Option<i64>,
    ) {
        let now_ms = (self.clock_ms)();
        let needs_refresh = {
            let mut state = self.state_mutex.lock().await;
            if self.current_signed_in_account_id().as_deref() != Some(account_id) {
                return;
            }
            let existing = self
                .find_stored_record(account_id, device_id, app_instance_id)
                .await;
            let resolved_app_id = app_instance_id
                .map(str::to_owned)
                .or_else(|| existing.as_ref().map(|r| r.app_instance_id.clone()));

            if let Some(app_id) = resolved_app_id {
                state.presence_version = state.presence_version.wrapping_add(1);
                if online {
                    state.presence.insert(app_id);
                } else {
                    state.presence.remove(&app_id);
                }
                let missing = if let Some(mut rec) = existing {
                    let next_last_seen = match last_seen_at.filter(|&ts| ts > 0) {
                        Some(ts) => rec.last_seen_at.max(ts),
                        None if !online => rec.last_seen_at.max(now_ms / 1000),
                        None => rec.last_seen_at,
                    };
                    if next_last_seen != rec.last_seen_at {
                        rec.last_seen_at = next_last_seen;
                        rec.updated_at = now_ms;
                        let store = Arc::clone(&self.cloud_sync_store);
                        let acc = account_id.to_owned();
                        if let Some(rows) = tokio::task::spawn_blocking(move || {
                            store.account_devices().upsert(&rec)?;
                            store.account_devices().list_by_account(&acc)
                        })
                        .await
                        .ok()
                        .and_then(Result::ok)
                        {
                            state.devices =
                                rows.into_iter().map(CloudAccountDevice::from).collect();
                        }
                    }
                    false
                } else {
                    online
                };
                self.publish_locked(&state, self.cloud_link.current_state());
                missing
            } else if let Some(dev_id) = device_id {
                state.presence_version = state.presence_version.wrapping_add(1);
                if online {
                    state.pending_online_device_ids.insert(dev_id.to_owned());
                    true
                } else {
                    state.pending_online_device_ids.remove(dev_id);
                    false
                }
            } else {
                false
            }
        };
        if needs_refresh {
            self.schedule_refresh_devices(account_id.to_owned());
        }
    }

    async fn find_stored_record(
        &self,
        account_id: &str,
        device_id: Option<&str>,
        app_instance_id: Option<&str>,
    ) -> Option<CloudAccountDeviceRecord> {
        let store = Arc::clone(&self.cloud_sync_store);
        let acc = account_id.to_owned();
        let dev_id = device_id.map(str::to_owned);
        let app_id = app_instance_id.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            if let Some(ref aid) = app_id
                && !aid.trim().is_empty()
                && let Ok(Some(found)) = store.account_devices().get(&acc, aid)
            {
                return Some(found);
            }
            if let Some(ref did) = dev_id
                && !did.trim().is_empty()
                && let Ok(list) = store.account_devices().list_by_account(&acc)
            {
                return list.into_iter().find(|r| r.device_id == *did);
            }
            None
        })
        .await
        .ok()
        .flatten()
    }

    fn current_signed_in_account_id(&self) -> Option<String> {
        self.cloud_session.current_account_id()
    }

    fn publish_locked(&self, state: &RegistryMemoryState, link_state: CloudLinkState) {
        self.snapshot_tx.send_replace(CloudDevicesSnapshot {
            devices: state.devices.clone(),
            link_state,
            presence: state.presence.clone(),
        });
    }
}

fn device_to_record(
    device: &CloudDevice,
    account_id: &str,
    local_app_instance_id: &str,
    updated_at_ms: i64,
) -> Option<CloudAccountDeviceRecord> {
    let app_id = device.app_instance_id.trim();
    let platform = device.platform.trim();
    if app_id.is_empty() || platform.is_empty() || device.device_id.trim().is_empty() {
        return None;
    }
    let name = if device.name.trim().is_empty() {
        app_id.to_owned()
    } else {
        device.name.clone()
    };
    Some(CloudAccountDeviceRecord {
        account_id: account_id.to_owned(),
        app_instance_id: app_id.to_owned(),
        device_id: device.device_id.clone(),
        device_name: name,
        platform: platform.to_owned(),
        last_seen_at: device.last_seen_at.unwrap_or(0).max(0),
        is_current: device.is_current || app_id == local_app_instance_id,
        is_owner: device.is_owner,
        allow_receive: true,
        updated_at: updated_at_ms,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_storage::Database;

    use super::*;
    use crate::account::client::{BoxFuture, CloudAccountClient};
    use crate::account::cloud_link::{CloudLinkConfig, CloudLinkEvent};
    use crate::account::content_key::{CloudContentKey, InMemoryCloudContentKeyStore};
    use crate::account::device_key::CloudDeviceKey;
    use crate::account::session::CloudSessionStore;
    use crate::account::sync_api::CloudSyncApi;
    use crate::account::sync_models::{
        CloudItem, CloudItemCompleteResponse, CloudItemDownloadsResponse, CloudItemPage,
        CloudItemUpsertRequest, CloudItemUpsertResponse, CloudManifestPatchRequest,
        CloudManifestPatchResponse, CloudWebSocketSession,
    };
    use crate::account::types::{
        AccessToken, AuthSessionResponse, CloudAccount, CloudDeviceList, CloudFailure, CloudPlan,
        CloudQuota, ContentKeyResponse, DeviceTokenRequest, EmailCodeStartRequest,
        EmailCodeStartResponse, EmailCodeVerifyRequest, PluginAssertionRequest,
        PluginAssertionResponse, StoredCloudSession,
    };
    use crate::app_info_factory::create_app_info;

    struct MemSessionStore(Mutex<Option<StoredCloudSession>>);
    impl CloudSessionStore for MemSessionStore {
        fn load(&self) -> Option<StoredCloudSession> {
            self.0.lock().unwrap().clone()
        }
        fn save(&self, session: StoredCloudSession) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(session);
            Ok(())
        }
        fn clear(&self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    struct StubAccountClient {
        devices: Mutex<Vec<CloudDevice>>,
    }

    impl CloudAccountClient for StubAccountClient {
        fn start_email_code<'a>(
            &'a self,
            _req: &'a EmailCodeStartRequest,
        ) -> BoxFuture<'a, CloudResult<EmailCodeStartResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn verify_email_code<'a>(
            &'a self,
            _req: &'a EmailCodeVerifyRequest,
        ) -> BoxFuture<'a, CloudResult<AuthSessionResponse>> {
            Box::pin(async {
                CloudResult::Ok(AuthSessionResponse {
                    account_id: "acc-1".into(),
                    device_id: "dev-self".into(),
                    is_new_account: false,
                    token: AccessToken {
                        access_token: "jwt-1".into(),
                        expires_in: 3600,
                        plan: CloudPlan::CloudMonthly,
                        quota: CloudQuota::default(),
                    },
                })
            })
        }
        fn device_token<'a>(
            &'a self,
            _req: &'a DeviceTokenRequest,
        ) -> BoxFuture<'a, CloudResult<AccessToken>> {
            Box::pin(async {
                CloudResult::Ok(AccessToken {
                    access_token: "jwt-1".into(),
                    expires_in: 3600,
                    plan: CloudPlan::CloudMonthly,
                    quota: CloudQuota::default(),
                })
            })
        }
        fn get_account<'a>(&'a self, _token: &'a str) -> BoxFuture<'a, CloudResult<CloudAccount>> {
            Box::pin(async {
                CloudResult::Ok(CloudAccount {
                    account_id: "acc-1".into(),
                    plan: CloudPlan::CloudMonthly,
                    entitlement_ends_at: None,
                    entitlements: Vec::new(),
                    quota: CloudQuota::default(),
                    used_bytes: 0,
                    identities: Vec::new(),
                    created_at: 0,
                    can_delete_account: true,
                })
            })
        }
        fn get_content_key<'a>(
            &'a self,
            _token: &'a str,
        ) -> BoxFuture<'a, CloudResult<ContentKeyResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_devices<'a>(
            &'a self,
            _token: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudDeviceList>> {
            let list = self.devices.lock().unwrap().clone();
            Box::pin(async move {
                CloudResult::Ok(CloudDeviceList {
                    devices: list,
                    can_manage_devices: true,
                    max_devices: 5,
                })
            })
        }
        fn remove_device<'a>(
            &'a self,
            _token: &'a str,
            _device_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn delete_account<'a>(&'a self, _token: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn issue_plugin_assertion<'a>(
            &'a self,
            _token: &'a str,
            _req: &'a PluginAssertionRequest,
        ) -> BoxFuture<'a, CloudResult<PluginAssertionResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
    }

    struct IdleSyncApi;
    impl CloudSyncApi for IdleSyncApi {
        fn base_url(&self) -> &str {
            "http://mock"
        }
        fn get_content_key(&self) -> BoxFuture<'_, CloudResult<CloudContentKey>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn list_items(
            &self,
            _after: i64,
            _limit: usize,
        ) -> BoxFuture<'_, CloudResult<CloudItemPage>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<CloudItem>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn put_item<'a>(
            &'a self,
            _item_id: &'a str,
            _request: &'a CloudItemUpsertRequest,
        ) -> BoxFuture<'a, CloudResult<CloudItemUpsertResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn patch_item_manifest<'a>(
            &'a self,
            _item_id: &'a str,
            _request: &'a CloudManifestPatchRequest,
        ) -> BoxFuture<'a, CloudResult<CloudManifestPatchResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn complete_item<'a>(
            &'a self,
            _item_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudItemCompleteResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_item_downloads<'a>(
            &'a self,
            _item_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudItemDownloadsResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn delete_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn open_sync_websocket(
            &self,
        ) -> BoxFuture<'_, CloudResult<Arc<dyn CloudWebSocketSession>>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
    }

    fn make_cloud_device(device_id: &str, app_id: &str, name: &str, online: bool) -> CloudDevice {
        CloudDevice {
            device_id: device_id.into(),
            app_instance_id: app_id.into(),
            name: name.into(),
            platform: "windows".into(),
            client_version: None,
            created_at: 100,
            last_seen_at: Some(200),
            online,
            is_current: app_id == "app-self",
            is_owner: app_id == "app-self",
            can_remove: false,
        }
    }

    #[tokio::test]
    async fn refresh_preserves_allow_receive_and_realtime_ws_updates_snapshot() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let store = Arc::new(SqlCloudSyncStore::new(db));
        let client = Arc::new(StubAccountClient {
            devices: Mutex::new(vec![
                make_cloud_device("dev-self", "app-self", "My Mac", true),
                make_cloud_device("dev-peer", "app-peer", "Work PC", true),
            ]),
        });
        let session = CloudSession::new(
            create_app_info("app-self".into()),
            client.clone(),
            CloudDeviceKey::new(Arc::new(SecureKeyPair::generate())),
            Arc::new(MemSessionStore(Mutex::new(None))),
            Arc::new(InMemoryCloudContentKeyStore::default()),
        );
        assert!(matches!(
            session
                .verify_email_code("u@example.com", "c1", "123456")
                .await,
            CloudResult::Ok(())
        ));

        let link = CloudLink::new(
            session.clone(),
            Arc::new(IdleSyncApi),
            CloudLinkConfig::default(),
        );
        let registry = AccountDeviceRegistry::new(session.clone(), link, store.clone(), "app-self");

        // Full refresh populates SQLite and in-memory snapshot.
        assert!(matches!(
            registry.refresh_devices().await,
            CloudResult::Ok(_)
        ));
        assert_eq!(registry.current_snapshot().devices.len(), 2);
        assert!(registry.current_snapshot().presence.contains("app-peer"));

        // Toggle allowReceive = false and confirm subsequent full refresh preserves it.
        assert!(registry.set_allow_receive("app-peer", false).await);
        assert!(
            !registry
                .find_device("app-peer")
                .expect("peer present")
                .allow_receive
        );
        assert!(matches!(
            registry.refresh_devices().await,
            CloudResult::Ok(_)
        ));
        assert!(
            !registry
                .find_device("app-peer")
                .expect("peer still present")
                .allow_receive,
            "full /v1/devices refresh must preserve local allowReceive=false"
        );

        // Real-time WS presence delta flips peer offline immediately.
        registry
            .handle_link_event(CloudLinkEvent::PresenceDelta {
                account_id: "acc-1".into(),
                device_id: Some("dev-peer".into()),
                app_instance_id: Some("app-peer".into()),
                online: false,
                last_seen_at: Some(999),
            })
            .await;
        assert!(!registry.current_snapshot().presence.contains("app-peer"));

        // Real-time WS device renamed updates persisted row & snapshot without waiting for HTTP.
        registry
            .handle_link_event(CloudLinkEvent::Device {
                account_id: "acc-1".into(),
                event: CloudDeviceEventKind::Renamed,
                device_id: "dev-peer".into(),
                app_instance_id: Some("app-peer".into()),
                name: Some("Studio PC".into()),
                platform: Some("windows".into()),
                online: Some(true),
                last_seen_at: Some(1000),
            })
            .await;
        assert_eq!(
            registry.find_device("app-peer").unwrap().device_name,
            "Studio PC"
        );
        assert!(registry.current_snapshot().presence.contains("app-peer"));

        // Cold-start find_device fallback reads SQLite even on a fresh registry before refresh.
        let cold_registry = AccountDeviceRegistry::new(
            session,
            CloudLink::new(
                CloudSession::new(
                    create_app_info("app-self".into()),
                    client,
                    CloudDeviceKey::new(Arc::new(SecureKeyPair::generate())),
                    Arc::new(MemSessionStore(Mutex::new(None))),
                    Arc::new(InMemoryCloudContentKeyStore::default()),
                ),
                Arc::new(IdleSyncApi),
                CloudLinkConfig::default(),
            ),
            store,
            "app-self",
        );
        assert_eq!(
            cold_registry.find_device("app-peer").unwrap().device_name,
            "Studio PC"
        );
    }
}
