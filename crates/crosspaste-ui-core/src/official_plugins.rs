//! Shared presentation service & view models for official installable/updatable plugins
//! (starting with `com.crosspaste.mouse`).
//!
//! Combines [`OfficialPluginManager`], [`PluginsService`], [`CrossMousePromoService`], and
//! [`LocalizationService`] into a single reactive, watch-coalesced [`OfficialPluginsSnapshot`] so
//! macOS, Windows, and Linux shells render identical one-click Install / Update / Enable /
//! Open Settings / Progress / Retry states without duplicating state-machine logic.
//!
//! Strictly AGPL-3.0 compliant: contains zero trial countdowns, zero Ed25519 signature checks,
//! and zero license gating.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crosspaste_app::plugin::{
    OFFICIAL_CROSSMOUSE_PLUGIN_ID, PluginInstallError, PluginProblem, is_newer_plugin_version,
};
use crosspaste_app::plugin_installer::{
    BUILTIN_OFFICIAL_PLUGIN_IDS, OfficialPluginCatalogRecord,
    OfficialPluginInstallPhase as AppPhase, OfficialPluginManager, OfficialPluginManagerSnapshot,
    OfficialPluginOperationState,
};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::crossmouse_promo::{
    CrossMousePromoKind, CrossMousePromoService, CrossMousePromoSnapshot,
};
use crate::error::UiError;
use crate::i18n::{LocalizationService, TextArg};
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};
use crate::plugins::{
    PluginItemViewModel, PluginListSnapshot, PluginsService, ServicePluginStatus,
};
use crate::storage::format_storage_bytes;
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// Observable install/update phase for an official plugin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OfficialPluginInstallPhase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Verifying,
    Installing,
    Failed,
}

impl From<AppPhase> for OfficialPluginInstallPhase {
    fn from(phase: AppPhase) -> Self {
        match phase {
            AppPhase::Idle => Self::Idle,
            AppPhase::Checking => Self::Checking,
            AppPhase::Downloading => Self::Downloading,
            AppPhase::Verifying => Self::Verifying,
            AppPhase::Installing => Self::Installing,
            AppPhase::Failed => Self::Failed,
        }
    }
}

/// Primary CTA action computed in L1 for an official plugin card / banner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OfficialPluginAction {
    #[default]
    Install,
    Update,
    Enable,
    OpenSettings,
    Installed,
    Starting,
    Restart,
    Busy,
    Retry,
    Incompatible,
}

/// Presentation view model for one official catalog plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficialPluginViewModel {
    pub plugin_id: String,
    pub display_name: String,
    pub description: String,
    pub installed: bool,
    /// True when the active local copy is loaded from the read-only app-bundled plugins dir.
    pub is_app_bundled: bool,
    /// True in Microsoft Store (MSIX) builds where in-app remote downloads/updates are disabled.
    pub store_managed: bool,
    pub installed_directory: Option<String>,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub has_update: bool,
    pub action: OfficialPluginAction,
    pub primary_action_label: String,
    pub secondary_status_text: Option<String>,
    pub install_phase: OfficialPluginInstallPhase,
    /// Download percentage `0..=100` when downloading with known total size; `None` for indeterminate.
    pub progress_percent: Option<u8>,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub progress_text: Option<String>,
    pub error_message: Option<String>,
    pub can_cancel: bool,
    pub can_uninstall: bool,
    pub learn_more_url: String,
}

/// Revisioned, watch-coalesced official plugins snapshot consumed by all three desktop shells.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfficialPluginsSnapshot {
    pub revision: u64,
    pub checking_updates: bool,
    pub plugins: Vec<OfficialPluginViewModel>,
}

/// Outcome returned when `install_or_update_official_plugin` completes successfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficialPluginInstallOutcome {
    pub plugin_id: String,
    pub version: String,
    pub directory_path: String,
    pub was_upgrade: bool,
    pub auto_enabled: bool,
    pub requires_enable_consent: bool,
    /// Latest local [`PluginItemViewModel`] ready to pass directly into `EnablePluginDialog`
    /// when `requires_enable_consent` is `true`.
    pub plugin_for_consent: Option<PluginItemViewModel>,
}

/// Consumer callback notified whenever [`OfficialPluginsSnapshot`] changes.
pub trait OfficialPluginsListener: Send + Sync + 'static {
    fn on_official_plugins_changed(&self, snapshot: OfficialPluginsSnapshot);
}

/// Active subscription handle returned by [`OfficialPluginsService::subscribe`].
pub struct OfficialPluginsSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl OfficialPluginsSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send_replace(true);
        }
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Drop for OfficialPluginsSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Presentation coordinator wrapping [`OfficialPluginManager`], [`PluginsService`], and
/// [`CrossMousePromoService`].
pub struct OfficialPluginsService {
    manager: Arc<OfficialPluginManager>,
    plugins: Arc<PluginsService>,
    promo: Arc<CrossMousePromoService>,
    localization: Arc<LocalizationService>,
    notifications: Arc<NotificationService>,
    runtime: Handle,
    revision: AtomicU64,
    snapshot_tx: watch::Sender<OfficialPluginsSnapshot>,
    host_cancel_tx: watch::Sender<bool>,
    lifecycle_gate: RwLock<bool>,
    watcher_task: Mutex<Option<JoinHandle<()>>>,
}

