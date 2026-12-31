//! Shared plugin presentation service, snapshots, and execution bridge for native shells.
//!
//! Mirrors Kotlin `PluginsContentView.kt`, `PluginMenuContributor.kt`, and `ProcessPluginRunner.kt`:
//! - Publishes localized, revisioned [`PluginListSnapshot`] updates whenever disk scan results,
//!   enabled states, or the active UI locale change.
//! - Formats plugin status/problem messages through the shared Fluent catalog.
//! - Executes runnable plugins against stored pastes and emits localized toast notifications.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crosspaste_app::paste::paste_service::PasteService;
use crosspaste_app::plugin::{
    LocalPlugin, PluginEnableApproval, PluginExecutionOutcome, PluginFailureKind, PluginProblem,
    PluginRepository, PluginRunContext, ProcessPluginRunner,
};
use crosspaste_core::paste::PasteType;
use tokio::runtime::Handle;
use tokio::sync::watch;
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

/// Presentation view model for one local plugin directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginItemViewModel {
    /// Absolute directory path (unique key even when two folders declare the same `id`).
    pub directory_path: String,
    pub directory_name: String,
    pub id: Option<String>,
    pub version: Option<String>,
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
    /// Optional localized submenu actions.
    pub actions: Vec<PluginActionViewModel>,
    pub enabled: bool,
    /// True when the switch can be toggled (matches Kotlin `PluginsContentView.kt`: enabled
    /// plugins with a problem remain toggleable so the user can turn them off).
    pub toggleable: bool,
    /// True when the plugin is enabled, compatible, and has no missing requirements.
    pub runnable: bool,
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

/// Presentation-layer coordinator wrapping [`PluginRepository`] and [`ProcessPluginRunner`].
pub struct PluginsService {
    repository: Arc<PluginRepository>,
    runner: Arc<ProcessPluginRunner>,
    paste_service: Arc<PasteService>,
    localization: Arc<LocalizationService>,
    notifications: Arc<NotificationService>,
    runtime: Handle,
    snapshot_tx: watch::Sender<PluginListSnapshot>,
    next_revision: Arc<AtomicU64>,
    host_cancel_tx: watch::Sender<bool>,
    /// Read-locked by every blocking Tokio call (`reload`, `set_enabled`, `run_on_paste`) and
    /// write-locked by [`Self::shutdown`] after signalling `host_cancel_tx`, guaranteeing no
    /// `Handle::block_on` or child process outlives the Tokio runtime during shutdown.
    lifecycle_gate: RwLock<bool>,
    watcher_task: Mutex<Option<JoinHandle<()>>>,
}

