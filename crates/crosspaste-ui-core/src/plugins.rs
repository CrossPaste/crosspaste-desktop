//! Shared plugin presentation service, snapshots, and execution bridge for native shells.
//!
//! Mirrors Kotlin `PluginsContentView.kt`, `PluginMenuContributor.kt`, and `ProcessPluginRunner.kt`:
//! - Publishes localized, revisioned [`PluginListSnapshot`] updates whenever disk scan results,
//!   enabled states, or the active UI locale change.
//! - Formats plugin status/problem messages through the shared Fluent catalog.
//! - Executes runnable plugins against stored pastes and emits localized toast notifications.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crosspaste_app::paste::paste_service::PasteService;
use crosspaste_app::plugin::{
    LocalPlugin, OFFICIAL_CROSSMOUSE_PLUGIN_ID, PluginEnableApproval, PluginExecutionOutcome,
    PluginFailureKind, PluginNotifyLevel, PluginProblem, PluginRepository, PluginRunContext,
    ProcessPluginRunner, ServiceLifecycleState, ServicePluginRuntimeState, ServicePluginSupervisor,
    capability,
};
use crosspaste_core::paste::PasteType;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::cli_tool::resolve_default_cli_binary;
use crate::error::UiError;
use crate::i18n::{LocalizationService, TextArg};
use crate::model::PasteKind;
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// One localized submenu action declared by a plugin manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginActionViewModel {
    pub id: String,
    pub label: String,
}

/// Observable lifecycle status of a `runtime: "service"` plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServicePluginStatus {
    Stopped,
    Starting,
    Running,
    Degraded,
    PermissionRequired,
    Restarting,
    Crashed,
}

impl From<ServiceLifecycleState> for ServicePluginStatus {
    fn from(state: ServiceLifecycleState) -> Self {
        match state {
            ServiceLifecycleState::Stopped => Self::Stopped,
            ServiceLifecycleState::Starting => Self::Starting,
            ServiceLifecycleState::Running => Self::Running,
            ServiceLifecycleState::Degraded => Self::Degraded,
            ServiceLifecycleState::PermissionRequired => Self::PermissionRequired,
            ServiceLifecycleState::Restarting => Self::Restarting,
            ServiceLifecycleState::Crashed => Self::Crashed,
        }
    }
}

/// Presentation view model for one local plugin directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginItemViewModel {
    /// Absolute directory path (unique key even when two folders declare the same `id`).
    pub directory_path: String,
    pub directory_name: String,
    /// True when the active plugin copy is loaded from the read-only app-bundled plugins dir.
    pub is_app_bundled: bool,
    pub id: Option<String>,
    pub version: Option<String>,
    pub runtime: String,
    pub is_service: bool,
    pub display_name: String,
    /// Localized status line (problem description, missing requirements, or `<version> · <types>`).
    pub status_text: String,
    /// True when [`Self::status_text`] should render in the theme error color.
    pub has_error_status: bool,
    /// Raw manifest `pasteTypes` strings (shown in the consent dialog and status line).
    pub paste_types: Vec<String>,
    /// Supported paste kinds for filtering card context menu entries.
    pub supported_kinds: Vec<PasteKind>,
    /// Declared network hosts shown in the enable consent dialog.
    pub hosts: Vec<String>,
    /// Declared service plugin capability identifiers shown in consent checks.
    pub capabilities: Vec<String>,
    /// Localized descriptions for [`Self::capabilities`].
    pub capability_labels: Vec<String>,
    /// Optional localized independent commercial plugin license notice shown in the enable
    /// confirmation dialog (for example, CrossMouse's standalone license disclosure).
    pub license_notice: Option<String>,
    /// Optional localized submenu actions (process plugins only).
    pub actions: Vec<PluginActionViewModel>,
    pub enabled: bool,
    /// True when the switch can be toggled (matches Kotlin `PluginsContentView.kt`: enabled
    /// plugins with a problem remain toggleable so the user can turn them off).
    pub toggleable: bool,
    /// True when the plugin is a runnable `process` plugin eligible for context menus.
    pub runnable: bool,
    /// Runtime lifecycle state for `service` plugins; `None` for non-service plugins.
    pub service_status: Option<ServicePluginStatus>,
    /// True when a running/degraded/permission-required service plugin exposes settings UI.
    pub has_settings_ui: bool,
    /// True when an enabled service plugin can be manually restarted.
    pub can_restart: bool,
}

/// Observable snapshot of the user's plugins directory and discovered plugins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginListSnapshot {
    pub revision: u64,
    pub plugins_directory: String,
    pub plugins: Vec<PluginItemViewModel>,
}

/// Result returned to the native shell after executing a plugin on a paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRunResult {
    /// Non-empty when the plugin's output mode is `openUrl` and produced a safe URL to open.
    pub opened_url: Option<String>,
}

/// Consumer callback receiving initial and subsequent plugin snapshots.
pub trait PluginsListener: Send + Sync + 'static {
    fn on_plugins_changed(&self, snapshot: PluginListSnapshot);
}

/// Active plugins subscription. Dropping or calling [`Self::cancel`] stops delivery.
pub struct PluginsSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl PluginsSubscriptionHandle {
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
}

impl Drop for PluginsSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Presentation-layer coordinator wrapping [`PluginRepository`], [`ProcessPluginRunner`], and
/// [`ServicePluginSupervisor`].
pub struct PluginsService {
    repository: Arc<PluginRepository>,
    runner: Arc<ProcessPluginRunner>,
    supervisor: Arc<ServicePluginSupervisor>,
    paste_service: Arc<PasteService>,
    localization: Arc<LocalizationService>,
    notifications: Arc<NotificationService>,
    runtime: Handle,
    snapshot_tx: watch::Sender<PluginListSnapshot>,
    next_revision: Arc<AtomicU64>,
    host_cancel_tx: watch::Sender<bool>,
    /// Read-locked by every blocking Tokio call (`reload`, `set_enabled`, `run_on_paste`,
    /// `open_service_plugin_settings`, `restart_service_plugin`) and write-locked by
    /// [`Self::shutdown`] after signalling `host_cancel_tx`, guaranteeing no `Handle::block_on` or
    /// child process outlives the Tokio runtime during shutdown.
    lifecycle_gate: RwLock<bool>,
    watcher_task: Mutex<Option<JoinHandle<()>>>,
}

