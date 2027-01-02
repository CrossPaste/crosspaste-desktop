//! Stateful [`DevicesService`] coordinating device snapshots, discovery, manual device
//! addition, blacklist mutations, and Pairing v3 / QR sessions.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use crosspaste_app::config::{BlacklistEntry, ConfigManager};
use crosspaste_app::device::{device_id, device_name, is_same_app_instance_id, is_self_sync_info};
use crosspaste_app::net::client_api::sync::SyncClientApi;
use crosspaste_app::net::manual_add::{ManualAddFetchOutcome, fetch_and_prepare_manual_add};
use crosspaste_app::net::mdns::MdnsDiscovery;
use crosspaste_app::net::sync_api::VersionRelation;
use crosspaste_app::net::{
    HostAndPort, is_valid_host as app_is_valid_host, normalize_host as app_normalize_host,
};
use crosspaste_app::pairing::acceptance_window::{
    DEFAULT_WINDOW_DURATION_MILLIS, WindowOpenSource,
};
use crosspaste_app::pairing::protocol_service::PairingProtocolV3Service;
use crosspaste_app::pairing::qr_token_service::QrTokenService;
use crosspaste_app::pairing::session_state::PairingSessionState as AppPairingSessionState;
use crosspaste_app::platform_utils::platform;
use crosspaste_app::secure::SecureStore;
use crosspaste_app::sync::sync_manager::{
    ManualPairedOutcome, ManualPairedTargetMode, SyncManager, UpsertUnpairedOutcome,
};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::exception::StandardErrorCode;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::error::UiError;
use crate::i18n::LocalizationService;
use crate::model::ConnectedDeviceViewModel;
use crate::network_profile::NetworkProfileService;
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

use super::helpers::{
    StickyDeviceGroups, filter_connected_sync_targets, filter_nearby_devices,
    is_legacy_transport_state, map_pin_result, map_refresh_result, map_start_result,
    merge_device_ui_models, resolve_origin_device_display_name, sync_info_to_nearby_vm,
};
use super::models::{
    AddDeviceOutcome, CloudDeviceSource, CloudDevicesState, DeviceConnectState, DevicePlatformKind,
    DeviceUiModel, DevicesListener, DevicesSnapshot, DevicesSubscriptionHandle,
    EmptyCloudDeviceSource, LocalDeviceViewModel, NearbyDeviceViewModel, PairingSessionViewModel,
    PairingV3Recovery, PairingV3UiError, PairingV3UiResult,
};

/// Minimum visible execution time for a manual per-device refresh
/// (matches Kotlin `DeviceActionButton.kt` `ensureMinExecutionTimeForCallback(2000L)`).
const MIN_MANUAL_REFRESH_DURATION: Duration = Duration::from_millis(2_000);

/// Duration for the "device blocked" info toast (matches Kotlin `NearbyDeviceActions.kt`).
const DEVICE_BLOCKED_NOTIFICATION_DURATION_MS: u64 = 5_000;

