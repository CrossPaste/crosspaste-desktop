use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock, TryLockError};
use std::time::{Duration, Instant};

use crosspaste_app::paste::DroppedPastePayload;
use crosspaste_app::paste::plugin::type_plugin::PasteWriteScope;
use crosspaste_app::plugin::PluginEnableApproval;
use crosspaste_app::{LaunchMode, ServiceHost, ServiceHostOptions, SingleInstanceBootstrap};
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{PasteItem, PasteType, reader};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::PasteSearch;
use crosspaste_storage::sync::sync_state;
use crosspaste_storage::task::{PasteTaskExtraInfo, SqlTaskDao, task_status};

use crate::changelog::{ChangelogEntry, load_changelog_entries};
use crate::devices::{
    AddDeviceOutcome, DevicesListener, DevicesService, DevicesSnapshot, DevicesSubscriptionHandle,
    PairingV3UiResult,
};
use crate::editor::{self, PasteEditOutcome, PasteEditSession};
use crate::error::UiError;
use crate::guide::DesktopGuidePasteDataService;
use crate::history::{HistoryListener, HistoryService, SubscriptionHandle};
use crate::i18n::{
    LocaleInfo, LocaleListener, LocaleSnapshot, LocaleSubscriptionHandle, LocalizationService,
    TextArg,
};
use crate::model::{
    ConnectedDeviceViewModel, HistoryQuery, HistorySnapshot, PasteDetailViewModel,
    PasteTagViewModel, PasteWriteMode, PasteWriteOutcome, SyncStatus,
};
use crate::network_interfaces::{
    NetworkInterfacesListener, NetworkInterfacesService, NetworkInterfacesSnapshot,
    NetworkInterfacesSubscriptionHandle,
};
use crate::network_profile::{
    NetworkProfileListener, NetworkProfileService, NetworkProfileSnapshot,
    NetworkProfileSubscriptionHandle,
};
use crate::notification_center::{
    NotificationCenterListener, NotificationCenterService, NotificationCenterSnapshot,
    NotificationCenterSubscriptionHandle, handle_legacy_network_interface_reselect,
    handle_universal_clipboard_hint,
};
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationListener, NotificationMessageType,
    NotificationService, NotificationSubscriptionHandle,
};
use crate::plugins::{
    PluginListSnapshot, PluginRunResult, PluginsListener, PluginsService, PluginsSubscriptionHandle,
};
use crate::relative_time::RelativeTime;
use crate::rich_text::RichTextDocument;
use crate::settings::{
    SettingsListener, SettingsPatch, SettingsService, SettingsSnapshot, SettingsSubscriptionHandle,
};
use crate::shortcuts::{
    ShortcutAction, ShortcutKeyViewModel, ShortcutPasteKind, ShortcutUpdateResult,
    ShortcutsListener, ShortcutsService, ShortcutsSnapshot, ShortcutsSubscriptionHandle,
};
use crate::storage::{
    ExportRequest, ExportResult, ImportResult, StorageStatisticsViewModel,
    StorageTransferCoordinator, TransferProgressListener,
};
use crate::sync_progress::{
    SyncProgressListener, SyncProgressService, SyncProgressSnapshot, SyncProgressSubscriptionHandle,
};

/// Parses a freedesktop `.desktop` file's `[Desktop Entry]` `StartupWMClass` (or strips the
/// `.desktop` suffix from `file_name` when absent), matching Kotlin `LinuxDesktopEntry.sourceName`.
pub fn parse_linux_desktop_source_name(content: &str, file_name: &str) -> String {
    let mut in_desktop_entry = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if in_desktop_entry
            && let Some(val) = line.strip_prefix("StartupWMClass=")
            && !val.trim().is_empty()
        {
            return val.trim().to_owned();
        }
    }
    if file_name.len() >= ".desktop".len()
        && file_name[file_name.len() - ".desktop".len()..].eq_ignore_ascii_case(".desktop")
    {
        file_name[..file_name.len() - ".desktop".len()].to_owned()
    } else {
        file_name.to_owned()
    }
}

/// Minimum cooldown between idle SQLite page-cache shrink requests triggered from UI teardown.
pub const IDLE_MEMORY_RECLAIM_COOLDOWN_MS: i64 = 3_000;

/// Long-lived in-process GUI application host.
///
/// Wraps [`ServiceHost`] (which owns the Tokio runtime, SQLite database, single-instance lock,
/// and background services) and exposes the minimal presentation API for native desktop shells:
/// lifecycle start/stop, bounded history/search queries and subscriptions, and clipboard
/// write/paste commands.
///
/// Must be started and shut down outside a Tokio runtime thread.
pub struct AppHost {
    sync_status: SyncStatus,
    app_instance_id: String,
    first_launch: bool,
    localization: Arc<LocalizationService>,
    guide: Mutex<Option<Arc<DesktopGuidePasteDataService>>>,
    notifications: Arc<NotificationService>,
    notification_center: Arc<NotificationCenterService>,
    settings: Arc<SettingsService>,
    network_interfaces: Mutex<Option<Arc<NetworkInterfacesService>>>,
    network_profile: Mutex<Option<Arc<NetworkProfileService>>>,
    sync_progress: Mutex<Option<Arc<SyncProgressService>>>,
    shortcuts: Arc<ShortcutsService>,
    devices: Mutex<Option<Arc<DevicesService>>>,
    plugins: Mutex<Option<Arc<PluginsService>>>,
    storage_transfer: Arc<StorageTransferCoordinator>,
    /// Coordinates long-running storage operations (import, export, clear-untagged) against
    /// storage directory migration: transfers hold a read guard so migration waits for any
    /// in-flight writes to finish before shutting down SQLite and blocks new transfers while
    /// migration runs. Always acquired *before* `service_host` to maintain strict lock order.
    storage_lifecycle_lock: RwLock<()>,
    mcp_update_lock: Mutex<()>,
    history: Mutex<Option<Arc<HistoryService>>>,
    pending_cut_tasks: Arc<Mutex<HashMap<i64, Vec<tokio::task::AbortHandle>>>>,
    universal_clipboard_task: Mutex<Option<tokio::task::AbortHandle>>,
    oversized_paste_task: Mutex<Option<tokio::task::AbortHandle>>,
    legacy_network_interface_task: Mutex<Option<tokio::task::AbortHandle>>,
    idle_reclaim_clock_origin: Instant,
    last_idle_memory_reclaim_ms: AtomicI64,
    service_host: RwLock<Option<ServiceHost>>,
}

impl AppHost {
    /// Acquires `app.lock`, bootstraps CrossPaste, opens SQLite, and starts services in
    /// [`LaunchMode::Gui`].
    pub fn start() -> Result<Self, UiError> {
        let service_host = ServiceHost::start(LaunchMode::Gui)?;
        Self::from_service_host(service_host)
    }

    /// Starts a host from an already-bootstrapped [`SingleInstanceBootstrap`] with explicit
    /// [`ServiceHostOptions`]. Primarily used by tests and custom embedding harnesses.
    pub fn start_with_single_instance(
        single: SingleInstanceBootstrap,
        options: ServiceHostOptions,
    ) -> Result<Self, UiError> {
        let service_host = ServiceHost::start_with_options(LaunchMode::Gui, single, options)?;
        Self::from_service_host(service_host)
    }

    fn from_service_host(service_host: ServiceHost) -> Result<Self, UiError> {
        let sync_status = SyncStatus::from(service_host.sync_state());
        let app_instance_id = service_host.app_instance_id().to_owned();
        let user_dir = service_host.user_dir().to_path_buf();
        let first_launch = service_host.first_launch();
        let apply_launch_at_login = service_host.apply_launch_at_login();
        let app = service_host.app().ok_or(UiError::HostStopped)?;
        let runtime = service_host.runtime_handle().ok_or(UiError::HostStopped)?;
        let paste_dao = app.paste_dao().clone();
        let task_dao = Arc::new(SqlTaskDao::new(app.database().clone()));
        let initial_language = app.initial_language();
        let localization = Arc::new(LocalizationService::new(
            initial_language.as_deref(),
            runtime.clone(),
        ));
        let guide = Arc::new(DesktopGuidePasteDataService::new(
            app_instance_id.clone(),
            first_launch,
            localization.clone(),
            paste_dao.clone(),
        ));
        guide.init_data();
        let notifications = Arc::new(NotificationService::new(runtime.clone()));
        let notification_center = Arc::new(NotificationCenterService::for_user_dir(
            &user_dir,
            localization.clone(),
            runtime.clone(),
        ));
        let settings = Arc::new(
            SettingsService::new(
                app.config_manager().clone(),
                app.effective_storage_root().to_path_buf(),
                env!("CARGO_PKG_VERSION"),
                apply_launch_at_login,
                runtime.clone(),
            )
            .with_server_port(app.server_port_receiver())
            .with_network_interfaces(app.network_interface_service().clone()),
        );
        let network_interfaces = Arc::new(NetworkInterfacesService::new(
            app.network_interface_service().clone(),
            runtime.clone(),
        ));
        let network_profile = NetworkProfileService::new(
            app.config_manager().clone(),
            notifications.clone(),
            localization.clone(),
            runtime.clone(),
        );
        let sync_progress = Arc::new(SyncProgressService::new(
            app.sync_progress().clone(),
            runtime.clone(),
        ));
        let shortcuts = Arc::new(ShortcutsService::new(
            app.shortcut_keys_manager().clone(),
            runtime.clone(),
        ));
        let devices = DevicesService::new(
            app.app_info().clone(),
            env!("CARGO_PKG_VERSION"),
            app.server_port_receiver(),
            app.show_pairing_code_receiver(),
            app.sync_manager().clone(),
            app.secure_store().clone(),
            app.discovery().cloned(),
            app.config_manager().clone(),
            app.sync_client_api.clone(),
            app.pairing_protocol_v3_service.clone(),
            app.qr_token_service().clone(),
            localization.clone(),
            notifications.clone(),
            network_profile.clone(),
            runtime.clone(),
        );
        let plugins = PluginsService::new(
            app_instance_id.clone(),
            app.plugin_repository().clone(),
            paste_dao.clone(),
            app.paste_tag_dao().clone(),
            app.paste_release_service().clone(),
            app.pasteboard_service().cloned(),
            app.user_data_path_provider().clone(),
            localization.clone(),
            notifications.clone(),
            runtime.clone(),
        );
        let history = Arc::new(HistoryService::new(paste_dao.clone(), runtime.clone()));
        let storage_transfer = Arc::new(StorageTransferCoordinator::new(
            localization.clone(),
            notifications.clone(),
        ));
        let pending_cut_tasks = Arc::new(Mutex::new(HashMap::new()));

        // Resume any pending delayed-delete tasks left in PREPARING/EXECUTING across restarts.
        // Always honor persisted `execute_after` even for `EXECUTING` tasks: Kotlin's
        // `DelayedDeletePasteTaskExecutor` transitions the task row to `EXECUTING` before
        // sleeping until `executeAfter`, so an interrupted Kotlin Cut may still be unexpired.
        if let Ok(tasks) = task_dao.get_preparing_delayed_delete_tasks() {
            let now = now_epoch_millis();
            for task in tasks {
                let Some(paste_id) = task.paste_data_id else {
                    continue;
                };
                let already_executing = task.status == task_status::EXECUTING;
                let delay_ms = match PasteTaskExtraInfo::from_json(&task.extra_info) {
                    Ok(PasteTaskExtraInfo::DelayedDelete(info)) => {
                        (info.execute_after - now).max(0) as u64
                    }
                    _ => 0,
                };
                Self::spawn_delayed_delete(
                    &runtime,
                    &pending_cut_tasks,
                    paste_dao.clone(),
                    task_dao.clone(),
                    paste_id,
                    task.task_id,
                    Duration::from_millis(delay_ms),
                    already_executing,
                );
            }
        }

        let universal_clipboard_task = app.pasteboard_service().map(|pasteboard_service| {
            let mut rx = pasteboard_service.subscribe_universal_clipboard();
            let sync_manager = app.sync_manager().clone();
            let center = notification_center.clone();
            let toasts = notifications.clone();
            let i18n = localization.clone();
            runtime
                .spawn(async move {
                    let check_and_save = || {
                        let has_apple_peer = sync_manager
                            .get_sync_handlers()
                            .values()
                            .any(|handler| handler.current_sync_runtime_info().platform.is_apple());
                        handle_universal_clipboard_hint(&center, &toasts, &i18n, has_apple_peer);
                    };
                    if *rx.borrow_and_update() > 0 {
                        check_and_save();
                    }
                    while rx.changed().await.is_ok() {
                        if *rx.borrow_and_update() > 0 {
                            check_and_save();
                        }
                    }
                })
                .abort_handle()
        });

        let oversized_paste_task = {
            let mut rx = app.subscribe_oversized_paste_discarded();
            let toasts = notifications.clone();
            let i18n = localization.clone();
            Some(
                runtime
                    .spawn(async move {
                        let emit = || {
                            let title = i18n.translate("non_file_paste_discarded_too_large", &[]);
                            toasts.send(
                                title,
                                None,
                                NotificationMessageType::Warning,
                                Some(DEFAULT_NOTIFICATION_DURATION_MS),
                            );
                        };
                        if *rx.borrow_and_update() > 0 {
                            emit();
                        }
                        while rx.changed().await.is_ok() {
                            if *rx.borrow_and_update() > 0 {
                                emit();
                            }
                        }
                    })
                    .abort_handle(),
            )
        };

        let legacy_network_interface_task = {
            let ni = app.network_interface_service().clone();
            let center = notification_center.clone();
            let toasts = notifications.clone();
            let i18n = localization.clone();
            Some(
                runtime
                    .spawn(async move {
                        let mut rx = ni.subscribe_unresolved_legacy_interfaces();
                        let _ = tokio::task::spawn_blocking({
                            let ni = ni.clone();
                            move || ni.resolve_network_interfaces()
                        })
                        .await;
                        let current = rx.borrow_and_update().clone();
                        if !current.is_empty() {
                            handle_legacy_network_interface_reselect(
                                &center, &toasts, &i18n, &current,
                            );
                        }
                        while rx.changed().await.is_ok() {
                            let next = rx.borrow_and_update().clone();
                            if !next.is_empty() {
                                handle_legacy_network_interface_reselect(
                                    &center, &toasts, &i18n, &next,
                                );
                            }
                        }
                    })
                    .abort_handle(),
            )
        };

        Ok(Self {
            sync_status,
            app_instance_id,
            first_launch,
            localization,
            guide: Mutex::new(Some(guide)),
            notifications,
            notification_center,
            settings,
            network_interfaces: Mutex::new(Some(network_interfaces)),
            network_profile: Mutex::new(Some(network_profile)),
            sync_progress: Mutex::new(Some(sync_progress)),
            shortcuts,
            devices: Mutex::new(Some(devices)),
            plugins: Mutex::new(Some(plugins)),
            storage_transfer,
            storage_lifecycle_lock: RwLock::new(()),
            mcp_update_lock: Mutex::new(()),
            history: Mutex::new(Some(history)),
            pending_cut_tasks,
            universal_clipboard_task: Mutex::new(universal_clipboard_task),
            oversized_paste_task: Mutex::new(oversized_paste_task),
            legacy_network_interface_task: Mutex::new(legacy_network_interface_task),
            idle_reclaim_clock_origin: Instant::now(),
            last_idle_memory_reclaim_ms: AtomicI64::new(-IDLE_MEMORY_RECLAIM_COOLDOWN_MS),
            service_host: RwLock::new(Some(service_host)),
        })
    }

    pub fn sync_status(&self) -> SyncStatus {
        self.sync_status.clone()
    }

    pub fn app_instance_id(&self) -> &str {
        &self.app_instance_id
    }

    pub fn app_version(&self) -> &str {
        self.settings.app_version()
    }

    /// Whether this startup created `app.lock` for the first time (Kotlin `AppLaunchState.firstLaunch`).
    pub fn is_first_launch(&self) -> bool {
        self.first_launch
    }

    /// Configured bottom search window height in logical units (dp/pt), clamped to `250..=420`.
    pub fn search_window_height(&self) -> u32 {
        self.settings.current_snapshot().search_window_height
    }