impl PluginsService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        repository: Arc<PluginRepository>,
        runner: Arc<ProcessPluginRunner>,
        supervisor: Arc<ServicePluginSupervisor>,
        paste_service: Arc<PasteService>,
        localization: Arc<LocalizationService>,
        notifications: Arc<NotificationService>,
        runtime: Handle,
        pre_subscribed_notifications: Option<
            broadcast::Receiver<crosspaste_app::plugin::ServicePluginNotification>,
        >,
    ) -> Arc<Self> {
        let next_revision = Arc::new(AtomicU64::new(1));
        let initial = build_snapshot(
            next_revision.fetch_add(1, Ordering::Relaxed),
            &repository.plugins_directory(),
            &repository.current_plugins(),
            &supervisor.current_states(),
            &localization,
        );
        let (snapshot_tx, _) = watch::channel(initial);
        let (host_cancel_tx, _) = watch::channel(false);

        let service = Arc::new(Self {
            repository,
            runner,
            supervisor,
            paste_service,
            localization,
            notifications,
            runtime: runtime.clone(),
            snapshot_tx,
            next_revision,
            host_cancel_tx,
            lifecycle_gate: RwLock::new(true),
            watcher_task: Mutex::new(None),
        });

        let weak = Arc::downgrade(&service);
        let mut repo_rx = service.repository.subscribe();
        let mut service_states_rx = service.supervisor.subscribe_states();
        let mut service_notify_rx = pre_subscribed_notifications
            .unwrap_or_else(|| service.supervisor.subscribe_notifications());
        let mut locale_rx = service.localization.subscribe_watch();
        let mut cancel_rx = service.host_cancel_tx.subscribe();
        let watcher = runtime.spawn(async move {
            let mut notify_open = true;
            loop {
                tokio::select! {
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            break;
                        }
                    }
                    changed = repo_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let plugins = repo_rx.borrow_and_update().clone();
                        if let Some(svc) = weak.upgrade() {
                            let states = svc.supervisor.current_states();
                            svc.publish_plugins(&plugins, &states, false);
                        } else {
                            break;
                        }
                    }
                    changed = service_states_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let states = service_states_rx.borrow_and_update().clone();
                        if let Some(svc) = weak.upgrade() {
                            let plugins = svc.repository.current_plugins();
                            svc.publish_plugins(&plugins, &states, false);
                        } else {
                            break;
                        }
                    }
                    received = service_notify_rx.recv(), if notify_open => {
                        match received {
                            Ok(note) => {
                                if let Some(svc) = weak.upgrade() {
                                    let msg_type = match note.level {
                                        PluginNotifyLevel::Info => NotificationMessageType::Info,
                                        PluginNotifyLevel::Success => NotificationMessageType::Success,
                                        PluginNotifyLevel::Warning => NotificationMessageType::Warning,
                                        PluginNotifyLevel::Error => NotificationMessageType::Error,
                                    };
                                    svc.notifications.send(
                                        note.title,
                                        note.message,
                                        msg_type,
                                        Some(DEFAULT_NOTIFICATION_DURATION_MS),
                                    );
                                } else {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => {
                                notify_open = false;
                            }
                        }
                    }
                    changed = locale_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let _ = locale_rx.borrow_and_update();
                        if let Some(svc) = weak.upgrade() {
                            let plugins = svc.repository.current_plugins();
                            let states = svc.supervisor.current_states();
                            svc.publish_plugins(&plugins, &states, false);
                        } else {
                            break;
                        }
                    }
                }
            }
        });
        *service
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(watcher);

        service
    }

    /// Signals any in-flight process-plugin executions to cancel and terminate their process groups
    /// without blocking on `lifecycle_gate`. Call before acquiring `storage_lifecycle_lock.write()`
    /// during host shutdown so a long-running plugin holding a storage read guard cancels promptly.
    pub fn signal_cancel(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
    }

    pub fn shutdown(&self) {
        self.signal_cancel();
        if let Some(task) = self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
        // Wait for all in-flight `Handle::block_on` plugin executions (which have been signalled
        // to cancel and kill their process groups) to exit before the Tokio runtime shuts down.
        let mut active = self
            .lifecycle_gate
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active = false;
    }

    pub fn plugins_directory(&self) -> String {
        let dir = self.repository.plugins_directory();
        let _ = std::fs::create_dir_all(&dir);
        dir.to_string_lossy().into_owned()
    }

    pub fn current_snapshot(&self) -> PluginListSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub(crate) fn subscribe_watch(&self) -> watch::Receiver<PluginListSnapshot> {
        self.snapshot_tx.subscribe()
    }

    pub fn reload(&self) -> Result<PluginListSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active || *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }
        let repo = self.repository.clone();
        let plugins = self.runtime.block_on(repo.reload());
        let states = self.supervisor.current_states();
        Ok(self.publish_plugins(&plugins, &states, true))
    }

    pub fn set_enabled(
        &self,
        directory_path: &str,
        enabled: bool,
        approval: Option<&PluginEnableApproval>,
    ) -> Result<PluginListSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active || *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }
        let repo = self.repository.clone();
        let path = Path::new(directory_path);
        let plugins = self
            .runtime
            .block_on(repo.set_enabled(path, enabled, approval));
        let states = self.supervisor.current_states();
        Ok(self.publish_plugins(&plugins, &states, true))
    }

    pub fn open_service_plugin_settings(&self, directory_path: &str) -> Result<(), UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active || *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }
        let path = Path::new(directory_path);
        let supervisor = self.supervisor.clone();
        let result = self.runtime.block_on(supervisor.open_settings(path));
        if let Err(err) = result {
            let display_name = self.display_name_for_directory(path);
            let title = self.localization.translate(
                "plugin_open_settings_failed",
                &[TextArg::new("name", display_name)],
            );
            self.notifications.send(
                title,
                Some(err.clone()),
                NotificationMessageType::Error,
                Some(DEFAULT_NOTIFICATION_DURATION_MS),
            );
            return Err(UiError::InvalidInput(err));
        }
        Ok(())
    }

    pub fn restart_service_plugin(
        &self,
        directory_path: &str,
    ) -> Result<PluginListSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active || *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }
        let path = Path::new(directory_path);
        let supervisor = self.supervisor.clone();
        let result = self.runtime.block_on(supervisor.restart(path));
        if let Err(err) = result {
            let display_name = self.display_name_for_directory(path);
            let title = self.localization.translate(
                "plugin_restart_failed",
                &[TextArg::new("name", display_name)],
            );
            self.notifications.send(
                title,
                Some(err.clone()),
                NotificationMessageType::Error,
                Some(DEFAULT_NOTIFICATION_DURATION_MS),
            );
            return Err(UiError::InvalidInput(err));
        }
        let plugins = self.repository.current_plugins();
        let states = self.supervisor.current_states();
        Ok(self.publish_plugins(&plugins, &states, true))
    }

    pub fn subscribe(&self, listener: Arc<dyn PluginsListener>) -> PluginsSubscriptionHandle {
        let mut rx = self.snapshot_tx.subscribe();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return PluginsSubscriptionHandle {
                cancelled,
                cancel_tx: None,
                task: Mutex::new(None),
            };
        }
        let initial = rx.borrow_and_update().clone();
        if !cancelled.load(Ordering::SeqCst) && !*host_cancel_rx.borrow() {
            listener.on_plugins_changed(initial);
        }
        let cancelled_for_task = cancelled.clone();
        let task = self.runtime.spawn(async move {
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
                    move |l| l.on_plugins_changed(snapshot),
                )
                .await
                {
                    break;
                }
            }
        });
        PluginsSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
            task: Mutex::new(Some(task)),
        }
    }

    /// Runs the specified runnable plugin against `paste_id` (optionally with submenu `action_id`),
    /// emits localized toast notifications matching Kotlin `ProcessPluginRunner`, and returns any
    /// URL requested by an `openUrl` plugin.
    pub fn run_on_paste(
        &self,
        directory_path: &str,
        paste_id: i64,
        action_id: Option<&str>,
    ) -> Result<PluginRunResult, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active || *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }
        let plugin = self
            .repository
            .current_plugins()
            .into_iter()
            .find(|p| p.directory == Path::new(directory_path))
            .ok_or_else(|| UiError::InvalidInput(format!("plugin not found: {directory_path}")))?;
        if !plugin.is_process() || !plugin.is_runnable() {
            return Err(UiError::InvalidInput(format!(
                "plugin is not runnable: {directory_path}"
            )));
        }

        let paste_data = self
            .paste_service
            .get_loaded_paste(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;

        let locale = self.localization.current_locale();
        let context = PluginRunContext {
            language: locale.legacy_code,
            cli_binary_path: resolve_default_cli_binary()
                .map(|path| path.to_string_lossy().into_owned()),
        };

        let runner = self.runner.clone();
        let action_owned = action_id.map(str::to_owned);
        let cancel_rx = self.host_cancel_tx.subscribe();
        let outcome = self.runtime.block_on(async move {
            runner
                .run_cancellable(
                    &plugin,
                    &paste_data,
                    action_owned.as_deref(),
                    &context,
                    Some(cancel_rx),
                )
                .await
        });

        Ok(self.apply_outcome_notifications(outcome))
    }

    fn apply_outcome_notifications(&self, outcome: PluginExecutionOutcome) -> PluginRunResult {
        match outcome {
            PluginExecutionOutcome::Ignored | PluginExecutionOutcome::Cancelled => {
                PluginRunResult { opened_url: None }
            }
            PluginExecutionOutcome::ReplacedClipboard { plugin_name, .. } => {
                let message = self.localization.translate("copy_successful", &[]);
                self.notifications.send(
                    plugin_name,
                    Some(message),
                    NotificationMessageType::Success,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                PluginRunResult { opened_url: None }
            }
            PluginExecutionOutcome::CreatedPaste { plugin_name, .. } => {
                let message = self.localization.translate("save_successful", &[]);
                self.notifications.send(
                    plugin_name,
                    Some(message),
                    NotificationMessageType::Success,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                PluginRunResult { opened_url: None }
            }
            PluginExecutionOutcome::ShowNotification {
                plugin_name,
                message,
            } => {
                self.notifications.send(
                    plugin_name,
                    Some(message),
                    NotificationMessageType::Info,
                    None,
                );
                PluginRunResult { opened_url: None }
            }
            PluginExecutionOutcome::OpenUrl { plugin_name, url } => {
                if let Some(safe_url) = normalize_open_url(&url) {
                    PluginRunResult {
                        opened_url: Some(safe_url),
                    }
                } else {
                    let title = self.localization.translate("failed_to_open_link", &[]);
                    self.notifications.send(
                        title,
                        Some(if url.is_empty() { plugin_name } else { url }),
                        NotificationMessageType::Error,
                        Some(DEFAULT_NOTIFICATION_DURATION_MS),
                    );
                    PluginRunResult { opened_url: None }
                }
            }
            PluginExecutionOutcome::Failed { plugin_name, kind } => {
                let failure_kind = match &kind {
                    PluginFailureKind::TimedOut => "timed_out",
                    PluginFailureKind::OutputTooLarge => "output_too_large",
                    PluginFailureKind::NoOutput => "no_output",
                    PluginFailureKind::CopyFailed => "copy_failed",
                    PluginFailureKind::InvalidUrl(_) => "invalid_url",
                    PluginFailureKind::Message(_) => "process_error",
                };
                tracing::warn!(
                    plugin = %plugin_name,
                    failure = failure_kind,
                    "Plugin execution failed"
                );
                let run_failed_title = |name| {
                    self.localization
                        .translate("plugin_run_failed", &[TextArg::new("name", name)])
                };
                let (title, detail) = match kind {
                    PluginFailureKind::InvalidUrl(raw) => (
                        self.localization.translate("failed_to_open_link", &[]),
                        if raw.is_empty() { plugin_name } else { raw },
                    ),
                    PluginFailureKind::TimedOut => (
                        run_failed_title(plugin_name),
                        self.localization.translate("plugin_timed_out", &[]),
                    ),
                    PluginFailureKind::OutputTooLarge => (
                        run_failed_title(plugin_name),
                        self.localization.translate("plugin_output_too_large", &[]),
                    ),
                    PluginFailureKind::NoOutput => (
                        run_failed_title(plugin_name),
                        self.localization.translate("plugin_no_output", &[]),
                    ),
                    PluginFailureKind::CopyFailed => (
                        run_failed_title(plugin_name),
                        self.localization.translate("copy_failed", &[]),
                    ),
                    PluginFailureKind::Message(detail) => (run_failed_title(plugin_name), detail),
                };
                self.notifications.send(
                    title,
                    Some(detail),
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                PluginRunResult { opened_url: None }
            }
        }
    }

    fn display_name_for_directory(&self, directory: &Path) -> String {
        let language = self.localization.current_locale().legacy_code;
        self.repository
            .current_plugins()
            .into_iter()
            .find(|p| p.directory == directory)
            .map(|p| {
                p.manifest
                    .as_ref()
                    .map(|m| m.display_name(&language).to_owned())
                    .unwrap_or_else(|| p.directory_name())
            })
            .unwrap_or_else(|| {
                directory
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| directory.to_string_lossy().into_owned())
            })
    }

    fn publish_plugins(
        &self,
        plugins: &[LocalPlugin],
        service_states: &HashMap<std::path::PathBuf, ServicePluginRuntimeState>,
        force: bool,
    ) -> PluginListSnapshot {
        let plugins_dir = self
            .repository
            .plugins_directory()
            .to_string_lossy()
            .into_owned();
        let language = self.localization.current_locale().legacy_code;
        let items: Vec<PluginItemViewModel> = plugins
            .iter()
            .map(|plugin| {
                map_plugin_view_model(
                    plugin,
                    service_states.get(&plugin.directory),
                    &language,
                    &self.localization,
                )
            })
            .collect();
        self.snapshot_tx.send_if_modified(|current| {
            // Suppress passive updates that only changed diagnostic-only state such as
            // `recent_stderr`, while always republishing authoritative snapshots for explicit
            // user commands so optimistic UI toggles (e.g. GTK Switch) snap back on failure.
            if !force && current.plugins_directory == plugins_dir && current.plugins == items {
                return false;
            }
            current.revision = self.next_revision.fetch_add(1, Ordering::Relaxed);
            current.plugins_directory = plugins_dir;
            current.plugins = items;
            true
        });
        self.snapshot_tx.borrow().clone()
    }
}

fn build_snapshot(
    revision: u64,
    plugins_dir: &Path,
    plugins: &[LocalPlugin],
    service_states: &HashMap<std::path::PathBuf, ServicePluginRuntimeState>,
    localization: &LocalizationService,
) -> PluginListSnapshot {
    let language = localization.current_locale().legacy_code;
    let items = plugins
        .iter()
        .map(|plugin| {
            map_plugin_view_model(
                plugin,
                service_states.get(&plugin.directory),
                &language,
                localization,
            )
        })
        .collect();
    PluginListSnapshot {
        revision,
        plugins_directory: plugins_dir.to_string_lossy().into_owned(),
        plugins: items,
    }
}

fn map_plugin_view_model(
    plugin: &LocalPlugin,
    service_state: Option<&ServicePluginRuntimeState>,
    language: &str,
    localization: &LocalizationService,
) -> PluginItemViewModel {
    let directory_name = plugin.directory_name();
    let display_name = plugin
        .manifest
        .as_ref()
        .map(|m| m.display_name(language).to_owned())
        .unwrap_or_else(|| directory_name.clone());
    let is_service = plugin.is_service();
    let is_process = plugin.is_process();
    let runtime_status = if is_service {
        Some(
            service_state
                .map(|s| s.state)
                .unwrap_or(ServiceLifecycleState::Stopped),
        )
    } else {
        None
    };
    let status_text = format_plugin_status(plugin, service_state, localization);
    let has_error_status = plugin.problem.is_some()
        || !plugin.missing_requirements.is_empty()
        || (plugin.enabled
            && matches!(
                runtime_status,
                Some(
                    ServiceLifecycleState::Crashed
                        | ServiceLifecycleState::Degraded
                        | ServiceLifecycleState::PermissionRequired
                )
            ));
    let toggleable = plugin.manifest.is_some() && (plugin.problem.is_none() || plugin.enabled);
    let runnable = is_process && plugin.is_runnable();
    let service_status = runtime_status.map(ServicePluginStatus::from);
    let has_settings_ui = is_service
        && plugin.is_runnable()
        && service_state.is_some_and(|s| {
            s.has_settings_ui
                && matches!(
                    s.state,
                    ServiceLifecycleState::Running
                        | ServiceLifecycleState::Degraded
                        | ServiceLifecycleState::PermissionRequired
                )
        });
    let can_restart = is_service
        && plugin.is_runnable()
        && matches!(
            service_status,
            Some(
                ServicePluginStatus::Stopped
                    | ServicePluginStatus::Degraded
                    | ServicePluginStatus::PermissionRequired
                    | ServicePluginStatus::Crashed
            )
        );

    let (
        id,
        version,
        runtime,
        paste_types,
        supported_kinds,
        hosts,
        capabilities,
        capability_labels,
        actions,
    ) = match &plugin.manifest {
        Some(manifest) => {
            let (kinds, actions) = if manifest.is_process() {
                let mut kinds: Vec<PasteKind> = manifest
                    .supported_paste_types()
                    .into_iter()
                    .map(paste_type_to_kind)
                    .collect();
                kinds.sort_by_key(|k| *k as u8);
                kinds.dedup();
                let actions = manifest
                    .actions
                    .iter()
                    .map(|action| PluginActionViewModel {
                        id: action.id.clone(),
                        label: action.display_name(language).to_owned(),
                    })
                    .collect();
                (kinds, actions)
            } else {
                (Vec::new(), Vec::new())
            };
            let capability_labels = manifest
                .capabilities
                .iter()
                .map(|cap| localize_plugin_capability(cap, localization))
                .collect();
            (
                Some(manifest.id.clone()),
                Some(manifest.version.clone()),
                manifest.runtime.clone(),
                manifest.paste_types.clone(),
                kinds,
                manifest.hosts.clone(),
                manifest.capabilities.clone(),
                capability_labels,
                actions,
            )
        }
        None => (
            None,
            None,
            String::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    };

    let license_notice = id
        .as_deref()
        .filter(|plugin_id| *plugin_id == OFFICIAL_CROSSMOUSE_PLUGIN_ID)
        .map(|_| localization.translate("plugin_crossmouse_license_notice", &[]));

    PluginItemViewModel {
        directory_path: plugin.directory.to_string_lossy().into_owned(),
        directory_name,
        is_app_bundled: plugin.is_app_bundled(),
        id,
        version,
        runtime,
        is_service,
        display_name,
        status_text,
        has_error_status,
        paste_types,
        supported_kinds,
        hosts,
        capabilities,
        capability_labels,
        license_notice,
        actions,
        enabled: plugin.enabled,
        toggleable,
        runnable,
        service_status,
        has_settings_ui,
        can_restart,
    }
}

fn localize_plugin_capability(cap: &str, localization: &LocalizationService) -> String {
    match cap {
        capability::DEVICES_READ => localization.translate("plugin_capability_devices_read", &[]),
        capability::PEER_PSK => localization.translate("plugin_capability_peer_psk", &[]),
        capability::CLIPBOARD_SYNC => {
            localization.translate("plugin_capability_clipboard_sync", &[])
        }
        capability::ACCOUNT_READ => localization.translate("plugin_capability_account_read", &[]),
        other => other.to_owned(),
    }
}

fn localize_permission_hint(hint: &str, localization: &LocalizationService) -> String {
    match hint {
        "macos_accessibility" => {
            localization.translate("plugin_permission_macos_accessibility", &[])
        }
        "linux_input_group" => localization.translate("plugin_permission_linux_input_group", &[]),
        "linux_uinput_access" => {
            localization.translate("plugin_permission_linux_uinput_access", &[])
        }
        other => other.to_owned(),
    }
}

fn format_plugin_status(
    plugin: &LocalPlugin,
    service_state: Option<&ServicePluginRuntimeState>,
    localization: &LocalizationService,
) -> String {
    match &plugin.problem {
        Some(PluginProblem::InvalidManifest(reason)) => localization.translate(
            "plugin_invalid_manifest",
            &[TextArg::new("reason", reason.clone())],
        ),
        Some(PluginProblem::DuplicateId(id)) => {
            localization.translate("plugin_duplicate_id", &[TextArg::new("id", id.clone())])
        }
        Some(PluginProblem::UnsupportedPlatform(platform)) => localization.translate(
            "plugin_unsupported_platform",
            &[TextArg::new("platform", platform.clone())],
        ),
        Some(PluginProblem::UnsupportedArch(arch)) => localization.translate(
            "plugin_unsupported_arch",
            &[TextArg::new("arch", arch.clone())],
        ),
        Some(PluginProblem::AppTooOld(version)) => localization.translate(
            "plugin_requires_app_version",
            &[TextArg::new("version", version.clone())],
        ),
        Some(PluginProblem::UnsupportedRuntime(runtime)) => localization.translate(
            "plugin_unsupported_runtime",
            &[TextArg::new("runtime", runtime.clone())],
        ),
        Some(PluginProblem::UnsupportedOutput(output)) => localization.translate(
            "plugin_unsupported_output",
            &[TextArg::new("output", output.clone())],
        ),
        Some(PluginProblem::UnsupportedCapability(cap)) => localization.translate(
            "plugin_unsupported_capability",
            &[TextArg::new("capability", cap.clone())],
        ),
        None => {
            if !plugin.missing_requirements.is_empty() {
                localization.translate(
                    "plugin_missing_requirements",
                    &[TextArg::new(
                        "requirements",
                        plugin.missing_requirements.join(", "),
                    )],
                )
            } else if let Some(manifest) = &plugin.manifest {
                if manifest.is_service() {
                    if !plugin.enabled {
                        format!(
                            "{} · {}",
                            manifest.version,
                            localization.translate("plugin_runtime_service", &[])
                        )
                    } else {
                        let state = service_state
                            .map(|s| s.state)
                            .unwrap_or(ServiceLifecycleState::Stopped);
                        let state_key = match state {
                            ServiceLifecycleState::Stopped => "plugin_service_status_stopped",
                            ServiceLifecycleState::Starting => "plugin_service_status_starting",
                            ServiceLifecycleState::Running => "plugin_service_status_running",
                            ServiceLifecycleState::Degraded => "plugin_service_status_degraded",
                            ServiceLifecycleState::PermissionRequired => {
                                "plugin_service_status_permission_required"
                            }
                            ServiceLifecycleState::Restarting => "plugin_service_status_restarting",
                            ServiceLifecycleState::Crashed => "plugin_service_status_crashed",
                        };
                        let state_label = localization.translate(state_key, &[]);
                        let detail = service_state
                            .and_then(|s| {
                                s.status_message
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|m| !m.is_empty())
                                    .map(str::to_owned)
                            })
                            .or_else(|| {
                                service_state
                                    .and_then(|s| s.permission_hint.as_deref())
                                    .map(str::trim)
                                    .filter(|h| !h.is_empty())
                                    .map(|h| localize_permission_hint(h, localization))
                            });
                        match detail {
                            Some(detail) => {
                                format!("{} · {} · {}", manifest.version, state_label, detail)
                            }
                            None => format!("{} · {}", manifest.version, state_label),
                        }
                    }
                } else if manifest.paste_types.is_empty() {
                    manifest.version.clone()
                } else {
                    format!("{} · {}", manifest.version, manifest.paste_types.join(", "))
                }
            } else {
                String::new()
            }
        }
    }
}

fn paste_type_to_kind(paste_type: PasteType) -> PasteKind {
    match paste_type {
        PasteType::TEXT => PasteKind::Text,
        PasteType::URL => PasteKind::Url,
        PasteType::HTML => PasteKind::Html,
        PasteType::FILE => PasteKind::File,
        PasteType::IMAGE => PasteKind::Image,
        PasteType::RTF => PasteKind::Rtf,
        PasteType::COLOR => PasteKind::Color,
        _ => PasteKind::Unknown,
    }
}

/// Validates a URL returned by an `openUrl` plugin so only strictly well-formed `http://` and
/// `https://` links are handed to the OS browser launcher.
pub fn normalize_open_url(raw: &str) -> Option<String> {
    crosspaste_app::plugin::validate_open_url(raw)
}

/// Formats the plugin identity metadata line shown in the enable-consent dialog, matching
/// Kotlin `PluginsContentView.kt`, macOS `PluginsExtensionView`, Windows `PluginApprovalMatcher`,
/// and Linux `plugins_store`.
pub fn format_plugin_metadata_line(plugin: &PluginItemViewModel) -> String {
    let id_part = plugin
        .id
        .as_deref()
        .filter(|id| !id.is_empty())
        .unwrap_or(&plugin.directory_name);
    let version_part = plugin
        .version
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(|v| format!(" {v}"))
        .unwrap_or_default();
    if plugin.paste_types.is_empty() {
        format!("{id_part}{version_part}")
    } else {
        format!(
            "{id_part}{version_part} · {}",
            plugin.paste_types.join(", ")
        )
    }
}

/// Returns whether `latest` still matches the exact reviewed manifest metadata of `pending` and
/// remains toggleable (manifest drift guard for plugin enable consent).
pub fn plugin_matches_approval(
    pending: &PluginItemViewModel,
    latest: &PluginItemViewModel,
) -> bool {
    latest.toggleable
        && latest.directory_path == pending.directory_path
        && latest.id == pending.id
        && latest.version == pending.version
        && latest.runtime == pending.runtime
        && latest.paste_types == pending.paste_types
        && latest.hosts == pending.hosts
        && latest.capabilities == pending.capabilities
}

/// Verifies whether a pending enable-consent plugin still matches the latest scanned plugin list.
pub fn plugin_consent_still_valid(
    pending: &PluginItemViewModel,
    updated_plugins: &[PluginItemViewModel],
) -> bool {
    updated_plugins
        .iter()
        .any(|latest| plugin_matches_approval(pending, latest))
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;

    use crosspaste_app::plugin::{
        PluginAction, PluginEnvironment, PluginManifest, PluginPlatform, RUNTIME_PROCESS,
    };
    use crosspaste_core::platform::Platform;
    use indexmap::IndexMap;

    use super::*;

    #[tokio::test]
    async fn formats_localized_status_and_actions_matching_kotlin() {
        let rt = Handle::current();
        let localization = Arc::new(LocalizationService::new(Some("zh"), rt));
        let manifest = PluginManifest {
            id: "com.crosspaste.sample.translate".into(),
            version: "1.0.0".into(),
            min_app_version: Some("2.2.0".into()),
            name: IndexMap::from([
                ("en".into(), "Translate".into()),
                ("zh".into(), "翻译".into()),
            ]),
            paste_types: vec!["text".into(), "html".into()],
            runtime: RUNTIME_PROCESS.into(),
            headless: false,
            hosts: vec!["translate.googleapis.com".into()],
            capabilities: Vec::new(),
            service: None,
            platforms: HashMap::from([(
                "macos".into(),
                PluginPlatform {
                    arch: None,
                    command: vec!["/bin/sh".into(), "run.sh".into()],
                    requires: Vec::new(),
                },
            )]),
            output: "replaceClipboard".into(),
            actions: vec![
                PluginAction {
                    id: "en".into(),
                    name: IndexMap::from([("en".into(), "English".into())]),
                },
                PluginAction {
                    id: "zh-CN".into(),
                    name: IndexMap::from([("zh".into(), "简体中文".into())]),
                },
            ],
        };
        let plugin = LocalPlugin {
            directory: PathBuf::from("/tmp/plugins/translate"),
            source: crosspaste_app::plugin::PluginSource::UserInstalled,
            manifest: Some(manifest),
            problem: None,
            missing_requirements: Vec::new(),
            enabled: true,
        };
        let vm = map_plugin_view_model(&plugin, None, "zh", &localization);
        assert_eq!(vm.display_name, "翻译");
        assert_eq!(vm.runtime, RUNTIME_PROCESS);
        assert!(!vm.is_service);
        assert_eq!(vm.status_text, "1.0.0 · text, html");
        assert!(!vm.has_error_status);
        assert!(vm.toggleable);
        assert!(vm.runnable);
        assert_eq!(vm.supported_kinds, vec![PasteKind::Text, PasteKind::Html]);
        assert_eq!(vm.actions.len(), 2);
        assert_eq!(vm.actions[0].label, "English");
        assert_eq!(vm.actions[1].label, "简体中文");
        assert_eq!(vm.service_status, None);
        assert!(!vm.has_settings_ui);
        assert!(!vm.can_restart);

        let mut broken = plugin.clone();
        broken.problem = Some(PluginProblem::AppTooOld("9.0.0".into()));
        let broken_vm = map_plugin_view_model(&broken, None, "zh", &localization);
        assert!(broken_vm.has_error_status);
        assert!(broken_vm.status_text.contains("9.0.0"));
        assert!(
            broken_vm.toggleable,
            "enabled broken plugin stays toggleable"
        );
        assert!(!broken_vm.runnable);

        let mut missing = plugin;
        missing.missing_requirements = vec!["jq".into(), "curl".into()];
        let missing_vm = map_plugin_view_model(&missing, None, "en", &localization);
        assert!(missing_vm.has_error_status);
        assert!(missing_vm.status_text.contains("jq, curl"));
        assert!(!missing_vm.runnable);
    }

    #[tokio::test]
    async fn maps_service_plugin_lifecycle_and_excludes_context_menus() {
        use crosspaste_app::plugin::RUNTIME_SERVICE;

        let rt = Handle::current();
        let localization = Arc::new(LocalizationService::new(Some("en"), rt));
        let manifest = PluginManifest {
            id: "com.example.daemon".into(),
            version: "2.1.0".into(),
            min_app_version: None,
            name: IndexMap::from([("en".into(), "Daemon".into())]),
            paste_types: vec!["text".into()],
            runtime: RUNTIME_SERVICE.into(),
            headless: true,
            hosts: vec!["api.example.com".into()],
            capabilities: vec![
                capability::DEVICES_READ.into(),
                capability::PEER_PSK.into(),
                capability::CLIPBOARD_SYNC.into(),
            ],
            service: None,
            platforms: HashMap::from([(
                "macos".into(),
                PluginPlatform {
                    arch: None,
                    command: vec!["/bin/sh".into(), "run.sh".into()],
                    requires: Vec::new(),
                },
            )]),
            output: String::new(),
            actions: vec![PluginAction {
                id: "act".into(),
                name: IndexMap::from([("en".into(), "Action".into())]),
            }],
        };

        let disabled = LocalPlugin {
            directory: PathBuf::from("/tmp/plugins/daemon"),
            source: crosspaste_app::plugin::PluginSource::UserInstalled,
            manifest: Some(manifest.clone()),
            problem: None,
            missing_requirements: Vec::new(),
            enabled: false,
        };
        let disabled_vm = map_plugin_view_model(&disabled, None, "en", &localization);
        assert!(disabled_vm.is_service);
        assert_eq!(disabled_vm.runtime, RUNTIME_SERVICE);
        assert!(!disabled_vm.runnable);
        assert!(disabled_vm.supported_kinds.is_empty());
        assert!(disabled_vm.actions.is_empty());
        assert_eq!(disabled_vm.capability_labels.len(), 3);
        assert_eq!(
            disabled_vm.service_status,
            Some(ServicePluginStatus::Stopped)
        );
        assert!(!disabled_vm.has_settings_ui);
        assert!(!disabled_vm.can_restart);
        assert_eq!(disabled_vm.status_text, "2.1.0 · Background service");

        let enabled = LocalPlugin {
            enabled: true,
            ..disabled
        };
        let starting = ServicePluginRuntimeState {
            directory: enabled.directory.clone(),
            plugin_id: manifest.id.clone(),
            plugin_version: manifest.version.clone(),
            state: ServiceLifecycleState::Starting,
            status_message: None,
            permission_hint: None,
            has_settings_ui: false,
            recent_stderr: Vec::new(),
            restart_count: 0,
        };
        let starting_vm = map_plugin_view_model(&enabled, Some(&starting), "en", &localization);
        assert_eq!(
            starting_vm.service_status,
            Some(ServicePluginStatus::Starting)
        );
        assert!(!starting_vm.has_error_status);
        assert!(!starting_vm.can_restart);
        assert_eq!(starting_vm.status_text, "2.1.0 · Starting…");

        let running = ServicePluginRuntimeState {
            state: ServiceLifecycleState::Running,
            has_settings_ui: true,
            status_message: Some("Ready".into()),
            ..starting.clone()
        };
        let running_vm = map_plugin_view_model(&enabled, Some(&running), "en", &localization);
        assert_eq!(
            running_vm.service_status,
            Some(ServicePluginStatus::Running)
        );
        assert!(!running_vm.has_error_status);
        assert!(running_vm.has_settings_ui);
        assert!(!running_vm.can_restart);
        assert_eq!(running_vm.status_text, "2.1.0 · Running · Ready");

        let perm_req = ServicePluginRuntimeState {
            state: ServiceLifecycleState::PermissionRequired,
            has_settings_ui: true,
            status_message: None,
            permission_hint: Some("macos_accessibility".into()),
            ..starting.clone()
        };
        let perm_vm = map_plugin_view_model(&enabled, Some(&perm_req), "en", &localization);
        assert_eq!(
            perm_vm.service_status,
            Some(ServicePluginStatus::PermissionRequired)
        );
        assert!(perm_vm.has_error_status);
        assert!(perm_vm.has_settings_ui);
        assert!(perm_vm.can_restart);
        assert!(perm_vm.status_text.contains("Accessibility"));

        let crashed = ServicePluginRuntimeState {
            state: ServiceLifecycleState::Crashed,
            has_settings_ui: false,
            status_message: Some("exit 7".into()),
            restart_count: 3,
            ..starting
        };
        let crashed_vm = map_plugin_view_model(&enabled, Some(&crashed), "en", &localization);
        assert_eq!(
            crashed_vm.service_status,
            Some(ServicePluginStatus::Crashed)
        );
        assert!(crashed_vm.has_error_status);
        assert!(!crashed_vm.has_settings_ui);
        assert!(crashed_vm.can_restart);
        assert!(crashed_vm.status_text.contains("exit 7"));
        assert!(!crashed_vm.runnable);
    }

    #[test]
    fn normalize_open_url_allows_http_and_rejects_unsafe_schemes() {
        assert_eq!(
            normalize_open_url("https://crosspaste.com/docs").as_deref(),
            Some("https://crosspaste.com/docs")
        );
        assert_eq!(
            normalize_open_url("http://example.com").as_deref(),
            Some("http://example.com")
        );
        assert_eq!(normalize_open_url("crosspaste.com"), None);
        assert_eq!(normalize_open_url("../notes.txt"), None);
        assert_eq!(normalize_open_url("https:///etc/passwd"), None);
        assert_eq!(normalize_open_url("http://../etc/passwd"), None);
        assert_eq!(normalize_open_url("https://example.com/a b"), None);
        assert_eq!(normalize_open_url("https://example.com/\nfoo"), None);
        assert_eq!(normalize_open_url("https://example.com\\..\\x"), None);
        assert_eq!(normalize_open_url("file:///etc/passwd"), None);
        assert_eq!(normalize_open_url("javascript:alert(1)"), None);
        assert_eq!(normalize_open_url(""), None);
    }

    #[test]
    fn plugin_environment_smoke_matches_expected_runtime() {
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.into(),
                arch: "aarch64".into(),
                bit_mode: 64,
                version: "15".into(),
            },
            "3.0.0",
        );
        assert_eq!(
            env.runtimes,
            HashSet::from([
                RUNTIME_PROCESS.to_owned(),
                crosspaste_app::plugin::RUNTIME_SERVICE.to_owned(),
            ])
        );
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_cancels_in_flight_plugin_and_drains_before_runtime_stops() {
        use std::time::Duration;

        use crosspaste_app::paste::paste_release_service::PasteReleaseService;
        use crosspaste_app::paste::plugin::process_plugin::process_plugins;
        use crosspaste_app::plugin::{
            MANIFEST_FILE_NAME, ProcessPluginExecutor, plugin_extra_path_dirs,
        };
        use crosspaste_core::app_info::AppInfo;
        use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, create, paste_state};
        use crosspaste_storage::Database;
        use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
        use crosspaste_storage::path::UserDataPathProvider;
        use crosspaste_storage::plugin::PluginStateDao;

        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("survived-host-shutdown");
        let plugin_dir = dir.path().join("plugins").join("slow");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let script = format!("(sleep 0.5; : > '{}') & wait", marker.display());
        let manifest_json = serde_json::json!({
            "id": "com.example.slow",
            "version": "1.0.0",
            "name": { "en": "Slow" },
            "pasteTypes": ["text"],
            "runtime": "process",
            "platforms": {
                "macos": { "command": ["/bin/sh", "-c", script] },
                "linux": { "command": ["/bin/sh", "-c", script] }
            },
            "output": "notification"
        });
        std::fs::write(
            plugin_dir.join(MANIFEST_FILE_NAME),
            serde_json::to_string(&manifest_json).unwrap(),
        )
        .unwrap();

        let database = Arc::new(Database::open_in_memory().unwrap());
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = AppInfo {
            app_instance_id: "app".into(),
            app_version: "3.0.0".into(),
            app_revision: "rev".into(),
            user_name: "user".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info,
            database.clone(),
            provider.clone(),
        ));
        let tag_dao = Arc::new(SqlPasteTagDao::new(database.clone()));
        let state_dao = Arc::new(PluginStateDao::new(database.clone()));
        let release = Arc::new(PasteReleaseService::new(
            paste_dao.clone(),
            provider.clone(),
            process_plugins(1 << 20, provider.clone()),
        ));
        let paste_service =
            crate::build_test_paste_service("app", database, paste_dao.clone(), provider.clone());

        let item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "hi".into(),
            None,
        ));
        let paste_id = paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "app".into(),
                    paste_appear_item: Some(item.clone()),
                    paste_collection: PasteCollection::default(),
                    paste_type: PasteType::TEXT.code,
                    size: item.size(),
                    hash: item.hash().to_owned(),
                    paste_state: paste_state::LOADED,
                    ..PasteData::default()
                },
                None,
            )
            .unwrap();

        let env = PluginEnvironment::desktop_default(
            crosspaste_app::platform_utils::platform().clone(),
            "3.0.0",
        );
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env,
            state_dao,
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let extra_dirs = plugin_extra_path_dirs(&repo.environment().platform);
        let executor = ProcessPluginExecutor::new(extra_dirs);
        let paste_sink = Arc::new(crosspaste_app::paste::AppPluginPasteSink::new(
            release, None,
        ));
        let runner = Arc::new(ProcessPluginRunner::new(
            "app".into(),
            repo.environment().clone(),
            executor,
            paste_sink,
            tag_dao,
            provider.clone(),
        ));
        let session_registry = Arc::new(crosspaste_app::plugin::PluginSessionRegistry::new());
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            session_registry,
            provider.clone(),
        ));
        let localization = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let notifications = Arc::new(NotificationService::new(rt.handle().clone()));
        let service = PluginsService::new(
            repo,
            runner,
            supervisor,
            paste_service,
            localization,
            notifications,
            rt.handle().clone(),
            None,
        );

        let loaded = service.reload().unwrap();
        let plugin_path = loaded.plugins[0].directory_path.clone();
        let approval = PluginEnableApproval {
            id: "com.example.slow".into(),
            version: "1.0.0".into(),
            runtime: RUNTIME_PROCESS.to_owned(),
            paste_types: vec!["text".into()],
            hosts: Vec::new(),
            capabilities: Vec::new(),
        };
        let enabled = service
            .set_enabled(&plugin_path, true, Some(&approval))
            .unwrap();
        assert!(enabled.plugins[0].runnable);

        let service_for_worker = service.clone();
        let path_for_worker = plugin_path.clone();
        let worker = std::thread::spawn(move || {
            service_for_worker.run_on_paste(&path_for_worker, paste_id, None)
        });

        std::thread::sleep(Duration::from_millis(120));
        service.shutdown();
        // Shutting down the Tokio runtime immediately after `PluginsService::shutdown()` must not
        // panic any in-flight `run_on_paste` thread.
        rt.shutdown_timeout(Duration::from_secs(2));

        let run_result = worker
            .join()
            .expect("in-flight plugin thread must not panic");
        assert!(run_result.is_ok(), "{run_result:?}");
        assert!(matches!(
            service.run_on_paste(&plugin_path, paste_id, None),
            Err(UiError::HostStopped)
        ));

        std::thread::sleep(Duration::from_millis(550));
        assert!(
            !marker.exists(),
            "child process tree must be killed when host shuts down"
        );
    }

    #[cfg(unix)]
    #[test]
    fn service_plugin_notifications_open_settings_and_restart_flow_through_plugins_service() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        use crosspaste_app::paste::paste_release_service::PasteReleaseService;
        use crosspaste_app::paste::plugin::process_plugin::process_plugins;
        use crosspaste_app::plugin::{
            MANIFEST_FILE_NAME, PluginSessionRegistry, ProcessPluginExecutor, RUNTIME_SERVICE,
            plugin_extra_path_dirs,
        };
        use crosspaste_core::app_info::AppInfo;
        use crosspaste_storage::Database;
        use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
        use crosspaste_storage::path::UserDataPathProvider;
        use crosspaste_storage::plugin::PluginStateDao;

        struct ToastCapture(Mutex<Vec<(String, NotificationMessageType)>>);
        impl crate::notifications::NotificationListener for ToastCapture {
            fn on_notification(&self, notification: crate::notifications::UiNotification) {
                self.0
                    .lock()
                    .unwrap()
                    .push((notification.title, notification.message_type));
            }
        }

        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let plugin_dir = dir.path().join("plugins").join("svc");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let script_path = plugin_dir.join("run.sh");
        let script = r#"#!/bin/sh