/// Presentation service backing the Devices screen, detail screens, and Pairing v3 dialog.
pub struct DevicesService {
    app_info: AppInfo,
    app_version: String,
    server_port: watch::Receiver<u16>,
    show_pairing_code_rx: watch::Receiver<u64>,
    sync_manager: Arc<SyncManager>,
    cloud_source: Arc<dyn CloudDeviceSource>,
    secure_store: Arc<SecureStore>,
    discovery: Option<Arc<MdnsDiscovery>>,
    config_manager: Arc<ConfigManager>,
    sync_client_api: Arc<SyncClientApi>,
    pairing_service: Arc<PairingProtocolV3Service>,
    qr_token_service: Arc<QrTokenService>,
    localization: Arc<LocalizationService>,
    notifications: Arc<NotificationService>,
    network_profile: Arc<NetworkProfileService>,
    runtime: Handle,
    revision: AtomicU64,
    snapshot_tx: watch::Sender<DevicesSnapshot>,
    host_cancel_tx: watch::Sender<bool>,
    lifecycle_gate: RwLock<bool>,
    sticky_groups: Mutex<StickyDeviceGroups>,
    blacklist_lock: Mutex<()>,
    watcher_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl DevicesService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_info: AppInfo,
        app_version: impl Into<String>,
        server_port: watch::Receiver<u16>,
        show_pairing_code_rx: watch::Receiver<u64>,
        sync_manager: Arc<SyncManager>,
        secure_store: Arc<SecureStore>,
        discovery: Option<Arc<MdnsDiscovery>>,
        config_manager: Arc<ConfigManager>,
        sync_client_api: Arc<SyncClientApi>,
        pairing_service: Arc<PairingProtocolV3Service>,
        qr_token_service: Arc<QrTokenService>,
        localization: Arc<LocalizationService>,
        notifications: Arc<NotificationService>,
        network_profile: Arc<NetworkProfileService>,
        runtime: Handle,
    ) -> Arc<Self> {
        Self::new_with_cloud_source(
            app_info,
            app_version,
            server_port,
            show_pairing_code_rx,
            sync_manager,
            Arc::new(EmptyCloudDeviceSource),
            secure_store,
            discovery,
            config_manager,
            sync_client_api,
            pairing_service,
            qr_token_service,
            localization,
            notifications,
            network_profile,
            runtime,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_cloud_source(
        app_info: AppInfo,
        app_version: impl Into<String>,
        server_port: watch::Receiver<u16>,
        show_pairing_code_rx: watch::Receiver<u64>,
        sync_manager: Arc<SyncManager>,
        cloud_source: Arc<dyn CloudDeviceSource>,
        secure_store: Arc<SecureStore>,
        discovery: Option<Arc<MdnsDiscovery>>,
        config_manager: Arc<ConfigManager>,
        sync_client_api: Arc<SyncClientApi>,
        pairing_service: Arc<PairingProtocolV3Service>,
        qr_token_service: Arc<QrTokenService>,
        localization: Arc<LocalizationService>,
        notifications: Arc<NotificationService>,
        network_profile: Arc<NetworkProfileService>,
        runtime: Handle,
    ) -> Arc<Self> {
        let app_version = app_version.into();
        let initial_cloud_state = cloud_source.current_state();
        let initial_sync_cfg = config_manager.current().sync;
        let initial_local = Self::build_local_device(
            &app_info,
            &app_version,
            *server_port.borrow(),
            &initial_cloud_state,
            &initial_sync_cfg,
        );
        let initial_window = *pairing_service.acceptance_window().subscribe().borrow();
        let initial_show_seq = *show_pairing_code_rx.borrow();
        let initial_qr = qr_token_service.current_state();
        let initial_snapshot = DevicesSnapshot {
            revision: 0,
            local_device: initial_local,
            online_devices: Vec::new(),
            offline_devices: Vec::new(),
            nearby_devices: Vec::new(),
            blocked_devices: Vec::new(),
            searching_nearby: discovery.as_ref().is_some_and(|d| d.is_searching()),
            unverified_device: None,
            pairing_sessions: Vec::new(),
            acceptance_open_until: initial_window.open_until,
            acceptance_locked: initial_window.locked,
            show_pairing_code_seq: initial_show_seq,
            qr_code_payload: initial_qr.payload,
            qr_code_expires_at: initial_qr.expires_at,
        };
        let (snapshot_tx, _) = watch::channel(initial_snapshot);
        let (host_cancel_tx, _) = watch::channel(false);
        let service = Arc::new(Self {
            app_info,
            app_version,
            server_port,
            show_pairing_code_rx,
            sync_manager,
            cloud_source,
            secure_store,
            discovery,
            config_manager,
            sync_client_api,
            pairing_service,
            qr_token_service,
            localization,
            notifications,
            network_profile,
            runtime,
            revision: AtomicU64::new(0),
            snapshot_tx,
            host_cancel_tx,
            lifecycle_gate: RwLock::new(true),
            sticky_groups: Mutex::new(StickyDeviceGroups::default()),
            blacklist_lock: Mutex::new(()),
            watcher_task: Mutex::new(None),
        });
        // Subscribe to upstream channels before the initial recompute so no transition
        // between reading and watching is missed, and `send_replace` retains the snapshot
        // even before the first UI listener attaches.
        service.start_watcher();
        service.recompute_and_publish();
        service
    }

    fn build_local_device(
        app_info: &AppInfo,
        app_version: &str,
        port: u16,
        cloud_state: &CloudDevicesState,
        sync_cfg: &crosspaste_app::config::SyncConfig,
    ) -> LocalDeviceViewModel {
        let plat = platform();
        LocalDeviceViewModel {
            app_instance_id: app_info.app_instance_id.clone(),
            device_name: device_name(),
            user_name: app_info.user_name.clone(),
            app_version: app_version.to_owned(),
            device_id: device_id(),
            platform_kind: DevicePlatformKind::from_platform(plat),
            platform_display_name: plat.display_name().to_owned(),
            platform_version: plat.version.clone(),
            arch: plat.arch.clone(),
            port,
            cloud_entitled: cloud_state.signed_in && cloud_state.has_cloud_entitlement,
            cloud_link_state: cloud_state.link_state,
            cloud_allow_send: sync_cfg.effective_cloud_allow_send(),
            cloud_allow_receive: sync_cfg.effective_cloud_allow_receive(),
        }
    }

    fn start_watcher(self: &Arc<Self>) {
        let service = Arc::downgrade(self);
        let mut runtime_infos_rx = self.sync_manager.subscribe_real_time_sync_runtime_infos();
        let mut ignore_verify_rx = self.sync_manager.subscribe_ignore_verify();
        let mut transport_rev_rx = self.secure_store.subscribe_transport_revision();
        let mut config_rx = self.config_manager.subscribe();
        let mut port_rx = self.server_port.clone();
        let mut show_pairing_code_rx = self.show_pairing_code_rx.clone();
        let mut sessions_rx = self.pairing_service.session_store().subscribe_ui_sessions();
        let mut acceptance_rx = self.pairing_service.acceptance_window().subscribe();
        let mut qr_rx = self.qr_token_service.subscribe();
        let mut nearby_rx = self.discovery.as_ref().map(|d| d.nearby_devices());
        let mut searching_rx = self.discovery.as_ref().map(|d| d.subscribe_searching());
        let mut cloud_rx = self.cloud_source.subscribe();

        let task = self.runtime.spawn(async move {
            loop {
                tokio::select! {
                    res = runtime_infos_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = ignore_verify_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = transport_rev_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = config_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = port_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = show_pairing_code_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = sessions_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = acceptance_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = qr_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = async {
                        if let Some(rx) = nearby_rx.as_mut() {
                            rx.changed().await
                        } else {
                            std::future::pending().await
                        }
                    } => {
                        if res.is_err() { nearby_rx = None; }
                    }
                    res = async {
                        if let Some(rx) = searching_rx.as_mut() {
                            rx.changed().await
                        } else {
                            std::future::pending().await
                        }
                    } => {
                        if res.is_err() { searching_rx = None; }
                    }
                    res = async {
                        if let Some(rx) = cloud_rx.as_mut() {
                            rx.changed().await
                        } else {
                            std::future::pending().await
                        }
                    } => {
                        if res.is_err() { cloud_rx = None; }
                    }
                }
                let Some(service) = service.upgrade() else {
                    break;
                };
                service.recompute_and_publish();
            }
        });
        *self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(task);
    }

    pub fn stop(&self) {
        // Signal cancellation first so any in-flight `block_on` call holding `lifecycle_gate.read()`
        // exits promptly instead of stalling shutdown, and all active subscribers terminate.
        let _ = self.host_cancel_tx.send_replace(true);
        *self
            .lifecycle_gate
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = false;
        self.qr_token_service.stop();
        let pairing = self.pairing_service.clone();
        self.runtime.spawn(async move {
            pairing.cancel_active_qr_sessions().await;
        });
        if let Some(task) = self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
    }

    /// Computes the live merged [`DeviceUiModel`] list across LAN pairings and cloud-account
    /// devices without relying on watch lag.
    pub fn current_devices(&self) -> Vec<DeviceUiModel> {
        let cloud_state = self.cloud_source.current_state();
        self.current_devices_with_cloud_state(&cloud_state)
    }

    fn current_devices_with_cloud_state(
        &self,
        cloud_state: &CloudDevicesState,
    ) -> Vec<DeviceUiModel> {
        let local_device_id = self.sync_manager.local_device_id();
        let runtime_infos = self.sync_manager.current_real_time_sync_runtime_infos();
        let handlers = self.sync_manager.get_sync_handlers();
        let lan_entries: Vec<_> = runtime_infos
            .into_iter()
            .map(|info| {
                let version_relation = handlers
                    .get(&info.app_instance_id)
                    .map(|h| h.current_version_relation())
                    .unwrap_or(VersionRelation::EqualTo);
                let min_transport_version = self
                    .secure_store
                    .peer_min_transport_version(&info.app_instance_id)
                    .ok();
                (info, version_relation, min_transport_version)
            })
            .collect();
        merge_device_ui_models(
            &lan_entries,
            cloud_state,
            &self.app_info.app_instance_id,
            &local_device_id,
        )
    }

    /// Computes a lightweight merged [`DeviceUiModel`] list from in-memory LAN runtime infos and
    /// an already-loaded cloud state without cloning the sync handler map or reading per-peer
    /// [`SecureStore`] transport metadata.
    fn current_devices_lightweight_with_cloud_state(
        &self,
        cloud_state: &CloudDevicesState,
    ) -> Vec<DeviceUiModel> {
        let local_device_id = self.sync_manager.local_device_id();
        let lan_entries: Vec<_> = self
            .sync_manager
            .current_real_time_sync_runtime_infos()
            .into_iter()
            .map(|info| (info, VersionRelation::EqualTo, None))
            .collect();
        merge_device_ui_models(
            &lan_entries,
            cloud_state,
            &self.app_info.app_instance_id,
            &local_device_id,
        )
    }

    fn current_devices_lightweight(&self) -> Vec<DeviceUiModel> {
        let cloud_state = self.cloud_source.current_state();
        self.current_devices_lightweight_with_cloud_state(&cloud_state)
    }

    /// Resolves a peer device by `app_instance_id` across LAN, Cloud, and Dual channels.
    pub fn find_device(&self, app_instance_id: &str) -> Option<DeviceUiModel> {
        let mut device = self
            .current_devices_lightweight()
            .into_iter()
            .find(|device| device.app_instance_id == app_instance_id)?;
        if let Some(lan) = device.lan.as_mut() {
            if let Some(handler) = self.sync_manager.get_sync_handler(app_instance_id) {
                lan.version_relation = handler.current_version_relation().into();
            }
            lan.is_legacy_transport = self
                .secure_store
                .peer_min_transport_version(app_instance_id)
                .ok()
                .is_some_and(|version| is_legacy_transport_state(lan.connect_state, version));
        }
        Some(device)
    }

    /// Resolves a human-readable origin device display name for `app_instance_id` across local
    /// and remote LAN/Cloud/Dual devices (with cold-start DAO fallback for historical cloud peers).
    pub fn resolve_origin_display_name(&self, app_instance_id: &str) -> Option<String> {
        let port = *self.server_port.borrow();
        let cloud_state = self.cloud_source.current_state();
        let sync_cfg = self.config_manager.current().sync;
        let local_device = Self::build_local_device(
            &self.app_info,
            &self.app_version,
            port,
            &cloud_state,
            &sync_cfg,
        );
        let devices = self.current_devices_lightweight();
        resolve_origin_device_display_name(app_instance_id, &local_device, &devices).or_else(|| {
            self.cloud_source
                .find_device(app_instance_id)
                .map(|device| device.device_name)
        })
    }

    /// Returns currently reachable devices available as "Sync to" targets via [`DeviceUiModel`].
    ///
    /// Keeps LAN-online devices (including dual-channel peers reachable over LAN) and only
    /// includes peers reachable solely via CrossPaste Cloud when cloud sending is active.
    pub fn connected_devices(&self) -> Vec<ConnectedDeviceViewModel> {
        let cloud_state = self.cloud_source.current_state();
        let cloud_allow_send = cloud_state.has_cloud_entitlement
            && self
                .config_manager
                .current()
                .sync
                .effective_cloud_allow_send();
        let devices = self.current_devices_lightweight_with_cloud_state(&cloud_state);
        filter_connected_sync_targets(devices, cloud_allow_send)
    }

    /// Returns `true` when any known peer device (LAN or Cloud) is an Apple device.
    pub fn has_apple_peer(&self) -> bool {
        self.current_devices_lightweight()
            .iter()
            .any(DeviceUiModel::is_apple)
    }

    fn recompute_and_publish(&self) {
        let port = *self.server_port.borrow();
        let cloud_state = self.cloud_source.current_state();
        let sync_cfg = self.config_manager.current().sync;
        let local_device = Self::build_local_device(
            &self.app_info,
            &self.app_version,
            port,
            &cloud_state,
            &sync_cfg,
        );

        let local_device_id = self.sync_manager.local_device_id();
        let ignore_verify = self.sync_manager.current_ignore_verify();
        let device_models = self.current_devices_with_cloud_state(&cloud_state);

        let unverified_device = device_models
            .iter()
            .find(|device| {
                device.lan_connect_state() == Some(DeviceConnectState::Unverified)
                    && !ignore_verify.contains(&device.app_instance_id)
            })
            .cloned();

        // Only LAN-paired peers suppress mDNS Nearby discovery rows; cloud-only peers remain
        // discoverable on LAN so users can still establish a local pairing when desired.
        let paired_ids: HashSet<String> = device_models
            .iter()
            .filter(|d| d.lan.is_some())
            .map(|d| d.app_instance_id.clone())
            .collect();

        let (online_devices, offline_devices) = self
            .sticky_groups
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .partition(device_models);

        let blacklist_entries = sync_cfg.blacklist;
        let blacklisted_ids: HashSet<String> = blacklist_entries
            .iter()
            .map(|info| info.app_info.app_instance_id.clone())
            .collect();
        let mut blocked_devices: Vec<NearbyDeviceViewModel> = blacklist_entries
            .iter()
            .map(|entry| sync_info_to_nearby_vm(&entry.info))
            .collect();
        blocked_devices.sort_by(|a, b| a.app_instance_id.cmp(&b.app_instance_id));

        let nearby_devices = if let Some(discovery) = &self.discovery {
            let discovered = discovery.current_nearby_devices();
            filter_nearby_devices(
                &discovered,
                &paired_ids,
                &blacklisted_ids,
                &self.app_info.app_instance_id,
                &local_device_id,
            )
        } else {
            Vec::new()
        };

        let searching_nearby = self.discovery.as_ref().is_some_and(|d| d.is_searching());

        let pairing_sessions: Vec<PairingSessionViewModel> = self
            .pairing_service
            .session_store()
            .subscribe_ui_sessions()
            .borrow()
            .iter()
            .map(PairingSessionViewModel::from)
            .collect();
        let window_view = *self
            .pairing_service
            .acceptance_window()
            .subscribe()
            .borrow();
        let show_pairing_code_seq = *self.show_pairing_code_rx.borrow();
        let qr_state = self.qr_token_service.current_state();

        let revision = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        let next = DevicesSnapshot {
            revision,
            local_device,
            online_devices,
            offline_devices,
            nearby_devices,
            blocked_devices,
            searching_nearby,
            unverified_device,
            pairing_sessions,
            acceptance_open_until: window_view.open_until,
            acceptance_locked: window_view.locked,
            show_pairing_code_seq,
            qr_code_payload: qr_state.payload,
            qr_code_expires_at: qr_state.expires_at,
        };
        // `send_replace` stores the latest snapshot even when no subscriber is attached yet.
        self.snapshot_tx.send_replace(next);
    }

    pub fn current_snapshot(&self) -> DevicesSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub fn subscribe(&self, listener: Arc<dyn DevicesListener>) -> DevicesSubscriptionHandle {
        let mut rx = self.snapshot_tx.subscribe();
        let initial = rx.borrow_and_update().clone();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return DevicesSubscriptionHandle {
                cancelled,
                cancel_tx: None,
                task: Mutex::new(None),
            };
        }
        let cancelled_clone = cancelled.clone();
        let task = self.runtime.spawn(async move {
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_clone,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_devices_changed(initial),
            )
            .await
            {
                return;
            }
            loop {
                let snapshot = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    _ = wait_cancelled(&mut host_cancel_rx) => {
                        cancelled_clone.store(true, Ordering::SeqCst);
                        break;
                    }
                    changed = rx.changed() => {
                        if changed.is_err() || cancelled_clone.load(Ordering::SeqCst) {
                            break;
                        }
                        rx.borrow_and_update().clone()
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &cancelled_clone,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_devices_changed(snapshot),
                )
                .await
                {
                    break;
                }
            }
        });
        DevicesSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
            task: Mutex::new(Some(task)),
        }
    }

    /// Triggers an asynchronous refresh of all paired LAN devices and cloud account devices
    /// (called when opening the Devices page).
    pub fn refresh_all_devices(&self) {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return;
        }
        self.cloud_source.refresh_devices();
        let sync_manager = self.sync_manager.clone();
        self.runtime.spawn(async move {
            sync_manager.refresh(&[]).await;
        });
    }

    /// Refreshes a single paired device, holding for at least 2 seconds like Kotlin
    /// `DeviceActionButton.kt`, and emitting an error notification if the refresh fails
    /// or the peer remains unreachable.
    pub fn refresh_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        // An explicit refresh on an offline device should surface re-verification
        // immediately if the peer reinstalled or rotated keys, even if a prior
        // verification dialog was dismissed.
        self.sync_manager.to_verify(app_instance_id);
        let sync_manager = self.sync_manager.clone();
        let id = app_instance_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let ok = self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                resolved = async {
                    let start = tokio::time::Instant::now();
                    let resolved = sync_manager.refresh_one(&id).await;
                    let elapsed = start.elapsed();
                    if let Some(remaining) = MIN_MANUAL_REFRESH_DURATION.checked_sub(elapsed) {
                        tokio::time::sleep(remaining).await;
                    }
                    resolved
                } => Ok(resolved),
            }
        })?;
        if !ok {
            let title = self
                .localization
                .translate("refresh_connection_failed", &[]);
            self.notifications.send(
                title,
                None,
                NotificationMessageType::Error,
                Some(DEFAULT_NOTIFICATION_DURATION_MS),
            );
            return Err(UiError::SyncFailed(format!(
                "failed to refresh connection for {app_instance_id}"
            )));
        }
        Ok(())
    }

    /// Triggers a manual mDNS re-browse without clearing already-discovered devices.
    pub fn refresh_nearby_devices(&self) {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return;
        }
        if let Some(discovery) = &self.discovery {
            discovery.refresh_all();
        }
    }

    /// Pairs a discovered nearby device by inserting/replacing its unpaired `SyncInfo`
    /// without overwriting an already-paired device's endpoint.
    pub fn pair_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        if is_same_app_instance_id(&self.app_info.app_instance_id, app_instance_id) {
            return Err(UiError::InvalidInput("cannot pair with this device".into()));
        }
        let Some(discovery) = &self.discovery else {
            return Err(UiError::InvalidInput(
                "mDNS discovery is unavailable".into(),
            ));
        };
        let discovered = discovery.current_nearby_devices();
        let Some(sync_info) = discovered.get(app_instance_id) else {
            return Err(UiError::InvalidInput(format!(
                "nearby device not found: {app_instance_id}"
            )));
        };
        let local_device_id = self.sync_manager.local_device_id();
        if is_self_sync_info(&self.app_info.app_instance_id, &local_device_id, sync_info) {
            return Err(UiError::InvalidInput("cannot pair with this device".into()));
        }
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let outcome = self.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                outcome = self.sync_manager.upsert_unpaired_sync_info(sync_info) => Ok(outcome),
            }
        })?;
        if matches!(
            outcome,
            UpsertUnpairedOutcome::Inserted | UpsertUnpairedOutcome::UpdatedUnverified
        ) {
            self.sync_manager.to_verify(app_instance_id);
        }
        Ok(())
    }

    /// Serializes read-modify-write updates to `config.sync.blacklist` so concurrent block /
    /// unblock calls never clobber one another's changes.
    fn mutate_blacklist(
        &self,
        mutate: impl FnOnce(&mut Vec<BlacklistEntry>) -> bool + Send,
    ) -> Result<bool, UiError> {
        let _guard = self
            .blacklist_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut changed = false;
        let mut mutate = Some(mutate);
        self.config_manager
            .try_update_with_revision(|cfg| {
                let f = mutate.take().expect("blacklist mutator called once");
                changed = f(&mut cfg.sync.blacklist);
                Ok(())
            })
            .map_err(|e| UiError::InvalidInput(format!("failed to update blacklist: {e}")))?;
        Ok(changed)
    }

    /// Blocks a discovered nearby device by adding it to `config.blacklist` and emitting
    /// the localized info toast (matching Kotlin `NearbyDeviceActions.blockNearbyDevice`).
    pub fn block_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        if is_same_app_instance_id(&self.app_info.app_instance_id, app_instance_id) {
            return Err(UiError::InvalidInput("cannot block this device".into()));
        }
        let Some(discovery) = &self.discovery else {
            return Err(UiError::InvalidInput(
                "mDNS discovery is unavailable".into(),
            ));
        };
        let discovered = discovery.current_nearby_devices();
        let Some(sync_info) = discovered.get(app_instance_id) else {
            return Err(UiError::InvalidInput(format!(
                "nearby device not found: {app_instance_id}"
            )));
        };
        let local_device_id = self.sync_manager.local_device_id();
        if is_self_sync_info(&self.app_info.app_instance_id, &local_device_id, sync_info) {
            return Err(UiError::InvalidInput("cannot block this device".into()));
        }

        let target = sync_info.clone();
        self.mutate_blacklist(|list| {
            if list
                .iter()
                .any(|item| item.app_info.app_instance_id == app_instance_id)
            {
                return false;
            }
            list.push(target.into());
            true
        })?;

        let blocked_label = self.localization.translate("device_blocked", &[]);
        let blocked_desc = self.localization.translate("device_blocked_desc", &[]);
        let title = format!("{blocked_label}: {}", sync_info.endpoint_info.device_name);
        self.notifications.send(
            title,
            Some(blocked_desc),
            NotificationMessageType::Info,
            Some(DEVICE_BLOCKED_NOTIFICATION_DURATION_MS),
        );
        Ok(())
    }

    /// Removes a previously blocked device from `config.blacklist` (matching Kotlin
    /// `GeneralNearbyDeviceManager.unblockDevice`).
    pub fn unblock_device(&self, app_instance_id: &str) -> Result<bool, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        self.mutate_blacklist(|list| {
            let original_len = list.len();
            list.retain(|item| item.app_info.app_instance_id != app_instance_id);
            list.len() != original_len
        })
    }

    /// Manually fetches `SyncInfo` from `host:port` (IPv4 or RFC 1123 hostname) and adds the
    /// device if reachable and discoverable, emitting localized error notifications on failure
    /// (matching Kotlin `AddDeviceDialog.kt`, `#5386`).
    ///
    /// - New peers are inserted and immediately queued for Pairing v3 verification.
    /// - Existing `UNVERIFIED` (not-yet-paired) peers have their stale endpoint replaced
    ///   with the newly fetched `SyncInfo` so a port change before first pairing recovers cleanly.
    /// - Existing paired peers probe `host:port` cryptographically via
    ///   `reconcile_paired_manual_endpoint` (never overwriting persisted endpoints or revoking
    ///   keys with unauthenticated `/sync/syncInfo`), and replace stale provisional re-pairing
    ///   targets when the peer is already `UNVERIFIED`.
    /// - When dialed by hostname, falls back to a resolved-IPv4 query for older discoverable peers
    ///   (e.g. Kotlin `2.3.2.2845`) that only match literal IP `Host` headers, and prepends the
    ///   dialed hostname ahead of advertised IPs once discoverability is confirmed.
    pub fn add_device_manually(&self, host: &str, port: u16) -> Result<AddDeviceOutcome, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let trimmed_host = host.trim();
        if !app_is_valid_host(trimmed_host) || port == 0 {
            return Err(UiError::InvalidInput(
                "invalid IP address or port".to_owned(),
            ));
        }

        let target = HostAndPort::new(app_normalize_host(trimmed_host), port);
        let api = self.sync_client_api.clone();
        let local_app_id = self.app_info.app_instance_id.clone();
        let local_device_id = self.sync_manager.local_device_id();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let outcome = self.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                outcome = fetch_and_prepare_manual_add(
                    &api,
                    &local_app_id,
                    &local_device_id,
                    &target,
                ) => Ok(outcome),
            }
        })?;

        match outcome {
            ManualAddFetchOutcome::SelfDevice => {
                let title = self.localization.translate("add_device_failed", &[]);
                let message = self.localization.translate("add_device_check_address", &[]);
                self.notifications.send(
                    title,
                    Some(message),
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                Err(UiError::InvalidInput("cannot add this device".to_owned()))
            }
            ManualAddFetchOutcome::Ready(effective_sync_info) => {
                let effective_sync_info = *effective_sync_info;
                let peer_id = effective_sync_info.app_info.app_instance_id.clone();
                let mut host_cancel_rx = self.host_cancel_tx.subscribe();
                let upsert_outcome = self.runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                        outcome = self
                            .sync_manager
                            .upsert_unpaired_sync_info(&effective_sync_info) => Ok(outcome),
                    }
                })?;
                match upsert_outcome {
                    UpsertUnpairedOutcome::Inserted | UpsertUnpairedOutcome::UpdatedUnverified => {
                        self.sync_manager.to_verify(&peer_id);
                    }
                    UpsertUnpairedOutcome::AlreadyPaired => {
                        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
                        let reconcile = self.runtime.block_on(async {
                            tokio::select! {
                                biased;
                                _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                                outcome = self.sync_manager.reconcile_paired_manual_endpoint(
                                    &effective_sync_info,
                                    &target,
                                    ManualPairedTargetMode::AddOrReconnect,
                                ) => Ok(outcome),
                            }
                        })?;
                        match reconcile {
                            ManualPairedOutcome::AuthenticatedConnected
                            | ManualPairedOutcome::AlreadyConnected
                            | ManualPairedOutcome::Skipped => {}
                            ManualPairedOutcome::ProvisionalRepairReady => {
                                self.sync_manager.to_verify(&peer_id);
                            }
                            ManualPairedOutcome::AuthenticationFailed => {
                                let title = self.localization.translate("add_device_failed", &[]);
                                let message =
                                    self.localization.translate("add_device_check_address", &[]);
                                self.notifications.send(
                                    title,
                                    Some(message),
                                    NotificationMessageType::Error,
                                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                                );
                                return Err(UiError::InvalidInput(
                                    "paired device identity verification failed".to_owned(),
                                ));
                            }
                        }
                    }
                    UpsertUnpairedOutcome::Skipped => {}
                }
                Ok(AddDeviceOutcome::Added)
            }
            ManualAddFetchOutcome::NotDiscoverable => {
                let title = self.localization.translate("add_device_failed", &[]);
                let message = self
                    .localization
                    .translate("add_device_check_discoverable", &[]);
                self.notifications.send(
                    title,
                    Some(message),
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                Ok(AddDeviceOutcome::NotDiscoverable)
            }
            ManualAddFetchOutcome::Unreachable => {
                // Match Kotlin `AddDeviceDialog.kt`: the proactive banner already explains a
                // likely-blocking Windows network, so only fall back to the generic IP/firewall
                // toast when discovery does not look blocked.
                if !self.network_profile.is_likely_blocking() {
                    let title = self.localization.translate("add_device_failed", &[]);
                    let check_addr = self.localization.translate("add_device_check_address", &[]);
                    let check_fw = self
                        .localization
                        .translate("add_device_check_firewall", &[]);
                    let message = format!("1. {check_addr}\n2. {check_fw}");
                    self.notifications.send(
                        title,
                        Some(message),
                        NotificationMessageType::Error,
                        Some(DEFAULT_NOTIFICATION_DURATION_MS),
                    );
                }
                Ok(AddDeviceOutcome::Unreachable)
            }
        }
    }

    pub fn update_note_name(&self, app_instance_id: &str, note_name: &str) {
        self.sync_manager
            .update_note_name(app_instance_id, note_name.trim().to_owned());
    }

    pub fn update_allow_send(&self, app_instance_id: &str, allow_send: bool) {
        self.sync_manager
            .update_allow_send(app_instance_id, allow_send);
    }

    pub fn update_allow_receive(&self, app_instance_id: &str, allow_receive: bool) {
        self.sync_manager
            .update_allow_receive(app_instance_id, allow_receive);
        self.cloud_source
            .set_allow_receive(app_instance_id, allow_receive);
    }

    pub fn remove_device(&self, app_instance_id: &str) {
        self.sync_manager.remove_sync_handler(app_instance_id);
    }

    pub fn to_verify_device(&self, app_instance_id: &str) {
        self.sync_manager.to_verify(app_instance_id);
    }

    pub fn ignore_verify_device(&self, app_instance_id: &str) {
        self.sync_manager.ignore_verify(app_instance_id);
    }

    // MARK: - Pairing v3 UI Controller (`DefaultPairingV3UiController`)

    async fn resolve_pairing_target(
        &self,
        peer_app_instance_id: &str,
    ) -> Option<(String, HostAndPort)> {
        let handler = self.sync_manager.get_sync_handler(peer_app_instance_id)?;
        let runtime_info = handler.current_sync_runtime_info();
        let display_name = runtime_info
            .note_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&runtime_info.device_name)
            .to_owned();
        if DeviceConnectState::from_raw(runtime_info.connect_state)
            == DeviceConnectState::Unverified
            && let Some(provisional) = self
                .sync_manager
                .provisional_unverified_endpoint(peer_app_instance_id)
        {
            return Some((display_name, provisional));
        }
        let host = handler.get_connect_host_address().await?;
        let port = u16::try_from(runtime_info.port).ok().filter(|p| *p > 0)?;
        Some((display_name, HostAndPort::new(host, port)))
    }

    pub fn pairing_v3_start(&self, peer_app_instance_id: &str) -> PairingV3UiResult {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return PairingV3UiResult::Error {
                reason: PairingV3UiError::Cancelled,
                recovery: PairingV3Recovery::None,
            };
        }
        let peer_id = peer_app_instance_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => PairingV3UiResult::Error {
                    reason: PairingV3UiError::Cancelled,
                    recovery: PairingV3Recovery::None,
                },
                res = async {
                    let Some((display_name, target)) = self.resolve_pairing_target(&peer_id).await else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::NetworkFailure,
                            recovery: PairingV3Recovery::RetryStart,
                        };
                    };

                    if let Err(err) = self
                        .sync_client_api
                        .show_pairing_code_for_peer(&target, Some(&peer_id), true)
                        .await
                    {
                        let not_accepting = [
                            StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED.code(),
                            StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED.code(),
                        ];
                        let reason = if err
                            .error_code()
                            .is_some_and(|code| not_accepting.contains(&code))
                        {
                            PairingV3UiError::NotAccepting
                        } else {
                            PairingV3UiError::NetworkFailure
                        };
                        return PairingV3UiResult::Error {
                            reason,
                            recovery: PairingV3Recovery::RetryStart,
                        };
                    }

                    let res = self
                        .pairing_service
                        .start_pairing(&peer_id, &display_name, &target)
                        .await;
                    map_start_result(res)
                } => res,
            }
        })
    }

    pub fn pairing_v3_submit_pin(&self, session_id: &str, pin: &str) -> PairingV3UiResult {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return PairingV3UiResult::Error {
                reason: PairingV3UiError::Cancelled,
                recovery: PairingV3Recovery::None,
            };
        }
        let session_id = session_id.to_owned();
        let pin = pin.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => PairingV3UiResult::Error {
                    reason: PairingV3UiError::Cancelled,
                    recovery: PairingV3Recovery::None,
                },
                res = async {
                    let Some(session) = self.pairing_service.session_store().get(&session_id) else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::Failed,
                            recovery: PairingV3Recovery::None,
                        };
                    };
                    let Some((_, target)) = self
                        .resolve_pairing_target(&session.peer_app_instance_id)
                        .await
                    else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::NetworkFailure,
                            recovery: PairingV3Recovery::RefreshOffer,
                        };
                    };
                    let res = self
                        .pairing_service
                        .submit_pin(&session_id, &pin, &target)
                        .await;
                    let mapped = map_pin_result(res);
                    if matches!(mapped, PairingV3UiResult::Paired) {
                        let peer_id = session.peer_app_instance_id.clone();
                        self.sync_manager.ignore_verify(&peer_id);
                        let sync_manager = self.sync_manager.clone();
                        tokio::spawn(async move {
                            sync_manager.refresh(&[peer_id]).await;
                        });
                    }
                    mapped
                } => res,
            }
        })
    }

    pub fn pairing_v3_recover(&self, session_id: &str) -> PairingV3UiResult {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return PairingV3UiResult::Error {
                reason: PairingV3UiError::Cancelled,
                recovery: PairingV3Recovery::None,
            };
        }
        let session_id = session_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => PairingV3UiResult::Error {
                    reason: PairingV3UiError::Cancelled,
                    recovery: PairingV3Recovery::None,
                },
                res = async {
                    let Some(session) = self.pairing_service.session_store().get(&session_id) else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::Failed,
                            recovery: PairingV3Recovery::None,
                        };
                    };
                    let Some((_, target)) = self
                        .resolve_pairing_target(&session.peer_app_instance_id)
                        .await
                    else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::NetworkFailure,
                            recovery: PairingV3Recovery::RefreshOffer,
                        };
                    };
                    if session.state == AppPairingSessionState::Committing {
                        let res = self
                            .pairing_service
                            .retry_commit(&session_id, &target)
                            .await;
                        let mapped = map_pin_result(res);
                        if matches!(mapped, PairingV3UiResult::Paired) {
                            let peer_id = session.peer_app_instance_id.clone();
                            self.sync_manager.ignore_verify(&peer_id);
                            let sync_manager = self.sync_manager.clone();
                            tokio::spawn(async move {
                                sync_manager.refresh(&[peer_id]).await;
                            });
                        }
                        mapped
                    } else {
                        let res = self
                            .pairing_service
                            .refresh_offer(&session_id, &target)
                            .await;
                        map_refresh_result(&session_id, res)
                    }
                } => res,
            }
        })
    }

    pub fn pairing_v3_restart(
        &self,
        session_id: &str,
        peer_app_instance_id: &str,
    ) -> PairingV3UiResult {
        self.pairing_v3_cancel(session_id);
        self.pairing_v3_start(peer_app_instance_id)
    }

    pub fn pairing_v3_cancel(&self, session_id: &str) -> bool {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return false;
        }
        let session_id = session_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => false,
                cancelled = async {
                    let target = match self.pairing_service.session_store().get(&session_id) {
                        Some(session) => self
                            .resolve_pairing_target(&session.peer_app_instance_id)
                            .await
                            .map(|(_, target)| target),
                        None => None,
                    };
                    self.pairing_service
                        .cancel_session(&session_id, target.as_ref())
                        .await
                } => cancelled,
            }
        })
    }

    pub fn pairing_v3_reject(&self, session_id: &str) -> bool {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return false;
        }
        let session_id = session_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => false,
                rejected = self.pairing_service.reject_session(&session_id) => rejected,
            }
        })
    }

    pub fn pairing_v3_dismiss(&self, session_id: &str) -> bool {
        self.pairing_service.dismiss_session(session_id)
    }

    /// Opens the local Pairing v3 acceptance window (resets proof-failure budget and clears lock),
    /// matching Kotlin `DefaultPairingV3UiController.openAcceptanceWindow`.
    pub fn pairing_v3_open_acceptance_window(&self) {
        self.pairing_service
            .acceptance_window()
            .open(WindowOpenSource::Local, DEFAULT_WINDOW_DURATION_MILLIS);
    }

    /// Renews the acceptance window without resetting the proof-failure budget,
    /// matching Kotlin `DefaultPairingV3UiController.renewAcceptanceWindow`.
    pub fn pairing_v3_renew_acceptance_window(&self) {
        self.pairing_service
            .acceptance_window()
            .extend(DEFAULT_WINDOW_DURATION_MILLIS);
    }

    /// Closes the acceptance window, matching Kotlin `DefaultPairingV3UiController.closeAcceptanceWindow`.
    pub fn pairing_v3_close_acceptance_window(&self) {
        self.pairing_service.acceptance_window().close();
    }

    /// Starts live 30-second QR pairing token rotation (Kotlin `AppTokenApi.startRefresh(showToken = false)`).
    pub fn pairing_qr_start(&self) {
        self.qr_token_service.start(&self.runtime);
    }

    /// Stops QR pairing token rotation and invalidates the active QR token (`AppTokenApi.stopRefresh(hideToken = false)`).
    pub fn pairing_qr_stop(&self) {
        self.qr_token_service.stop();
        let pairing = self.pairing_service.clone();
        self.runtime.spawn(async move {
            pairing.cancel_active_qr_sessions().await;
        });
    }
}