impl PluginsService {
    pub fn new(
        repository: Arc<PluginRepository>,
        runner: Arc<ProcessPluginRunner>,
        paste_service: Arc<PasteService>,
        localization: Arc<LocalizationService>,
        notifications: Arc<NotificationService>,
        runtime: Handle,
    ) -> Arc<Self> {
        let next_revision = Arc::new(AtomicU64::new(1));
        let initial = build_snapshot(
            next_revision.fetch_add(1, Ordering::Relaxed),
            &repository.plugins_directory(),
            &repository.current_plugins(),
            &localization,
        );
        let (snapshot_tx, _) = watch::channel(initial);
        let (host_cancel_tx, _) = watch::channel(false);

        let service = Arc::new(Self {
            repository,
            runner,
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
        let mut locale_rx = service.localization.subscribe_watch();
        let mut cancel_rx = service.host_cancel_tx.subscribe();
        let watcher = runtime.spawn(async move {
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
                            svc.publish_plugins(&plugins);
                        } else {
                            break;
                        }
                    }
                    changed = locale_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let _ = locale_rx.borrow_and_update();
                        if let Some(svc) = weak.upgrade() {
                            let plugins = svc.repository.current_plugins();
                            svc.publish_plugins(&plugins);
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

    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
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

    pub fn reload(&self) -> Result<PluginListSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let repo = self.repository.clone();
        let plugins = self.runtime.block_on(repo.reload());
        Ok(self.publish_plugins(&plugins))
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
        if !*active {
            return Err(UiError::HostStopped);
        }
        let repo = self.repository.clone();
        let path = Path::new(directory_path);
        let plugins = self
            .runtime
            .block_on(repo.set_enabled(path, enabled, approval));
        Ok(self.publish_plugins(&plugins))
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
        if !*active {
            return Err(UiError::HostStopped);
        }
        let plugin = self
            .repository
            .current_plugins()
            .into_iter()
            .find(|p| p.directory == Path::new(directory_path))
            .ok_or_else(|| UiError::InvalidInput(format!("plugin not found: {directory_path}")))?;
        if !plugin.is_runnable() {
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

    fn publish_plugins(&self, plugins: &[LocalPlugin]) -> PluginListSnapshot {
        let rev = self.next_revision.fetch_add(1, Ordering::Relaxed);
        let snapshot = build_snapshot(
            rev,
            &self.repository.plugins_directory(),
            plugins,
            &self.localization,
        );
        let _ = self.snapshot_tx.send_replace(snapshot.clone());
        snapshot
    }
}

fn build_snapshot(
    revision: u64,
    plugins_dir: &Path,
    plugins: &[LocalPlugin],
    localization: &LocalizationService,
) -> PluginListSnapshot {
    let language = localization.current_locale().legacy_code;
    let items = plugins
        .iter()
        .map(|plugin| map_plugin_view_model(plugin, &language, localization))
        .collect();
    PluginListSnapshot {
        revision,
        plugins_directory: plugins_dir.to_string_lossy().into_owned(),
        plugins: items,
    }
}

fn map_plugin_view_model(
    plugin: &LocalPlugin,
    language: &str,
    localization: &LocalizationService,
) -> PluginItemViewModel {
    let directory_name = plugin.directory_name();
    let display_name = plugin
        .manifest
        .as_ref()
        .map(|m| m.display_name(language).to_owned())
        .unwrap_or_else(|| directory_name.clone());
    let status_text = format_plugin_status(plugin, localization);
    let has_error_status = plugin.problem.is_some() || !plugin.missing_requirements.is_empty();
    let toggleable = plugin.manifest.is_some() && (plugin.problem.is_none() || plugin.enabled);
    let runnable = plugin.is_runnable();

    let (id, version, paste_types, supported_kinds, hosts, actions) = match &plugin.manifest {
        Some(manifest) => {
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
            (
                Some(manifest.id.clone()),
                Some(manifest.version.clone()),
                manifest.paste_types.clone(),
                kinds,
                manifest.hosts.clone(),
                actions,
            )
        }
        None => (None, None, Vec::new(), Vec::new(), Vec::new(), Vec::new()),
    };

    PluginItemViewModel {
        directory_path: plugin.directory.to_string_lossy().into_owned(),
        directory_name,
        id,
        version,
        display_name,
        status_text,
        has_error_status,
        paste_types,
        supported_kinds,
        hosts,
        actions,
        enabled: plugin.enabled,
        toggleable,
        runnable,
    }
}

fn format_plugin_status(plugin: &LocalPlugin, localization: &LocalizationService) -> String {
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
                format!("{} · {}", manifest.version, manifest.paste_types.join(", "))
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
    let types_part = plugin.paste_types.join(", ");
    format!("{id_part}{version_part} · {types_part}")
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
        && latest.paste_types == pending.paste_types
        && latest.hosts == pending.hosts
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
            manifest: Some(manifest),
            problem: None,
            missing_requirements: Vec::new(),
            enabled: true,
        };
        let vm = map_plugin_view_model(&plugin, "zh", &localization);
        assert_eq!(vm.display_name, "翻译");
        assert_eq!(vm.status_text, "1.0.0 · text, html");
        assert!(!vm.has_error_status);
        assert!(vm.toggleable);
        assert!(vm.runnable);
        assert_eq!(vm.supported_kinds, vec![PasteKind::Text, PasteKind::Html]);
        assert_eq!(vm.actions.len(), 2);
        assert_eq!(vm.actions[0].label, "English");
        assert_eq!(vm.actions[1].label, "简体中文");

        let mut broken = plugin.clone();
        broken.problem = Some(PluginProblem::AppTooOld("9.0.0".into()));
        let broken_vm = map_plugin_view_model(&broken, "zh", &localization);
        assert!(broken_vm.has_error_status);
        assert!(broken_vm.status_text.contains("9.0.0"));
        assert!(
            broken_vm.toggleable,
            "enabled broken plugin stays toggleable"
        );
        assert!(!broken_vm.runnable);

        let mut missing = plugin;
        missing.missing_requirements = vec!["jq".into(), "curl".into()];
        let missing_vm = map_plugin_view_model(&missing, "en", &localization);
        assert!(missing_vm.has_error_status);
        assert!(missing_vm.status_text.contains("jq, curl"));
        assert!(!missing_vm.runnable);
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
        assert_eq!(env.runtimes, HashSet::from([RUNTIME_PROCESS.to_owned()]));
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
            provider,
        ));
        let localization = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let notifications = Arc::new(NotificationService::new(rt.handle().clone()));
        let service = PluginsService::new(
            repo,
            runner,
            paste_service,
            localization,
            notifications,
            rt.handle().clone(),
        );

        let loaded = service.reload().unwrap();
        let plugin_path = loaded.plugins[0].directory_path.clone();
        let approval = PluginEnableApproval {
            id: "com.example.slow".into(),
            version: "1.0.0".into(),
            paste_types: vec!["text".into()],
            hosts: Vec::new(),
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

    #[test]
    fn plugin_metadata_line_and_manifest_drift_guard_match_all_shells() {
        let base = PluginItemViewModel {
            directory_path: "/plugins/translate".into(),
            directory_name: "translate".into(),
            id: Some("com.crosspaste.translate".into()),
            version: Some("1.0.0".into()),
            display_name: "Translate".into(),
            status_text: String::new(),
            has_error_status: false,
            paste_types: vec!["TEXT".into(), "HTML".into()],
            supported_kinds: vec![PasteKind::Text, PasteKind::Html],
            hosts: vec!["api.example.com".into()],
            actions: vec![],
            enabled: false,
            toggleable: true,
            runnable: false,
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

        let mut fallback = base.clone();
        fallback.id = Some(String::new());
        fallback.version = None;
        assert_eq!(
            format_plugin_metadata_line(&fallback),
            "translate · TEXT, HTML"
        );
    }
}