    /// Returns the current revisioned settings snapshot.
    pub fn current_settings(&self) -> Result<SettingsSnapshot, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.settings.current_snapshot())
    }

    /// Applies a partial settings update through the abstracted [`ConfigManager`] / [`ConfigStore`]
    /// and notifies all settings subscribers.
    ///
    /// When `enable_mcp_server` or `mcp_server_port` changes, the live MCP server is started,
    /// restarted, or stopped atomically *before* committing the config, so a bind failure leaves
    /// both the running server and persisted config untouched.
    pub fn update_settings(&self, patch: SettingsPatch) -> Result<SettingsSnapshot, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        if patch.enable_mcp_server.is_none() && patch.mcp_server_port.is_none() {
            return self.settings.update(patch);
        }

        if let Some(port) = patch.mcp_server_port
            && port < 1024
        {
            return Err(UiError::InvalidInput(
                "mcp_server_port must be between 1024 and 65535".into(),
            ));
        }

        let _mcp_guard = self
            .mcp_update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let (mcp_server, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (app.mcp_server().clone(), runtime)
        };

        let prev = self.settings.current_snapshot();
        let prev_running_port = mcp_server.port();
        let next_enabled = patch.enable_mcp_server.unwrap_or(prev.enable_mcp_server);
        let next_port = patch.mcp_server_port.unwrap_or(prev.mcp_server_port);

        if next_enabled {
            runtime
                .block_on(mcp_server.restart(i32::from(next_port)))
                .map_err(|e| {
                    UiError::InvalidInput(format!(
                        "MCP server failed to bind 127.0.0.1:{next_port}: {e}"
                    ))
                })?;
        } else {
            runtime.block_on(mcp_server.stop());
        }

        match self.settings.update(patch) {
            Ok(snapshot) => Ok(snapshot),
            Err(error) => {
                // Roll back the live MCP server if persisting the config failed.
                if prev_running_port != 0 {
                    let _ = runtime.block_on(mcp_server.restart(i32::from(prev_running_port)));
                } else {
                    runtime.block_on(mcp_server.stop());
                }
                Err(error)
            }
        }
    }

    /// Subscribes to live, watch-coalesced settings snapshots.
    pub fn subscribe_settings(
        &self,
        listener: Arc<dyn SettingsListener>,
    ) -> Result<SettingsSubscriptionHandle, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.settings.subscribe(listener))
    }

    // MARK: - Network Interfaces & OS Network / Sleep-Wake Recovery

    fn network_interfaces_service(&self) -> Result<Arc<NetworkInterfacesService>, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.network_interfaces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)
    }

    /// Returns the current sorted active IPv4 network interfaces.
    pub fn current_network_interfaces(&self) -> Result<NetworkInterfacesSnapshot, UiError> {
        Ok(self.network_interfaces_service()?.current_snapshot())
    }

    /// Subscribes to live, debounced sorted IPv4 network interface snapshots (off the UI thread).
    pub fn subscribe_network_interfaces(
        &self,
        listener: Arc<dyn NetworkInterfacesListener>,
    ) -> Result<NetworkInterfacesSubscriptionHandle, UiError> {
        Ok(self.network_interfaces_service()?.subscribe(listener))
    }

    // MARK: - Sync Transfer Progress

    fn sync_progress_service(&self) -> Result<Arc<SyncProgressService>, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.sync_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)
    }

    /// Returns the current ordered list of active file/image sync transfer progress items.
    pub fn current_sync_progress(&self) -> Result<SyncProgressSnapshot, UiError> {
        Ok(self.sync_progress_service()?.current_snapshot())
    }

    /// Subscribes to live, coalesced file/image sync transfer progress snapshots.
    pub fn subscribe_sync_progress(
        &self,
        listener: Arc<dyn SyncProgressListener>,
    ) -> Result<SyncProgressSubscriptionHandle, UiError> {
        Ok(self.sync_progress_service()?.subscribe(listener))
    }

    /// Notifies the host that the OS reported a network state change (e.g. macOS `NWPathMonitor`).
    pub fn notify_network_changed(&self) -> Result<(), UiError> {
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        app.notify_network_change();
        drop(guard);
        if let Ok(profile) = self.network_profile_service() {
            profile.notify_network_environment_changed();
        }
        Ok(())
    }

    /// Notifies the host that the machine woke from sleep (e.g. macOS `NSWorkspace.didWakeNotification`):
    /// refreshes live interfaces, forces an mDNS daemon rebuild, and triggers peer reconnection.
    pub fn notify_system_wake(&self) -> Result<(), UiError> {
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        app.notify_system_wake();
        drop(guard);
        if let Ok(profile) = self.network_profile_service() {
            profile.notify_network_environment_changed();
        }
        Ok(())
    }

    // MARK: - Windows Network / Firewall Diagnosis

    /// Returns the latest Windows network/firewall discovery diagnosis snapshot.
    pub fn current_network_profile(&self) -> Result<NetworkProfileSnapshot, UiError> {
        Ok(self.network_profile_service()?.current_snapshot())
    }

    /// Subscribes to live Windows network/firewall discovery diagnosis updates.
    pub fn subscribe_network_profile(
        &self,
        listener: Arc<dyn NetworkProfileListener>,
    ) -> Result<NetworkProfileSubscriptionHandle, UiError> {
        Ok(self.network_profile_service()?.subscribe(listener))
    }

    /// Triggers an asynchronous re-probe of the active Windows network profile and firewall rules.
    pub fn refresh_network_profile(&self) -> Result<(), UiError> {
        self.network_profile_service()?.trigger_refresh();
        Ok(())
    }

    /// Updates Main Window visibility (`AttentionSurface.MAIN_WINDOW`) to gate background
    /// Windows COM network/firewall polling.
    pub fn set_main_window_visible(&self, visible: bool) -> Result<(), UiError> {
        self.network_profile_service()?
            .set_main_window_visible(visible);
        Ok(())
    }

    /// Opens the network warning modal dialog when the current diagnosis is blocking.
    pub fn show_network_warning(&self) -> Result<(), UiError> {
        self.network_profile_service()?.show_warning();
        Ok(())
    }

    /// Hides the network warning modal dialog and persists the dismissed diagnosis fingerprint.
    pub fn dismiss_network_warning(&self) -> Result<(), UiError> {
        self.network_profile_service()?.dismiss_warning();
        Ok(())
    }

    /// Opens Windows Control Panel Advanced Sharing Settings (Network Discovery toggle).
    pub fn open_network_settings(&self) -> Result<(), UiError> {
        self.network_profile_service()?.open_network_settings();
        Ok(())
    }

    // MARK: - Global Shortcuts

    /// Returns the platform key catalog (81 keys with persisted `VC_*` codes, native `raw_code`,
    /// keycap labels, and modifier flags).
    pub fn shortcut_key_catalog(&self) -> Vec<ShortcutKeyViewModel> {
        self.shortcuts.key_catalog()
    }

    /// Returns the current revisioned global shortcuts snapshot.
    pub fn current_shortcuts(&self) -> Result<ShortcutsSnapshot, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.shortcuts.current_snapshot())
    }

    /// Updates and persists a single shortcut binding to `shortcut-keys.properties`, validating
    /// against the reserved system paste shortcut and duplicate assignments.
    pub fn update_shortcut(
        &self,
        action: ShortcutAction,
        key_codes: Vec<i32>,
    ) -> Result<ShortcutUpdateResult, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.shortcuts.update(action, &key_codes)
    }

    /// Subscribes to live, watch-coalesced global shortcut snapshots.
    pub fn subscribe_shortcuts(
        &self,
        listener: Arc<dyn ShortcutsListener>,
    ) -> Result<ShortcutsSubscriptionHandle, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.shortcuts.subscribe(listener))
    }

    // MARK: - Notifications

    /// Subscribes to live UI notifications (toasts / status notices).
    pub fn subscribe_notifications(
        &self,
        listener: Arc<dyn NotificationListener>,
    ) -> Result<NotificationSubscriptionHandle, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.notifications.subscribe(listener))
    }

    /// Emits a localized notification through the shared notification bus.
    pub fn send_notification(
        &self,
        title: String,
        message: Option<String>,
        message_type: NotificationMessageType,
        duration_ms: Option<u64>,
    ) -> Result<(), UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.notifications
            .send(title, message, message_type, duration_ms);
        Ok(())
    }

    // MARK: - Devices & Pairing v3

    fn devices_service(&self) -> Result<Arc<DevicesService>, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.devices
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)
    }

    /// Returns the current revisioned Devices page snapshot.
    pub fn current_devices(&self) -> Result<DevicesSnapshot, UiError> {
        Ok(self.devices_service()?.current_snapshot())
    }

    /// Subscribes to live, watch-coalesced Devices page snapshots.
    pub fn subscribe_devices(
        &self,
        listener: Arc<dyn DevicesListener>,
    ) -> Result<DevicesSubscriptionHandle, UiError> {
        Ok(self.devices_service()?.subscribe(listener))
    }

    pub fn refresh_all_devices(&self) -> Result<(), UiError> {
        self.devices_service()?.refresh_all_devices();
        Ok(())
    }

    pub fn refresh_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?.refresh_device(app_instance_id)
    }

    pub fn refresh_nearby_devices(&self) -> Result<(), UiError> {
        self.devices_service()?.refresh_nearby_devices();
        Ok(())
    }

    pub fn pair_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?.pair_nearby_device(app_instance_id)
    }

    pub fn block_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?.block_nearby_device(app_instance_id)
    }

    pub fn unblock_device(&self, app_instance_id: &str) -> Result<bool, UiError> {
        self.devices_service()?.unblock_device(app_instance_id)
    }

    pub fn add_device_manually(&self, ip: &str, port: u16) -> Result<AddDeviceOutcome, UiError> {
        self.devices_service()?.add_device_manually(ip, port)
    }

    pub fn update_device_note_name(
        &self,
        app_instance_id: &str,
        note_name: &str,
    ) -> Result<(), UiError> {
        self.devices_service()?
            .update_note_name(app_instance_id, note_name);
        Ok(())
    }

    pub fn update_device_allow_send(
        &self,
        app_instance_id: &str,
        allow_send: bool,
    ) -> Result<(), UiError> {
        self.devices_service()?
            .update_allow_send(app_instance_id, allow_send);
        Ok(())
    }

    pub fn update_device_allow_receive(
        &self,
        app_instance_id: &str,
        allow_receive: bool,
    ) -> Result<(), UiError> {
        self.devices_service()?
            .update_allow_receive(app_instance_id, allow_receive);
        Ok(())
    }

    pub fn remove_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?.remove_device(app_instance_id);
        Ok(())
    }

    pub fn to_verify_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?.to_verify_device(app_instance_id);
        Ok(())
    }

    pub fn ignore_verify_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?
            .ignore_verify_device(app_instance_id);
        Ok(())
    }

    pub fn pairing_v3_start(
        &self,
        peer_app_instance_id: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        Ok(self
            .devices_service()?
            .pairing_v3_start(peer_app_instance_id))
    }

    pub fn pairing_v3_submit_pin(
        &self,
        session_id: &str,
        pin: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        Ok(self
            .devices_service()?
            .pairing_v3_submit_pin(session_id, pin))
    }

    pub fn pairing_v3_recover(&self, session_id: &str) -> Result<PairingV3UiResult, UiError> {
        Ok(self.devices_service()?.pairing_v3_recover(session_id))
    }

    pub fn pairing_v3_restart(
        &self,
        session_id: &str,
        peer_app_instance_id: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        Ok(self
            .devices_service()?
            .pairing_v3_restart(session_id, peer_app_instance_id))
    }

    pub fn pairing_v3_cancel(&self, session_id: &str) -> Result<bool, UiError> {
        Ok(self.devices_service()?.pairing_v3_cancel(session_id))
    }

    pub fn pairing_v3_reject(&self, session_id: &str) -> Result<bool, UiError> {
        Ok(self.devices_service()?.pairing_v3_reject(session_id))
    }

    pub fn pairing_v3_dismiss(&self, session_id: &str) -> Result<bool, UiError> {
        Ok(self.devices_service()?.pairing_v3_dismiss(session_id))
    }

    pub fn pairing_v3_open_acceptance_window(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_v3_open_acceptance_window();
        Ok(())
    }

    pub fn pairing_v3_renew_acceptance_window(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_v3_renew_acceptance_window();
        Ok(())
    }

    pub fn pairing_v3_close_acceptance_window(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_v3_close_acceptance_window();
        Ok(())
    }

    pub fn pairing_qr_start(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_qr_start();
        Ok(())
    }

    pub fn pairing_qr_stop(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_qr_stop();
        Ok(())
    }

    /// Returns distinct non-deleted source app names recorded on this device.
    pub fn distinct_paste_sources(&self) -> Result<Vec<String>, UiError> {
        let (paste_dao, _) = self.daos()?;
        Ok(paste_dao.get_distinct_sources()?)
    }

    /// Resolves a cached PNG icon path for `source` under this device's icon directory (or legacy
    /// shared icon directory), if present on disk.
    pub fn resolve_source_icon_path(&self, source: &str) -> Result<Option<String>, UiError> {
        let (paste_dao, _) = self.daos()?;
        Ok(crosspaste_storage::paste::SourceIcon::find_cached_path(
            paste_dao.user_data_path_provider(),
            &self.app_instance_id,
            source,
        )
        .map(|path| path.to_string_lossy().into_owned()))
    }

    /// Resolves the clipboard source name from a freedesktop `.desktop` file (matching Kotlin
    /// `LinuxAppWindowManager.resolveAppSource`): parses `[Desktop Entry]` `StartupWMClass=`
    /// falling back to the filename without `.desktop`, and best-effort caches the referenced
    /// application PNG icon under this device's source-icon directory on Linux.
    pub fn resolve_linux_desktop_source(&self, desktop_path: &std::path::Path) -> Option<String> {
        let file_name = desktop_path.file_name()?.to_str()?;
        if !file_name
            .get(file_name.len().saturating_sub(".desktop".len())..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".desktop"))
        {
            return None;
        }
        let content = std::fs::read_to_string(desktop_path).ok()?;
        let app_name = parse_linux_desktop_source_name(&content, file_name);
        if app_name.trim().is_empty() {
            return None;
        }
        #[cfg(target_os = "linux")]
        if let Ok((paste_dao, _)) = self.daos()
            && let Some(icon) = crosspaste_storage::paste::SourceIcon::new(
                paste_dao.user_data_path_provider(),
                &self.app_instance_id,
                &app_name,
            )
            && matches!(icon.is_cached(), Ok(false))
            && let Some(bytes) =
                crosspaste_platform::linux::app_icon::read_desktop_file_icon_png_default(
                    desktop_path,
                )
        {
            let _ = icon.store(&bytes);
        }
        Some(app_name)
    }

    /// Lists distinct running desktop application identifiers exposed by the active platform
    /// clipboard/window resolver (for example Wayland compositor IPC or
    /// `zwlr_foreign_toplevel_management_v1` on Linux).
    pub fn list_running_app_names(&self) -> Vec<String> {
        let pasteboard = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .as_ref()
                .and_then(|host| host.app())
                .and_then(|app| app.pasteboard_service().cloned())
        };
        pasteboard
            .map(|service| service.running_app_names())
            .unwrap_or_default()
    }

    /// Probes whether another application currently owns a fullscreen window according to the
    /// active platform resolver (e.g. Wayland foreign-toplevel / Hyprland / Sway), distinguishing
    /// transient IPC errors from sessions that do not expose fullscreen state.
    pub fn platform_fullscreen_state(&self) -> crosspaste_platform::pasteboard::FullscreenState {
        let pasteboard = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .as_ref()
                .and_then(|host| host.app())
                .and_then(|app| app.pasteboard_service().cloned())
        };
        pasteboard
            .map(|service| service.fullscreen_state())
            .unwrap_or(crosspaste_platform::pasteboard::FullscreenState::Unsupported)
    }

    pub fn is_running(&self) -> bool {
        self.service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(ServiceHost::is_running)
    }

    /// Executes a one-shot bounded history or search query using `(created_at_ms, id)` pagination.
    pub fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
        let history = self.history_service()?;
        history.query_page(query)
    }

    /// Subscribes to live, watch-coalesced snapshots of the bounded history window.
    ///
    /// Dropping or calling [`SubscriptionHandle::cancel`] stops delivery and releases `listener`.
    pub fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<SubscriptionHandle, UiError> {
        let history = self.history_service()?;
        history.subscribe(initial_query, listener)
    }

    /// Writes the selected paste to the system clipboard (marked `local_only` so CrossPaste does
    /// not re-capture its own write). When `update_create_time` is `true`, the item's timestamp
    /// is bumped to the top of history.
    pub fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, UiError> {
        let (paste_dao, pasteboard, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (
                app.paste_dao().clone(),
                app.pasteboard_service().cloned(),
                runtime,
            )
        };

        let paste = paste_dao
            .get_no_delete_paste_data(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;
        let pasteboard = pasteboard.ok_or(UiError::PasteboardUnavailable)?;
        let scope = match mode {
            PasteWriteMode::Default => None,
            PasteWriteMode::PrimaryOnly => Some(PasteWriteScope::PrimaryCategory),
        };

        let written = runtime.block_on(pasteboard.try_write_pasteboard(&paste, true, scope));
        if !written {
            return Err(UiError::ClipboardWriteFailed(format!(
                "paste {paste_id} could not be written to the system clipboard"
            )));
        }

        if update_create_time {
            paste_dao.update_create_time(paste_id)?;
        }

        Ok(PasteWriteOutcome {
            paste_id,
            written_to_clipboard: true,
            ready_to_paste: true,
        })
    }

    /// Prepares a global paste shortcut (`paste_plain_text`, `paste_primary_type`,
    /// `paste_local_last`, `paste_remote_last`) matching Kotlin `DesktopShortKeysAction`:
    /// resolves the target paste, writes it to the system clipboard with `local_only = true`,
    /// updates its `create_time`, and returns `Ok(Some(outcome))` so the native shell can wait
    /// for shortcut modifiers to release and simulate the configured paste keystroke.
    ///
    /// Returns `Ok(None)` when there is no matching paste (including when the live system
    /// clipboard does not correspond to a captured/written paste for `PlainText`/`PrimaryType`,
    /// or when the current paste has no `PasteItem::Text` for `PlainText`).
    pub fn prepare_shortcut_paste(
        &self,
        kind: ShortcutPasteKind,
    ) -> Result<Option<PasteWriteOutcome>, UiError> {
        let (paste_dao, pasteboard, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (
                app.paste_dao().clone(),
                app.pasteboard_service().cloned(),
                runtime,
            )
        };

        let pasteboard = match pasteboard {
            Some(pb) => pb,
            None => {
                return match kind {
                    ShortcutPasteKind::PlainText | ShortcutPasteKind::PrimaryType => Ok(None),
                    ShortcutPasteKind::LocalLast | ShortcutPasteKind::RemoteLast => {
                        let local = matches!(kind, ShortcutPasteKind::LocalLast);
                        let has_target = !paste_dao
                            .search_paste_data(&PasteSearch {
                                local: Some(local),
                                ..PasteSearch::new(Vec::new(), 1)
                            })?
                            .is_empty();
                        if has_target {
                            Err(UiError::PasteboardUnavailable)
                        } else {
                            Ok(None)
                        }
                    }
                };
            }
        };

        let target = match kind {
            ShortcutPasteKind::PlainText | ShortcutPasteKind::PrimaryType => {
                match runtime.block_on(pasteboard.current_paste_id()) {
                    Some(id) => paste_dao.get_no_delete_paste_data(id)?,
                    None => None,
                }
            }
            ShortcutPasteKind::LocalLast => paste_dao
                .search_paste_data(&PasteSearch {
                    local: Some(true),
                    ..PasteSearch::new(Vec::new(), 1)
                })?
                .into_iter()
                .next(),
            ShortcutPasteKind::RemoteLast => paste_dao
                .search_paste_data(&PasteSearch {
                    local: Some(false),
                    ..PasteSearch::new(Vec::new(), 1)
                })?
                .into_iter()
                .next(),
        };

        let Some(paste) = target else {
            return Ok(None);
        };

        let written = match kind {
            ShortcutPasteKind::PlainText => {
                let Some(item) = paste
                    .appear_items()
                    .find(|item| matches!(item, PasteItem::Text(_)))
                else {
                    return Ok(None);
                };
                runtime.block_on(pasteboard.try_write_pasteboard_item_with_id(
                    Some(paste.id),
                    item,
                    true,
                ))
            }
            ShortcutPasteKind::PrimaryType => runtime.block_on(pasteboard.try_write_pasteboard(
                &paste,
                true,
                Some(PasteWriteScope::PrimaryCategory),
            )),
            ShortcutPasteKind::LocalLast | ShortcutPasteKind::RemoteLast => {
                runtime.block_on(pasteboard.try_write_pasteboard(&paste, true, None))
            }
        };

        if !written {
            return Err(UiError::ClipboardWriteFailed(format!(
                "paste {} could not be written to the system clipboard",
                paste.id
            )));
        }

        paste_dao.update_create_time(paste.id)?;

        Ok(Some(PasteWriteOutcome {
            paste_id: paste.id,
            written_to_clipboard: true,
            ready_to_paste: true,
        }))
    }

    /// Prepares the selected paste for immediate pasting from the history panel: writes it to the
    /// clipboard with `local_only = true` while keeping history order stable (`update_create_time
    /// = false`). On success, the native shell may close the panel, restore focus, and dispatch
    /// the paste keystroke (or leave it on the clipboard when Accessibility permission is absent).
    pub fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, UiError> {
        self.copy_paste(paste_id, mode, false)
    }

    /// Loads full on-demand details for a single clipboard item, including full text, HTML/RTF
    /// source, resolved file paths, image pixel dimensions, and linked tag IDs.
    pub fn get_paste_detail(&self, paste_id: i64) -> Result<PasteDetailViewModel, UiError> {
        let (paste_dao, tag_dao) = self.daos()?;
        let paste = paste_dao
            .get_no_delete_paste_data(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;
        let tag_ids = tag_dao.get_paste_tags(paste_id)?;
        Ok(PasteDetailViewModel::from_paste_data(
            &paste,
            tag_ids,
            paste_dao.user_data_path_provider(),
        ))
    }

    /// Marks the paste deleted (matching Kotlin `DesktopPasteMenuService.deletePasteData`),
    /// removing it from history and triggering live subscription updates.
    pub fn delete_paste(&self, paste_id: i64) -> Result<(), UiError> {
        let (paste_dao, drain_notifier) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            (app.paste_dao().clone(), app.clean_delete_drain_notifier())
        };
        paste_dao.mark_delete_paste_data(paste_id)?;
        drain_notifier.notify_one();
        Ok(())
    }

    /// Updates a paste's user-edited display title (`extraInfo.name`) using CAS against the
    /// stored appear item (matching Kotlin `UpdatePasteItemHelper.updateName`), retrying up to
    /// 3 times if concurrent metadata writes (such as OpenGraph titles) raced with the edit.
    pub fn update_paste_title(&self, paste_id: i64, title: String) -> Result<(), UiError> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(UiError::InvalidInput("paste title cannot be empty".into()));
        }
        let (paste_dao, _) = self.daos()?;
        for _ in 0..3 {
            let paste = paste_dao
                .get_loaded_paste_data(paste_id)?
                .ok_or(UiError::PasteNotFound { paste_id })?;
            let Some(mut updated_item) = paste.paste_appear_item.clone() else {
                return Err(UiError::PasteNotFound { paste_id });
            };
            updated_item.set_user_edit_name(trimmed.to_owned());
            crate::guide::strip_guide_index_from_item(&mut updated_item);
            let body_content = reader::get_search_content(&updated_item);
            let mut search_parts: Vec<&str> = vec![trimmed];
            if let Some(body) = body_content.as_deref() {
                search_parts.push(body);
            }
            let search_content = create_search_content(paste.source.as_deref(), search_parts);
            if paste_dao.update_paste_appear_item_if_unchanged(
                &paste,
                &updated_item,
                &search_content,
                0,
            )? {
                return Ok(());
            }
        }
        Err(UiError::Database(format!(
            "concurrent update prevented saving title for paste {paste_id}"
        )))
    }

    /// Loads a `LOADED` text or HTML paste into a [`PasteEditSession`] for the Bubble Editor.
    pub fn load_paste_for_edit(&self, paste_id: i64) -> Result<PasteEditSession, UiError> {
        let (paste_dao, _) = self.daos()?;
        editor::load_paste_for_edit(&paste_dao, paste_id)
    }

    /// Saves edited plain-text content for a `Text` paste with optimistic concurrency.
    pub fn update_paste_text_content(
        &self,
        paste_id: i64,
        text: String,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, UiError> {
        let (paste_dao, _) = self.daos()?;
        editor::update_paste_text_content(&paste_dao, paste_id, text, &original_content_hash)
    }

    /// Saves edited rich-text content for an `Html` paste by serializing `document` to clean HTML
    /// and committing with optimistic concurrency via `SqlPasteDao::update_paste_content`.
    pub fn update_paste_rich_text_content(
        &self,
        paste_id: i64,
        document: RichTextDocument,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, UiError> {
        let (paste_dao, _) = self.daos()?;
        editor::update_paste_rich_text_content(
            &paste_dao,
            paste_id,
            &document,
            &original_content_hash,
        )
    }

    /// Saves a recolored `Color` paste using optimistic concurrency against `original_color_argb`
    /// (matching Kotlin `PasteContentEditor.updateColor`).
    pub fn update_paste_color(
        &self,
        paste_id: i64,
        new_color_argb: i32,
        original_color_argb: i32,
    ) -> Result<PasteEditOutcome, UiError> {
        let (paste_dao, _) = self.daos()?;
        editor::update_paste_color(&paste_dao, paste_id, new_color_argb, original_color_argb)
    }

    /// Materializes a `LOADED` RTF paste into `<storage>/temp/<paste_id>.rtf` (matching Kotlin
    /// `DesktopUISupport.openRtf`) and returns the file path for opening in the OS default app.
    pub fn prepare_rtf_temp_file(&self, paste_id: i64) -> Result<String, UiError> {
        let (paste_dao, _) = self.daos()?;
        let paste = paste_dao
            .get_loaded_paste_data(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;
        let rtf_content = paste
            .paste_appear_item
            .as_ref()
            .and_then(|item| match item {
                PasteItem::Rtf(rtf) => Some(rtf.rtf.as_str()),
                _ => None,
            })
            .or_else(|| {
                paste
                    .paste_collection
                    .paste_items
                    .iter()
                    .find_map(|item| match item {
                        PasteItem::Rtf(rtf) => Some(rtf.rtf.as_str()),
                        _ => None,
                    })
            })
            .ok_or_else(|| UiError::InvalidInput(format!("paste {paste_id} has no RTF content")))?;

        let temp_dir = paste_dao
            .user_data_path_provider()
            .resolve(crosspaste_storage::path::AppFileType::Temp);
        std::fs::create_dir_all(&temp_dir).map_err(|e| UiError::Database(e.to_string()))?;
        let temp_meta =
            std::fs::symlink_metadata(&temp_dir).map_err(|e| UiError::Database(e.to_string()))?;
        if temp_meta.file_type().is_symlink() || !temp_meta.is_dir() {
            return Err(UiError::Database(format!(
                "refusing to write RTF temp file into non-directory: {}",
                temp_dir.display()
            )));
        }
        let file_path = temp_dir.join(format!("{paste_id}.rtf"));
        if let Ok(meta) = std::fs::symlink_metadata(&file_path)
            && (meta.file_type().is_symlink() || !meta.is_file())
        {
            return Err(UiError::Database(format!(
                "refusing to open non-regular RTF temp file: {}",
                file_path.display()
            )));
        }

        let staging_path = temp_dir.join(format!("{paste_id}.{}.rtf.tmp", uuid::Uuid::new_v4()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staging_path)?;
            std::io::Write::write_all(&mut file, rtf_content.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&staging_path, &file_path)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&staging_path);
            return Err(UiError::Database(err.to_string()));
        }
        Ok(file_path.to_string_lossy().into_owned())
    }

    /// Records OCR-extracted text as a local paste attributed to CrossPaste (`source = "CrossPaste"`)
    /// and writes it to the system clipboard with `local_only = true`, matching Kotlin
    /// `ExtractTextMenuContributor.extractText`.
    ///
    /// Returns `Ok(None)` when `text` is blank or discarded by release plugins, or
    /// `Ok(Some(PasteWriteOutcome))` reporting both the created `paste_id` and whether the system
    /// clipboard write actually succeeded.
    pub fn record_extracted_text(
        &self,
        text: String,
    ) -> Result<Option<PasteWriteOutcome>, UiError> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let _lifecycle = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (app_instance_id, release_service, pasteboard, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (
                app.app_info().app_instance_id.clone(),
                app.paste_release_service().clone(),
                app.pasteboard_service().cloned(),
                runtime,
            )
        };

        let paste_item = PasteItem::Text(crosspaste_core::paste::create::text(
            vec!["Unicode String".to_owned()],
            text,
            None,
        ));
        let Some(paste_id) = release_service.create_local_paste_data(
            &app_instance_id,
            paste_item.clone(),
            crosspaste_core::app_info::APP_NAME,
        )?
        else {
            return Ok(None);
        };

        let written = if let Some(pasteboard) = pasteboard {
            let ok = runtime.block_on(pasteboard.try_write_pasteboard_item_with_id(
                Some(paste_id),
                &paste_item,
                true,
            ));
            if !ok {
                tracing::warn!(paste_id, "Failed to write extracted text to pasteboard");
            }
            ok
        } else {
            false
        };
        Ok(Some(PasteWriteOutcome {
            paste_id,
            written_to_clipboard: written,
            ready_to_paste: written,
        }))
    }

    /// Copies the paste to the system clipboard (`local_only = true`) and marks it for delayed
    /// deletion (`cut_paste_data`), scheduling physical managed-file cleanup + row deletion once
    /// the undo window expires (matching Kotlin `DesktopPasteMenuService.cutPasteData`).
    ///
    /// Product design note: CrossPaste intentionally supports only a single active cut operation
    /// per item (and tracks a single pending undo pill in the UI). Duplicate cuts on the same
    /// paste are ignored atomically inside `cut_paste_data`.
    pub fn cut_paste(
        &self,
        paste_id: i64,
        undo_delay_ms: i64,
    ) -> Result<PasteWriteOutcome, UiError> {
        let outcome = self.copy_paste(paste_id, PasteWriteMode::Default, false)?;
        let delay = undo_delay_ms.max(1_000);
        self.schedule_cut_deletion(paste_id, delay)?;
        Ok(outcome)
    }

    /// Cancels a pending cut by atomically transitioning its `PREPARING` delayed-delete task to
    /// `SUCCESS` and restoring the paste to `LOADED` inside a single SQLite write transaction.
    ///
    /// Returns [`UiError::PasteNotFound`] if the undo window has already expired and cleanup
    /// claimed execution, so the UI never reports a false cancellation after files are deleted.
    pub fn cancel_cut(&self, paste_id: i64) -> Result<(), UiError> {
        if let Some(handles) = self
            .pending_cut_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&paste_id)
        {
            for handle in handles {
                handle.abort();
            }
        }
        let (_, task_dao) = self.paste_and_task_daos()?;
        let cancelled = task_dao.cancel_delayed_delete_and_restore_paste(paste_id)?;
        if !cancelled {
            return Err(UiError::PasteNotFound { paste_id });
        }
        Ok(())
    }

    fn schedule_cut_deletion(&self, paste_id: i64, delay_ms: i64) -> Result<(), UiError> {
        let (paste_dao, task_dao, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (
                app.paste_dao().clone(),
                Arc::new(SqlTaskDao::new(app.database().clone())),
                runtime,
            )
        };
        let task_ids = paste_dao.cut_paste_data(paste_id, delay_ms)?;
        let delay = Duration::from_millis(delay_ms.max(0) as u64);
        for task_id in task_ids {
            Self::spawn_delayed_delete(
                &runtime,
                &self.pending_cut_tasks,
                paste_dao.clone(),
                task_dao.clone(),
                paste_id,
                task_id,
                delay,
                false,
            );
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_delayed_delete(
        runtime: &tokio::runtime::Handle,
        pending_cut_tasks: &Arc<Mutex<HashMap<i64, Vec<tokio::task::AbortHandle>>>>,
        paste_dao: Arc<crosspaste_storage::paste::SqlPasteDao>,
        task_dao: Arc<SqlTaskDao>,
        paste_id: i64,
        task_id: i64,
        delay: Duration,
        already_executing: bool,
    ) {
        let pending_map = pending_cut_tasks.clone();
        let handle = runtime.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let _ = tokio::task::spawn_blocking(move || {
                // Atomically claim the PREPARING task (unless resuming an interrupted EXECUTING
                // task from a prior run). If cancel_cut already won the transaction, do nothing.
                let owns_cleanup = already_executing
                    || task_dao
                        .claim_delayed_delete_task(task_id, paste_id)
                        .unwrap_or(false);
                if owns_cleanup {
                    if let Ok(Some(_)) = paste_dao.get_delete_paste_data(paste_id) {
                        let _ = paste_dao.delete_paste_data(paste_id);
                    }
                    let _ = task_dao.success_task(task_id, None);
                }
            })
            .await;
            pending_map
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&paste_id);
        });
        pending_cut_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(paste_id)
            .or_default()
            .push(handle.abort_handle());
    }

    fn paste_and_task_daos(
        &self,
    ) -> Result<(Arc<crosspaste_storage::paste::SqlPasteDao>, Arc<SqlTaskDao>), UiError> {
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        Ok((
            app.paste_dao().clone(),
            Arc::new(SqlTaskDao::new(app.database().clone())),
        ))
    }

    /// Returns currently `CONNECTED` paired devices for the card context menu's "Sync to" submenu.
    pub fn list_connected_devices(&self) -> Result<Vec<ConnectedDeviceViewModel>, UiError> {
        let sync_manager = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            app.sync_manager().clone()
        };
        let infos = sync_manager.subscribe_real_time_sync_runtime_infos();
        let connected = infos
            .borrow()
            .iter()
            .filter(|info| info.connect_state == sync_state::CONNECTED)
            .map(|info| ConnectedDeviceViewModel {
                app_instance_id: info.app_instance_id.clone(),
                display_name: info.display_name().to_owned(),
            })
            .collect();
        Ok(connected)
    }

    /// Sends a single local paste directly to a specific paired peer device ("Sync to"),
    /// routing file/image pastes through `send_file_paste` and non-file pastes through
    /// `send_paste`. Holds only a shared read lock on `service_host` so concurrent UI reads
    /// (`get_paste_detail`, history queries, device list) never block during network transfer.
    pub fn sync_paste_to_device(
        &self,
        paste_id: i64,
        target_app_instance_id: String,
    ) -> Result<(), UiError> {
        let target = target_app_instance_id.trim();
        if target.is_empty() {
            return Err(UiError::InvalidInput(
                "target device id cannot be empty".into(),
            ));
        }
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        let paste = app
            .paste_dao()
            .get_loaded_paste_data(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;
        if paste.remote {
            return Err(UiError::InvalidInput(
                "only local pastes can be sent to another device".into(),
            ));
        }
        let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
        let paste_type = paste.paste_type();
        if paste_type == PasteType::FILE || paste_type == PasteType::IMAGE {
            runtime
                .block_on(app.send_file_paste(paste_id, target))
                .map(|_| ())
                .map_err(|err| UiError::SyncFailed(format!("{err:?}")))
        } else {
            runtime
                .block_on(app.send_paste(paste_id, target))
                .map_err(|err| UiError::SyncFailed(format!("{err:?}")))
        }
    }

    /// Returns all tags ordered by `sortOrder ASC`.
    pub fn list_tags(&self) -> Result<Vec<PasteTagViewModel>, UiError> {
        let (_, tag_dao) = self.daos()?;
        Ok(tag_dao
            .get_all_tags()?
            .into_iter()
            .map(PasteTagViewModel::from)
            .collect())
    }

    /// Creates a new tag placed at the end of the sort order.
    pub fn create_tag(&self, name: String, color: i64) -> Result<PasteTagViewModel, UiError> {
        let (_, tag_dao) = self.daos()?;
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(UiError::InvalidInput("tag name cannot be empty".into()));
        }
        let id = tag_dao.create_paste_tag(trimmed, color)?;
        let tag = tag_dao
            .get_all_tags()?
            .into_iter()
            .find(|tag| tag.id == id)
            .map(PasteTagViewModel::from)
            .unwrap_or(PasteTagViewModel {
                id,
                name: trimmed.to_owned(),
                color,
                sort_order: 0,
            });
        Ok(tag)
    }

    /// Renames an existing tag. Rejects blank names rather than silently deleting the tag.
    pub fn rename_tag(&self, tag_id: i64, name: String) -> Result<(), UiError> {
        let (_, tag_dao) = self.daos()?;
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(UiError::InvalidInput("tag name cannot be empty".into()));
        }
        tag_dao.update_paste_tag_name(tag_id, trimmed)?;
        Ok(())
    }

    /// Updates a tag's ARGB color swatch.
    pub fn update_tag_color(&self, tag_id: i64, color: i64) -> Result<(), UiError> {
        let (_, tag_dao) = self.daos()?;
        tag_dao.update_paste_tag_color(tag_id, color)?;
        Ok(())
    }

    /// Deletes a tag and unlinks it from all pastes.
    pub fn delete_tag(&self, tag_id: i64) -> Result<(), UiError> {
        let (_, tag_dao) = self.daos()?;
        tag_dao.delete_paste_tag(tag_id)?;
        Ok(())
    }

    /// Updates tag sort order (`1..=N` in the given order).
    pub fn reorder_tags(&self, ordered_ids: Vec<i64>) -> Result<(), UiError> {
        let (_, tag_dao) = self.daos()?;
        tag_dao.update_paste_tags_sort_order(&ordered_ids)?;
        Ok(())
    }

    /// Returns the tag IDs linked to a single paste.
    pub fn get_paste_tags(&self, paste_id: i64) -> Result<Vec<i64>, UiError> {
        let (_, tag_dao) = self.daos()?;
        Ok(tag_dao.get_paste_tags(paste_id)?)
    }

    /// Toggles the link between `paste_id` and `tag_id` inside a single write transaction,
    /// rejecting deleted/non-existent pastes or tags so orphaned links cannot be inserted.
    pub fn toggle_paste_tag(&self, paste_id: i64, tag_id: i64) -> Result<Vec<i64>, UiError> {
        let (_, tag_dao) = self.daos()?;
        match tag_dao.switch_pin_paste_tag_checked(paste_id, tag_id)? {
            crosspaste_storage::paste::SwitchPinOutcome::Updated(tag_ids) => Ok(tag_ids),
            crosspaste_storage::paste::SwitchPinOutcome::PasteNotFound => {
                Err(UiError::PasteNotFound { paste_id })
            }
            crosspaste_storage::paste::SwitchPinOutcome::TagNotFound => {
                Err(UiError::TagNotFound { tag_id })
            }
        }
    }

    /// Returns the active locale and layout direction snapshot.
    pub fn current_locale(&self) -> LocaleSnapshot {
        self.localization.current_locale()
    }

    /// Lists all 10 supported desktop locales in Kotlin's `SupportedLanguages.LANGUAGE_LIST` order.
    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        self.localization.supported_locales()
    }

    /// Switches the active UI language, persists Kotlin's legacy language code to `appConfig.json`,
    /// and notifies all locale subscribers.
    pub fn set_locale(&self, locale: &str) -> Result<LocaleSnapshot, UiError> {
        let info = crate::i18n::I18nCatalog::global()
            .locale_info(locale)
            .ok_or_else(|| UiError::InvalidInput(format!("unsupported locale: {locale}")))?;
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            app.save_language(&info.legacy_code).map_err(|e| {
                UiError::InvalidInput(format!("failed to persist language setting: {e}"))
            })?;
        }
        let snapshot = self.localization.set_locale(&info.code)?;
        let guide = self
            .guide
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(guide) = guide
            && let Err(error) = guide.update_data()
        {
            tracing::warn!(%error, locale = %info.code, "Failed to update guide cards for new locale");
        }
        Ok(snapshot)
    }

    /// Subscribes to active-locale and layout-direction changes.
    pub fn subscribe_locale(
        &self,
        listener: Arc<dyn LocaleListener>,
    ) -> Result<LocaleSubscriptionHandle, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.localization.subscribe(listener))
    }

    /// Formats a Fluent message key in the active locale with English fallback.
    pub fn translate(&self, key: &str, args: &[TextArg]) -> String {
        self.localization.translate(key, args)
    }

    /// Computes relative time labels for visible rows in the active locale without republishing
    /// history snapshots.
    pub fn format_relative_times(&self, timestamps_ms: &[i64]) -> Vec<RelativeTime> {
        self.localization.format_relative_times_now(timestamps_ms)
    }

    fn daos(
        &self,
    ) -> Result<
        (
            Arc<crosspaste_storage::paste::SqlPasteDao>,
            Arc<crosspaste_storage::paste::SqlPasteTagDao>,
        ),
        UiError,
    > {
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        Ok((app.paste_dao().clone(), app.paste_tag_dao().clone()))
    }

    // MARK: - Storage Management, Migration, Export & Import

    /// Returns aggregate counts and byte sizes across active pastes (`tagged_only = false` for
    /// all items, `true` for tagged items only).
    pub fn get_storage_statistics(
        &self,
        tagged_only: bool,
    ) -> Result<StorageStatisticsViewModel, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (paste_dao, _) = self.daos()?;
        let filter = if tagged_only { Some(true) } else { None };
        let info = paste_dao.get_paste_resource_info(filter)?;
        Ok(StorageStatisticsViewModel::from(info))
    }

    /// Marks every untagged paste as deleted and immediately reclaims its managed files and
    /// SQLite row (Kotlin `StorageStatisticsView` "Clear now"). Returns the number of items queued.
    pub fn clear_untagged_pastes(&self) -> Result<u64, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (paste_dao, task_dao, drain_notifier) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            (
                app.paste_dao().clone(),
                Arc::new(SqlTaskDao::new(app.database().clone())),
                app.clean_delete_drain_notifier(),
            )
        };
        let queued = paste_dao.mark_all_delete_except_tagged()?;
        let _ = crosspaste_app::clean::drain_delete_paste_tasks(&paste_dao, &task_dao);
        drain_notifier.notify_one();
        Ok(queued.len() as u64)
    }

    /// Validates a user-selected folder for received large files against the current managed
    /// storage root. Returns the i18n error key on rejection, or `None` when usable.
    pub fn validate_large_file_destination(&self, path: String) -> Result<Option<String>, UiError> {
        let storage_root = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            app.effective_storage_root().to_path_buf()
        };
        Ok(
            crosspaste_app::storage_migration::validate_large_file_destination(
                std::path::Path::new(&path),
                &storage_root,
            )
            .map(str::to_owned),
        )
    }

    /// Validates a user-selected directory for storage migration. Returns the i18n error key (or
    /// message when disabled in debug builds) on rejection, or `None` when usable.
    pub fn check_storage_migration_path(&self, path: String) -> Result<Option<String>, UiError> {
        let (storage_root, allowed) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            (
                app.effective_storage_root().to_path_buf(),
                host.is_storage_migration_allowed(),
            )
        };
        if !allowed {
            return Ok(Some(
                crosspaste_app::storage_migration::DEBUG_MIGRATION_DISABLED_MESSAGE.to_owned(),
            ));
        }
        Ok(crosspaste_app::storage_migration::check_migration_path(
            std::path::Path::new(&path),
            &storage_root,
        )
        .map(str::to_owned))
    }

    /// Stops all services, closes SQLite, migrates managed storage into `target_path` while still
    /// holding `app.lock`, updates `appConfig.json`, removes origin storage directories, and
    /// releases `app.lock` so the shell can relaunch the application cleanly.
    ///
    /// Waits for any in-flight import, export, or untagged-cleanup operation to finish first and
    /// blocks new transfers while migration runs.
    pub fn migrate_storage_and_shutdown(&self, target_path: String) -> Result<(), UiError> {
        if let Some(error_key) = self.check_storage_migration_path(target_path.clone())? {
            return Err(UiError::InvalidInput(error_key));
        }
        let _migration_guard = self
            .storage_lifecycle_lock
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(error_key) = self.check_storage_migration_path(target_path.clone())? {
            return Err(UiError::InvalidInput(error_key));
        }
        self.stop_presentation_services();
        let Some(mut host) = self
            .service_host
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        else {
            return Err(UiError::HostStopped);
        };
        host.shutdown_and_migrate(std::path::PathBuf::from(target_path))
            .map_err(UiError::InvalidInput)
    }

    /// Exports clipboard history matching `request` into a Kotlin-compatible `.data` archive.
    pub fn export_pastes(
        &self,
        request: ExportRequest,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ExportResult, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (paste_dao, _) = self.daos()?;
        self.storage_transfer
            .run_export(&paste_dao, request, listener)
    }

    /// Imports clipboard history from a Kotlin-compatible `.data` archive into managed storage.
    pub fn import_pastes(
        &self,
        archive_path: String,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ImportResult, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (paste_dao, drain_notifier) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            (app.paste_dao().clone(), app.clean_delete_drain_notifier())
        };
        let result = self
            .storage_transfer
            .run_import(&paste_dao, &archive_path, listener);
        // Reclaim any rows that failed mid-import and were marked deleted.
        drain_notifier.notify_one();
        result
    }

    /// Loads saved notifications from `notifications.json` (quarantining corrupt files).
    pub fn load_saved_notifications(&self) -> Result<NotificationCenterSnapshot, UiError> {
        self.notification_center.load()
    }

    /// Returns the latest in-memory Notification Center snapshot localized in the current locale.
    pub fn current_saved_notifications(&self) -> NotificationCenterSnapshot {
        self.notification_center.current_snapshot()
    }

    /// Saves a persistent notice to the Notification Center. Returns `false` if `once_key` was
    /// already delivered previously.
    pub fn save_notification(
        &self,
        title_key: String,
        message_key: Option<String>,
        message_type: NotificationMessageType,
        once_key: Option<String>,
        message_args: Vec<String>,
    ) -> Result<bool, UiError> {
        self.notification_center
            .save(title_key, message_key, message_type, once_key, message_args)
    }

    /// Clears all saved notifications while retaining `deliveredOnceKeys`.
    pub fn clear_saved_notifications(&self) -> Result<NotificationCenterSnapshot, UiError> {
        self.notification_center.clear_all()
    }

    /// Subscribes `listener` to Notification Center updates.
    pub fn subscribe_saved_notifications(
        &self,
        listener: Arc<dyn NotificationCenterListener>,
    ) -> Result<NotificationCenterSubscriptionHandle, UiError> {
        Ok(self.notification_center.subscribe(listener))
    }

    /// Seeds `lastSeenChangelogVersion` once when blank, matching Kotlin `MainMenuView.kt`:
    /// fresh installs seed `currentVersion` (no badge), while upgrades from older builds seed
    /// `"0.0.0"` so the unread changelog badge is shown.
    pub fn seed_changelog_version_if_needed(&self) -> Result<SettingsSnapshot, UiError> {
        let current = self.settings.current_snapshot();
        if !current.last_seen_changelog_version.trim().is_empty() {
            return Ok(current);
        }
        let seed = if self.first_launch {
            self.settings.app_version().to_owned()
        } else {
            "0.0.0".to_owned()
        };
        self.settings.update(SettingsPatch {
            last_seen_changelog_version: Some(seed),
            ..Default::default()
        })
    }

    /// Loads bundled product changelog entries localized for the active UI language.
    pub fn load_changelog_entries(&self) -> Vec<ChangelogEntry> {
        load_changelog_entries(&self.localization.current_locale().locale)
    }

    /// Returns the user plugins folder path (`<storage_root>/plugins`), creating it if needed.
    pub fn plugins_directory(&self) -> Result<String, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(plugins.plugins_directory())
    }

    /// Returns the latest cached plugin list snapshot localized in the active UI language.
    pub fn current_plugins(&self) -> Result<PluginListSnapshot, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(plugins.current_snapshot())
    }

    /// Rescans the plugins directory and rechecks executable dependencies.
    pub fn reload_plugins(&self) -> Result<PluginListSnapshot, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        plugins.reload()
    }

    /// Persists the user's enable/disable decision for the plugin at `directory_path`.
    /// Enabling requires `approval` matching the manifest currently loaded for `directory_path`.
    pub fn set_plugin_enabled(
        &self,
        directory_path: String,
        enabled: bool,
        approval: Option<PluginEnableApproval>,
    ) -> Result<PluginListSnapshot, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        plugins.set_enabled(&directory_path, enabled, approval.as_ref())
    }

    /// Subscribes `listener` to plugin list and localization updates.
    pub fn subscribe_plugins(
        &self,
        listener: Arc<dyn PluginsListener>,
    ) -> Result<PluginsSubscriptionHandle, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        Ok(plugins.subscribe(listener))
    }

    /// Executes a runnable plugin on `paste_id` (optionally with submenu `action_id`).
    pub fn run_plugin_on_paste(
        &self,
        directory_path: String,
        paste_id: i64,
        action_id: Option<String>,
    ) -> Result<PluginRunResult, UiError> {
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)?;
        plugins.run_on_paste(&directory_path, paste_id, action_id.as_deref())
    }

    /// Consumes files, images, URLs, or text dropped onto a native window (matching Kotlin
    /// `DragTargetContentView`), recording a new history item and queueing auto-sync.
    pub fn consume_dropped_content(
        &self,
        payload: DroppedPastePayload,
    ) -> Result<Option<i64>, UiError> {
        let _lifecycle = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        Ok(app.consume_dropped_content(payload)?)
    }

    fn stop_presentation_services(&self) {
        if let Some(handle) = self
            .legacy_network_interface_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            handle.abort();
        }
        if let Some(handle) = self
            .oversized_paste_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            handle.abort();
        }
        if let Some(handle) = self
            .universal_clipboard_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            handle.abort();
        }
        let handles: Vec<tokio::task::AbortHandle> = self
            .pending_cut_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain()
            .flat_map(|(_, list)| list)
            .collect();
        for handle in handles {
            handle.abort();
        }
        if let Some(plugins) = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            plugins.shutdown();
        }
        if let Some(devices) = self
            .devices
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            devices.stop();
        }
        self.network_interfaces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(network_profile) = self
            .network_profile
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            network_profile.shutdown();
        }
        if let Some(sync_progress) = self
            .sync_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            sync_progress.shutdown();
        }
        self.localization.shutdown();
        self.guide
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(history) = self
            .history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            history.shutdown();
        }
    }

    /// Non-blocking trigger for idle memory reclamation: dispatches SQLite `PRAGMA shrink_memory`
    /// onto the Tokio blocking pool so hidden desktop shells release cached database pages promptly.
    ///
    /// Debounced with a 3-second cooldown (`IDLE_MEMORY_RECLAIM_COOLDOWN_MS`). Safe no-op when
    /// the host is stopped, shutting down, migrating storage, or still within the cooldown window.
    /// Never blocks the calling UI thread.
    pub fn release_idle_memory(&self) {
        let _ = self.release_idle_memory_with_callback(|| {});
    }

    /// Non-blocking trigger for idle memory reclamation with a completion hook executed on the
    /// Tokio blocking worker immediately after SQLite `PRAGMA shrink_memory` finishes.
    ///
    /// Returns `true` when a background reclaim task was dispatched (so `after_shrink` will run on
    /// the blocking worker once `db.shrink_memory()` completes), or `false` when skipped (host
    /// stopped, shutting down/migrating, or within `IDLE_MEMORY_RECLAIM_COOLDOWN_MS`), in which
    /// case `after_shrink` is not invoked.
    pub fn release_idle_memory_with_callback<F>(&self, after_shrink: F) -> bool
    where
        F: FnOnce() + Send + 'static,
    {
        let now_ms = self
            .idle_reclaim_clock_origin
            .elapsed()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        self.release_idle_memory_at(now_ms, after_shrink).is_some()
    }

    fn release_idle_memory_at<F>(
        &self,
        now_ms: i64,
        after_shrink: F,
    ) -> Option<tokio::task::JoinHandle<()>>
    where
        F: FnOnce() + Send + 'static,
    {
        let guard = match self.service_host.try_read() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        let host = guard.as_ref()?;
        let app = host.app()?;
        let runtime = host.runtime_handle()?;

        let mut prev = self.last_idle_memory_reclaim_ms.load(Ordering::Acquire);
        loop {
            if now_ms.saturating_sub(prev) < IDLE_MEMORY_RECLAIM_COOLDOWN_MS {
                return None;
            }
            match self.last_idle_memory_reclaim_ms.compare_exchange_weak(
                prev,
                now_ms,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => prev = actual,
            }
        }

        let db = app.database().clone();
        Some(runtime.spawn_blocking(move || {
            db.shrink_memory();
            after_shrink();
        }))
    }

    /// Cancels all remaining history subscriptions, stops application services, closes SQLite,
    /// and releases `app.lock`. Safe to call more than once.
    pub fn shutdown(&self) {
        self.stop_presentation_services();
        if let Some(mut host) = self
            .service_host
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            host.shutdown();
        }
    }

    fn history_service(&self) -> Result<Arc<HistoryService>, UiError> {
        self.history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .cloned()
            .ok_or(UiError::HostStopped)
    }

    fn network_profile_service(&self) -> Result<Arc<NetworkProfileService>, UiError> {
        self.network_profile
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .cloned()
            .ok_or(UiError::HostStopped)
    }
}