impl OfficialPluginsService {
    pub fn new(
        manager: Arc<OfficialPluginManager>,
        plugins: Arc<PluginsService>,
        promo: Arc<CrossMousePromoService>,
        localization: Arc<LocalizationService>,
        notifications: Arc<NotificationService>,
        runtime: Handle,
    ) -> Arc<Self> {
        let initial = build_snapshot(
            1,
            &manager.current_snapshot(),
            &plugins.current_snapshot(),
            &promo.current_snapshot(),
            &localization,
        );
        let (snapshot_tx, _) = watch::channel(initial);
        let (host_cancel_tx, _) = watch::channel(false);

        let service = Arc::new(Self {
            manager,
            plugins,
            promo,
            localization,
            notifications,
            runtime: runtime.clone(),
            revision: AtomicU64::new(1),
            snapshot_tx,
            host_cancel_tx,
            lifecycle_gate: RwLock::new(true),
            watcher_task: Mutex::new(None),
        });

        service.start_watcher();
        service
    }

    fn start_watcher(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let mut manager_rx = self.manager.subscribe();
        let mut plugins_rx = self.plugins.subscribe_watch();
        let mut promo_rx = self.promo.subscribe_watch();
        let mut locale_rx = self.localization.subscribe_watch();
        let mut cancel_rx = self.host_cancel_tx.subscribe();

        let task = self.runtime.spawn(async move {
            let mut prev_enabled: std::collections::HashMap<String, bool> = plugins_rx
                .borrow()
                .plugins
                .iter()
                .filter_map(|p| p.id.as_ref().map(|id| (id.clone(), p.enabled)))
                .collect();
            loop {
                let mut clear_failed_ids: Vec<String> = Vec::new();
                tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    res = manager_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = manager_rx.borrow_and_update();
                    }
                    res = plugins_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let snap = plugins_rx.borrow_and_update().clone();
                        let mut next_enabled = std::collections::HashMap::with_capacity(snap.plugins.len());
                        for plugin in &snap.plugins {
                            if let Some(id) = &plugin.id {
                                if prev_enabled.get(id).copied() != Some(plugin.enabled) {
                                    clear_failed_ids.push(id.clone());
                                }
                                next_enabled.insert(id.clone(), plugin.enabled);
                            }
                        }
                        prev_enabled = next_enabled;
                    }
                    res = promo_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = promo_rx.borrow_and_update();
                    }
                    res = locale_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = locale_rx.borrow_and_update();
                    }
                }

                let Some(svc) = weak.upgrade() else {
                    break;
                };
                for id in clear_failed_ids {
                    svc.manager.clear_failed_operation(&id);
                }
                svc.recompute_and_publish();
            }
        });

        *self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(task);
    }

    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
        self.manager.shutdown();
        if let Some(task) = self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
        let mut active = self
            .lifecycle_gate
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active = false;
    }

    pub fn current_snapshot(&self) -> OfficialPluginsSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub fn subscribe(
        &self,
        listener: Arc<dyn OfficialPluginsListener>,
    ) -> OfficialPluginsSubscriptionHandle {
        let mut rx = self.snapshot_tx.subscribe();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return OfficialPluginsSubscriptionHandle {
                cancelled,
                cancel_tx: None,
                task: Mutex::new(None),
            };
        }
        let cancelled_for_task = Arc::clone(&cancelled);
        let task = self.runtime.spawn(async move {
            let initial = rx.borrow_and_update().clone();
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_for_task,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_official_plugins_changed(initial),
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
                        cancelled_for_task.store(true, Ordering::SeqCst);
                        break;
                    }
                    changed = rx.changed() => {
                        if changed.is_err() || cancelled_for_task.load(Ordering::SeqCst) {
                            break;
                        }
                        rx.borrow_and_update().clone()
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &cancelled_for_task,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_official_plugins_changed(snapshot),
                )
                .await
                {
                    break;
                }
            }
        });
        OfficialPluginsSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
            task: Mutex::new(Some(task)),
        }
    }

    /// Refreshes the official plugin catalog metadata (non-fatal on offline/network errors; always
    /// returns the latest snapshot).
    pub fn refresh(&self, force: bool) -> Result<OfficialPluginsSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let manager = self.manager.clone();
        if let Err(err) = self.runtime.block_on(manager.refresh_catalog(force)) {
            tracing::debug!(%err, "Official plugin catalog refresh failed");
        }
        Ok(self.recompute_and_publish())
    }

    /// Downloads, verifies, and installs or upgrades `plugin_id` atomically.
    pub fn install_or_update(
        &self,
        plugin_id: &str,
    ) -> Result<OfficialPluginInstallOutcome, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }

        let display_name = self.display_name_for_plugin(plugin_id);
        let manager = self.manager.clone();
        let pid = plugin_id.to_owned();
        let result = self.runtime.block_on(manager.install_or_update(&pid));

        match result {
            Ok(installed) => {
                // Force a synchronous refresh of `PluginsService` snapshot so the caller
                // immediately receives the matching `PluginItemViewModel` for `EnablePluginDialog`.
                let plugin_list = self
                    .plugins
                    .reload()
                    .unwrap_or_else(|_| self.plugins.current_snapshot());
                let plugin_for_consent = if installed.requires_enable_consent {
                    let target_dir = installed.directory.to_string_lossy().into_owned();
                    plugin_list.plugins.into_iter().find(|p| {
                        p.directory_path == target_dir || p.id.as_deref() == Some(plugin_id)
                    })
                } else {
                    None
                };

                let title = if installed.was_upgrade {
                    self.localization.translate(
                        "plugin_official_updated_title",
                        &[
                            TextArg::new("name", display_name),
                            TextArg::new("version", installed.version.clone()),
                        ],
                    )
                } else {
                    self.localization.translate(
                        "plugin_official_installed_title",
                        &[TextArg::new("name", display_name)],
                    )
                };
                self.notifications.send(
                    title,
                    None,
                    NotificationMessageType::Success,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                let _ = self.recompute_and_publish();

                Ok(OfficialPluginInstallOutcome {
                    plugin_id: installed.plugin_id,
                    version: installed.version,
                    directory_path: installed.directory.to_string_lossy().into_owned(),
                    was_upgrade: installed.was_upgrade,
                    auto_enabled: installed.auto_enabled,
                    requires_enable_consent: installed.requires_enable_consent,
                    plugin_for_consent,
                })
            }
            Err(PluginInstallError::Cancelled) => {
                let _ = self.recompute_and_publish();
                Err(UiError::InvalidInput("cancelled".to_owned()))
            }
            Err(PluginInstallError::AlreadyInProgress) => Err(UiError::InvalidInput(
                "installation already in progress".to_owned(),
            )),
            Err(err) => {
                let localized_err = localize_install_error(&err, &self.localization);
                let title = self.localization.translate(
                    "plugin_official_install_failed_title",
                    &[TextArg::new("name", display_name)],
                );
                self.notifications.send(
                    title,
                    Some(localized_err.clone()),
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                let _ = self.recompute_and_publish();
                Err(UiError::InvalidInput(localized_err))
            }
        }
    }

    /// Cancels an active download/check for `plugin_id`.
    pub fn cancel_install(&self, plugin_id: &str) -> Result<(), UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let _ = self.manager.cancel_install(plugin_id);
        Ok(())
    }

    /// Stops and removes an installed official plugin by `plugin_id`.
    ///
    /// When `expected_directory` is supplied, verifies after rescanning that the active copy still
    /// matches that directory before deleting files.
    pub fn uninstall(
        &self,
        plugin_id: &str,
        expected_directory: Option<&str>,
    ) -> Result<PluginListSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }

        let display_name = self.display_name_for_plugin(plugin_id);
        let manager = self.manager.clone();
        let pid = plugin_id.to_owned();
        let expected_path = expected_directory.map(std::path::PathBuf::from);
        match self
            .runtime
            .block_on(manager.uninstall(&pid, expected_path.as_deref()))
        {
            Ok(_) => {
                let refreshed = self.plugins.reload()?;
                let title = self.localization.translate(
                    "plugin_official_uninstalled_title",
                    &[TextArg::new("name", display_name)],
                );
                self.notifications.send(
                    title,
                    None,
                    NotificationMessageType::Success,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                let _ = self.recompute_and_publish();
                Ok(refreshed)
            }
            Err(err) => {
                let localized_err = localize_install_error(&err, &self.localization);
                let title = self.localization.translate(
                    "plugin_official_uninstall_failed_title",
                    &[TextArg::new("name", display_name)],
                );
                self.notifications.send(
                    title,
                    Some(localized_err.clone()),
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                Err(UiError::InvalidInput(localized_err))
            }
        }
    }

    fn display_name_for_plugin(&self, plugin_id: &str) -> String {
        if let Some(item) = self
            .snapshot_tx
            .borrow()
            .plugins
            .iter()
            .find(|p| p.plugin_id == plugin_id)
        {
            return item.display_name.clone();
        }
        if plugin_id == OFFICIAL_CROSSMOUSE_PLUGIN_ID {
            return self
                .localization
                .translate("crossmouse_discovery_card_title", &[]);
        }
        plugin_id.to_owned()
    }

    fn recompute_and_publish(&self) -> OfficialPluginsSnapshot {
        let manager_snap = self.manager.current_snapshot();
        let plugins_snap = self.plugins.current_snapshot();
        let promo_snap = self.promo.current_snapshot();
        let candidate = build_snapshot(
            0,
            &manager_snap,
            &plugins_snap,
            &promo_snap,
            &self.localization,
        );

        self.snapshot_tx.send_if_modified(|current| {
            let changed = current.checking_updates != candidate.checking_updates
                || current.plugins != candidate.plugins;
            if !changed {
                return false;
            }
            let rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
            *current = OfficialPluginsSnapshot {
                revision: rev,
                checking_updates: candidate.checking_updates,
                plugins: candidate.plugins,
            };
            true
        });

        self.snapshot_tx.borrow().clone()
    }
}