IFS= read -r _
printf '{"type":"ready","hasSettingsUi":true,"summary":"online"}\n'
printf '{"type":"notify","level":"warning","title":"Svc Notice","message":"hello"}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#;
        std::fs::write(&script_path, script).unwrap();
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let manifest_json = serde_json::json!({
            "id": "com.example.svc",
            "version": "1.0.0",
            "name": { "en": "Service Demo" },
            "runtime": "service",
            "capabilities": ["devices.read"],
            "platforms": {
                "macos": { "command": ["/bin/sh", "run.sh"] },
                "linux": { "command": ["/bin/sh", "run.sh"] }
            }
        });
        std::fs::write(
            plugin_dir.join(MANIFEST_FILE_NAME),
            serde_json::to_string(&manifest_json).unwrap(),
        )
        .unwrap();

        let database = Arc::new(Database::open_in_memory().unwrap());
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = AppInfo {
            app_instance_id: "app".into(),
            app_version: "3.0.0".into(),
            app_revision: "rev".into(),
            user_name: "user".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info,
            database.clone(),
            provider.clone(),
        ));
        let tag_dao = Arc::new(SqlPasteTagDao::new(database.clone()));
        let state_dao = Arc::new(PluginStateDao::new(database.clone()));
        let release = Arc::new(PasteReleaseService::new(
            paste_dao.clone(),
            provider.clone(),
            process_plugins(1 << 20, provider.clone()),
        ));
        let paste_service =
            crate::build_test_paste_service("app", database, paste_dao, provider.clone());
        let env = PluginEnvironment::desktop_default(
            crosspaste_app::platform_utils::platform().clone(),
            "3.0.0",
        );
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env,
            state_dao,
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let extra_dirs = plugin_extra_path_dirs(&repo.environment().platform);
        let executor = ProcessPluginExecutor::new(extra_dirs);
        let paste_sink = Arc::new(crosspaste_app::paste::AppPluginPasteSink::new(
            release, None,
        ));
        let runner = Arc::new(ProcessPluginRunner::new(
            "app".into(),
            repo.environment().clone(),
            executor,
            paste_sink,
            tag_dao,
            provider.clone(),
        ));
        let registry = Arc::new(PluginSessionRegistry::new());
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            registry,
            provider,
        ));
        let localization = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let notifications = Arc::new(NotificationService::new(rt.handle().clone()));
        let captured = Arc::new(ToastCapture(Mutex::new(Vec::new())));
        let _sub = notifications.subscribe(captured.clone());
        let service = PluginsService::new(
            repo,
            runner,
            supervisor.clone(),
            paste_service,
            localization,
            notifications,
            rt.handle().clone(),
            None,
        );

        let _enter = rt.enter();
        supervisor.start("/tmp/svc-test.sock".to_owned());
        drop(_enter);

        let loaded = service.reload().unwrap();
        let path = loaded.plugins[0].directory_path.clone();
        let approval = PluginEnableApproval {
            id: "com.example.svc".into(),
            version: "1.0.0".into(),
            runtime: RUNTIME_SERVICE.to_owned(),
            paste_types: Vec::new(),
            hosts: Vec::new(),
            capabilities: vec!["devices.read".into()],
        };
        service.set_enabled(&path, true, Some(&approval)).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        loop {
            let snap = service.current_snapshot();
            let toast_seen = captured
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|(t, k)| t == "Svc Notice" && *k == NotificationMessageType::Warning);
            if snap.plugins[0].service_status == Some(ServicePluginStatus::Running)
                && snap.plugins[0].has_settings_ui
                && toast_seen
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for running state and forwarded notification: snap={snap:?} toasts={:?}",
                captured.0.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(25));
        }

        service.open_service_plugin_settings(&path).unwrap();
        let restarted = service.restart_service_plugin(&path).unwrap();
        assert_eq!(restarted.plugins.len(), 1);

        // Calling open_settings on a nonexistent directory emits localized error toast.
        assert!(
            service
                .open_service_plugin_settings("/tmp/missing-plugin")
                .is_err()
        );
        let error_deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if captured.0.lock().unwrap().iter().any(|(t, k)| {
                t.contains("Failed to open settings") && *k == NotificationMessageType::Error
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < error_deadline,
                "expected localized error toast, got {:?}",
                captured.0.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(15));
        }

        rt.block_on(supervisor.stop());
        service.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn startup_service_notification_is_buffered_until_first_ui_subscriber_and_stderr_is_suppressed()
    {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        use crosspaste_app::paste::paste_release_service::PasteReleaseService;
        use crosspaste_app::paste::plugin::process_plugin::process_plugins;
        use crosspaste_app::plugin::{
            MANIFEST_FILE_NAME, PluginSessionRegistry, ProcessPluginExecutor, RUNTIME_SERVICE,
            plugin_extra_path_dirs,
        };
        use crosspaste_core::app_info::AppInfo;
        use crosspaste_storage::Database;
        use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
        use crosspaste_storage::path::UserDataPathProvider;
        use crosspaste_storage::plugin::PluginStateDao;

        struct ToastCapture(Mutex<Vec<String>>);
        impl crate::notifications::NotificationListener for ToastCapture {
            fn on_notification(&self, notification: crate::notifications::UiNotification) {
                self.0.lock().unwrap().push(notification.title);
            }
        }

        struct SnapshotCounter(AtomicU64);
        impl PluginsListener for SnapshotCounter {
            fn on_plugins_changed(&self, _snapshot: PluginListSnapshot) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let log_trigger = dir.path().join("emit-stderr");
        let plugin_dir = dir.path().join("plugins").join("boot-svc");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let script_path = plugin_dir.join("run.sh");
        let script = format!(
            r#"#!/bin/sh
IFS= read -r _
printf '{{"type":"ready","summary":"online"}}\n'
printf '{{"type":"notify","level":"warning","title":"Boot Notice","message":"early"}}\n'
while [ ! -f "{trigger}" ]; do sleep 0.01; done
printf 'diag-1\n' >&2
printf 'diag-2\n' >&2
printf 'diag-3\n' >&2
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
            trigger = log_trigger.display()
        );
        std::fs::write(&script_path, script).unwrap();
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let manifest_json = serde_json::json!({
            "id": "com.example.bootsvc",
            "version": "1.0.0",
            "name": { "en": "Boot Service" },
            "runtime": "service",
            "capabilities": [],
            "platforms": {
                "macos": { "command": ["/bin/sh", "run.sh"] },
                "linux": { "command": ["/bin/sh", "run.sh"] }
            }
        });
        std::fs::write(
            plugin_dir.join(MANIFEST_FILE_NAME),
            serde_json::to_string(&manifest_json).unwrap(),
        )
        .unwrap();

        let database = Arc::new(Database::open_in_memory().unwrap());
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = AppInfo {
            app_instance_id: "app".into(),
            app_version: "3.0.0".into(),
            app_revision: "rev".into(),
            user_name: "user".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info,
            database.clone(),
            provider.clone(),
        ));
        let tag_dao = Arc::new(SqlPasteTagDao::new(database.clone()));
        let state_dao = Arc::new(PluginStateDao::new(database.clone()));
        let release = Arc::new(PasteReleaseService::new(
            paste_dao.clone(),
            provider.clone(),
            process_plugins(1 << 20, provider.clone()),
        ));
        let paste_service =
            crate::build_test_paste_service("app", database, paste_dao, provider.clone());
        let env = PluginEnvironment::desktop_default(
            crosspaste_app::platform_utils::platform().clone(),
            "3.0.0",
        );
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env,
            state_dao,
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let extra_dirs = plugin_extra_path_dirs(&repo.environment().platform);
        let executor = ProcessPluginExecutor::new(extra_dirs);
        let paste_sink = Arc::new(crosspaste_app::paste::AppPluginPasteSink::new(
            release, None,
        ));
        let runner = Arc::new(ProcessPluginRunner::new(
            "app".into(),
            repo.environment().clone(),
            executor,
            paste_sink,
            tag_dao,
            provider.clone(),
        ));
        let registry = Arc::new(PluginSessionRegistry::new());
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            registry,
            provider,
        ));

        // Simulate AppHost::start_with_single_instance: pre-subscribe before supervisor starts,
        // and let the service emit its startup notification BEFORE PluginsService or UI listeners exist.
        let pre_subscribed = supervisor.subscribe_notifications();
        let _enter = rt.enter();
        supervisor.start("/tmp/boot-svc.sock".to_owned());
        drop(_enter);
        rt.block_on(async {
            repo.reload().await;
            let approval = PluginEnableApproval {
                id: "com.example.bootsvc".into(),
                version: "1.0.0".into(),
                runtime: RUNTIME_SERVICE.to_owned(),
                paste_types: Vec::new(),
                hosts: Vec::new(),
                capabilities: Vec::new(),
            };
            repo.set_enabled(&plugin_dir, true, Some(&approval)).await;
            let mut rx = supervisor.subscribe_states();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if rx
                        .borrow()
                        .get(&plugin_dir)
                        .is_some_and(|s| s.state == ServiceLifecycleState::Running)
                    {
                        break;
                    }
                    rx.changed().await.unwrap();
                }
            })
            .await
            .expect("service plugin must reach Running");
        });

        let localization = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let notifications = Arc::new(NotificationService::new(rt.handle().clone()));
        let service = PluginsService::new(
            repo,
            runner,
            supervisor.clone(),
            paste_service,
            localization,
            notifications.clone(),
            rt.handle().clone(),
            Some(pre_subscribed),
        );

        // Give PluginsService a moment to forward the early notification into NotificationService
        // before any UI listener is attached.
        std::thread::sleep(Duration::from_millis(80));
        let first_listener = Arc::new(ToastCapture(Mutex::new(Vec::new())));
        let _first_sub = notifications.subscribe(first_listener.clone());
        let second_listener = Arc::new(ToastCapture(Mutex::new(Vec::new())));
        let _second_sub = notifications.subscribe(second_listener.clone());

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if first_listener
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|t| t == "Boot Notice")
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "first UI listener must receive buffered startup notification"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(first_listener.0.lock().unwrap().len(), 1);
        assert!(
            second_listener.0.lock().unwrap().is_empty(),
            "second subscriber must not replay already-drained startup buffer"
        );

        // Verify diagnostic stderr updates do not bump revision or notify UI subscribers.
        let counter = Arc::new(SnapshotCounter(AtomicU64::new(0)));
        let _plugins_sub = service.subscribe(counter.clone());
        let initial_rev = service.current_snapshot().revision;
        let initial_count = counter.0.load(Ordering::SeqCst);
        std::fs::write(&log_trigger, b"go").unwrap();

        let stderr_deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let lines = supervisor
                .current_states()
                .get(&plugin_dir)
                .map(|s| s.recent_stderr.len())
                .unwrap_or(0);
            if lines >= 3 {
                break;
            }
            assert!(
                std::time::Instant::now() < stderr_deadline,
                "timed out waiting for stderr lines (got {lines})"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(
            service.current_snapshot().revision,
            initial_rev,
            "stderr-only updates must not bump plugin snapshot revision"
        );
        assert_eq!(
            counter.0.load(Ordering::SeqCst),
            initial_count,
            "stderr-only updates must not trigger plugin snapshot notifications"
        );

        // Verify explicit commands (e.g. rejected/no-op set_enabled) still force-publish an
        // authoritative snapshot so optimistic UI toggles can revert to the persisted state.
        let path_str = plugin_dir.to_string_lossy().into_owned();
        let forced = service.set_enabled(&path_str, true, None).unwrap();
        assert!(
            forced.revision > initial_rev,
            "explicit set_enabled must bump revision even when state is unchanged"
        );
        let forced_deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if counter.0.load(Ordering::SeqCst) > initial_count {
                break;
            }
            assert!(
                std::time::Instant::now() < forced_deadline,
                "explicit set_enabled must deliver authoritative snapshot to subscribers"
            );
            std::thread::sleep(Duration::from_millis(15));
        }

        rt.block_on(supervisor.stop());
        service.shutdown();
    }

    #[test]
    fn plugin_metadata_line_and_manifest_drift_guard_match_all_shells() {
        let base = PluginItemViewModel {
            directory_path: "/plugins/translate".into(),
            directory_name: "translate".into(),
            is_app_bundled: false,
            id: Some("com.crosspaste.translate".into()),
            version: Some("1.0.0".into()),
            runtime: RUNTIME_PROCESS.into(),
            is_service: false,
            display_name: "Translate".into(),
            status_text: String::new(),
            has_error_status: false,
            paste_types: vec!["TEXT".into(), "HTML".into()],
            supported_kinds: vec![PasteKind::Text, PasteKind::Html],
            hosts: vec!["api.example.com".into()],
            capabilities: Vec::new(),
            capability_labels: Vec::new(),
            license_notice: None,
            actions: vec![],
            enabled: false,
            toggleable: true,
            runnable: false,
            service_status: None,
            has_settings_ui: false,
            can_restart: false,
        };
        assert_eq!(
            format_plugin_metadata_line(&base),
            "com.crosspaste.translate 1.0.0 · TEXT, HTML"
        );
        assert!(plugin_consent_still_valid(
            &base,
            std::slice::from_ref(&base)
        ));

        let mut drifted = base.clone();
        drifted.hosts.push("evil.example.com".into());
        assert!(!plugin_matches_approval(&base, &drifted));
        assert!(!plugin_consent_still_valid(&base, &[drifted]));

        let mut runtime_drifted = base.clone();
        runtime_drifted.runtime = "service".into();
        assert!(!plugin_matches_approval(&base, &runtime_drifted));

        let mut cap_drifted = base.clone();
        cap_drifted.capabilities.push("peer.psk".into());
        assert!(!plugin_matches_approval(&base, &cap_drifted));

        let mut service_meta = base.clone();
        service_meta.runtime = "service".into();
        service_meta.is_service = true;
        service_meta.paste_types.clear();
        assert_eq!(
            format_plugin_metadata_line(&service_meta),
            "com.crosspaste.translate 1.0.0"
        );

        let mut fallback = base.clone();
        fallback.id = Some(String::new());
        fallback.version = None;
        assert_eq!(
            format_plugin_metadata_line(&fallback),
            "translate · TEXT, HTML"
        );
    }
}