impl Drop for AppHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use crosspaste_app::app_lock::AppLock;
    use crosspaste_app::bootstrap::Bootstrap;
    use crosspaste_app::config::AppConfig;
    use crosspaste_core::paste::{
        PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
    };
    use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
    use crosspaste_platform::pasteboard::{
        ActiveApp, Pasteboard, PasteboardChange, PasteboardContents, RemoteSource, Representation,
    };

    use super::*;
    use crate::model::MIN_SEARCH_WINDOW_HEIGHT;

    #[derive(Default)]
    struct IsolatedTestPasteboard {
        state: Mutex<(i64, Option<PasteboardContents>)>,
        reject_writes: std::sync::atomic::AtomicBool,
    }

    impl IsolatedTestPasteboard {
        fn last_written(&self) -> Option<PasteboardContents> {
            self.state.lock().unwrap().1.clone()
        }

        fn set_reject_writes(&self, reject: bool) {
            self.reject_writes
                .store(reject, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Pasteboard for IsolatedTestPasteboard {
        fn change_count(&self) -> i64 {
            self.state.lock().unwrap().0
        }

        fn change(&self, known: i64) -> PasteboardChange {
            let count = self.change_count();
            PasteboardChange {
                change_count: count,
                remote: RemoteSource::Local,
                from_crosspaste: count != known,
                concealed: false,
                types: Vec::new(),
            }
        }

        fn read(&self) -> Option<PasteboardContents> {
            self.state.lock().unwrap().1.clone()
        }

        fn active_app(&self) -> Option<ActiveApp> {
            None
        }

        fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
            if self.reject_writes.load(std::sync::atomic::Ordering::SeqCst) {
                return None;
            }
            let mut state = self.state.lock().unwrap();
            state.0 += 1;
            state.1 = Some(contents.clone());
            Some(state.0)
        }
    }

    fn single_instance_for(dir: &Path, port: i32) -> SingleInstanceBootstrap {
        single_instance_for_launch(dir, port, false)
    }

    fn single_instance_for_launch(
        dir: &Path,
        port: i32,
        first_launch: bool,
    ) -> SingleInstanceBootstrap {
        let mut app_lock = AppLock::new(dir);
        let state = app_lock.acquire_lock();
        assert!(state.acquired_lock, "expected to acquire test app.lock");
        let bootstrap = Bootstrap {
            user_dir: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
            app_instance_id: "ui-core-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                enable_auto_start_up: false,
                ..AppConfig::default()
            },
        };
        SingleInstanceBootstrap::from_parts(bootstrap, app_lock, first_launch)
    }

    fn start_test_host(dir: &Path, port: i32) -> AppHost {
        start_test_host_with_pasteboard(dir, port, Arc::new(IsolatedTestPasteboard::default()))
    }

    fn start_test_host_with_pasteboard(
        dir: &Path,
        port: i32,
        pasteboard: Arc<dyn Pasteboard>,
    ) -> AppHost {
        AppHost::start_with_single_instance(
            single_instance_for(dir, port),
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: Some(pasteboard),
                allow_storage_migration: !cfg!(debug_assertions),
            },
        )
        .expect("test AppHost should start")
    }

    #[test]
    fn app_host_starts_queries_and_shuts_down_releasing_subscriptions_and_lock() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);
        assert!(host.is_running());
        assert_eq!(host.app_instance_id(), "ui-core-test");
        assert!(matches!(host.sync_status(), SyncStatus::Running { port } if port != 0));

        // Insert a paste directly through the underlying DAO and verify query_history_page sees it.
        let paste_id = {
            let guard = host.service_host.read().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            let paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::TEXT.code,
                create_time: 12345,
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "hello from ui-core".into(),
                    None,
                ))),
                ..Default::default()
            };
            dao.create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap()
        };

        let page = host
            .query_history_page(HistoryQuery {
                generation: 1,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, paste_id);
        assert_eq!(page.items[0].preview, "hello from ui-core");

        // Keep a subscription alive across shutdown and verify shutdown releases its listener.
        struct NoopListener(Mutex<usize>, Condvar);
        impl HistoryListener for NoopListener {
            fn on_snapshot(&self, _snapshot: HistorySnapshot) {
                let mut count = self.0.lock().unwrap();
                *count += 1;
                self.1.notify_all();
            }
        }
        let listener = Arc::new(NoopListener(Mutex::new(0), Condvar::new()));
        let weak_listener = Arc::downgrade(&listener);
        let _handle = host
            .subscribe_history(HistoryQuery::default(), listener.clone())
            .unwrap();
        {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut count = listener.0.lock().unwrap();
            while *count == 0 {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero());
                count = listener.1.wait_timeout(count, remaining).unwrap().0;
            }
        }
        drop(listener);

        host.shutdown();
        host.shutdown();
        assert!(!host.is_running());
        assert!(
            weak_listener.upgrade().is_none(),
            "AppHost::shutdown must cancel and release active subscription listeners"
        );
        assert!(matches!(
            host.query_history_page(HistoryQuery::default()),
            Err(UiError::HostStopped)
        ));

        // app.lock is released after shutdown.
        let mut next_lock = AppLock::new(dir.path());
        assert!(next_lock.acquire_lock().acquired_lock);
    }

    #[test]
    fn copy_paste_returns_not_found_for_missing_id() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);
        let err = host
            .paste_selected(999_999, PasteWriteMode::Default)
            .unwrap_err();
        assert_eq!(err, UiError::PasteNotFound { paste_id: 999_999 });
        host.shutdown();
    }

    #[test]
    fn detail_tags_filtering_and_delete_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);
        assert_eq!(host.search_window_height(), 332);

        let (p1, p2) = {
            let guard = host.service_host.read().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            let paste1 = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::TEXT.code,
                create_time: 1000,
                source: Some("Notes".into()),
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "first full text payload".into(),
                    None,
                ))),
                ..Default::default()
            };
            let paste2 = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::TEXT.code,
                create_time: 2000,
                source: Some("Terminal".into()),
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "second item".into(),
                    None,
                ))),
                ..Default::default()
            };
            (
                dao.create_paste_data(&paste1, Some(paste_state::LOADED))
                    .unwrap(),
                dao.create_paste_data(&paste2, Some(paste_state::LOADED))
                    .unwrap(),
            )
        };

        let tag = host.create_tag("Work".into(), 0xFF3366FF).unwrap();
        assert_eq!(tag.name, "Work");
        assert_eq!(host.list_tags().unwrap().len(), 1);

        let linked = host.toggle_paste_tag(p1, tag.id).unwrap();
        assert_eq!(linked, vec![tag.id]);

        let filtered = host
            .query_history_page(HistoryQuery {
                generation: 1,
                tag_id: Some(tag.id),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(filtered.items.len(), 1);
        assert_eq!(filtered.items[0].id, p1);
        assert_eq!(filtered.items[0].char_count, Some(23));

        let detail = host.get_paste_detail(p1).unwrap();
        assert_eq!(detail.full_text.as_deref(), Some("first full text payload"));
        assert_eq!(detail.tag_ids, vec![tag.id]);

        host.rename_tag(tag.id, "Pinned".into()).unwrap();
        assert_eq!(host.list_tags().unwrap()[0].name, "Pinned");

        // Blank tag names are rejected without deleting the tag.
        assert!(matches!(
            host.rename_tag(tag.id, "   ".into()),
            Err(UiError::InvalidInput(_))
        ));
        assert!(matches!(
            host.create_tag("  ".into(), 0),
            Err(UiError::InvalidInput(_))
        ));
        assert_eq!(host.list_tags().unwrap()[0].name, "Pinned");

        host.delete_paste(p2).unwrap();
        // Toggling a tag on a deleted paste returns PasteNotFound and inserts no link.
        assert_eq!(
            host.toggle_paste_tag(p2, tag.id),
            Err(UiError::PasteNotFound { paste_id: p2 })
        );
        assert!(host.get_paste_tags(p2).unwrap().is_empty());

        let remaining = host
            .query_history_page(HistoryQuery {
                generation: 2,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(remaining.items.len(), 1);
        assert_eq!(remaining.items[0].id, p1);

        host.delete_tag(tag.id).unwrap();
        assert!(host.list_tags().unwrap().is_empty());
        assert!(host.get_paste_tags(p1).unwrap().is_empty());

        // Toggling a deleted tag returns TagNotFound and does not insert an orphaned link.
        assert_eq!(
            host.toggle_paste_tag(p1, tag.id),
            Err(UiError::TagNotFound { tag_id: tag.id })
        );
        assert!(host.get_paste_tags(p1).unwrap().is_empty());

        host.shutdown();
    }

    #[test]
    fn negative_search_window_height_clamps_to_minimum() {
        let dir = tempfile::tempdir().unwrap();
        let mut app_lock = AppLock::new(dir.path());
        let state = app_lock.acquire_lock();
        assert!(state.acquired_lock);
        let bootstrap = Bootstrap {
            user_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
            app_instance_id: "ui-core-height-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port: 0,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                enable_auto_start_up: false,
                search_window_height: -1,
                ..AppConfig::default()
            },
        };
        let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, state.first_launch);
        let host = AppHost::start_with_single_instance(
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: Some(Arc::new(IsolatedTestPasteboard::default())),
                allow_storage_migration: !cfg!(debug_assertions),
            },
        )
        .unwrap();
        assert_eq!(host.search_window_height(), MIN_SEARCH_WINDOW_HEIGHT);
        host.shutdown();
    }

    #[test]
    fn update_paste_title_cancel_cut_and_connected_devices_work() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);

        let paste_id = {
            let guard = host.service_host.read().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            let paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::TEXT.code,
                create_time: 5000,
                source: Some("Safari".into()),
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "body text".into(),
                    None,
                ))),
                ..Default::default()
            };
            dao.create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap()
        };

        assert!(matches!(
            host.update_paste_title(paste_id, "   ".into()),
            Err(UiError::InvalidInput(_))
        ));

        host.update_paste_title(paste_id, "Release Notes".into())
            .unwrap();
        for term in ["Safari", "Release", "body"] {
            let found = host
                .query_history_page(HistoryQuery {
                    generation: 1,
                    search_text: term.into(),
                    limit: 10,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(
                found.items.len(),
                1,
                "expected renamed paste to match search term `{term}`"
            );
            assert_eq!(found.items[0].title.as_deref(), Some("Release Notes"));
        }

        // Schedule cut deletion and cancel it before expiry -> row restored & task invalidated.
        host.schedule_cut_deletion(paste_id, 5_000).unwrap();
        let after_cut = host
            .query_history_page(HistoryQuery {
                generation: 2,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert!(after_cut.items.is_empty());

        host.cancel_cut(paste_id).unwrap();
        let after_cancel = host
            .query_history_page(HistoryQuery {
                generation: 3,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(after_cancel.items.len(), 1);
        assert_eq!(after_cancel.items[0].id, paste_id);
        {
            let (_, task_dao) = host.paste_and_task_daos().unwrap();
            assert!(
                task_dao
                    .get_preparing_delayed_delete_tasks()
                    .unwrap()
                    .is_empty(),
                "cancel_cut must invalidate preparing delayed-delete tasks"
            );
        }

        // Let a short delayed-delete cut expire and verify managed file & row are physically deleted.
        let (file_paste_id, managed_file_path) = {
            let guard = host.service_host.read().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            let paths = dao.user_data_path_provider();

            let mut tree = indexmap::IndexMap::new();
            tree.insert(
                "sample.txt".into(),
                crosspaste_core::paste::FileInfoTree::File {
                    size: 5,
                    hash: "h".into(),
                },
            );
            let mut paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::FILE.code,
                create_time: 6000,
                ..Default::default()
            };
            let id = dao
                .create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap();
            paste.id = id;
            let rel_path = crosspaste_storage::path::create_paste_relative_path(
                &paste.paste_coordinate(),
                "sample.txt",
            );
            let full_path = paths
                .resolve(crosspaste_storage::path::AppFileType::File)
                .join(&rel_path);
            std::fs::create_dir_all(full_path.parent().unwrap()).unwrap();
            std::fs::write(&full_path, b"hello").unwrap();
            paste.paste_appear_item = Some(PasteItem::Files(create::files(
                Vec::new(),
                None,
                vec![rel_path],
                tree,
                None,
            )));
            dao.update_file_path(&paste).unwrap();
            (id, full_path)
        };
        assert!(managed_file_path.exists());
        host.schedule_cut_deletion(file_paste_id, 50).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while managed_file_path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !managed_file_path.exists(),
            "expired cut must physically delete managed file"
        );
        {
            let (paste_dao, task_dao) = host.paste_and_task_daos().unwrap();
            assert!(
                paste_dao
                    .get_delete_paste_data(file_paste_id)
                    .unwrap()
                    .is_none()
            );
            assert!(
                task_dao
                    .get_preparing_delayed_delete_tasks()
                    .unwrap()
                    .is_empty()
            );
        }

        assert!(host.list_connected_devices().unwrap().is_empty());
        assert!(matches!(
            host.sync_paste_to_device(paste_id, "  ".into()),
            Err(UiError::InvalidInput(_))
        ));

        // Verify atomic race between cleanup claim and cancel_cut: once cleanup claims EXECUTING,
        // cancel_cut must fail and never restore the paste to LOADED.
        let race_paste_id = {
            let guard = host.service_host.read().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            let paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::TEXT.code,
                create_time: 7000,
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "race item".into(),
                    None,
                ))),
                ..Default::default()
            };
            dao.create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap()
        };
        let (paste_dao, task_dao) = host.paste_and_task_daos().unwrap();
        let race_tasks = paste_dao.cut_paste_data(race_paste_id, 60_000).unwrap();
        assert_eq!(race_tasks.len(), 1);
        // Product design: duplicate cut on the same item must not enqueue a second active task.
        assert!(
            paste_dao
                .cut_paste_data(race_paste_id, 60_000)
                .unwrap()
                .is_empty(),
            "duplicate cut_paste_data must be a no-op while an active cut task exists"
        );
        assert!(
            task_dao
                .claim_delayed_delete_task(race_tasks[0], race_paste_id)
                .unwrap()
        );
        // Even if a stray PREPARING task existed alongside an EXECUTING task, cancel_cut must
        // refuse to restore the paste while cleanup is executing.
        let _ = task_dao
            .create_task(
                Some(race_paste_id),
                crosspaste_storage::task::task_type::DELAYED_DELETE_PASTE_TASK,
                &PasteTaskExtraInfo::DelayedDelete(
                    crosspaste_storage::task::DelayedDeleteExtraInfo::new(
                        now_epoch_millis() + 60_000,
                    ),
                ),
            )
            .unwrap();
        assert_eq!(
            host.cancel_cut(race_paste_id),
            Err(UiError::PasteNotFound {
                paste_id: race_paste_id
            })
        );
        assert!(
            paste_dao
                .get_loaded_paste_data(race_paste_id)
                .unwrap()
                .is_none(),
            "claimed cut must never be restored to LOADED by late cancel_cut"
        );

        host.shutdown();
    }

    #[test]
    fn current_devices_is_populated_before_subscribe_and_refresh_failure_notifies() {
        struct CollectingNotifications(Mutex<Vec<crate::notifications::UiNotification>>);
        impl NotificationListener for CollectingNotifications {
            fn on_notification(&self, notification: crate::notifications::UiNotification) {
                self.0.lock().unwrap().push(notification);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);

        // Before any `subscribe_devices` listener attaches, `current_devices()` must already
        // hold the initial computed snapshot (`revision >= 1`).
        let snapshot = host.current_devices().unwrap();
        assert!(
            snapshot.revision >= 1,
            "expected initial computed snapshot revision >= 1, got {}",
            snapshot.revision
        );
        assert!(snapshot.blocked_devices.is_empty());

        // `unblock_device` on a non-existent id returns false cleanly.
        assert!(!host.unblock_device("missing-device").unwrap());

        // Refreshing a missing/unreachable device must emit the localized failure toast.
        let collector = Arc::new(CollectingNotifications(Mutex::new(Vec::new())));
        let _sub = host.subscribe_notifications(collector.clone()).unwrap();
        let err = host.refresh_device("missing-peer");
        assert!(matches!(err, Err(UiError::SyncFailed(_))));

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if !collector.0.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let received = collector.0.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].message_type, NotificationMessageType::Error);

        host.shutdown();
    }

    #[test]
    fn concurrent_unblock_device_preserves_both_removals() {
        use crosspaste_core::app_info::AppInfo;
        use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
        use crosspaste_core::platform::Platform;

        let make_info = |id: &str| SyncInfo {
            app_info: AppInfo {
                app_instance_id: id.into(),
                app_version: "3.0.0".into(),
                app_revision: "dev".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: format!("dev-{id}"),
                device_name: format!("Device {id}"),
                platform: Platform {
                    name: Platform::WINDOWS.into(),
                    arch: "x86_64".into(),
                    bit_mode: 64,
                    version: "11".into(),
                },
                host_info_list: vec![HostInfo {
                    network_prefix_length: 24,
                    host_address: "192.168.1.10".into(),
                    last_seen: 0,
                }],
                port: 13129,
            },
        };

        let dir = tempfile::tempdir().unwrap();
        let host = Arc::new(start_test_host(dir.path(), 0));
        let encoded =
            serde_json::to_string(&vec![make_info("peer-a"), make_info("peer-b")]).unwrap();
        {
            let guard = host.service_host.read().unwrap();
            let config = guard.as_ref().unwrap().app().unwrap().config_manager();
            config
                .update_fields(&[(
                    "blacklist",
                    crosspaste_app::config::ConfigValue::String(encoded),
                )])
                .unwrap();
        }

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let h1 = host.clone();
        let b1 = barrier.clone();
        let t1 = std::thread::spawn(move || {
            b1.wait();
            h1.unblock_device("peer-a").unwrap()
        });
        let h2 = host.clone();
        let b2 = barrier.clone();
        let t2 = std::thread::spawn(move || {
            b2.wait();
            h2.unblock_device("peer-b").unwrap()
        });

        assert!(t1.join().unwrap());
        assert!(t2.join().unwrap());

        let remaining = {
            let guard = host.service_host.read().unwrap();
            let config = guard.as_ref().unwrap().app().unwrap().config_manager();
            crate::devices::parse_blacklist(&config.current().blacklist)
        };
        assert!(
            remaining.is_empty(),
            "concurrent unblock must not restore an already-removed entry: {remaining:?}"
        );

        host.shutdown();
    }

    #[test]
    fn pairing_v3_acceptor_window_and_reject_flow_updates_devices_snapshot() {
        use crosspaste_crypto::SecureKeyPair;
        use crosspaste_crypto::pairing::{PairingV3InitiatorEngine, Spake2PakeProvider};

        use crate::devices::{PairingRole, PairingSessionState};

        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);

        let wait_for = |predicate: &dyn Fn(&DevicesSnapshot) -> bool| -> DevicesSnapshot {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                let snap = host.current_devices().unwrap();
                if predicate(&snap) {
                    return snap;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for devices snapshot condition; last={snap:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        // Initially the local acceptance window is closed and unlocked.
        let initial = host.current_devices().unwrap();
        assert_eq!(initial.acceptance_open_until, 0);
        assert!(!initial.acceptance_locked);

        // Local open opens the acceptance window and publishes `acceptance_open_until > 0`.
        host.pairing_v3_open_acceptance_window().unwrap();
        let opened = wait_for(&|s| s.acceptance_open_until > 0 && !s.acceptance_locked);
        assert!(opened.acceptance_open_until > 0);

        // Renew extends the open window without locking it.
        host.pairing_v3_renew_acceptance_window().unwrap();

        // Simulate an incoming mobile Pairing v3 intent against the local host.
        let mut engine = PairingV3InitiatorEngine::new(
            "mobile-phone".into(),
            Arc::new(SecureKeyPair::generate()),
            Arc::new(Spake2PakeProvider::new()),
        );
        let intent = engine
            .create_intent(host.app_instance_id(), "Pixel 9")
            .unwrap();
        {
            let guard = host.service_host.read().unwrap();
            let sh = guard.as_ref().unwrap();
            let runtime = sh.runtime_handle().unwrap();
            let pairing = sh.app().unwrap().pairing_protocol_v3_service.clone();
            let offer = runtime
                .block_on(pairing.handle_intent(&intent, "mobile-phone", Some("127.0.0.1")))
                .expect("acceptor should accept incoming intent while window is open");
            assert_eq!(offer.initiator_app_instance_id, "mobile-phone");
        }

        // The snapshot must surface the acceptor PIN session for TokenView.
        let with_pin = wait_for(&|s| {
            s.pairing_sessions.iter().any(|p| {
                p.role == PairingRole::Acceptor
                    && p.state == PairingSessionState::PinAvailable
                    && p.pin.as_deref().is_some_and(|pin| pin.len() == 6)
            })
        });
        let session = with_pin
            .pairing_sessions
            .iter()
            .find(|p| p.role == PairingRole::Acceptor)
            .unwrap();
        assert_eq!(session.peer_display_name, "Pixel 9");
        assert!(!session.peer_key_fingerprint_display.is_empty());

        // Rejecting the acceptor session transitions it to `Rejected`.
        assert!(host.pairing_v3_reject(&session.session_id).unwrap());
        wait_for(&|s| {
            s.pairing_sessions.iter().any(|p| {
                p.session_id == session.session_id && p.state == PairingSessionState::Rejected
            })
        });

        // Closing the acceptance window sets `acceptance_open_until` back to 0.
        host.pairing_v3_close_acceptance_window().unwrap();
        let closed = wait_for(&|s| s.acceptance_open_until == 0);
        assert_eq!(closed.acceptance_open_until, 0);

        host.shutdown();
    }

    #[test]
    fn app_host_persists_shortcuts_validates_conflicts_and_handles_empty_paste_actions() {
        let dir = tempfile::tempdir().unwrap();
        let pasteboard = Arc::new(IsolatedTestPasteboard::default());
        let host = start_test_host_with_pasteboard(dir.path(), 0, pasteboard.clone());

        assert_eq!(host.shortcut_key_catalog().len(), 81);
        let initial = host.current_shortcuts().unwrap();
        assert_eq!(initial.revision, 1);
        assert_eq!(initial.bindings.len(), 11);

        // Update ToggleEncrypt and confirm it persists across host restarts.
        let result = host
            .update_shortcut(
                ShortcutAction::ToggleEncrypt,
                vec![
                    crosspaste_app::shortcut_keys::VC_SHIFT,
                    crosspaste_app::shortcut_keys::VC_META,
                    crosspaste_app::shortcut_keys::VC_E,
                ],
            )
            .unwrap();
        assert!(matches!(result, ShortcutUpdateResult::Updated { .. }));

        // No pastes exist yet: all shortcut paste kinds return Ok(None) cleanly.
        assert_eq!(
            host.prepare_shortcut_paste(ShortcutPasteKind::PlainText)
                .unwrap(),
            None
        );
        assert_eq!(
            host.prepare_shortcut_paste(ShortcutPasteKind::PrimaryType)
                .unwrap(),
            None
        );
        assert_eq!(
            host.prepare_shortcut_paste(ShortcutPasteKind::LocalLast)
                .unwrap(),
            None
        );
        assert_eq!(
            host.prepare_shortcut_paste(ShortcutPasteKind::RemoteLast)
                .unwrap(),
            None
        );

        // Even when history contains a text paste, PlainText / PrimaryType must NOT fall back to
        // stale DB history when the live clipboard has no tracked capture/write (P1 #1).
        let (stale_text_id, url_only_id) = {
            let guard = host.service_host.read().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            let text_paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::TEXT.code,
                create_time: 10_000,
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "stale history text".into(),
                    None,
                ))),
                ..Default::default()
            };
            let text_id = dao
                .create_paste_data(&text_paste, Some(paste_state::LOADED))
                .unwrap();

            let url_paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::URL.code,
                create_time: 20_000,
                paste_appear_item: Some(PasteItem::Url(create::url(
                    Vec::new(),
                    "https://example.com",
                    None,
                ))),
                ..Default::default()
            };
            let url_id = dao
                .create_paste_data(&url_paste, Some(paste_state::LOADED))
                .unwrap();
            (text_id, url_id)
        };
        assert_ne!(stale_text_id, url_only_id);
        assert_eq!(
            host.prepare_shortcut_paste(ShortcutPasteKind::PlainText)
                .unwrap(),
            None
        );
        assert_eq!(
            host.prepare_shortcut_paste(ShortcutPasteKind::PrimaryType)
                .unwrap(),
            None
        );

        // Writing the URL-only paste marks it as the active clipboard paste on the isolated
        // pasteboard, and PlainText must still return Ok(None) rather than writing a native URL
        // representation.
        host.copy_paste(url_only_id, PasteWriteMode::Default, false)
            .unwrap();
        let after_url_copy = pasteboard.last_written().unwrap();
        assert!(
            after_url_copy
                .representations
                .iter()
                .any(|r| matches!(r, Representation::Url(_)))
        );
        let count_before_plain = pasteboard.change_count();
        assert_eq!(
            host.prepare_shortcut_paste(ShortcutPasteKind::PlainText)
                .unwrap(),
            None
        );
        assert_eq!(pasteboard.change_count(), count_before_plain);

        // For an HTML paste with a plain-text companion item, PlainText writes ONLY text.
        let html_id = {
            let guard = host.service_host.read().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            let html_paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::HTML.code,
                create_time: 30_000,
                paste_appear_item: Some(PasteItem::Html(create::html(
                    Vec::new(),
                    "<b>bold</b>".into(),
                    None,
                ))),
                paste_collection: PasteCollection {
                    paste_items: vec![PasteItem::Text(create::text(
                        Vec::new(),
                        "bold".into(),
                        None,
                    ))],
                },
                ..Default::default()
            };
            dao.create_paste_data(&html_paste, Some(paste_state::LOADED))
                .unwrap()
        };
        host.copy_paste(html_id, PasteWriteMode::Default, false)
            .unwrap();
        let plain_outcome = host
            .prepare_shortcut_paste(ShortcutPasteKind::PlainText)
            .unwrap()
            .expect("PlainText should write companion PasteItem::Text");
        assert_eq!(plain_outcome.paste_id, html_id);
        assert_eq!(
            pasteboard.last_written().unwrap().representations,
            vec![Representation::Text("bold".into())]
        );

        host.shutdown();

        // Reload in the same user_dir and verify `shortcut-keys.properties` persisted the change.
        let reloaded = start_test_host(dir.path(), 0);
        let snap = reloaded.current_shortcuts().unwrap();
        let toggle_encrypt = snap
            .bindings
            .iter()
            .find(|b| b.action == ShortcutAction::ToggleEncrypt)
            .unwrap();
        assert_eq!(
            toggle_encrypt
                .keys
                .iter()
                .map(|k| k.code)
                .collect::<Vec<_>>(),
            vec![
                crosspaste_app::shortcut_keys::VC_SHIFT,
                crosspaste_app::shortcut_keys::VC_META,
                crosspaste_app::shortcut_keys::VC_E,
            ]
        );
        reloaded.shutdown();
    }

    #[test]
    fn concurrent_import_and_migration_preserves_all_reported_imported_records() {
        use std::sync::{Barrier, Condvar};

        let dir = tempfile::tempdir().unwrap();
        let export_src_dir = dir.path().join("src");
        let user_dir = dir.path().join("app");
        let target_dir = dir.path().join("migrated");
        std::fs::create_dir_all(&export_src_dir).unwrap();
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();

        // Build a 2-record `.data` archive from a temporary host.
        let archive_path = {
            let src_host = start_test_host(&export_src_dir, 0);
            {
                let guard = src_host.service_host.read().unwrap();
                let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
                for (i, text) in ["first-record", "second-record"].into_iter().enumerate() {
                    let paste = PasteData {
                        app_instance_id: "ui-core-test".into(),
                        paste_type: PasteType::TEXT.code,
                        create_time: 10_000 + i as i64 * 1_000,
                        paste_appear_item: Some(PasteItem::Text(create::text(
                            Vec::new(),
                            text.into(),
                            None,
                        ))),
                        size: text.len() as i64,
                        hash: format!("h-{i}"),
                        paste_state: paste_state::LOADED,
                        ..Default::default()
                    };
                    dao.create_paste_data(&paste, Some(paste_state::LOADED))
                        .unwrap();
                }
            }
            let out_dir = dir.path().join("export-out");
            std::fs::create_dir_all(&out_dir).unwrap();
            let ExportResult::Success { file_name, .. } = src_host
                .export_pastes(
                    ExportRequest {
                        kinds: vec![crate::model::PasteKind::Text],
                        only_tagged: false,
                        max_file_size_mib: None,
                        export_dir: out_dir.to_string_lossy().into_owned(),
                    },
                    None,
                )
                .unwrap()
            else {
                panic!("expected export success");
            };
            src_host.shutdown();
            out_dir.join(file_name)
        };

        let single_for_migration = {
            let mut app_lock = AppLock::new(&user_dir);
            let state = app_lock.acquire_lock();
            assert!(state.acquired_lock);
            let data_dir = user_dir.join("data");
            std::fs::create_dir_all(&data_dir).unwrap();
            let bootstrap = Bootstrap {
                user_dir: user_dir.clone(),
                data_dir,
                app_instance_id: "ui-core-test".into(),
                secure_key_pair: SecureKeyPair::generate(),
                tls_identity: TlsIdentity::generate(),
                config: AppConfig {
                    port: 0,
                    enable_discovery: false,
                    enable_pasteboard_listening: false,
                    enable_auto_start_up: false,
                    ..AppConfig::default()
                },
            };
            SingleInstanceBootstrap::from_parts(bootstrap, app_lock, false)
        };
        let host = Arc::new(
            AppHost::start_with_single_instance(
                single_for_migration,
                ServiceHostOptions {
                    apply_launch_at_login: false,
                    pasteboard: Some(Arc::new(IsolatedTestPasteboard::default())),
                    allow_storage_migration: true,
                },
            )
            .expect("host with migration enabled should start"),
        );

        struct MidImportGate {
            mid_reached: Barrier,
            resume: (Mutex<bool>, Condvar),
            paused_once: std::sync::atomic::AtomicBool,
        }

        impl TransferProgressListener for MidImportGate {
            fn on_progress(&self, progress: f32) {
                if progress > 0.0
                    && progress < 1.0
                    && !self
                        .paused_once
                        .swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    self.mid_reached.wait();
                    let (lock, cvar) = &self.resume;
                    let mut ready = lock.lock().unwrap();
                    while !*ready {
                        ready = cvar.wait(ready).unwrap();
                    }
                }
            }
        }

        let gate = Arc::new(MidImportGate {
            mid_reached: Barrier::new(2),
            resume: (Mutex::new(false), Condvar::new()),
            paused_once: std::sync::atomic::AtomicBool::new(false),
        });

        let import_host = host.clone();
        let import_gate = gate.clone();
        let archive_str = archive_path.to_string_lossy().into_owned();
        let import_thread =
            std::thread::spawn(move || import_host.import_pastes(archive_str, Some(import_gate)));

        // Wait until the first record is imported and the import is paused mid-flight.
        gate.mid_reached.wait();

        let migrate_host = host.clone();
        let target_str = target_dir.to_string_lossy().into_owned();
        let migrate_thread =
            std::thread::spawn(move || migrate_host.migrate_storage_and_shutdown(target_str));

        // Give migration a moment to hit `storage_lifecycle_lock.write()` and block on import.
        std::thread::sleep(Duration::from_millis(80));
        assert!(
            !migrate_thread.is_finished(),
            "migration must wait for in-flight import before shutting down SQLite"
        );

        // Release the import so it imports record 2/2, then migration proceeds.
        {
            let (lock, cvar) = &gate.resume;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }

        let import_result = import_thread.join().unwrap().unwrap();
        assert_eq!(
            import_result,
            ImportResult::Completed {
                success_count: 2,
                total_count: 2,
            }
        );
        migrate_thread.join().unwrap().unwrap();

        // Target database MUST contain both imported records.
        let migrated_db = crosspaste_storage::Database::open(
            &target_dir.join("data").join(crosspaste_storage::DB_NAME),
        )
        .unwrap();
        let count: i64 = migrated_db
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM PasteDataEntity WHERE pasteState = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn universal_clipboard_saves_one_time_hint_when_apple_peer_is_paired() {
        use crosspaste_core::app_info::AppInfo;
        use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
        use crosspaste_core::platform::Platform;

        struct UniversalClipboardTestPasteboard {
            state: Mutex<(i64, RemoteSource)>,
        }

        impl UniversalClipboardTestPasteboard {
            fn new() -> Self {
                Self {
                    state: Mutex::new((0, RemoteSource::Local)),
                }
            }

            fn trigger_universal_clipboard(&self) {
                let mut state = self.state.lock().unwrap();
                state.0 += 1;
                state.1 = RemoteSource::UniversalClipboard;
            }
        }

        impl Pasteboard for UniversalClipboardTestPasteboard {
            fn change_count(&self) -> i64 {
                self.state.lock().unwrap().0
            }

            fn change(&self, _known: i64) -> PasteboardChange {
                let (count, remote) = *self.state.lock().unwrap();
                PasteboardChange {
                    change_count: count,
                    remote,
                    from_crosspaste: false,
                    concealed: false,
                    types: Vec::new(),
                }
            }

            fn read(&self) -> Option<PasteboardContents> {
                None
            }

            fn active_app(&self) -> Option<ActiveApp> {
                None
            }

            fn write(&self, _contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
                None
            }
        }

        struct ToastCollector(Mutex<Vec<crate::notifications::UiNotification>>);
        impl NotificationListener for ToastCollector {
            fn on_notification(&self, notification: crate::notifications::UiNotification) {
                self.0.lock().unwrap().push(notification);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let pasteboard = Arc::new(UniversalClipboardTestPasteboard::new());
        let mut app_lock = AppLock::new(dir.path());
        let lock_state = app_lock.acquire_lock();
        assert!(lock_state.acquired_lock);
        let bootstrap = Bootstrap {
            user_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
            app_instance_id: "ui-core-uc-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port: 0,
                enable_discovery: false,
                enable_pasteboard_listening: true,
                enable_auto_start_up: false,
                ..AppConfig::default()
            },
        };
        let single =
            SingleInstanceBootstrap::from_parts(bootstrap, app_lock, lock_state.first_launch);
        let host = AppHost::start_with_single_instance(
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: Some(pasteboard.clone()),
                allow_storage_migration: false,
            },
        )
        .unwrap();

        let toasts = Arc::new(ToastCollector(Mutex::new(Vec::new())));
        let _toast_sub = host.subscribe_notifications(toasts.clone()).unwrap();

        // 1. Before any Apple peer is paired, Universal Clipboard should not persist a hint.
        pasteboard.trigger_universal_clipboard();
        std::thread::sleep(Duration::from_millis(350));
        assert!(host.load_saved_notifications().unwrap().entries.is_empty());
        assert!(toasts.0.lock().unwrap().is_empty());

        // 2. Add a paired iOS peer to SyncManager, then trigger Universal Clipboard.
        {
            let guard = host.service_host.read().unwrap();
            let sync_manager = guard.as_ref().unwrap().app().unwrap().sync_manager();
            let apple_info = SyncInfo {
                app_info: AppInfo {
                    app_instance_id: "ios-peer-1".into(),
                    app_version: "2.3.1".into(),
                    app_revision: "1".into(),
                    user_name: "user".into(),
                    pairing_version: Some(3),
                    max_transport_version: None,
                    tls_cert_spki_sha256: None,
                },
                endpoint_info: EndpointInfo {
                    device_id: "ios-dev-1".into(),
                    device_name: "iPhone".into(),
                    platform: Platform {
                        name: Platform::IPHONE.into(),
                        arch: "arm64".into(),
                        bit_mode: 64,
                        version: "18.0".into(),
                    },
                    host_info_list: vec![HostInfo {
                        network_prefix_length: 24,
                        host_address: "192.168.1.20".into(),
                        last_seen: 0,
                    }],
                    port: 13129,
                },
            };
            sync_manager.trust_sync_info(&apple_info, None, None);
        }
        // Wait briefly for SyncManager to materialize the handler for the trusted iPhone peer.
        let handler_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < handler_deadline {
            let has_apple = {
                let guard = host.service_host.read().unwrap();
                guard
                    .as_ref()
                    .unwrap()
                    .app()
                    .unwrap()
                    .sync_manager()
                    .get_sync_handlers()
                    .values()
                    .any(|h| h.current_sync_runtime_info().platform.is_apple())
            };
            if has_apple {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        pasteboard.trigger_universal_clipboard();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut entries = Vec::new();
        while std::time::Instant::now() < deadline {
            entries = host.load_saved_notifications().unwrap().entries;
            if !entries.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].title_key,
            crate::notification_center::UNIVERSAL_CLIPBOARD_HINT_TITLE_KEY
        );
        assert!(entries[0].message.is_some());
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(toasts.0.lock().unwrap().len(), 1);

        // 3. Clearing notifications keeps `deliveredOnceKeys`, so another Universal Clipboard
        //    event does not re-create the hint.
        let cleared = host.clear_saved_notifications().unwrap();
        assert!(cleared.entries.is_empty());
        pasteboard.trigger_universal_clipboard();
        std::thread::sleep(Duration::from_millis(350));
        assert!(host.load_saved_notifications().unwrap().entries.is_empty());

        host.shutdown();
    }

    #[test]
    fn consume_dropped_content_records_paste_and_warns_when_oversized() {
        use crosspaste_app::app_lock::AppLock;
        use crosspaste_app::bootstrap::Bootstrap;
        use crosspaste_app::config::AppConfig;
        use crosspaste_crypto::{SecureKeyPair, TlsIdentity};

        struct ToastCollector(Mutex<Vec<crate::notifications::UiNotification>>);
        impl NotificationListener for ToastCollector {
            fn on_notification(&self, notification: crate::notifications::UiNotification) {
                self.0.lock().unwrap().push(notification);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let mut app_lock = AppLock::new(dir.path());
        let lock_state = app_lock.acquire_lock();
        assert!(lock_state.acquired_lock);
        let bootstrap = Bootstrap {
            user_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
            app_instance_id: "ui-core-drop-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port: 0,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                enable_auto_start_up: false,
                ..AppConfig::default()
            },
        };
        let single =
            SingleInstanceBootstrap::from_parts(bootstrap, app_lock, lock_state.first_launch);
        let host = AppHost::start_with_single_instance(
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: None,
                allow_storage_migration: false,
            },
        )
        .unwrap();

        let toasts = Arc::new(ToastCollector(Mutex::new(Vec::new())));
        let _toast_sub = host.subscribe_notifications(toasts.clone()).unwrap();

        // Normal dropped text is stored and appears in history.
        let inserted = host
            .consume_dropped_content(DroppedPastePayload {
                source: Some("Finder".into()),
                text: Some("dropped hello world".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(inserted.is_some());
        let page = host.query_history_page(HistoryQuery::default()).unwrap();
        assert!(page.items.iter().any(|item| item.id == inserted.unwrap()));

        // Oversized non-file drop (above default 8 MiB limit) is discarded and emits the
        // localized `non_file_paste_discarded_too_large` warning notification.
        let oversized = "x".repeat(9 * 1024 * 1024);
        let discarded = host
            .consume_dropped_content(DroppedPastePayload {
                source: Some("Finder".into()),
                text: Some(oversized),
                ..Default::default()
            })
            .unwrap();
        assert!(discarded.is_none());

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut received_warning = false;
        while std::time::Instant::now() < deadline {
            if toasts
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|n| n.message_type == NotificationMessageType::Warning && !n.title.is_empty())
            {
                received_warning = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            received_warning,
            "expected Warning toast when every dropped non-file item exceeds maxNonFilePasteSize"
        );

        host.shutdown();
    }

    #[test]
    fn mcp_server_settings_start_restart_preserve_on_busy_port_and_stop() {
        let dir = tempfile::tempdir().unwrap();
        let mut app_lock = AppLock::new(dir.path());
        let lock_state = app_lock.acquire_lock();
        assert!(lock_state.acquired_lock);
        let bootstrap = Bootstrap {
            user_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
            app_instance_id: "ui-core-mcp-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: AppConfig {
                port: 0,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                enable_auto_start_up: false,
                ..AppConfig::default()
            },
        };
        let single =
            SingleInstanceBootstrap::from_parts(bootstrap, app_lock, lock_state.first_launch);
        let host = AppHost::start_with_single_instance(
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: None,
                allow_storage_migration: false,
            },
        )
        .unwrap();

        let initial = host.current_settings().unwrap();
        assert!(!initial.enable_mcp_server);
        assert_eq!(initial.mcp_server_port, crosspaste_app::mcp::DEFAULT_PORT);

        // Pick two free ephemeral ports >= 1024.
        let listener1 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port1 = listener1.local_addr().unwrap().port();
        drop(listener1);
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let busy_port = occupied.local_addr().unwrap().port();

        // Enable MCP server on port1.
        let enabled = host
            .update_settings(SettingsPatch {
                enable_mcp_server: Some(true),
                mcp_server_port: Some(port1),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert!(enabled.enable_mcp_server);
        assert_eq!(enabled.mcp_server_port, port1);

        // Attempting to move to a busy port fails without changing persisted port or stopping port1.
        assert!(
            host.update_settings(SettingsPatch {
                mcp_server_port: Some(busy_port),
                ..SettingsPatch::default()
            })
            .is_err()
        );
        let after_failed = host.current_settings().unwrap();
        assert!(after_failed.enable_mcp_server);
        assert_eq!(after_failed.mcp_server_port, port1);
        {
            let guard = host.service_host.read().unwrap();
            let mcp = guard.as_ref().unwrap().app().unwrap().mcp_server();
            assert_eq!(mcp.port(), port1);
        }

        // Disable MCP server stops it cleanly.
        let disabled = host
            .update_settings(SettingsPatch {
                enable_mcp_server: Some(false),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert!(!disabled.enable_mcp_server);
        {
            let guard = host.service_host.read().unwrap();
            let mcp = guard.as_ref().unwrap().app().unwrap().mcp_server();
            assert!(!mcp.is_running());
        }

        drop(occupied);
        host.shutdown();
    }

    #[test]
    fn concurrent_storage_statistics_and_migration_preserves_uncheckpointed_wal_records() {
        let dir = tempfile::tempdir().unwrap();
        let user_dir = dir.path().join("app");
        let target_dir = dir.path().join("migrated");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();

        let single = {
            let mut app_lock = AppLock::new(&user_dir);
            let state = app_lock.acquire_lock();
            assert!(state.acquired_lock);
            let data_dir = user_dir.join("data");
            std::fs::create_dir_all(&data_dir).unwrap();
            let bootstrap = Bootstrap {
                user_dir: user_dir.clone(),
                data_dir,
                app_instance_id: "ui-core-test".into(),
                secure_key_pair: SecureKeyPair::generate(),
                tls_identity: TlsIdentity::generate(),
                config: AppConfig {
                    port: 0,
                    enable_discovery: false,
                    enable_pasteboard_listening: false,
                    enable_auto_start_up: false,
                    ..AppConfig::default()
                },
            };
            SingleInstanceBootstrap::from_parts(bootstrap, app_lock, false)
        };
        let host = Arc::new(
            AppHost::start_with_single_instance(
                single,
                ServiceHostOptions {
                    apply_launch_at_login: false,
                    pasteboard: Some(Arc::new(IsolatedTestPasteboard::default())),
                    allow_storage_migration: true,
                },
            )
            .expect("host with migration enabled should start"),
        );

        // Disable WAL autocheckpoint and commit a record so committed data stays in `-wal`.
        let db = {
            let guard = host.service_host.read().unwrap();
            let app = guard.as_ref().unwrap().app().unwrap();
            let db = app.database().clone();
            db.connection()
                .execute_batch("PRAGMA wal_autocheckpoint = 0;")
                .unwrap();
            let text = "wal-only-committed-record";
            let paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::TEXT.code,
                create_time: 20_000,
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    text.into(),
                    None,
                ))),
                size: text.len() as i64,
                hash: "h-wal-only".into(),
                paste_state: paste_state::LOADED,
                ..Default::default()
            };
            app.paste_dao()
                .create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap();
            db
        };

        let origin_wal = user_dir
            .join("data")
            .join(format!("{}-wal", crosspaste_storage::DB_NAME));
        assert!(
            origin_wal.exists() && std::fs::metadata(&origin_wal).unwrap().len() > 0,
            "committed record should live in uncheckpointed WAL file"
        );

        // Hold the SQLite connection mutex so `get_storage_statistics` stays in flight while holding
        // `storage_lifecycle_lock.read()`.
        let db_lock = db.connection();

        let stats_host = host.clone();
        let stats_thread = std::thread::spawn(move || stats_host.get_storage_statistics(false));

        let lock_deadline = Instant::now() + Duration::from_secs(5);
        while host.storage_lifecycle_lock.try_write().is_ok() {
            assert!(
                Instant::now() < lock_deadline,
                "timed out waiting for in-flight get_storage_statistics to acquire storage_lifecycle_lock"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let migrate_host = host.clone();
        let migrate_target = target_dir.to_string_lossy().into_owned();
        let migrate_thread =
            std::thread::spawn(move || migrate_host.migrate_storage_and_shutdown(migrate_target));

        // Migration must remain blocked until the in-flight statistics query finishes and releases
        // its SQLite connection handle.
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            host.is_running(),
            "migration must not shut down SQLite while get_storage_statistics is in flight"
        );

        // Release both the mutex guard and the test's Arc<Database> before joining so only the
        // in-flight statistics query and AppHost own handles.
        drop(db_lock);
        drop(db);

        let stats = stats_thread
            .join()
            .unwrap()
            .expect("in-flight statistics query should complete cleanly before migration");
        assert_eq!(stats.paste_count, 1);

        migrate_thread
            .join()
            .unwrap()
            .expect("migration should succeed once in-flight statistics query releases SQLite");

        assert!(
            !user_dir.join("data").exists(),
            "origin data directory should be cleanly deleted after SQLite release"
        );

        let migrated_db = crosspaste_storage::Database::open(
            &target_dir.join("data").join(crosspaste_storage::DB_NAME),
        )
        .unwrap();
        let count: i64 = migrated_db
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM PasteDataEntity WHERE hash = 'h-wal-only'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            count, 1,
            "committed WAL record must be preserved in migrated target database"
        );
    }

    #[test]
    fn first_launch_seeds_guide_cards_and_locale_switch_updates_them() {
        let dir = tempfile::tempdir().unwrap();
        let host = AppHost::start_with_single_instance(
            single_instance_for_launch(dir.path(), 0, true),
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: Some(Arc::new(IsolatedTestPasteboard::default())),
                allow_storage_migration: false,
            },
        )
        .expect("first-launch AppHost should start");

        assert!(host.is_first_launch());

        // Ensure deterministic starting locale.
        host.set_locale("en").unwrap();
        let en_page = host
            .query_history_page(HistoryQuery {
                generation: 1,
                limit: 20,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(en_page.items.len(), 6);
        assert_eq!(
            en_page.items[0].source_app.as_deref(),
            Some(crate::guide::CROSSPASTE_GUIDE)
        );
        assert!(en_page.items[0].preview.contains("Welcome to CrossPaste"));
        assert_eq!(
            en_page.items[5].url_raw.as_deref(),
            Some(crate::guide::GUIDE_GITHUB_URL)
        );

        // Edit guide card 0's body and guide card 1's title through real AppHost APIs:
        // switching language must preserve both edits while refreshing unmodified guide cards.
        let card0_id = en_page.items[0].id;
        let card1_id = en_page.items[1].id;
        let card1_en_preview = en_page.items[1].preview.clone();
        let edit_session = host.load_paste_for_edit(card0_id).unwrap();
        let edit_outcome = host
            .update_paste_text_content(
                card0_id,
                "My custom guide note".into(),
                edit_session.original_content_hash,
            )
            .unwrap();
        assert!(matches!(edit_outcome, PasteEditOutcome::Updated));
        host.update_paste_title(card1_id, "Pinned Guide Title".into())
            .unwrap();

        // Switching language updates unmodified guide cards in-place and preserves user edits.
        host.set_locale("zh").unwrap();
        let zh_page = host
            .query_history_page(HistoryQuery {
                generation: 2,
                limit: 20,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(zh_page.items.len(), 6);
        assert_eq!(zh_page.items[0].preview, "My custom guide note");
        assert_eq!(
            zh_page.items[1].title.as_deref(),
            Some("Pinned Guide Title")
        );
        assert_eq!(zh_page.items[1].preview, card1_en_preview);
        assert!(zh_page.items[2].preview.contains("复制的内容都会自动记录"));
        assert_eq!(
            zh_page.items[5].url_raw.as_deref(),
            Some(crate::guide::GUIDE_GITHUB_URL)
        );

        host.shutdown();
    }

    #[test]
    fn startup_installs_crosspaste_source_icon_and_supports_color_rtf_and_ocr_recording() {
        let dir = tempfile::tempdir().unwrap();
        let pasteboard = Arc::new(IsolatedTestPasteboard::default());
        let host = AppHost::start_with_single_instance(
            single_instance_for_launch(dir.path(), 0, false),
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: Some(pasteboard.clone()),
                allow_storage_migration: false,
            },
        )
        .expect("AppHost should start");

        // 1. CrossPaste's own source icon is installed at startup (`icons/<appInstanceId>/CrossPaste.png`).
        let expected_icon = dir
            .path()
            .join("icons")
            .join("ui-core-test")
            .join("CrossPaste.png");
        assert!(
            expected_icon.is_file() && std::fs::metadata(&expected_icon).unwrap().len() > 0,
            "CrossPaste source icon should be installed at {}",
            expected_icon.display()
        );

        // 2. Recording OCR-extracted text creates a local paste attributed to CrossPaste whose card
        // resolves the installed `CrossPaste.png` source icon, and reports clipboard write outcome.
        assert_eq!(host.record_extracted_text("   ".into()).unwrap(), None);
        let ocr_outcome = host
            .record_extracted_text("Recognized line 1".into())
            .unwrap()
            .expect("non-empty OCR text should create a paste row");
        assert!(ocr_outcome.written_to_clipboard);
        let ocr_id = ocr_outcome.paste_id;
        let page = host
            .query_history_page(HistoryQuery {
                generation: 1,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        let ocr_card = page
            .items
            .iter()
            .find(|card| card.id == ocr_id)
            .expect("OCR card should appear in history");
        assert_eq!(
            ocr_card.source_app.as_deref(),
            Some(crosspaste_core::app_info::APP_NAME)
        );
        assert_eq!(
            ocr_card.source_icon_path.as_deref(),
            Some(expected_icon.to_string_lossy().as_ref())
        );

        // When the system clipboard rejects the write, history is still recorded but
        // `written_to_clipboard` accurately reports `false`.
        pasteboard.set_reject_writes(true);
        let failed_write = host
            .record_extracted_text("Recognized when clipboard fails".into())
            .unwrap()
            .expect("OCR text should still be recorded in history");
        assert!(!failed_write.written_to_clipboard);
        assert!(!failed_write.ready_to_paste);
        pasteboard.set_reject_writes(false);

        // 3. Seed a Color paste and an RTF paste, then verify `update_paste_color` and `prepare_rtf_temp_file`.
        let (color_id, rtf_id) = {
            let (paste_dao, _) = host.daos().unwrap();
            let old_argb = 0xFF33_6699_u32 as i32;
            let color_item =
                PasteItem::Color(create::color(vec!["Unicode String".into()], old_argb, None));
            let color_id = paste_dao
                .create_paste_data(
                    &PasteData {
                        app_instance_id: "ui-core-test".into(),
                        paste_type: PasteType::COLOR.code,
                        create_time: 30_000,
                        paste_appear_item: Some(color_item.clone()),
                        size: color_item.size(),
                        hash: color_item.hash().to_owned(),
                        paste_state: paste_state::LOADED,
                        ..Default::default()
                    },
                    Some(paste_state::LOADED),
                )
                .unwrap();

            let rtf_body = r"{\rtf1\ansi Hello RTF}";
            let rtf_item =
                PasteItem::Rtf(create::rtf(vec!["text/rtf".into()], rtf_body.into(), None));
            let rtf_id = paste_dao
                .create_paste_data(
                    &PasteData {
                        app_instance_id: "ui-core-test".into(),
                        paste_type: PasteType::RTF.code,
                        create_time: 31_000,
                        paste_appear_item: Some(rtf_item.clone()),
                        size: rtf_item.size(),
                        hash: rtf_item.hash().to_owned(),
                        paste_state: paste_state::LOADED,
                        ..Default::default()
                    },
                    Some(paste_state::LOADED),
                )
                .unwrap();
            (color_id, rtf_id)
        };

        let new_argb = 0xFFCC_5500_u32 as i32;
        assert_eq!(
            host.update_paste_color(color_id, new_argb, 0xFF33_6699_u32 as i32)
                .unwrap(),
            PasteEditOutcome::Updated
        );
        let detail = host.get_paste_detail(color_id).unwrap();
        assert_eq!(detail.color_argb, Some(new_argb));

        let rtf_path = host.prepare_rtf_temp_file(rtf_id).unwrap();
        assert!(rtf_path.ends_with(&format!("{rtf_id}.rtf")));
        assert_eq!(
            std::fs::read_to_string(&rtf_path).unwrap(),
            r"{\rtf1\ansi Hello RTF}"
        );

        // Editing the stored RTF content must refresh the exported temp file on the next open.
        let updated_rtf_body = r"{\rtf1\ansi Updated RTF Content}";
        {
            let (paste_dao, _) = host.daos().unwrap();
            let snapshot = paste_dao
                .get_no_delete_paste_snapshot(rtf_id)
                .unwrap()
                .unwrap();
            let updated_item = PasteItem::Rtf(create::rtf(
                vec!["text/rtf".into()],
                updated_rtf_body.into(),
                None,
            ));
            let applied = paste_dao
                .update_paste_content_raw_json(
                    &snapshot,
                    &updated_item,
                    &snapshot.raw_collection,
                    "updated rtf content",
                    0,
                    &snapshot.paste.hash,
                )
                .unwrap();
            assert!(applied);
        }
        let refreshed_rtf_path = host.prepare_rtf_temp_file(rtf_id).unwrap();
        assert_eq!(refreshed_rtf_path, rtf_path);
        assert_eq!(
            std::fs::read_to_string(&refreshed_rtf_path).unwrap(),
            updated_rtf_body
        );

        // Physically deleting the paste removes its exported `<temp>/<id>.rtf` copy.
        {
            let (paste_dao, _) = host.daos().unwrap();
            paste_dao.mark_delete_paste_data(rtf_id).unwrap();
            paste_dao.delete_paste_data(rtf_id).unwrap();
        }
        assert!(
            !std::path::Path::new(&rtf_path).exists(),
            "exported RTF temp file should be deleted when the paste is physically deleted"
        );

        host.shutdown();
    }

    #[test]
    fn sync_progress_snapshot_and_subscription_track_transfers_and_release_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);

        let initial = host.current_sync_progress().unwrap();
        assert!(initial.items.is_empty());

        struct ProgressCollector {
            snapshots: Mutex<Vec<SyncProgressSnapshot>>,
            notify: Condvar,
        }
        impl SyncProgressListener for ProgressCollector {
            fn on_snapshot(&self, snapshot: SyncProgressSnapshot) {
                let mut guard = self.snapshots.lock().unwrap();
                guard.push(snapshot);
                self.notify.notify_all();
            }
        }

        let listener = Arc::new(ProgressCollector {
            snapshots: Mutex::new(Vec::new()),
            notify: Condvar::new(),
        });
        let weak = Arc::downgrade(&listener);
        let _handle = host.subscribe_sync_progress(listener.clone()).unwrap();

        let progress_manager = {
            let guard = host.service_host.read().unwrap();
            guard
                .as_ref()
                .unwrap()
                .app()
                .unwrap()
                .sync_progress()
                .clone()
        };
        let transfer = progress_manager.start(55, 2);
        transfer.mark_step(0);

        {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut snaps = listener.snapshots.lock().unwrap();
            while !snaps.iter().any(|s| {
                s.items
                    .iter()
                    .any(|item| item.paste_id == 55 && (item.progress - 0.5).abs() < f32::EPSILON)
            }) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero(), "timed out waiting for 50% progress");
                snaps = listener.notify.wait_timeout(snaps, remaining).unwrap().0;
            }
        }

        assert_eq!(host.current_sync_progress().unwrap().items.len(), 1);
        drop(transfer);
        assert!(host.current_sync_progress().unwrap().items.is_empty());

        drop(listener);
        host.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while weak.upgrade().is_some() {
            assert!(
                Instant::now() < deadline,
                "AppHost::shutdown must release sync progress listener"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            host.current_sync_progress(),
            Err(UiError::HostStopped)
        ));
    }

    #[test]
    fn add_device_manually_suppresses_unreachable_toast_when_network_is_blocking() {
        use crate::network_profile::{NetworkDiagnosis, NetworkProfile};
        use crate::notifications::{NotificationListener, UiNotification};

        struct CaptureNotifications {
            items: Mutex<Vec<UiNotification>>,
        }
        impl NotificationListener for CaptureNotifications {
            fn on_notification(&self, notification: UiNotification) {
                self.items.lock().unwrap().push(notification);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);

        let captured = Arc::new(CaptureNotifications {
            items: Mutex::new(Vec::new()),
        });
        let _notif_sub = host.subscribe_notifications(captured.clone()).unwrap();

        // Reserve an ephemeral localhost port and drop it so connecting immediately refuses.
        let unused_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };

        // Non-blocking network: unreachable manual add emits the generic error toast.
        assert_eq!(
            host.add_device_manually("127.0.0.1", unused_port).unwrap(),
            AddDeviceOutcome::Unreachable
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while captured.items.lock().unwrap().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(captured.items.lock().unwrap().len(), 1);
        captured.items.lock().unwrap().clear();

        // Blocking network: unreachable manual add suppresses the generic error toast because the
        // proactive banner inside AddDeviceDialog already explains the cause.
        host.network_profile_service()
            .unwrap()
            .set_diagnosis_for_test(NetworkDiagnosis {
                profile: NetworkProfile::Public,
                m_dns_allowed: Some(false),
            });
        assert!(host.current_network_profile().unwrap().is_likely_blocking);
        assert_eq!(
            host.add_device_manually("127.0.0.1", unused_port).unwrap(),
            AddDeviceOutcome::Unreachable
        );
        std::thread::sleep(Duration::from_millis(120));
        assert!(captured.items.lock().unwrap().is_empty());

        host.shutdown();
    }

    #[test]
    fn startup_resumes_executing_delayed_delete_tasks_honoring_execute_after() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);

        let (long_id, long_file, long_task_id, short_id, short_file) = {
            let (paste_dao, task_dao) = host.paste_and_task_daos().unwrap();
            let paths = paste_dao.user_data_path_provider();
            let now = crosspaste_core::time::now_epoch_millis();

            let seed_executing_cut = |name: &str, execute_after: i64| {
                let mut paste = PasteData {
                    app_instance_id: "ui-core-test".into(),
                    paste_type: PasteType::FILE.code,
                    create_time: now - 1_000,
                    ..Default::default()
                };
                let id = paste_dao
                    .create_paste_data(&paste, Some(paste_state::DELETED))
                    .unwrap();
                paste.id = id;
                let rel_path = crosspaste_storage::path::create_paste_relative_path(
                    &paste.paste_coordinate(),
                    name,
                );
                let full_path = paths
                    .resolve(crosspaste_storage::path::AppFileType::File)
                    .join(&rel_path);
                std::fs::create_dir_all(full_path.parent().unwrap()).unwrap();
                std::fs::write(&full_path, b"cut-data").unwrap();
                paste.paste_appear_item = Some(PasteItem::Files(create::files(
                    Vec::new(),
                    None,
                    vec![rel_path],
                    indexmap::IndexMap::new(),
                    None,
                )));
                paste_dao.update_file_path(&paste).unwrap();

                // Simulate Kotlin's DelayedDeletePasteTaskExecutor persisting status = EXECUTING
                // before sleeping until executeAfter.
                let task_id = task_dao
                    .create_task(
                        Some(id),
                        crosspaste_storage::task::task_type::DELAYED_DELETE_PASTE_TASK,
                        &PasteTaskExtraInfo::DelayedDelete(
                            crosspaste_storage::task::DelayedDeleteExtraInfo::new(execute_after),
                        ),
                    )
                    .unwrap();
                task_dao.executing_task(task_id).unwrap();
                (id, full_path, task_id)
            };

            let (long_id, long_file, long_task_id) =
                seed_executing_cut("long-cut.txt", now + 60_000);
            let (short_id, short_file, _) = seed_executing_cut("short-cut.txt", now + 250);
            (long_id, long_file, long_task_id, short_id, short_file)
        };

        host.shutdown();

        // Restart AppHost on the same directory to trigger full startup reconciliation + resume.
        let restarted = start_test_host(dir.path(), 0);

        // Wait until the short EXECUTING cut expires and is physically reclaimed.
        let deadline = Instant::now() + Duration::from_secs(3);
        while short_file.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !short_file.exists(),
            "short EXECUTING delayed delete must delete once execute_after elapses"
        );

        // Give CleanScheduler & any 0ms background tasks plenty of extra margin, then verify the
        // 60s EXECUTING cut was NOT prematurely deleted.
        std::thread::sleep(Duration::from_millis(250));
        assert!(
            long_file.exists(),
            "unexpired EXECUTING delayed delete must keep its managed file until execute_after"
        );
        {
            let (paste_dao, task_dao) = restarted.paste_and_task_daos().unwrap();
            assert!(paste_dao.get_delete_paste_data(short_id).unwrap().is_none());
            assert!(paste_dao.get_delete_paste_data(long_id).unwrap().is_some());
            let long_task = task_dao.get_task(long_task_id).unwrap().unwrap();
            assert_eq!(long_task.status, task_status::EXECUTING);
        }

        restarted.shutdown();
    }

    #[test]
    fn add_device_manually_rejects_self_device() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);
        let own_port = host.current_devices().unwrap().local_device.port;
        assert_ne!(own_port, 0);

        let err = host
            .add_device_manually("127.0.0.1", own_port)
            .expect_err("adding local device manually must be rejected");
        assert!(matches!(err, UiError::InvalidInput(_)));

        let snap = host.current_devices().unwrap();
        assert!(snap.online_devices.is_empty());
        assert!(snap.offline_devices.is_empty());

        host.shutdown();
    }

    #[test]
    fn release_idle_memory_is_non_blocking_debounced_and_safe_after_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);

        // Grab the SQLite connection mutex so `PRAGMA shrink_memory` cannot finish until released,
        // proving `release_idle_memory` dispatches asynchronously and never blocks the caller.
        let (db, runtime) = {
            let guard = host.service_host.read().unwrap();
            let service = guard.as_ref().unwrap();
            (
                service.app().unwrap().database().clone(),
                service.runtime_handle().unwrap().clone(),
            )
        };
        let conn_guard = db.connection();
        let after_first = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let after_first_flag = after_first.clone();

        let started = Instant::now();
        let first_handle = host
            .release_idle_memory_at(0, move || {
                after_first_flag.store(true, Ordering::SeqCst);
            })
            .expect("first idle memory reclaim must dispatch");
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "release_idle_memory must not block on SQLite connection lock"
        );

        // Give the blocking worker a moment to block on the SQLite connection lock and verify the
        // post-shrink callback does not run until `PRAGMA shrink_memory` completes.
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !after_first.load(Ordering::SeqCst),
            "post-shrink callback must wait until SQLite shrink_memory finishes"
        );

        // Calls within the 3s cooldown window are debounced and do not invoke their callback.
        let debounced_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let debounced_flag = debounced_ran.clone();
        assert!(
            host.release_idle_memory_at(IDLE_MEMORY_RECLAIM_COOLDOWN_MS - 1, move || {
                debounced_flag.store(true, Ordering::SeqCst);
            })
            .is_none(),
            "repeat call inside cooldown must be debounced"
        );
        assert!(!debounced_ran.load(Ordering::SeqCst));
        // Calling the public method immediately after is also safely debounced.
        host.release_idle_memory();

        drop(conn_guard);
        runtime
            .block_on(first_handle)
            .expect("background shrink_memory task should finish cleanly");
        assert!(
            after_first.load(Ordering::SeqCst),
            "post-shrink callback must run once SQLite shrink_memory finishes"
        );

        // Once the cooldown elapses, another shrink is dispatched.
        let after_second = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let after_second_flag = after_second.clone();
        let second_handle = host
            .release_idle_memory_at(IDLE_MEMORY_RECLAIM_COOLDOWN_MS, move || {
                after_second_flag.store(true, Ordering::SeqCst);
            })
            .expect("call after cooldown must dispatch again");
        runtime
            .block_on(second_handle)
            .expect("second shrink_memory task should finish cleanly");
        assert!(after_second.load(Ordering::SeqCst));

        // While shutdown/migration holds the write lock, reclaim returns immediately as a no-op
        // without blocking or updating the debounce timestamp.
        {
            let _write_guard = host.service_host.write().unwrap();
            assert!(
                host.release_idle_memory_at(IDLE_MEMORY_RECLAIM_COOLDOWN_MS * 2, || {})
                    .is_none(),
                "call while service_host write lock is held must return immediately"
            );
        }

        // Shutdown makes subsequent calls safe no-ops without running the callback.
        host.shutdown();
        let after_shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let after_shutdown_flag = after_shutdown.clone();
        assert!(
            host.release_idle_memory_at(IDLE_MEMORY_RECLAIM_COOLDOWN_MS * 3, move || {
                after_shutdown_flag.store(true, Ordering::SeqCst);
            })
            .is_none(),
            "call after shutdown must be a safe no-op"
        );
        assert!(!after_shutdown.load(Ordering::SeqCst));
        assert!(!host.release_idle_memory_with_callback(|| {}));
        host.release_idle_memory();
    }

    #[test]
    fn legacy_transport_flag_tracks_connect_state_and_live_v4_pin_upgrade() {
        use crosspaste_core::app_info::AppInfo;
        use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
        use crosspaste_core::platform::Platform;
        use crosspaste_crypto::SecureKeyPair;
        use crosspaste_storage::sync::ConnectInfo;

        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);

        let wait_for = |predicate: &dyn Fn(&DevicesSnapshot) -> bool| -> DevicesSnapshot {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                let snap = host.current_devices().unwrap();
                if predicate(&snap) {
                    return snap;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for devices snapshot condition; last={snap:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        let make_sync_info = |id: &str| SyncInfo {
            app_info: AppInfo {
                app_instance_id: id.into(),
                app_version: "3.0.0".into(),
                app_revision: "dev".into(),
                user_name: "tester".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: format!("dev-{id}"),
                device_name: format!("Peer {id}"),
                platform: Platform {
                    name: Platform::MACOS.into(),
                    arch: "aarch64".into(),
                    bit_mode: 64,
                    version: "15.0".into(),
                },
                host_info_list: vec![HostInfo {
                    host_address: "127.0.0.1".into(),
                    network_prefix_length: 8,
                    last_seen: 0,
                }],
                port: 13129,
            },
        };

        let peer_keys = SecureKeyPair::generate();
        let online_info = make_sync_info("legacy-online");
        let offline_info = make_sync_info("legacy-offline");
        let connect_info = ConnectInfo {
            host_address: "127.0.0.1".into(),
            network_prefix_length: 8,
        };
        {
            let guard = host.service_host.read().unwrap();
            let app = guard.as_ref().unwrap().app().unwrap();
            let dao = app.sync_runtime_info_dao();
            let store = app.secure_store();
            store
                .save_crypt_public_key("legacy-online", &peer_keys.crypt_public_key_bytes())
                .unwrap();
            store
                .save_crypt_public_key("legacy-offline", &peer_keys.crypt_public_key_bytes())
                .unwrap();
            // Insert both disconnected first so SyncManager creates their handlers cleanly,
            // then transition `legacy-online` to Connected.
            dao.insert_or_update_sync_info(&online_info, None).unwrap();
            dao.insert_or_update_sync_info(&offline_info, None).unwrap();
        }
        wait_for(&|s| {
            s.offline_devices
                .iter()
                .any(|d| d.app_instance_id == "legacy-online")
                && s.offline_devices
                    .iter()
                    .any(|d| d.app_instance_id == "legacy-offline")
        });
        {
            let guard = host.service_host.read().unwrap();
            let app = guard.as_ref().unwrap().app().unwrap();
            // Cancel the handler's background probe loop so an unreachable test port does not
            // overwrite the synthetic Connected state back to Disconnected mid-assertion.
            if let Some(handler) = app.sync_manager().get_sync_handler("legacy-online") {
                handler.cancel_scope();
            }
            app.sync_runtime_info_dao()
                .insert_or_update_sync_info(&online_info, Some(&connect_info))
                .unwrap();
        }

        // Connected v3 peer -> is_legacy_transport == true; disconnected v3 peer -> false.
        let snap = wait_for(&|s| {
            s.online_devices
                .iter()
                .any(|d| d.app_instance_id == "legacy-online")
                && s.offline_devices
                    .iter()
                    .any(|d| d.app_instance_id == "legacy-offline")
        });
        let online = snap
            .online_devices
            .iter()
            .find(|d| d.app_instance_id == "legacy-online")
            .unwrap();
        let offline = snap
            .offline_devices
            .iter()
            .find(|d| d.app_instance_id == "legacy-offline")
            .unwrap();
        assert!(online.is_legacy_transport);
        assert!(!offline.is_legacy_transport);

        // Saving a v4 TLS pin without changing connect_state must reactively clear the flag.
        {
            let guard = host.service_host.read().unwrap();
            let app = guard.as_ref().unwrap().app().unwrap();
            app.secure_store()
                .save_peer_tls_pin("legacy-online", &[0xAB; 32], 4)
                .unwrap();
        }

        let upgraded = wait_for(&|s| {
            s.online_devices
                .iter()
                .find(|d| d.app_instance_id == "legacy-online")
                .is_some_and(|d| !d.is_legacy_transport)
        });
        assert!(
            !upgraded
                .online_devices
                .iter()
                .find(|d| d.app_instance_id == "legacy-online")
                .unwrap()
                .is_legacy_transport
        );
        host.shutdown();
    }
}