fn build_snapshot(
    revision: u64,
    manager: &OfficialPluginManagerSnapshot,
    local_plugins: &PluginListSnapshot,
    promo: &CrossMousePromoSnapshot,
    localization: &LocalizationService,
) -> OfficialPluginsSnapshot {
    let mut plugin_ids: Vec<String> = BUILTIN_OFFICIAL_PLUGIN_IDS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let mut extra_ids: Vec<String> = manager
        .catalog
        .keys()
        .filter(|id| !plugin_ids.contains(*id))
        .cloned()
        .collect();
    extra_ids.sort();
    plugin_ids.extend(extra_ids);

    let items = plugin_ids
        .into_iter()
        .map(|plugin_id| {
            let catalog_record = manager.catalog.get(&plugin_id);
            let operation = manager.operations.get(&plugin_id);
            let local_plugin = local_plugins
                .plugins
                .iter()
                .find(|p| p.id.as_deref() == Some(plugin_id.as_str()));
            build_official_plugin_item(
                &plugin_id,
                manager.store_managed,
                catalog_record,
                operation,
                local_plugin,
                promo,
                localization,
            )
        })
        .collect();

    OfficialPluginsSnapshot {
        revision,
        checking_updates: manager.checking_updates,
        plugins: items,
    }
}

fn build_official_plugin_item(
    plugin_id: &str,
    store_managed: bool,
    catalog_record: Option<&OfficialPluginCatalogRecord>,
    operation: Option<&OfficialPluginOperationState>,
    local_plugin: Option<&PluginItemViewModel>,
    promo: &CrossMousePromoSnapshot,
    localization: &LocalizationService,
) -> OfficialPluginViewModel {
    let is_crossmouse = plugin_id == OFFICIAL_CROSSMOUSE_PLUGIN_ID;
    let is_owned_crossmouse = is_crossmouse && promo.has_crossmouse_entitlement;
    let installed = local_plugin.is_some();
    let is_app_bundled = local_plugin.is_some_and(|p| p.is_app_bundled);
    let is_bundled_crossmouse_disabled =
        is_crossmouse && is_app_bundled && local_plugin.is_some_and(|p| !p.enabled && p.toggleable);
    let installed_directory = local_plugin.map(|p| p.directory_path.clone());
    let installed_version = local_plugin.and_then(|p| p.version.clone());
    let latest_version = catalog_record.map(|r| r.manifest.version.clone());
    let catalog_compatible_problem = catalog_record
        .and_then(|r| r.matched_artifact.as_ref().err())
        .cloned();

    let has_update = if store_managed {
        false
    } else {
        match (installed_version.as_deref(), catalog_record) {
            (Some(cur), Some(record)) if record.matched_artifact.is_ok() => {
                is_newer_plugin_version(&record.manifest.version, cur)
            }
            _ => false,
        }
    };

    let lang = localization.current_locale().legacy_code;
    let display_name = if is_bundled_crossmouse_disabled && is_owned_crossmouse {
        localization.translate("crossmouse_owned_banner_title", &[])
    } else if let Some(local) = local_plugin {
        local.display_name.clone()
    } else if is_crossmouse {
        localization.translate(
            if is_owned_crossmouse {
                "crossmouse_owned_banner_title"
            } else {
                "crossmouse_discovery_card_title"
            },
            &[],
        )
    } else if let Some(record) = catalog_record
        && let Some(name) = localized_map_value(&record.manifest.name, &lang)
    {
        name.to_owned()
    } else {
        plugin_id.to_owned()
    };

    let description = if is_crossmouse {
        if is_bundled_crossmouse_disabled {
            if is_owned_crossmouse {
                localization.translate("crossmouse_owned_bundled_desc", &[])
            } else if promo.plugins_card_kind == CrossMousePromoKind::TrialDiscovery {
                localization.translate("crossmouse_discovery_card_desc", &[])
            } else {
                // Keep description neutral while signed-in entitlements hydrate so buyers never
                // see a brief flash of trial copy.
                localization.translate("crossmouse_installed_card_desc", &[])
            }
        } else if installed {
            localization.translate("crossmouse_installed_card_desc", &[])
        } else {
            localization.translate(
                if is_owned_crossmouse {
                    "crossmouse_owned_banner_desc"
                } else {
                    "crossmouse_discovery_card_desc"
                },
                &[],
            )
        }
    } else if let Some(record) = catalog_record
        && let Some(desc) = localized_map_value(&record.manifest.description, &lang)
    {
        desc.to_owned()
    } else {
        String::new()
    };

    let learn_more_url = if is_crossmouse {
        promo.install_url.clone()
    } else {
        crate::layout_metrics::CROSSPASTE_HOME_URL.to_owned()
    };

    let is_bundled_disabled_compatible =
        is_app_bundled && local_plugin.is_some_and(|p| p.toggleable && !p.enabled);
    let raw_phase = operation
        .map(|o| OfficialPluginInstallPhase::from(o.phase))
        .unwrap_or(OfficialPluginInstallPhase::Idle);
    // When a compatible app-bundled plugin is currently disabled, a stale failed remote update
    // must not hijack zero-download local activation with a download `Retry` CTA.
    let phase = if raw_phase == OfficialPluginInstallPhase::Failed && is_bundled_disabled_compatible
    {
        OfficialPluginInstallPhase::Idle
    } else {
        raw_phase
    };
    let downloaded_bytes = operation.map_or(0, |o| o.downloaded_bytes);
    let total_bytes = operation.map_or(0, |o| o.total_bytes);

    let (
        action,
        primary_action_label,
        secondary_status_text,
        progress_percent,
        progress_text,
        error_message,
        can_cancel,
    ) = match phase {
        OfficialPluginInstallPhase::Checking => (
            OfficialPluginAction::Busy,
            localization.translate("plugin_official_checking", &[]),
            None,
            None,
            Some(localization.translate("plugin_official_checking", &[])),
            None,
            true,
        ),
        OfficialPluginInstallPhase::Downloading => {
            let pct = if total_bytes > 0 {
                Some(
                    downloaded_bytes
                        .saturating_mul(100)
                        .checked_div(total_bytes)
                        .unwrap_or(0)
                        .min(100) as u8,
                )
            } else {
                None
            };
            let downloaded_i64 = i64::try_from(downloaded_bytes).unwrap_or(i64::MAX);
            let total_i64 = i64::try_from(total_bytes).unwrap_or(i64::MAX);
            let text = match pct {
                Some(p) => localization.translate(
                    "plugin_official_downloading",
                    &[
                        TextArg::new("percent", p.to_string()),
                        TextArg::new("downloaded", format_storage_bytes(downloaded_i64)),
                        TextArg::new("total", format_storage_bytes(total_i64)),
                    ],
                ),
                None => localization.translate(
                    "plugin_official_downloading_unknown",
                    &[TextArg::new(
                        "downloaded",
                        format_storage_bytes(downloaded_i64),
                    )],
                ),
            };
            (
                OfficialPluginAction::Busy,
                text.clone(),
                None,
                pct,
                Some(text),
                None,
                true,
            )
        }
        OfficialPluginInstallPhase::Verifying => {
            let text = localization.translate("plugin_official_verifying", &[]);
            (
                OfficialPluginAction::Busy,
                text.clone(),
                None,
                Some(100),
                Some(text),
                None,
                false,
            )
        }
        OfficialPluginInstallPhase::Installing => {
            let text = localization.translate("plugin_official_installing", &[]);
            (
                OfficialPluginAction::Busy,
                text.clone(),
                None,
                Some(100),
                Some(text),
                None,
                false,
            )
        }
        OfficialPluginInstallPhase::Failed => {
            let err_msg = operation
                .and_then(|o| o.error.as_ref())
                .map(|e| localize_install_error(e, localization));
            (
                OfficialPluginAction::Retry,
                localization.translate("plugin_official_retry", &[]),
                installed_version.as_ref().map(|v| format!("v{v}")),
                None,
                None,
                err_msg,
                false,
            )
        }
        OfficialPluginInstallPhase::Idle => {
            if let Some(local) = local_plugin {
                if is_bundled_disabled_compatible {
                    let cta = if is_crossmouse {
                        if is_owned_crossmouse {
                            localization.translate("crossmouse_owned_enable_cta", &[])
                        } else if promo.plugins_card_kind == CrossMousePromoKind::TrialDiscovery {
                            localization.translate("crossmouse_bundled_enable_trial_cta", &[])
                        } else {
                            localization.translate("enable", &[])
                        }
                    } else {
                        localization.translate("enable", &[])
                    };
                    let badge = localization.translate("plugin_bundled_badge", &[]);
                    let status = match &installed_version {
                        Some(v) => format!("v{v} · {badge}"),
                        None => badge,
                    };
                    (
                        OfficialPluginAction::Enable,
                        cta,
                        Some(status),
                        None,
                        None,
                        None,
                        false,
                    )
                } else if has_update {
                    let next_ver = latest_version.clone().unwrap_or_default();
                    let label = localization.translate(
                        "plugin_official_update_to",
                        &[TextArg::new("version", next_ver.clone())],
                    );
                    let status = match &installed_version {
                        Some(cur) => format!("v{cur} → v{next_ver}"),
                        None => localization.translate(
                            "plugin_update_available",
                            &[TextArg::new("version", next_ver)],
                        ),
                    };
                    (
                        OfficialPluginAction::Update,
                        label,
                        Some(status),
                        None,
                        None,
                        None,
                        false,
                    )
                } else if !local.toggleable {
                    (
                        OfficialPluginAction::Incompatible,
                        localization.translate("plugin_official_incompatible", &[]),
                        Some(local.status_text.clone()),
                        None,
                        None,
                        None,
                        false,
                    )
                } else if !local.enabled {
                    (
                        OfficialPluginAction::Enable,
                        localization.translate("enable", &[]),
                        Some(local.status_text.clone()),
                        None,
                        None,
                        None,
                        false,
                    )
                } else if local.has_settings_ui {
                    (
                        OfficialPluginAction::OpenSettings,
                        localization.translate("plugin_open_settings", &[]),
                        Some(local.status_text.clone()),
                        None,
                        None,
                        None,
                        false,
                    )
                } else if matches!(
                    local.service_status,
                    Some(ServicePluginStatus::Starting | ServicePluginStatus::Restarting)
                ) {
                    (
                        OfficialPluginAction::Starting,
                        localization.translate("plugin_service_status_starting", &[]),
                        Some(local.status_text.clone()),
                        None,
                        None,
                        None,
                        false,
                    )
                } else if local.can_restart {
                    (
                        OfficialPluginAction::Restart,
                        localization.translate("plugin_restart", &[]),
                        Some(local.status_text.clone()),
                        None,
                        None,
                        None,
                        false,
                    )
                } else {
                    (
                        OfficialPluginAction::Installed,
                        localization.translate("plugin_official_installed", &[]),
                        Some(local.status_text.clone()),
                        None,
                        None,
                        None,
                        false,
                    )
                }
            } else if store_managed {
                (
                    OfficialPluginAction::Incompatible,
                    localization.translate("plugin_official_store_managed", &[]),
                    None,
                    None,
                    None,
                    None,
                    false,
                )
            } else if let Some(problem) = catalog_compatible_problem {
                (
                    OfficialPluginAction::Incompatible,
                    localization.translate("plugin_official_incompatible", &[]),
                    Some(localize_plugin_problem(&problem, localization)),
                    None,
                    None,
                    None,
                    false,
                )
            } else {
                let cta = if is_owned_crossmouse {
                    localization.translate("crossmouse_owned_install_cta", &[])
                } else {
                    localization.translate("plugin_official_install", &[])
                };
                let ver_hint = latest_version.as_ref().map(|v| format!("v{v}"));
                (
                    OfficialPluginAction::Install,
                    cta,
                    ver_hint,
                    None,
                    None,
                    None,
                    false,
                )
            }
        }
    };

    let can_uninstall = installed && !is_app_bundled && action != OfficialPluginAction::Busy;

    OfficialPluginViewModel {
        plugin_id: plugin_id.to_owned(),
        display_name,
        description,
        installed,
        is_app_bundled,
        store_managed,
        installed_directory,
        installed_version,
        latest_version,
        has_update,
        action,
        primary_action_label,
        secondary_status_text,
        install_phase: phase,
        progress_percent,
        downloaded_bytes,
        total_bytes,
        progress_text,
        error_message,
        can_cancel,
        can_uninstall,
        learn_more_url,
    }
}

