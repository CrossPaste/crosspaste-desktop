//! Long-lived GUI application host facade (`AppHost`) organized by presentation domain.

mod account;
mod devices;
mod extensions;
mod history;
mod settings;
mod storage;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock, TryLockError};
use std::time::Instant;

use crosspaste_app::paste::paste_service::PasteService;
use crosspaste_app::{LaunchMode, ServiceHost, ServiceHostOptions, SingleInstanceBootstrap};
pub use crosspaste_platform::desktop_entry::parse_linux_desktop_source_name;

use crate::account::AccountService;
use crate::crossmouse_promo::CrossMousePromoService;
use crate::devices::DevicesService;
use crate::error::UiError;
use crate::guide::DesktopGuidePasteDataService;
use crate::history::HistoryService;
use crate::i18n::LocalizationService;
use crate::model::SyncStatus;
use crate::network_interfaces::NetworkInterfacesService;
use crate::network_profile::NetworkProfileService;
use crate::notification_center::{
    NotificationCenterService, handle_legacy_network_interface_reselect,
    handle_universal_clipboard_hint,
};
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};
use crate::official_plugins::OfficialPluginsService;
use crate::plugins::PluginsService;
use crate::settings::SettingsService;
use crate::shortcuts::ShortcutsService;
use crate::storage::StorageTransferCoordinator;
use crate::sync_progress::SyncProgressService;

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
    account: Mutex<Option<Arc<AccountService>>>,
    plugins: Mutex<Option<Arc<PluginsService>>>,
    crossmouse_promo: Mutex<Option<Arc<CrossMousePromoService>>>,
    official_plugins: Mutex<Option<Arc<OfficialPluginsService>>>,
    storage_transfer: Arc<StorageTransferCoordinator>,
    /// Coordinates long-running storage operations (import, export, clear-untagged) against
    /// storage directory migration: transfers hold a read guard so migration waits for any
    /// in-flight writes to finish before shutting down SQLite and blocks new transfers while
    /// migration runs. Always acquired *before* `service_host` to maintain strict lock order.
    storage_lifecycle_lock: RwLock<()>,
    mcp_update_lock: Mutex<()>,
    history: Mutex<Option<Arc<HistoryService>>>,
    universal_clipboard_task: Mutex<Option<tokio::task::AbortHandle>>,
    oversized_paste_task: Mutex<Option<tokio::task::AbortHandle>>,
    legacy_network_interface_task: Mutex<Option<tokio::task::AbortHandle>>,
    idle_reclaim_clock_origin: Instant,
    last_idle_memory_reclaim_ms: AtomicI64,
    host_cancel_tx: tokio::sync::watch::Sender<bool>,
    service_host: RwLock<Option<ServiceHost>>,
}

impl AppHost {
    /// Acquires `app.lock`, bootstraps CrossPaste, opens SQLite, and starts services in
    /// [`LaunchMode::Gui`].
    pub fn start() -> Result<Self, UiError> {
        let single = crosspaste_app::bootstrap::bootstrap_single_instance()
            .map_err(crosspaste_app::ServiceHostError::from)?;
        Self::start_with_single_instance(single, ServiceHostOptions::for_mode(LaunchMode::Gui))
    }

    /// Starts a host from an already-bootstrapped [`SingleInstanceBootstrap`] with explicit
    /// [`ServiceHostOptions`]. Primarily used by tests and custom embedding harnesses.
    pub fn start_with_single_instance(
        single: SingleInstanceBootstrap,
        options: ServiceHostOptions,
    ) -> Result<Self, UiError> {
        let mut plugin_notify_rx = None;
        let service_host = ServiceHost::start_with_options_before_start(
            LaunchMode::Gui,
            single,
            options,
            |app| {
                let resolved =
                    crate::i18n::resolve_initial_locale(app.initial_language().as_deref());
                if let Some(info) = crate::i18n::I18nCatalog::global().locale_info(resolved) {
                    app.plugin_supervisor()
                        .set_initial_language(&info.legacy_code);
                }
                // Subscribe before `start_service_plugins` runs so immediate startup notices from
                // enabled service plugins are captured and forwarded to NotificationService.
                plugin_notify_rx = Some(app.plugin_supervisor().subscribe_notifications());
            },
        )?;
        Self::from_service_host(service_host, plugin_notify_rx)
    }