fn localized_map_value<'a>(
    map: &'a indexmap::IndexMap<String, String>,
    language: &str,
) -> Option<&'a str> {
    let base_lang = language
        .split('_')
        .next()
        .unwrap_or(language)
        .split('-')
        .next()
        .unwrap_or(language);
    let normalized = language.replace('-', "_");
    let hyphenated = language.replace('_', "-");
    map.get(language)
        .or_else(|| map.get(&normalized))
        .or_else(|| map.get(&hyphenated))
        .or_else(|| map.get(base_lang))
        .or_else(|| map.get("en"))
        .or_else(|| map.values().next())
        .map(String::as_str)
}

fn localize_plugin_problem(problem: &PluginProblem, localization: &LocalizationService) -> String {
    match problem {
        PluginProblem::InvalidManifest(reason) => localization.translate(
            "plugin_invalid_manifest",
            &[TextArg::new("reason", reason.clone())],
        ),
        PluginProblem::DuplicateId(id) => {
            localization.translate("plugin_duplicate_id", &[TextArg::new("id", id.clone())])
        }
        PluginProblem::UnsupportedPlatform(platform) => localization.translate(
            "plugin_unsupported_platform",
            &[TextArg::new("platform", platform.clone())],
        ),
        PluginProblem::UnsupportedArch(arch) => localization.translate(
            "plugin_unsupported_arch",
            &[TextArg::new("arch", arch.clone())],
        ),
        PluginProblem::AppTooOld(version) => localization.translate(
            "plugin_requires_app_version",
            &[TextArg::new("version", version.clone())],
        ),
        PluginProblem::UnsupportedRuntime(runtime) => localization.translate(
            "plugin_unsupported_runtime",
            &[TextArg::new("runtime", runtime.clone())],
        ),
        PluginProblem::UnsupportedOutput(output) => localization.translate(
            "plugin_unsupported_output",
            &[TextArg::new("output", output.clone())],
        ),
        PluginProblem::UnsupportedCapability(cap) => localization.translate(
            "plugin_unsupported_capability",
            &[TextArg::new("capability", cap.clone())],
        ),
    }
}

fn localize_install_error(
    error: &PluginInstallError,
    localization: &LocalizationService,
) -> String {
    match error {
        PluginInstallError::Network(detail) => localization.translate(
            "plugin_install_error_network",
            &[TextArg::new("detail", detail.clone())],
        ),
        PluginInstallError::ManifestInvalid(detail) => localization.translate(
            "plugin_install_error_manifest",
            &[TextArg::new("detail", detail.clone())],
        ),
        PluginInstallError::Incompatible(problem) => localize_plugin_problem(problem, localization),
        PluginInstallError::SizeMismatch { .. } | PluginInstallError::ChecksumMismatch { .. } => {
            localization.translate("plugin_install_error_checksum", &[])
        }
        PluginInstallError::UnsafeArchive(_) => {
            localization.translate("plugin_install_error_unsafe_archive", &[])
        }
        PluginInstallError::ArchiveLimitExceeded(_) => {
            localization.translate("plugin_install_error_limit", &[])
        }
        PluginInstallError::Io(detail) => localization.translate(
            "plugin_install_error_io",
            &[TextArg::new("detail", detail.clone())],
        ),
        PluginInstallError::Cancelled => localization.translate("cancel", &[]),
        PluginInstallError::AlreadyInProgress => {
            localization.translate("plugin_official_installing", &[])
        }
        PluginInstallError::NotInstalled(id) => id.clone(),
        PluginInstallError::StoreManaged => {
            localization.translate("plugin_install_error_store_managed", &[])
        }
        PluginInstallError::AppBundledCannotUninstall(_) => {
            localization.translate("plugin_install_error_app_bundled", &[])
        }
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_app::plugin::{
        ArchiveFormat, MatchedReleaseArtifact, PluginProblem, ReleaseArtifact, ReleaseManifest,
    };
    use crosspaste_app::plugin_installer::{
        OfficialPluginCatalogRecord, OfficialPluginInstallPhase as AppPhase,
        OfficialPluginManagerSnapshot, OfficialPluginOperationState,
    };

    use super::*;
    use crate::crossmouse_promo::CrossMousePromoKind;
    use crate::i18n::LocalizationService;

    fn sample_local(enabled: bool, has_settings_ui: bool, version: &str) -> PluginItemViewModel {
        PluginItemViewModel {
            directory_path: "/tmp/plugins/com.crosspaste.mouse".to_owned(),
            directory_name: "com.crosspaste.mouse".to_owned(),
            is_app_bundled: false,
            id: Some(OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned()),
            version: Some(version.to_owned()),
            runtime: "service".to_owned(),
            is_service: true,
            display_name: "CrossMouse".to_owned(),
            status_text: format!("{version} · Running"),
            has_error_status: false,
            paste_types: Vec::new(),
            supported_kinds: Vec::new(),
            hosts: Vec::new(),
            capabilities: vec!["devices.read".to_owned()],
            capability_labels: vec!["Read paired devices".to_owned()],
            license_notice: Some("CrossMouse commercial license".to_owned()),
            actions: Vec::new(),
            enabled,
            toggleable: true,
            runnable: false,
            service_status: Some(if enabled {
                ServicePluginStatus::Running
            } else {
                ServicePluginStatus::Stopped
            }),
            has_settings_ui,
            can_restart: enabled && !has_settings_ui,
        }
    }

    fn sample_catalog_record(
        version: &str,
        matched: Result<MatchedReleaseArtifact, PluginProblem>,
    ) -> OfficialPluginCatalogRecord {
        OfficialPluginCatalogRecord {
            plugin_id: OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
            manifest_url: "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/release-manifest.json".to_owned(),
            manifest: ReleaseManifest {
                schema_version: 1,
                plugin_id: OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
                version: version.to_owned(),
                min_app_version: Some("3.0.1".to_owned()),
                runtime: "service".to_owned(),
                checksums_file: Some("SHA256SUMS.txt".to_owned()),
                name: Default::default(),
                description: Default::default(),
                artifacts: vec![],
            },
            raw_manifest_bytes: None,
            matched_artifact: matched,
        }
    }

    fn ok_matched(version: &str) -> Result<MatchedReleaseArtifact, PluginProblem> {
        Ok(MatchedReleaseArtifact {
            artifact: ReleaseArtifact {
                os: "macos".to_owned(),
                arch: vec!["arm64".to_owned()],
                filename: format!("crossmouse-{version}-macos-universal.zip"),
                archive_format: "zip".to_owned(),
                size_bytes: 8_899_042,
                sha256: "a".repeat(64),
                url: None,
                command: vec!["./CrossMouse.app/Contents/MacOS/crossmouse".to_owned()],
                signed: true,
                notarized: true,
            },
            format: ArchiveFormat::Zip,
            download_url:
                "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/crossmouse.zip"
                    .to_owned(),
            checksums_url: None,
        })
    }

    #[tokio::test]
    async fn resolves_all_official_plugin_cta_states_deterministically() {
        let rt = Handle::current();
        let i18n = LocalizationService::new(Some("en"), rt);
        let promo_trial = CrossMousePromoSnapshot {
            revision: 1,
            crossmouse_installed: false,
            crossmouse_bundled: false,
            has_crossmouse_entitlement: false,
            online_desktop_count: 2,
            show_extensions_badge: false,
            show_main_window_notice: false,
            notice_kind: CrossMousePromoKind::None,
            devices_banner_kind: CrossMousePromoKind::TrialDiscovery,
            plugins_card_kind: CrossMousePromoKind::TrialDiscovery,
            install_url: "https://crosspaste.com/en/crossmouse".to_owned(),
        };
        let empty_local = PluginListSnapshot {
            revision: 1,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: Vec::new(),
        };

        // 1. Not installed -> Install
        let mut mgr = OfficialPluginManagerSnapshot::default();
        mgr.catalog.insert(
            OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
            sample_catalog_record("0.1.0", ok_matched("0.1.0")),
        );
        let s1 = build_snapshot(1, &mgr, &empty_local, &promo_trial, &i18n);
        assert_eq!(s1.plugins[0].action, OfficialPluginAction::Install);
        assert_eq!(
            s1.plugins[0].secondary_status_text.as_deref(),
            Some("v0.1.0")
        );
        assert!(!s1.plugins[0].can_uninstall);

        // 2. Downloading -> Busy with percent + cancelable
        mgr.operations.insert(
            OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
            OfficialPluginOperationState {
                phase: AppPhase::Downloading,
                downloaded_bytes: 500,
                total_bytes: 1_000,
                error: None,
            },
        );
        let s2 = build_snapshot(2, &mgr, &empty_local, &promo_trial, &i18n);
        assert_eq!(s2.plugins[0].action, OfficialPluginAction::Busy);
        assert_eq!(s2.plugins[0].progress_percent, Some(50));
        assert!(s2.plugins[0].can_cancel);

        // 3. Failed checksum -> Retry with localized error message
        mgr.operations.insert(
            OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
            OfficialPluginOperationState {
                phase: AppPhase::Failed,
                downloaded_bytes: 0,
                total_bytes: 0,
                error: Some(PluginInstallError::ChecksumMismatch {
                    expected: "a".repeat(64),
                    actual: "b".repeat(64),
                }),
            },
        );
        let s3 = build_snapshot(3, &mgr, &empty_local, &promo_trial, &i18n);
        assert_eq!(s3.plugins[0].action, OfficialPluginAction::Retry);
        assert!(
            s3.plugins[0]
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("SHA-256"))
        );

        // 4. Installed disabled -> Enable
        mgr.operations.clear();
        let disabled_local = PluginListSnapshot {
            revision: 2,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![sample_local(false, false, "0.1.0")],
        };
        let s4 = build_snapshot(4, &mgr, &disabled_local, &promo_trial, &i18n);
        assert_eq!(s4.plugins[0].action, OfficialPluginAction::Enable);
        assert!(s4.plugins[0].can_uninstall);

        // 5. Installed enabled running with settings UI -> OpenSettings + neutral installed copy
        let running_local = PluginListSnapshot {
            revision: 3,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![sample_local(true, true, "0.1.0")],
        };
        let s5 = build_snapshot(5, &mgr, &running_local, &promo_trial, &i18n);
        assert_eq!(s5.plugins[0].action, OfficialPluginAction::OpenSettings);
        assert!(!s5.plugins[0].has_update);
        assert!(
            !s5.plugins[0]
                .description
                .to_ascii_lowercase()
                .contains("trial"),
            "installed CrossMouse card must not display trial copy: {}",
            s5.plugins[0].description
        );

        // 5b. Installed enabled without settings UI -> non-actionable Installed state
        let mut no_settings_plugin = sample_local(true, false, "0.1.0");
        no_settings_plugin.can_restart = false;
        let running_no_ui_local = PluginListSnapshot {
            revision: 4,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![no_settings_plugin],
        };
        let s5b = build_snapshot(6, &mgr, &running_no_ui_local, &promo_trial, &i18n);
        assert_eq!(s5b.plugins[0].action, OfficialPluginAction::Installed);

        // 6. Newer catalog version -> Update
        mgr.catalog.insert(
            OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
            sample_catalog_record("0.2.0", ok_matched("0.2.0")),
        );
        let s6 = build_snapshot(6, &mgr, &running_local, &promo_trial, &i18n);
        assert_eq!(s6.plugins[0].action, OfficialPluginAction::Update);
        assert!(s6.plugins[0].has_update);
        assert_eq!(
            s6.plugins[0].secondary_status_text.as_deref(),
            Some("v0.1.0 → v0.2.0")
        );

        // 7. App too old in catalog when not installed -> Incompatible
        mgr.catalog.insert(
            OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
            sample_catalog_record("0.2.0", Err(PluginProblem::AppTooOld("3.1.0".to_owned()))),
        );
        let s7 = build_snapshot(7, &mgr, &empty_local, &promo_trial, &i18n);
        assert_eq!(s7.plugins[0].action, OfficialPluginAction::Incompatible);
        assert!(
            s7.plugins[0]
                .secondary_status_text
                .as_deref()
                .is_some_and(|s| s.contains("3.1.0"))
        );

        // 8. App-bundled disabled CrossMouse -> zero-download Enable CTA, hides Uninstall,
        // prioritizes local Enable even when a newer catalog version exists.
        let mut bundled_disabled = sample_local(false, false, "0.1.0");
        bundled_disabled.is_app_bundled = true;
        let bundled_local = PluginListSnapshot {
            revision: 5,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![bundled_disabled],
        };
        mgr.catalog.insert(
            OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
            sample_catalog_record("0.2.0", ok_matched("0.2.0")),
        );
        let promo_bundled_trial = CrossMousePromoSnapshot {
            crossmouse_installed: true,
            crossmouse_bundled: true,
            ..promo_trial.clone()
        };
        let s8 = build_snapshot(8, &mgr, &bundled_local, &promo_bundled_trial, &i18n);
        assert_eq!(s8.plugins[0].action, OfficialPluginAction::Enable);
        assert!(s8.plugins[0].is_app_bundled);
        assert!(!s8.plugins[0].can_uninstall);
        assert!(
            s8.plugins[0]
                .primary_action_label
                .to_ascii_lowercase()
                .contains("trial"),
            "unexpected trial CTA: {}",
            s8.plugins[0].primary_action_label
        );
        assert!(
            s8.plugins[0]
                .secondary_status_text
                .as_deref()
                .is_some_and(|s| s.contains("v0.1.0"))
        );

        // 9. Owned buyer with app-bundled disabled CrossMouse -> "Enable now", zero trial copy.
        let promo_bundled_owned = CrossMousePromoSnapshot {
            has_crossmouse_entitlement: true,
            plugins_card_kind: CrossMousePromoKind::OwnedInstall,
            ..promo_bundled_trial.clone()
        };
        let s9 = build_snapshot(9, &mgr, &bundled_local, &promo_bundled_owned, &i18n);
        assert_eq!(s9.plugins[0].action, OfficialPluginAction::Enable);
        assert!(!s9.plugins[0].can_uninstall);
        assert!(
            !s9.plugins[0]
                .description
                .to_ascii_lowercase()
                .contains("trial")
        );
        assert!(
            !s9.plugins[0]
                .primary_action_label
                .to_ascii_lowercase()
                .contains("trial")
        );

        // 10. Store-managed mode suppresses remote updates even when enabled & catalog has 0.2.0.
        let mut bundled_enabled = sample_local(true, true, "0.1.0");
        bundled_enabled.is_app_bundled = true;
        let bundled_running = PluginListSnapshot {
            revision: 6,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![bundled_enabled],
        };
        mgr.store_managed = true;
        let s10 = build_snapshot(10, &mgr, &bundled_running, &promo_bundled_trial, &i18n);
        assert!(s10.plugins[0].store_managed);
        assert!(!s10.plugins[0].has_update);
        assert!(!s10.plugins[0].can_uninstall);
        assert_eq!(s10.plugins[0].action, OfficialPluginAction::OpenSettings);

        // 11. Store-managed mode without bundled CrossMouse disables remote install button.
        let s11 = build_snapshot(11, &mgr, &empty_local, &promo_trial, &i18n);
        assert_eq!(s11.plugins[0].action, OfficialPluginAction::Incompatible);

        // 12. Incompatible local install (non-toggleable) with a compatible newer remote version
        //     must still surface `Update` on direct builds so users can recover.
        mgr.store_managed = false;
        let mut incompatible_local = sample_local(false, false, "0.1.0");
        incompatible_local.toggleable = false;
        incompatible_local.has_error_status = true;
        incompatible_local.status_text = "Not available for arm64 processors".to_owned();
        let incompatible_list = PluginListSnapshot {
            revision: 7,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![incompatible_local.clone()],
        };
        let s12 = build_snapshot(12, &mgr, &incompatible_list, &promo_trial, &i18n);
        assert_eq!(s12.plugins[0].action, OfficialPluginAction::Update);
        assert!(s12.plugins[0].has_update);

        // Same for an incompatible app-bundled copy in direct builds (cannot uninstall, must update).
        let mut incompatible_bundled = incompatible_local;
        incompatible_bundled.is_app_bundled = true;
        let incompatible_bundled_list = PluginListSnapshot {
            revision: 8,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![incompatible_bundled],
        };
        let s13 = build_snapshot(13, &mgr, &incompatible_bundled_list, &promo_trial, &i18n);
        assert_eq!(s13.plugins[0].action, OfficialPluginAction::Update);
        assert!(!s13.plugins[0].can_uninstall);

        // 14. Compatible disabled app-bundled plugin with a stale `Failed` remote update operation
        //     still offers zero-download `Enable` (`Idle`) instead of hijacking activation with `Retry`.
        mgr.operations.insert(
            OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned(),
            OfficialPluginOperationState {
                phase: crosspaste_app::plugin_installer::OfficialPluginInstallPhase::Failed,
                downloaded_bytes: 0,
                total_bytes: 0,
                error: Some(PluginInstallError::Network("timeout".to_owned())),
            },
        );
        let s14 = build_snapshot(14, &mgr, &bundled_local, &promo_bundled_trial, &i18n);
        assert_eq!(s14.plugins[0].action, OfficialPluginAction::Enable);
        assert_eq!(
            s14.plugins[0].install_phase,
            OfficialPluginInstallPhase::Idle
        );
        assert!(s14.plugins[0].error_message.is_none());
    }
}