    fn from_service_host(
        service_host: ServiceHost,
        pre_subscribed_plugin_notifications: Option<
            tokio::sync::broadcast::Receiver<crosspaste_app::plugin::ServicePluginNotification>,
        >,
    ) -> Result<Self, UiError> {
        let sync_status = SyncStatus::from(service_host.sync_state());
        let app_instance_id = service_host.app_instance_id().to_owned();
        let user_dir = service_host.user_dir().to_path_buf();
        let first_launch = service_host.first_launch();
        let apply_launch_at_login = service_host.apply_launch_at_login();
        let app = service_host.app().ok_or(UiError::HostStopped)?;
        let runtime = service_host.runtime_handle().ok_or(UiError::HostStopped)?;
        let paste_service = app.paste_service().clone();
        let initial_language = app.initial_language();
        let localization = Arc::new(LocalizationService::new(
            initial_language.as_deref(),
            runtime.clone(),
        ));
        let guide = Arc::new(DesktopGuidePasteDataService::new(
            app_instance_id.clone(),
            first_launch,
            localization.clone(),
            paste_service.clone(),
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
                app.state_manager().clone(),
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
            app.state_manager().clone(),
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
            app.sync_client_api().clone(),
            app.pairing_protocol_v3_service().clone(),
            app.qr_token_service().clone(),
            localization.clone(),
            notifications.clone(),
            network_profile.clone(),
            runtime.clone(),
        );
        let account = AccountService::new(
            app.cloud_session().clone(),
            localization.clone(),
            notifications.clone(),
            runtime.clone(),
        );
        let plugins = PluginsService::new(
            app.plugin_repository().clone(),
            app.plugin_runner().clone(),
            app.plugin_supervisor().clone(),
            paste_service.clone(),
            localization.clone(),
            notifications.clone(),
            runtime.clone(),
            pre_subscribed_plugin_notifications,
        );
        let crossmouse_promo = CrossMousePromoService::new(
            app.official_plugin_manager().is_store_managed(),
            devices.clone(),
            plugins.clone(),
            app.cloud_session().clone(),
            app.state_manager().clone(),
            localization.clone(),
            runtime.clone(),
        );
        let official_plugins = OfficialPluginsService::new(
            app.official_plugin_manager().clone(),
            plugins.clone(),
            crossmouse_promo.clone(),
            localization.clone(),
            notifications.clone(),
            runtime.clone(),
        );
        let history = Arc::new(HistoryService::new(paste_service, runtime.clone()));
        let storage_transfer = Arc::new(StorageTransferCoordinator::new(
            localization.clone(),
            notifications.clone(),
        ));
        let universal_clipboard_task = app.pasteboard_service().map(|pasteboard_service| {
            let mut rx = pasteboard_service.subscribe_universal_clipboard();
            let devices_service = devices.clone();
            let center = notification_center.clone();
            let toasts = notifications.clone();
            let i18n = localization.clone();
            runtime
                .spawn(async move {
                    let check_and_save = || {
                        let has_apple_peer = devices_service.has_apple_peer();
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
            account: Mutex::new(Some(account)),
            plugins: Mutex::new(Some(plugins)),
            crossmouse_promo: Mutex::new(Some(crossmouse_promo)),
            official_plugins: Mutex::new(Some(official_plugins)),
            storage_transfer,
            storage_lifecycle_lock: RwLock::new(()),
            mcp_update_lock: Mutex::new(()),
            history: Mutex::new(Some(history)),
            universal_clipboard_task: Mutex::new(universal_clipboard_task),
            oversized_paste_task: Mutex::new(oversized_paste_task),
            legacy_network_interface_task: Mutex::new(legacy_network_interface_task),
            idle_reclaim_clock_origin: Instant::now(),
            last_idle_memory_reclaim_ms: AtomicI64::new(-IDLE_MEMORY_RECLAIM_COOLDOWN_MS),
            host_cancel_tx: tokio::sync::watch::channel(false).0,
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

    pub fn is_running(&self) -> bool {
        self.service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(ServiceHost::is_running)
    }

    fn paste_service(&self) -> Result<Arc<PasteService>, UiError> {
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        Ok(app.paste_service().clone())
    }

    fn stop_presentation_services(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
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
        self.settings.shutdown();
        self.shortcuts.shutdown();
        self.notifications.shutdown();
        self.notification_center.shutdown();
        if let Some(official_plugins) = self
            .official_plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            official_plugins.shutdown();
        }
        if let Some(crossmouse_promo) = self
            .crossmouse_promo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            crossmouse_promo.shutdown();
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
        if let Some(account) = self
            .account
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            account.shutdown();
        }
        if let Some(network_interfaces) = self
            .network_interfaces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            network_interfaces.shutdown();
        }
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
        let _storage_guard = match self.storage_lifecycle_lock.try_read() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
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

    /// Cancels all remaining presentation subscriptions, waits for any in-flight storage or MCP
    /// lifecycle operations, stops application services, closes SQLite, and releases `app.lock`.
    /// Safe to call more than once.
    pub fn shutdown(&self) {
        // Cancel any in-flight process-plugin executions before waiting on
        // `storage_lifecycle_lock.write()`, since `run_plugin_on_paste` holds a read guard across
        // synchronous plugin execution and would otherwise delay shutdown until plugin timeout.
        let plugins = self
            .plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(plugins) = plugins {
            plugins.signal_cancel();
        }
        let _storage_guard = self
            .storage_lifecycle_lock
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
