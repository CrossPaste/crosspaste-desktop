//! Lifecycle supervisor for `runtime: "service"` external daemon plugins.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crosspaste_storage::path::{AppFileType, UserDataPathProvider, is_inside};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::executor::{
    configure_plugin_environment, require_real_plugin_directory, resolve_plugin_command_spec,
};
use crate::manifest::{PluginServiceConfig, ServiceRestartPolicy, capability};
use crate::repository::{LocalPlugin, PluginRepository, PluginSource};
use crate::requirements::plugin_extra_path_dirs;
use crate::session::{PluginSession, PluginSessionRegistry};

use super::protocol::{
    BoundedLine, HostToPluginMessage, MAX_CONTROL_LINE_BYTES, PluginApiBootstrap,
    PluginNotifyLevel, PluginToHostMessage, ReportedServiceState, SERVICE_PROTOCOL_VERSION,
    ShutdownReason, read_bounded_line,
};

pub const MAX_STDERR_LINES: usize = 50;
const PIPE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const NOTIFICATION_CHANNEL_CAPACITY: usize = 64;
const WORKER_CHANNEL_CAPACITY: usize = 32;
const STDOUT_CHANNEL_CAPACITY: usize = 64;

enum StdoutEvent {
    Line(Vec<u8>),
    TooLong,
    Eof,
    ReadError(String),
}

/// Current lifecycle state of a managed service plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceLifecycleState {
    Stopped,
    Starting,
    Running,
    Degraded,
    PermissionRequired,
    Restarting,
    Crashed,
}

/// Observable runtime snapshot of one service plugin directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicePluginRuntimeState {
    pub directory: PathBuf,
    pub plugin_id: String,
    pub plugin_version: String,
    pub state: ServiceLifecycleState,
    pub status_message: Option<String>,
    pub permission_hint: Option<String>,
    pub has_settings_ui: bool,
    pub recent_stderr: Vec<String>,
    pub restart_count: u32,
}

/// Toast notification emitted by a running service plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicePluginNotification {
    pub plugin_id: String,
    pub level: PluginNotifyLevel,
    pub title: String,
    pub message: Option<String>,
}

/// Backoff and circuit-breaker timings for unexpected service plugin exits.
#[derive(Debug, Clone)]
pub struct ServiceSupervisorTiming {
    pub backoff_schedule: Vec<Duration>,
    pub crash_window: Duration,
    pub max_crashes_in_window: usize,
    pub healthy_reset_duration: Duration,
}

impl Default for ServiceSupervisorTiming {
    fn default() -> Self {
        Self {
            backoff_schedule: vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
                Duration::from_secs(8),
                Duration::from_secs(16),
                Duration::from_secs(30),
            ],
            crash_window: Duration::from_secs(60),
            max_crashes_in_window: 5,
            healthy_reset_duration: Duration::from_secs(30),
        }
    }
}

impl ServiceSupervisorTiming {
    fn backoff_for_attempt(&self, failure_count_in_window: usize) -> Duration {
        if self.backoff_schedule.is_empty() {
            return Duration::from_secs(1);
        }
        let idx = failure_count_in_window
            .saturating_sub(1)
            .min(self.backoff_schedule.len() - 1);
        self.backoff_schedule[idx]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LaunchFingerprint {
    directory: PathBuf,
    source: PluginSource,
    plugin_id: String,
    plugin_version: String,
    command: Vec<String>,
    capabilities: Vec<String>,
    service_config: PluginServiceConfig,
}

#[derive(Debug, Clone)]
struct DesiredServiceSpec {
    fingerprint: LaunchFingerprint,
    display_name: String,
}

enum WorkerCommand {
    LocaleChanged(String),
    AccountChanged(bool),
    OpenSettings(oneshot::Sender<Result<(), String>>),
    Stop(ShutdownReason),
}

struct ManagedWorker {
    fingerprint: LaunchFingerprint,
    cmd_tx: mpsc::Sender<WorkerCommand>,
    handle: JoinHandle<()>,
}

enum CoordinatorCommand {
    Start {
        api_endpoint: String,
    },
    Stop {
        ack: oneshot::Sender<()>,
    },
    LocaleChanged {
        language: String,
    },
    AccountChanged {
        signed_in: bool,
    },
    OpenSettings {
        directory: PathBuf,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Restart {
        directory: PathBuf,
        reply: oneshot::Sender<Result<(), String>>,
    },
    PauseDirectory {
        directory: PathBuf,
        reason: ShutdownReason,
        ack: oneshot::Sender<()>,
    },
    ResumeDirectory {
        directory: PathBuf,
        ack: oneshot::Sender<()>,
    },
}

struct RuntimeStateStore {
    states: HashMap<PathBuf, ServicePluginRuntimeState>,
    tx: watch::Sender<HashMap<PathBuf, ServicePluginRuntimeState>>,
}

impl RuntimeStateStore {
    fn new() -> Self {
        let (tx, _) = watch::channel(HashMap::new());
        Self {
            states: HashMap::new(),
            tx,
        }
    }

    fn update<F>(&mut self, directory: &Path, plugin_id: &str, plugin_version: &str, f: F)
    where
        F: FnOnce(&mut ServicePluginRuntimeState),
    {
        let entry = self
            .states
            .entry(directory.to_path_buf())
            .or_insert_with(|| ServicePluginRuntimeState {
                directory: directory.to_path_buf(),
                plugin_id: plugin_id.to_owned(),
                plugin_version: plugin_version.to_owned(),
                state: ServiceLifecycleState::Stopped,
                status_message: None,
                permission_hint: None,
                has_settings_ui: false,
                recent_stderr: Vec::new(),
                restart_count: 0,
            });
        entry.plugin_id = plugin_id.to_owned();
        entry.plugin_version = plugin_version.to_owned();
        f(entry);
        let _ = self.tx.send_replace(self.states.clone());
    }

    fn remove_missing(&mut self, keep: &HashSet<PathBuf>) {
        let before = self.states.len();
        self.states.retain(|dir, _| keep.contains(dir));
        if self.states.len() != before {
            let _ = self.tx.send_replace(self.states.clone());
        }
    }

    fn subscribe(&self) -> watch::Receiver<HashMap<PathBuf, ServicePluginRuntimeState>> {
        self.tx.subscribe()
    }

    fn snapshot(&self) -> HashMap<PathBuf, ServicePluginRuntimeState> {
        self.states.clone()
    }
}

struct SessionTokenGuard {
    registry: Arc<PluginSessionRegistry>,
    token: Option<String>,
}

impl SessionTokenGuard {
    fn new(registry: Arc<PluginSessionRegistry>, token: String) -> Self {
        Self {
            registry,
            token: Some(token),
        }
    }

    fn revoke_now(&mut self) {
        if let Some(token) = self.token.take() {
            self.registry.revoke_token(&token);
        }
    }
}

impl Drop for SessionTokenGuard {
    fn drop(&mut self) {
        self.revoke_now();
    }
}

struct CoordinatorLifecycle {
    cmd_tx: Option<mpsc::UnboundedSender<CoordinatorCommand>>,
    task: Option<JoinHandle<()>>,
}

/// Supervises all enabled and compatible `runtime: "service"` plugins discovered by
/// [`PluginRepository`], managing their `stdin`/`stdout` NDJSON control loop, ephemeral API
/// sessions, crash backoff/circuit breaking, and graceful shutdown.
pub struct ServicePluginSupervisor {
    repository: Arc<PluginRepository>,
    session_registry: Arc<PluginSessionRegistry>,
    user_data_path_provider: Arc<UserDataPathProvider>,
    extra_path_dirs: Vec<String>,
    timing: ServiceSupervisorTiming,
    language: Arc<Mutex<String>>,
    state_store: Arc<Mutex<RuntimeStateStore>>,
    notifications_tx: broadcast::Sender<ServicePluginNotification>,
    coordinator: Mutex<CoordinatorLifecycle>,
}

impl ServicePluginSupervisor {
    pub fn new(
        repository: Arc<PluginRepository>,
        session_registry: Arc<PluginSessionRegistry>,
        user_data_path_provider: Arc<UserDataPathProvider>,
    ) -> Self {
        let extra_path_dirs = plugin_extra_path_dirs(&repository.environment().platform);
        let (notifications_tx, _) = broadcast::channel(NOTIFICATION_CHANNEL_CAPACITY);
        Self {
            repository,
            session_registry,
            user_data_path_provider,
            extra_path_dirs,
            timing: ServiceSupervisorTiming::default(),
            language: Arc::new(Mutex::new("en".to_owned())),
            state_store: Arc::new(Mutex::new(RuntimeStateStore::new())),
            notifications_tx,
            coordinator: Mutex::new(CoordinatorLifecycle {
                cmd_tx: None,
                task: None,
            }),
        }
    }

    pub fn with_timing(mut self, timing: ServiceSupervisorTiming) -> Self {
        self.timing = timing;
        self
    }

    pub fn with_language(self, language: impl Into<String>) -> Self {
        self.set_initial_language(language);
        self
    }

    /// Sets the initial locale delivered in `bootstrap` and `CROSSPASTE_LANGUAGE` before the
    /// supervisor starts any service plugin.
    pub fn set_initial_language(&self, language: impl Into<String>) {
        *self
            .language
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = language.into();
    }

    pub fn start(&self, api_endpoint: String) {
        let mut lifecycle = self
            .coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(tx) = &lifecycle.cmd_tx {
            let _ = tx.send(CoordinatorCommand::Start { api_endpoint });
            return;
        }

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let _ = cmd_tx.send(CoordinatorCommand::Start { api_endpoint });

        let ctx = CoordinatorContext {
            repository: self.repository.clone(),
            session_registry: self.session_registry.clone(),
            plugin_data_root: self
                .user_data_path_provider
                .resolve(AppFileType::PluginData),
            extra_path_dirs: self.extra_path_dirs.clone(),
            timing: self.timing.clone(),
            language: self.language.clone(),
            state_store: self.state_store.clone(),
            notifications_tx: self.notifications_tx.clone(),
        };
        let task = tokio::spawn(run_coordinator(ctx, cmd_rx));
        lifecycle.cmd_tx = Some(cmd_tx);
        lifecycle.task = Some(task);
    }

    /// Gracefully stops every running service plugin and waits for all worker tasks to exit.
    pub async fn stop(&self) {
        let (tx, task) = {
            let mut lifecycle = self
                .coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (lifecycle.cmd_tx.take(), lifecycle.task.take())
        };
        if let Some(tx) = tx {
            let (ack_tx, ack_rx) = oneshot::channel();
            if tx.send(CoordinatorCommand::Stop { ack: ack_tx }).is_ok() {
                let _ = ack_rx.await;
            }
        }
        if let Some(task) = task {
            let _ = task.await;
        }
        self.session_registry.clear();
    }

    pub fn notify_locale_changed(&self, language: &str) {
        {
            let mut lang = self
                .language
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *lang = language.to_owned();
        }
        let tx = self
            .coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cmd_tx
            .clone();
        if let Some(tx) = tx {
            let _ = tx.send(CoordinatorCommand::LocaleChanged {
                language: language.to_owned(),
            });
        }
    }

    /// Notifies running service plugins declaring `"account.read"` that the host's CrossPaste
    /// Cloud account sign-in state changed.
    pub fn notify_account_changed(&self, signed_in: bool) {
        let tx = self
            .coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cmd_tx
            .clone();
        if let Some(tx) = tx {
            let _ = tx.send(CoordinatorCommand::AccountChanged { signed_in });
        }
    }

    pub async fn open_settings(&self, directory: &Path) -> Result<(), String> {
        let tx = self
            .coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cmd_tx
            .clone()
            .ok_or_else(|| "service plugin supervisor is not running".to_owned())?;
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(CoordinatorCommand::OpenSettings {
            directory: directory.to_path_buf(),
            reply: reply_tx,
        })
        .map_err(|_| "service plugin supervisor stopped".to_owned())?;
        reply_rx
            .await
            .map_err(|_| "service plugin supervisor dropped request".to_owned())?
    }

    pub async fn restart(&self, directory: &Path) -> Result<(), String> {
        let tx = self
            .coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cmd_tx
            .clone()
            .ok_or_else(|| "service plugin supervisor is not running".to_owned())?;
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(CoordinatorCommand::Restart {
            directory: directory.to_path_buf(),
            reply: reply_tx,
        })
        .map_err(|_| "service plugin supervisor stopped".to_owned())?;
        reply_rx
            .await
            .map_err(|_| "service plugin supervisor dropped request".to_owned())?
    }

    /// Gracefully stops any running worker for `directory` and prevents automatic respawn until
    /// [`Self::resume_directory`] is called (used during atomic in-place upgrades and uninstalls
    /// so Windows/Unix never hold open binary handles during directory replacement).
    pub async fn pause_directory(&self, directory: &Path, reason: ShutdownReason) {
        let tx = self
            .coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cmd_tx
            .clone();
        if let Some(tx) = tx {
            let (ack_tx, ack_rx) = oneshot::channel();
            if tx
                .send(CoordinatorCommand::PauseDirectory {
                    directory: directory.to_path_buf(),
                    reason,
                    ack: ack_tx,
                })
                .is_ok()
            {
                let _ = ack_rx.await;
            }
        }
    }

    /// Lifts a prior [`Self::pause_directory`] hold and immediately reconciles `directory` against
    /// the current [`PluginRepository`] state.
    pub async fn resume_directory(&self, directory: &Path) {
        let tx = self
            .coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cmd_tx
            .clone();
        if let Some(tx) = tx {
            let (ack_tx, ack_rx) = oneshot::channel();
            if tx
                .send(CoordinatorCommand::ResumeDirectory {
                    directory: directory.to_path_buf(),
                    ack: ack_tx,
                })
                .is_ok()
            {
                let _ = ack_rx.await;
            }
        }
    }

    pub fn current_states(&self) -> HashMap<PathBuf, ServicePluginRuntimeState> {
        self.state_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .snapshot()
    }

    pub fn subscribe_states(&self) -> watch::Receiver<HashMap<PathBuf, ServicePluginRuntimeState>> {
        self.state_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .subscribe()
    }

    pub fn subscribe_notifications(&self) -> broadcast::Receiver<ServicePluginNotification> {
        self.notifications_tx.subscribe()
    }
}

#[derive(Clone)]
struct CoordinatorContext {
    repository: Arc<PluginRepository>,
    session_registry: Arc<PluginSessionRegistry>,
    plugin_data_root: PathBuf,
    extra_path_dirs: Vec<String>,
    timing: ServiceSupervisorTiming,
    language: Arc<Mutex<String>>,
    state_store: Arc<Mutex<RuntimeStateStore>>,
    notifications_tx: broadcast::Sender<ServicePluginNotification>,
}

async fn run_coordinator(
    ctx: CoordinatorContext,
    mut cmd_rx: mpsc::UnboundedReceiver<CoordinatorCommand>,
) {
    let mut repo_rx = ctx.repository.subscribe();
    let mut api_endpoint: Option<String> = None;
    let mut workers: HashMap<PathBuf, ManagedWorker> = HashMap::new();
    let mut paused_dirs: HashSet<PathBuf> = HashSet::new();

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(CoordinatorCommand::Start { api_endpoint: endpoint }) => {
                        api_endpoint = Some(endpoint);
                        let plugins = ctx.repository.current_plugins();
                        reconcile_workers(&ctx, api_endpoint.as_deref(), &plugins, &mut workers, &paused_dirs).await;
                    }
                    Some(CoordinatorCommand::LocaleChanged { language }) => {
                        for worker in workers.values() {
                            let _ = worker.cmd_tx.try_send(WorkerCommand::LocaleChanged(language.clone()));
                        }
                    }
                    Some(CoordinatorCommand::AccountChanged { signed_in }) => {
                        for worker in workers.values() {
                            if worker
                                .fingerprint
                                .capabilities
                                .iter()
                                .any(|cap| cap == capability::ACCOUNT_READ)
                            {
                                let _ = worker.cmd_tx.try_send(WorkerCommand::AccountChanged(signed_in));
                            }
                        }
                    }
                    Some(CoordinatorCommand::OpenSettings { directory, reply }) => {
                        let Some(worker) = workers.get(&directory) else {
                            let _ = reply.send(Err("service plugin is not running".to_owned()));
                            continue;
                        };
                        let state = ctx
                            .state_store
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .states
                            .get(&directory)
                            .cloned();
                        let can_open = state.as_ref().is_some_and(|s| {
                            s.has_settings_ui
                                && matches!(
                                    s.state,
                                    ServiceLifecycleState::Running
                                        | ServiceLifecycleState::Degraded
                                        | ServiceLifecycleState::PermissionRequired
                                )
                        });
                        if !can_open {
                            let _ = reply.send(Err("service plugin does not expose a ready settings UI".to_owned()));
                            continue;
                        }
                        if worker.cmd_tx.send(WorkerCommand::OpenSettings(reply)).await.is_err() {
                            tracing::debug!(directory = %directory.display(), "Failed to forward openSettings to exited worker");
                        }
                    }
                    Some(CoordinatorCommand::Restart { directory, reply }) => {
                        let Some(endpoint) = api_endpoint.as_deref() else {
                            let _ = reply.send(Err("service plugin supervisor is not running".to_owned()));
                            continue;
                        };
                        if paused_dirs.contains(&directory) {
                            let _ = reply.send(Err("service plugin is currently updating".to_owned()));
                            continue;
                        }
                        if resolve_desired_service_spec(&ctx, &directory).is_none() {
                            let _ = reply.send(Err("service plugin is not enabled and runnable".to_owned()));
                            continue;
                        }
                        if let Some(worker) = workers.remove(&directory) {
                            let _ = worker.cmd_tx.send(WorkerCommand::Stop(ShutdownReason::Reload)).await;
                            let _ = worker.handle.await;
                        }
                        if paused_dirs.contains(&directory) {
                            let _ = reply.send(Err("service plugin is currently updating".to_owned()));
                            continue;
                        }
                        // Re-check repository state after waiting for the old worker to stop so a
                        // concurrent disable/reload/uninstall during shutdown cannot respawn it.
                        let Some(spec) = resolve_desired_service_spec(&ctx, &directory) else {
                            let _ = reply.send(Err("service plugin is no longer enabled and runnable".to_owned()));
                            continue;
                        };
                        let (cmd_tx, cmd_rx) = mpsc::channel(WORKER_CHANNEL_CAPACITY);
                        let worker_ctx = ctx.clone();
                        let endpoint = endpoint.to_owned();
                        let fingerprint = spec.fingerprint.clone();
                        let handle = tokio::spawn(run_service_worker(worker_ctx, spec, endpoint, cmd_rx));
                        workers.insert(
                            directory,
                            ManagedWorker {
                                fingerprint,
                                cmd_tx,
                                handle,
                            },
                        );
                        let _ = reply.send(Ok(()));
                    }
                    Some(CoordinatorCommand::PauseDirectory { directory, reason, ack }) => {
                        paused_dirs.insert(directory.clone());
                        if let Some(worker) = workers.remove(&directory) {
                            let _ = worker.cmd_tx.send(WorkerCommand::Stop(reason)).await;
                            let _ = worker.handle.await;
                        }
                        {
                            let mut store = ctx
                                .state_store
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(entry) = store.states.get_mut(&directory) {
                                entry.state = ServiceLifecycleState::Stopped;
                                entry.has_settings_ui = false;
                                entry.permission_hint = None;
                                entry.status_message = None;
                                entry.restart_count = 0;
                                let _ = store.tx.send_replace(store.states.clone());
                            }
                        }
                        let _ = ack.send(());
                    }
                    Some(CoordinatorCommand::ResumeDirectory { directory, ack }) => {
                        paused_dirs.remove(&directory);
                        let plugins = ctx.repository.current_plugins();
                        reconcile_workers(&ctx, api_endpoint.as_deref(), &plugins, &mut workers, &paused_dirs).await;
                        let _ = ack.send(());
                    }
                    Some(CoordinatorCommand::Stop { ack }) => {
                        stop_all_workers(&mut workers, ShutdownReason::AppExit).await;
                        let _ = ack.send(());
                        break;
                    }
                    None => {
                        stop_all_workers(&mut workers, ShutdownReason::AppExit).await;
                        break;
                    }
                }
            }
            changed = repo_rx.changed() => {
                if changed.is_err() {
                    stop_all_workers(&mut workers, ShutdownReason::AppExit).await;
                    break;
                }
                let plugins = repo_rx.borrow_and_update().clone();
                reconcile_workers(&ctx, api_endpoint.as_deref(), &plugins, &mut workers, &paused_dirs).await;
            }
        }
    }
}

fn resolve_desired_service_spec(
    ctx: &CoordinatorContext,
    directory: &Path,
) -> Option<DesiredServiceSpec> {
    let plugins = ctx.repository.current_plugins();
    let env = ctx.repository.environment();
    plugins.iter().find_map(|plugin| {
        if plugin.directory != directory {
            return None;
        }
        let manifest = plugin.manifest.as_ref()?;
        if !manifest.is_service() || !plugin.is_runnable() {
            return None;
        }
        let platform = plugin.platform(env)?;
        if platform.command.is_empty() {
            return None;
        }
        let language = ctx
            .language
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Some(DesiredServiceSpec {
            fingerprint: LaunchFingerprint {
                directory: plugin.directory.clone(),
                source: plugin.source,
                plugin_id: manifest.id.clone(),
                plugin_version: manifest.version.clone(),
                command: platform.command.clone(),
                capabilities: manifest.capabilities.clone(),
                service_config: manifest.effective_service_config(),
            },
            display_name: manifest.display_name(&language).to_owned(),
        })
    })
}

async fn stop_all_workers(workers: &mut HashMap<PathBuf, ManagedWorker>, reason: ShutdownReason) {
    let draining: Vec<ManagedWorker> = workers.drain().map(|(_, worker)| worker).collect();
    for worker in &draining {
        let _ = worker.cmd_tx.send(WorkerCommand::Stop(reason)).await;
    }
    for worker in draining {
        let _ = worker.handle.await;
    }
}

async fn reconcile_workers(
    ctx: &CoordinatorContext,
    api_endpoint: Option<&str>,
    plugins: &[LocalPlugin],
    workers: &mut HashMap<PathBuf, ManagedWorker>,
    paused_dirs: &HashSet<PathBuf>,
) {
    let env = ctx.repository.environment();
    let mut desired: HashMap<PathBuf, DesiredServiceSpec> = HashMap::new();
    let mut known_service_dirs: HashSet<PathBuf> = HashSet::new();

    for plugin in plugins {
        let Some(manifest) = &plugin.manifest else {
            continue;
        };
        if !manifest.is_service() {
            continue;
        }
        known_service_dirs.insert(plugin.directory.clone());

        if paused_dirs.contains(&plugin.directory) {
            continue;
        }
        if !plugin.is_runnable() {
            continue;
        }
        let Some(platform) = plugin.platform(env) else {
            continue;
        };
        if platform.command.is_empty() {
            continue;
        }
        let language = ctx
            .language
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        desired.insert(
            plugin.directory.clone(),
            DesiredServiceSpec {
                fingerprint: LaunchFingerprint {
                    directory: plugin.directory.clone(),
                    source: plugin.source,
                    plugin_id: manifest.id.clone(),
                    plugin_version: manifest.version.clone(),
                    command: platform.command.clone(),
                    capabilities: manifest.capabilities.clone(),
                    service_config: manifest.effective_service_config(),
                },
                display_name: manifest.display_name(&language).to_owned(),
            },
        );
    }

    // Stop workers that were removed, disabled, became invalid, or changed their manifest.
    let to_stop: Vec<(PathBuf, ShutdownReason)> = workers
        .iter()
        .filter_map(|(dir, worker)| match desired.get(dir) {
            None => Some((dir.clone(), ShutdownReason::Disabled)),
            Some(spec) if spec.fingerprint != worker.fingerprint => {
                Some((dir.clone(), ShutdownReason::Reload))
            }
            Some(_) => None,
        })
        .collect();

    let mut stopped_handles = Vec::with_capacity(to_stop.len());
    for (dir, reason) in to_stop {
        if let Some(worker) = workers.remove(&dir) {
            let _ = worker.cmd_tx.send(WorkerCommand::Stop(reason)).await;
            stopped_handles.push(worker.handle);
        }
    }
    for handle in stopped_handles {
        let _ = handle.await;
    }

    // Keep state entries for discovered service plugins (even while stopped) and drop vanished ones.
    {
        let mut store = ctx
            .state_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        store.remove_missing(&known_service_dirs);
        for plugin in plugins {
            if let Some(manifest) = &plugin.manifest
                && manifest.is_service()
                && !workers.contains_key(&plugin.directory)
                && !desired.contains_key(&plugin.directory)
            {
                store.update(
                    &plugin.directory,
                    &manifest.id,
                    &manifest.version,
                    |state| {
                        state.state = ServiceLifecycleState::Stopped;
                        state.has_settings_ui = false;
                        state.permission_hint = None;
                        state.status_message = None;
                        state.restart_count = 0;
                    },
                );
            }
        }
    }

    let Some(api_endpoint) = api_endpoint else {
        return;
    };

    // Start new workers or workers restarted after a manifest reload.
    for (dir, spec) in desired {
        if workers.contains_key(&dir) {
            continue;
        }
        let (cmd_tx, cmd_rx) = mpsc::channel(WORKER_CHANNEL_CAPACITY);
        let worker_ctx = ctx.clone();
        let endpoint = api_endpoint.to_owned();
        let fingerprint = spec.fingerprint.clone();
        let handle = tokio::spawn(run_service_worker(worker_ctx, spec, endpoint, cmd_rx));
        workers.insert(
            dir,
            ManagedWorker {
                fingerprint,
                cmd_tx,
                handle,
            },
        );
    }
}

async fn run_service_worker(
    ctx: CoordinatorContext,
    spec: DesiredServiceSpec,
    api_endpoint: String,
    mut cmd_rx: mpsc::Receiver<WorkerCommand>,
) {
    let fp = &spec.fingerprint;
    let mut crash_timestamps: VecDeque<Instant> = VecDeque::new();
    let mut restart_count: u32 = 0;

    loop {
        let language = ctx
            .language
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        update_state(&ctx, fp, |state| {
            state.state = ServiceLifecycleState::Starting;
            state.has_settings_ui = false;
            state.permission_hint = None;
            state.restart_count = restart_count;
        });

        let outcome = run_single_attempt(&ctx, fp, &api_endpoint, &language, &mut cmd_rx).await;

        match outcome {
            AttemptOutcome::Stopped { reason } => {
                tracing::info!(plugin_id = %fp.plugin_id, ?reason, "Service plugin stopped");
                update_state(&ctx, fp, |state| {
                    state.state = ServiceLifecycleState::Stopped;
                    state.has_settings_ui = false;
                    state.permission_hint = None;
                    state.status_message = None;
                    state.restart_count = 0;
                });
                break;
            }
            AttemptOutcome::Exited {
                ran_ready_for,
                clean_exit,
                reason,
            } => {
                if clean_exit {
                    tracing::info!(
                        plugin_id = %fp.plugin_id,
                        %reason,
                        "Service plugin exited cleanly after reporting ready"
                    );
                    update_state(&ctx, fp, |state| {
                        state.state = ServiceLifecycleState::Stopped;
                        state.has_settings_ui = false;
                        state.permission_hint = None;
                        state.status_message = None;
                        state.restart_count = 0;
                    });
                    park_until_stop(&ctx, fp, &mut cmd_rx, "service plugin is stopped").await;
                    break;
                }

                if ran_ready_for.is_some_and(|dur| dur >= ctx.timing.healthy_reset_duration) {
                    crash_timestamps.clear();
                    restart_count = 0;
                }

                if fp.service_config.restart_policy == ServiceRestartPolicy::Never {
                    tracing::warn!(
                        plugin_id = %fp.plugin_id,
                        %reason,
                        "Service plugin exited and restartPolicy is never"
                    );
                    update_state(&ctx, fp, |state| {
                        state.state = ServiceLifecycleState::Crashed;
                        state.has_settings_ui = false;
                        state.status_message = Some(reason.clone());
                        state.restart_count = restart_count;
                    });
                    emit_notification(
                        &ctx,
                        &fp.plugin_id,
                        PluginNotifyLevel::Error,
                        spec.display_name.clone(),
                        Some(reason),
                    );
                    park_until_stop(&ctx, fp, &mut cmd_rx, "service plugin has crashed").await;
                    break;
                }

                let now = Instant::now();
                while crash_timestamps
                    .front()
                    .is_some_and(|ts| now.saturating_duration_since(*ts) > ctx.timing.crash_window)
                {
                    crash_timestamps.pop_front();
                }
                crash_timestamps.push_back(now);

                if crash_timestamps.len() >= ctx.timing.max_crashes_in_window {
                    tracing::error!(
                        plugin_id = %fp.plugin_id,
                        crashes = crash_timestamps.len(),
                        %reason,
                        "Service plugin tripped crash circuit breaker"
                    );
                    update_state(&ctx, fp, |state| {
                        state.state = ServiceLifecycleState::Crashed;
                        state.has_settings_ui = false;
                        state.status_message = Some(reason.clone());
                        state.restart_count = restart_count;
                    });
                    emit_notification(
                        &ctx,
                        &fp.plugin_id,
                        PluginNotifyLevel::Error,
                        spec.display_name.clone(),
                        Some(format!("Plugin stopped after repeated crashes: {reason}")),
                    );
                    park_until_stop(&ctx, fp, &mut cmd_rx, "service plugin has crashed").await;
                    break;
                }

                let backoff = ctx.timing.backoff_for_attempt(crash_timestamps.len());
                restart_count = restart_count.saturating_add(1);
                tracing::warn!(
                    plugin_id = %fp.plugin_id,
                    backoff_ms = backoff.as_millis() as u64,
                    restart_count,
                    %reason,
                    "Service plugin exited unexpectedly; scheduling restart"
                );
                update_state(&ctx, fp, |state| {
                    state.state = ServiceLifecycleState::Restarting;
                    state.has_settings_ui = false;
                    state.status_message = Some(reason);
                    state.restart_count = restart_count;
                });

                let sleep = tokio::time::sleep(backoff);
                tokio::pin!(sleep);
                loop {
                    tokio::select! {
                        _ = &mut sleep => break,
                        cmd = cmd_rx.recv() => {
                            match cmd {
                                Some(WorkerCommand::Stop(_)) | None => {
                                    update_state(&ctx, fp, |state| {
                                        state.state = ServiceLifecycleState::Stopped;
                                        state.has_settings_ui = false;
                                        state.permission_hint = None;
                                        state.status_message = None;
                                        state.restart_count = 0;
                                    });
                                    return;
                                }
                                Some(WorkerCommand::OpenSettings(reply)) => {
                                    let _ = reply.send(Err("service plugin is restarting".to_owned()));
                                }
                                Some(WorkerCommand::LocaleChanged(_))
                                | Some(WorkerCommand::AccountChanged(_)) => {}
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn park_until_stop(
    ctx: &CoordinatorContext,
    fp: &LaunchFingerprint,
    cmd_rx: &mut mpsc::Receiver<WorkerCommand>,
    settings_error: &str,
) {
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            WorkerCommand::Stop(_) => {
                update_state(ctx, fp, |state| {
                    state.state = ServiceLifecycleState::Stopped;
                    state.has_settings_ui = false;
                    state.permission_hint = None;
                    state.status_message = None;
                    state.restart_count = 0;
                });
                return;
            }
            WorkerCommand::OpenSettings(reply) => {
                let _ = reply.send(Err(settings_error.to_owned()));
            }
            WorkerCommand::LocaleChanged(_) | WorkerCommand::AccountChanged(_) => {}
        }
    }
}

enum AttemptOutcome {
    Stopped {
        reason: ShutdownReason,
    },
    Exited {
        ran_ready_for: Option<Duration>,
        clean_exit: bool,
        reason: String,
    },
}

fn prepare_plugin_data_dir(root: &Path, plugin_id: &str) -> Result<PathBuf, String> {
    if plugin_id.is_empty()
        || plugin_id.contains("..")
        || plugin_id.contains('/')
        || plugin_id.contains('\\')
    {
        return Err(format!("invalid plugin id for data directory: {plugin_id}"));
    }
    std::fs::create_dir_all(root).map_err(|e| format!("failed to create plugin-data root: {e}"))?;
    let data_dir = root.join(plugin_id);
    if !is_inside(&data_dir, root) {
        return Err(format!(
            "plugin data directory escapes root: {}",
            data_dir.display()
        ));
    }
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| format!("failed to create plugin data directory: {e}"))?;
    if !is_inside(&data_dir, root) {
        return Err(format!(
            "plugin data directory resolved outside root: {}",
            data_dir.display()
        ));
    }
    Ok(data_dir)
}

async fn run_single_attempt(
    ctx: &CoordinatorContext,
    fp: &LaunchFingerprint,
    api_endpoint: &str,
    language: &str,
    cmd_rx: &mut mpsc::Receiver<WorkerCommand>,
) -> AttemptOutcome {
    let data_dir = match prepare_plugin_data_dir(&ctx.plugin_data_root, &fp.plugin_id) {
        Ok(dir) => dir,
        Err(reason) => {
            return AttemptOutcome::Exited {
                ran_ready_for: None,
                clean_exit: false,
                reason,
            };
        }
    };

    if let Err(err) = require_real_plugin_directory(&fp.directory) {
        let reason = err.to_string();
        tracing::warn!(plugin_id = %fp.plugin_id, %reason, "Refusing to launch service plugin from unsafe directory");
        return AttemptOutcome::Exited {
            ran_ready_for: None,
            clean_exit: false,
            reason,
        };
    }

    let resolved = match resolve_plugin_command_spec(&fp.directory, &fp.command, fp.source) {
        Ok(resolved) => resolved,
        Err(err) => {
            let reason = err.to_string();
            tracing::warn!(plugin_id = %fp.plugin_id, %reason, "Refusing to launch service plugin with unsafe command");
            return AttemptOutcome::Exited {
                ran_ready_for: None,
                clean_exit: false,
                reason,
            };
        }
    };

    let mut env: HashMap<String, String> = std::env::vars().collect();
    configure_plugin_environment(&mut env, None, language, None, &ctx.extra_path_dirs);

    let mut cmd = Command::new(&resolved.program);
    #[cfg(unix)]
    if let Some(arg0) = &resolved.invocation_arg0 {
        cmd.arg0(arg0);
    }
    cmd.args(&resolved.args)
        .current_dir(&fp.directory)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!(plugin_id = %fp.plugin_id, %err, "Failed to spawn service plugin");
            return AttemptOutcome::Exited {
                ran_ready_for: None,
                clean_exit: false,
                reason: format!("failed to start process: {err}"),
            };
        }
    };
    let pid = child.id();

    #[cfg(windows)]
    let job_object = pid.and_then(|pid| match crosspaste_platform::process::ChildJobObject::assign_pid(pid) {
        Ok(job) => Some(job),
        Err(err) => {
            tracing::warn!(plugin_id = %fp.plugin_id, pid, %err, "Failed to assign service plugin to Windows Job Object");
            None
        }
    });

    let Some(mut stdin) = child.stdin.take() else {
        force_kill_and_reap(
            &mut child,
            pid,
            #[cfg(windows)]
            job_object.as_ref(),
        )
        .await;
        return AttemptOutcome::Exited {
            ran_ready_for: None,
            clean_exit: false,
            reason: "failed to capture plugin stdin".to_owned(),
        };
    };
    let Some(stdout) = child.stdout.take() else {
        force_kill_and_reap(
            &mut child,
            pid,
            #[cfg(windows)]
            job_object.as_ref(),
        )
        .await;
        return AttemptOutcome::Exited {
            ran_ready_for: None,
            clean_exit: false,
            reason: "failed to capture plugin stdout".to_owned(),
        };
    };
    let stderr = child.stderr.take();

    let stderr_task = stderr.map(|pipe| {
        let state_store = ctx.state_store.clone();
        let directory = fp.directory.clone();
        let plugin_id = fp.plugin_id.clone();
        let plugin_version = fp.plugin_version.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(pipe);
            loop {
                match read_bounded_line(&mut reader, MAX_CONTROL_LINE_BYTES).await {
                    Ok(BoundedLine::Eof) | Err(_) => break,
                    Ok(BoundedLine::TooLong) => {
                        tracing::warn!(plugin_id, "Service plugin stderr line exceeded limit");
                    }
                    Ok(BoundedLine::Line(bytes)) => {
                        let line = String::from_utf8_lossy(&bytes).into_owned();
                        if !line.trim().is_empty() {
                            tracing::info!(plugin_id, stderr = %line, "Service plugin stderr");
                        }
                        let mut store = state_store
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        store.update(&directory, &plugin_id, &plugin_version, |state| {
                            state.recent_stderr.push(line);
                            if state.recent_stderr.len() > MAX_STDERR_LINES {
                                let excess = state.recent_stderr.len() - MAX_STDERR_LINES;
                                state.recent_stderr.drain(..excess);
                            }
                        });
                    }
                }
            }
        })
    });

    let run_id = Uuid::new_v4().to_string();
    let session = PluginSession {
        plugin_id: fp.plugin_id.clone(),
        plugin_version: fp.plugin_version.clone(),
        run_id: run_id.clone(),
        capabilities: fp.capabilities.iter().cloned().collect(),
        data_dir: data_dir.clone(),
    };
    let token = ctx.session_registry.issue_session(session);
    let mut token_guard = SessionTokenGuard::new(ctx.session_registry.clone(), token.clone());

    let bootstrap = HostToPluginMessage::Bootstrap {
        protocol_version: SERVICE_PROTOCOL_VERSION,
        plugin_id: fp.plugin_id.clone(),
        plugin_version: fp.plugin_version.clone(),
        run_id,
        api: PluginApiBootstrap {
            endpoint: api_endpoint.to_owned(),
            token,
        },
        data_dir: data_dir.to_string_lossy().into_owned(),
        language: language.to_owned(),
        capabilities: fp.capabilities.clone(),
    };
    if let Err(err) = write_control_message(&mut stdin, &bootstrap).await {
        force_kill_and_reap(
            &mut child,
            pid,
            #[cfg(windows)]
            job_object.as_ref(),
        )
        .await;
        abort_task(stderr_task).await;
        token_guard.revoke_now();
        return AttemptOutcome::Exited {
            ran_ready_for: None,
            clean_exit: false,
            reason: format!("failed to write bootstrap message: {err}"),
        };
    }

    let (stdout_tx, mut stdout_rx) = mpsc::channel::<StdoutEvent>(STDOUT_CHANNEL_CAPACITY);
    let stdout_task = Some(tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_bounded_line(&mut reader, MAX_CONTROL_LINE_BYTES).await {
                Ok(BoundedLine::Eof) => {
                    let _ = stdout_tx.send(StdoutEvent::Eof).await;
                    break;
                }
                Ok(BoundedLine::TooLong) => {
                    if stdout_tx.send(StdoutEvent::TooLong).await.is_err() {
                        break;
                    }
                }
                Ok(BoundedLine::Line(bytes)) => {
                    if stdout_tx.send(StdoutEvent::Line(bytes)).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = stdout_tx
                        .send(StdoutEvent::ReadError(err.to_string()))
                        .await;
                    break;
                }
            }
        }
    }));

    let startup_timeout = Duration::from_millis(fp.service_config.startup_timeout_ms);
    let shutdown_timeout = Duration::from_millis(fp.service_config.shutdown_timeout_ms);
    let startup_deadline = tokio::time::sleep(startup_timeout);
    tokio::pin!(startup_deadline);

    let mut ready_at: Option<Instant> = None;
    let mut pending_language: Option<String> = None;
    let mut pending_account_signed_in: Option<bool> = None;
    let mut stdout_open = true;

    // Phase 1: wait for `ready` within `startup_timeout_ms`, watching `child.wait()` directly so
    // stdout EOF never masks a live hung process and grandchild-held pipes never mask child exit.
    while ready_at.is_none() {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                let stop_reason = match cmd {
                    Some(WorkerCommand::Stop(reason)) => Some(reason),
                    None => Some(ShutdownReason::AppExit),
                    Some(WorkerCommand::LocaleChanged(new_lang)) => {
                        pending_language = Some(new_lang);
                        None
                    }
                    Some(WorkerCommand::AccountChanged(signed_in)) => {
                        pending_account_signed_in = Some(signed_in);
                        None
                    }
                    Some(WorkerCommand::OpenSettings(reply)) => {
                        let _ = reply.send(Err("service plugin is still starting".to_owned()));
                        None
                    }
                };
                if let Some(reason) = stop_reason {
                    graceful_shutdown_and_reap(
                        &mut child,
                        Some(stdin),
                        pid,
                        #[cfg(windows)]
                        job_object.as_ref(),
                        reason,
                        shutdown_timeout,
                    ).await;
                    abort_task(stdout_task).await;
                    abort_task(stderr_task).await;
                    token_guard.revoke_now();
                    return AttemptOutcome::Stopped { reason };
                }
            }
            _ = &mut startup_deadline => {
                tracing::warn!(plugin_id = %fp.plugin_id, "Service plugin startup timed out");
                force_kill_and_reap(
                    &mut child,
                    pid,
                    #[cfg(windows)]
                    job_object.as_ref(),
                ).await;
                abort_task(stdout_task).await;
                abort_task(stderr_task).await;
                token_guard.revoke_now();
                return AttemptOutcome::Exited {
                    ran_ready_for: None,
                    clean_exit: false,
                    reason: format!("startup timed out after {} ms", fp.service_config.startup_timeout_ms),
                };
            }
            status = child.wait() => {
                let code = status.ok().and_then(|s| s.code());
                // Revoke the session and terminate any remaining helper processes immediately on
                // exit so nothing outlives the plugin or delays shutdown while draining stdout.
                token_guard.revoke_now();
                cleanup_process_group(
                    pid,
                    #[cfg(windows)]
                    job_object.as_ref(),
                );
                let drain_timeout = shutdown_timeout.min(PIPE_DRAIN_TIMEOUT);
                if let Some(reason) = drain_stdout_after_exit(
                    ctx,
                    fp,
                    &mut stdout_rx,
                    &mut stdout_open,
                    &mut ready_at,
                    cmd_rx,
                    drain_timeout,
                ).await {
                    abort_task(stdout_task).await;
                    abort_task(stderr_task).await;
                    return AttemptOutcome::Stopped { reason };
                }
                abort_task(stdout_task).await;
                abort_task(stderr_task).await;
                if ready_at.is_some() && code == Some(0) {
                    return AttemptOutcome::Exited {
                        ran_ready_for: ready_at.map(|ts| ts.elapsed()),
                        clean_exit: true,
                        reason: format_exit_reason(code, "exited cleanly"),
                    };
                }
                let label = if ready_at.is_some() {
                    "exited unexpectedly"
                } else {
                    "exited before reporting ready"
                };
                return AttemptOutcome::Exited {
                    ran_ready_for: ready_at.map(|ts| ts.elapsed()),
                    clean_exit: false,
                    reason: format_exit_reason(code, label),
                };
            }
            evt = stdout_rx.recv(), if stdout_open => {
                match evt {
                    Some(evt) => apply_stdout_event(ctx, fp, evt, &mut stdout_open, &mut ready_at),
                    None => stdout_open = false,
                }
            }
        }
    }

    if let Some(new_lang) = pending_language.take() {
        let _ = write_control_message(
            &mut stdin,
            &HostToPluginMessage::LocaleChanged { language: new_lang },
        )
        .await;
    }
    if let Some(signed_in) = pending_account_signed_in.take() {
        let _ = write_control_message(
            &mut stdin,
            &HostToPluginMessage::AccountChanged { signed_in },
        )
        .await;
    }

    // Phase 2: steady-state control loop until stop or child exit.
    let mut stdin_opt = Some(stdin);
    let outcome = loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(WorkerCommand::Stop(reason)) => {
                        graceful_shutdown_and_reap(
                            &mut child,
                            stdin_opt.take(),
                            pid,
                            #[cfg(windows)]
                            job_object.as_ref(),
                            reason,
                            shutdown_timeout,
                        ).await;
                        break AttemptOutcome::Stopped { reason };
                    }
                    None => {
                        graceful_shutdown_and_reap(
                            &mut child,
                            stdin_opt.take(),
                            pid,
                            #[cfg(windows)]
                            job_object.as_ref(),
                            ShutdownReason::AppExit,
                            shutdown_timeout,
                        ).await;
                        break AttemptOutcome::Stopped { reason: ShutdownReason::AppExit };
                    }
                    Some(WorkerCommand::LocaleChanged(new_lang)) => {
                        if let Some(pipe) = stdin_opt.as_mut()
                            && let Err(err) = write_control_message(
                                pipe,
                                &HostToPluginMessage::LocaleChanged { language: new_lang },
                            ).await
                        {
                            tracing::debug!(plugin_id = %fp.plugin_id, %err, "Failed to write localeChanged");
                        }
                    }
                    Some(WorkerCommand::AccountChanged(signed_in)) => {
                        if let Some(pipe) = stdin_opt.as_mut()
                            && let Err(err) = write_control_message(
                                pipe,
                                &HostToPluginMessage::AccountChanged { signed_in },
                            ).await
                        {
                            tracing::debug!(plugin_id = %fp.plugin_id, %err, "Failed to write accountChanged");
                        }
                    }
                    Some(WorkerCommand::OpenSettings(reply)) => {
                        let res = match stdin_opt.as_mut() {
                            Some(pipe) => write_control_message(pipe, &HostToPluginMessage::OpenSettings)
                                .await
                                .map_err(|e| format!("failed to send openSettings: {e}")),
                            None => Err("plugin stdin is closed".to_owned()),
                        };
                        let _ = reply.send(res);
                    }
                }
            }
            status = child.wait() => {
                let code = status.ok().and_then(|s| s.code());
                token_guard.revoke_now();
                cleanup_process_group(
                    pid,
                    #[cfg(windows)]
                    job_object.as_ref(),
                );
                let drain_timeout = shutdown_timeout.min(PIPE_DRAIN_TIMEOUT);
                if let Some(reason) = drain_stdout_after_exit(
                    ctx,
                    fp,
                    &mut stdout_rx,
                    &mut stdout_open,
                    &mut ready_at,
                    cmd_rx,
                    drain_timeout,
                ).await {
                    break AttemptOutcome::Stopped { reason };
                }
                let clean_exit = ready_at.is_some() && code == Some(0);
                let label = if clean_exit {
                    "exited cleanly"
                } else {
                    "exited unexpectedly"
                };
                break AttemptOutcome::Exited {
                    ran_ready_for: ready_at.map(|ts| ts.elapsed()),
                    clean_exit,
                    reason: format_exit_reason(code, label),
                };
            }
            evt = stdout_rx.recv(), if stdout_open => {
                match evt {
                    Some(evt) => apply_stdout_event(ctx, fp, evt, &mut stdout_open, &mut ready_at),
                    None => stdout_open = false,
                }
            }
        }
    };

    drop(stdin_opt);
    abort_task(stdout_task).await;
    abort_task(stderr_task).await;
    token_guard.revoke_now();
    outcome
}

fn apply_stdout_event(
    ctx: &CoordinatorContext,
    fp: &LaunchFingerprint,
    evt: StdoutEvent,
    stdout_open: &mut bool,
    ready_at: &mut Option<Instant>,
) {
    match evt {
        StdoutEvent::Line(bytes) => {
            if let Some(msg) = parse_plugin_message(&fp.plugin_id, &bytes)
                && handle_plugin_message(ctx, fp, msg)
                && ready_at.is_none()
            {
                *ready_at = Some(Instant::now());
            }
        }
        StdoutEvent::TooLong => {
            tracing::warn!(plugin_id = %fp.plugin_id, "Service plugin stdout line exceeded limit");
        }
        StdoutEvent::Eof => {
            *stdout_open = false;
        }
        StdoutEvent::ReadError(err) => {
            tracing::warn!(plugin_id = %fp.plugin_id, %err, "Service plugin stdout read error");
            *stdout_open = false;
        }
    }
}

async fn drain_stdout_after_exit(
    ctx: &CoordinatorContext,
    fp: &LaunchFingerprint,
    stdout_rx: &mut mpsc::Receiver<StdoutEvent>,
    stdout_open: &mut bool,
    ready_at: &mut Option<Instant>,
    cmd_rx: &mut mpsc::Receiver<WorkerCommand>,
    timeout: Duration,
) -> Option<ShutdownReason> {
    if !*stdout_open {
        while let Ok(evt) = stdout_rx.try_recv() {
            apply_stdout_event(ctx, fp, evt, stdout_open, ready_at);
        }
        return None;
    }
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    while *stdout_open {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => match cmd {
                Some(WorkerCommand::Stop(reason)) => return Some(reason),
                None => return Some(ShutdownReason::AppExit),
                Some(WorkerCommand::OpenSettings(reply)) => {
                    let _ = reply.send(Err("service plugin is stopping".to_owned()));
                }
                Some(WorkerCommand::LocaleChanged(_))
                | Some(WorkerCommand::AccountChanged(_)) => {}
            },
            _ = &mut deadline => break,
            evt = stdout_rx.recv() => match evt {
                Some(evt) => apply_stdout_event(ctx, fp, evt, stdout_open, ready_at),
                None => *stdout_open = false,
            },
        }
    }
    None
}

fn parse_plugin_message(plugin_id: &str, bytes: &[u8]) -> Option<PluginToHostMessage> {
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return None;
    }
    match serde_json::from_slice::<PluginToHostMessage>(bytes) {
        Ok(msg) => Some(msg),
        Err(err) => {
            tracing::warn!(
                plugin_id,
                %err,
                line = %String::from_utf8_lossy(bytes),
                "Ignoring malformed service plugin control message"
            );
            None
        }
    }
}

/// Applies `msg` to runtime state/notifications and returns `true` when `msg` is `Ready`.
fn handle_plugin_message(
    ctx: &CoordinatorContext,
    fp: &LaunchFingerprint,
    msg: PluginToHostMessage,
) -> bool {
    match msg {
        PluginToHostMessage::Ready {
            has_settings_ui,
            summary,
        } => {
            update_state(ctx, fp, |state| {
                state.state = ServiceLifecycleState::Running;
                state.has_settings_ui = has_settings_ui;
                state.status_message = summary;
                state.permission_hint = None;
            });
            true
        }
        PluginToHostMessage::Status {
            state: reported,
            message,
            permission_hint,
        } => {
            let mapped = match reported {
                ReportedServiceState::Running => ServiceLifecycleState::Running,
                ReportedServiceState::Degraded => ServiceLifecycleState::Degraded,
                ReportedServiceState::PermissionRequired => {
                    ServiceLifecycleState::PermissionRequired
                }
            };
            update_state(ctx, fp, |state| {
                state.state = mapped;
                state.status_message = message;
                state.permission_hint = permission_hint;
            });
            false
        }
        PluginToHostMessage::Notify {
            level,
            title,
            message,
        } => {
            emit_notification(ctx, &fp.plugin_id, level, title, message);
            false
        }
        PluginToHostMessage::Heartbeat => false,
    }
}

fn update_state<F>(ctx: &CoordinatorContext, fp: &LaunchFingerprint, f: F)
where
    F: FnOnce(&mut ServicePluginRuntimeState),
{
    ctx.state_store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .update(&fp.directory, &fp.plugin_id, &fp.plugin_version, f);
}

fn emit_notification(
    ctx: &CoordinatorContext,
    plugin_id: &str,
    level: PluginNotifyLevel,
    title: String,
    message: Option<String>,
) {
    let _ = ctx.notifications_tx.send(ServicePluginNotification {
        plugin_id: plugin_id.to_owned(),
        level,
        title,
        message,
    });
}

fn format_exit_reason(code: Option<i32>, default_label: &str) -> String {
    match code {
        Some(code) => format!("{default_label} (exit {code})"),
        None => default_label.to_owned(),
    }
}

async fn write_control_message(
    stdin: &mut ChildStdin,
    message: &HostToPluginMessage,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    line.push(b'\n');
    stdin.write_all(&line).await?;
    stdin.flush().await?;
    Ok(())
}

async fn graceful_shutdown_and_reap(
    child: &mut Child,
    mut stdin: Option<ChildStdin>,
    pid: Option<u32>,
    #[cfg(windows)] job_object: Option<&crosspaste_platform::process::ChildJobObject>,
    reason: ShutdownReason,
    timeout: Duration,
) {
    if let Some(pipe) = stdin.as_mut() {
        let _ = write_control_message(pipe, &HostToPluginMessage::Shutdown { reason }).await;
        let _ = pipe.shutdown().await;
    }
    drop(stdin);

    if tokio::time::timeout(timeout, child.wait()).await.is_ok() {
        cleanup_process_group(
            pid,
            #[cfg(windows)]
            job_object,
        );
        return;
    }

    tracing::warn!(
        pid,
        "Service plugin did not exit within shutdownTimeoutMs; forcing kill"
    );
    force_kill_and_reap(
        child,
        pid,
        #[cfg(windows)]
        job_object,
    )
    .await;
}

fn cleanup_process_group(
    pid: Option<u32>,
    #[cfg(windows)] job_object: Option<&crosspaste_platform::process::ChildJobObject>,
) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        crosspaste_platform::process::kill_process_group(pid);
    }
    #[cfg(windows)]
    if let Some(job) = job_object {
        job.terminate();
    }
    #[cfg(not(unix))]
    let _ = pid;
}

async fn force_kill_and_reap(
    child: &mut Child,
    pid: Option<u32>,
    #[cfg(windows)] job_object: Option<&crosspaste_platform::process::ChildJobObject>,
) {
    cleanup_process_group(
        pid,
        #[cfg(windows)]
        job_object,
    );
    #[cfg(windows)]
    if job_object.is_none()
        && let Some(pid) = pid
        && pid > 0
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut kill_cmd = Command::new("taskkill");
        kill_cmd
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        if let Ok(mut killer) = kill_cmd.spawn() {
            let _ = tokio::time::timeout(Duration::from_secs(2), killer.wait()).await;
        }
    }

    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

async fn abort_task(task: Option<JoinHandle<()>>) {
    if let Some(task) = task {
        task.abort();
        let _ = task.await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use crosspaste_core::platform::Platform;
    use crosspaste_storage::Database;
    use crosspaste_storage::plugin::PluginStateDao;

    use super::*;
    use crate::compatibility::PluginEnvironment;
    use crate::repository::{MANIFEST_FILE_NAME, PluginEnableApproval};

    fn test_env() -> PluginEnvironment {
        PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            "3.1.0",
        )
    }

    fn write_service_plugin(
        plugins_dir: &Path,
        dir_name: &str,
        id: &str,
        version: &str,
        script_body: &str,
        restart_policy: &str,
        shutdown_timeout_ms: u64,
    ) -> PathBuf {
        let dir = plugins_dir.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        let script_path = dir.join("run.sh");
        std::fs::write(&script_path, format!("#!/bin/sh\n{script_body}\n")).unwrap();
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let manifest = format!(
            r#"{{
              "id": "{id}",
              "version": "{version}",
              "name": {{ "en": "{dir_name}" }},
              "runtime": "service",
              "capabilities": ["devices.read"],
              "service": {{
                "startupTimeoutMs": 3000,
                "shutdownTimeoutMs": {shutdown_timeout_ms},
                "restartPolicy": "{restart_policy}"
              }},
              "platforms": {{
                "macos": {{ "command": ["/bin/sh", "run.sh"] }},
                "linux": {{ "command": ["/bin/sh", "run.sh"] }}
              }}
            }}"#
        );
        std::fs::write(dir.join(MANIFEST_FILE_NAME), manifest).unwrap();
        dir
    }

    async fn enable_plugin(repo: &PluginRepository, dir: &Path) {
        repo.reload().await;
        let plugin = repo
            .current_plugins()
            .into_iter()
            .find(|p| p.directory == dir)
            .unwrap();
        let approval = PluginEnableApproval::from_manifest(plugin.manifest.as_ref().unwrap());
        repo.set_enabled(dir, true, Some(&approval)).await;
    }

    async fn wait_for_state<F>(
        supervisor: &ServicePluginSupervisor,
        dir: &Path,
        predicate: F,
    ) -> ServicePluginRuntimeState
    where
        F: Fn(&ServicePluginRuntimeState) -> bool,
    {
        let mut rx = supervisor.subscribe_states();
        tokio::time::timeout(Duration::from_secs(5), async move {
            loop {
                if let Some(state) = rx.borrow().get(dir)
                    && predicate(state)
                {
                    return state.clone();
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("timed out waiting for expected service plugin state")
    }

    fn make_supervisor(
        storage_root: PathBuf,
        timing: ServiceSupervisorTiming,
    ) -> (
        Arc<PluginRepository>,
        Arc<PluginSessionRegistry>,
        ServicePluginSupervisor,
    ) {
        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(storage_root));
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            test_env(),
            dao,
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let registry = Arc::new(PluginSessionRegistry::new());
        let supervisor = ServicePluginSupervisor::new(repo.clone(), registry.clone(), provider)
            .with_timing(timing)
            .with_language("en");
        (repo, registry, supervisor)
    }

    #[tokio::test]
    async fn lifecycle_bootstrap_events_and_graceful_shutdown() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let events_log = tmp.path().join("events.log");
        let script = format!(
            r#"
IFS= read -r boot
printf '%s\n' "$boot" > "{log}"
printf '{{"type":"ready","hasSettingsUi":true,"summary":"listening"}}\n'
printf '{{"type":"status","state":"permissionRequired","message":"grant access","permissionHint":"macos_accessibility"}}\n'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
            log = events_log.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "mouse",
            "com.crosspaste.mouse",
            "1.0.0",
            &script,
            "onFailure",
            2000,
        );

        let (repo, registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;

        let state = wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::PermissionRequired
        })
        .await;
        assert!(state.has_settings_ui);
        assert_eq!(
            state.permission_hint.as_deref(),
            Some("macos_accessibility")
        );
        assert_eq!(registry.active_count(), 1);

        supervisor.notify_locale_changed("zh");
        supervisor.open_settings(&dir).await.unwrap();
        supervisor.stop().await;

        assert_eq!(registry.active_count(), 0);
        let final_state = supervisor.current_states()[&dir].clone();
        assert_eq!(final_state.state, ServiceLifecycleState::Stopped);

        let logged = std::fs::read_to_string(&events_log).unwrap();
        assert!(logged.contains("\"type\":\"bootstrap\""), "{logged}");
        assert!(logged.contains("/tmp/test-plugin.sock"), "{logged}");
        assert!(logged.contains("\"type\":\"localeChanged\""), "{logged}");
        assert!(logged.contains("\"language\":\"zh\""), "{logged}");
        assert!(logged.contains("\"type\":\"openSettings\""), "{logged}");
        assert!(logged.contains("\"type\":\"shutdown\""), "{logged}");
        assert!(logged.contains("\"reason\":\"appExit\""), "{logged}");
    }

    #[tokio::test]
    async fn hung_shutdown_force_kills_and_revokes_session() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let script = r#"
IFS= read -r _
printf '{"type":"ready","hasSettingsUi":false}\n'
trap '' TERM
while :; do sleep 1; done
"#;
        let dir = write_service_plugin(
            &plugins_dir,
            "hung",
            "com.example.hung",
            "1.0.0",
            script,
            "onFailure",
            150,
        );

        let (repo, registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;
        wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;
        assert_eq!(registry.active_count(), 1);

        let started = Instant::now();
        supervisor.stop().await;
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(registry.active_count(), 0);
    }

    #[tokio::test]
    async fn crash_backoff_and_circuit_breaker_stop_restart_loop() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let count_file = tmp.path().join("starts.txt");
        let script = format!(
            r#"
IFS= read -r _
echo x >> "{count}"
echo "boom" >&2
exit 42
"#,
            count = count_file.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "flaky",
            "com.example.flaky",
            "1.0.0",
            &script,
            "onFailure",
            500,
        );

        let timing = ServiceSupervisorTiming {
            backoff_schedule: vec![Duration::from_millis(20), Duration::from_millis(30)],
            crash_window: Duration::from_secs(10),
            max_crashes_in_window: 3,
            healthy_reset_duration: Duration::from_secs(30),
        };
        let (repo, registry, supervisor) = make_supervisor(tmp.path().to_path_buf(), timing);
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;

        let crashed = wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Crashed
        })
        .await;
        assert_eq!(registry.active_count(), 0);
        assert!(crashed.recent_stderr.iter().any(|l| l.contains("boom")));
        let starts = std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count();
        assert_eq!(starts, 3);

        supervisor.stop().await;
    }

    #[tokio::test]
    async fn manifest_reload_restarts_running_service_with_reload_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let reasons_log = tmp.path().join("reasons.log");
        let script = format!(
            r#"
IFS= read -r _
printf '{{"type":"ready","summary":"v1"}}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*)
      printf '%s\n' "$line" >> "{log}"
      exit 0
      ;;
  esac
done
"#,
            log = reasons_log.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "reloadable",
            "com.example.reloadable",
            "1.0.0",
            &script,
            "onFailure",
            1500,
        );

        let (repo, registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;
        wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;

        // Change command args while keeping same version -> should reload and restart.
        let manifest_v2 = r#"{
          "id": "com.example.reloadable",
          "version": "1.0.0",
          "name": { "en": "reloadable" },
          "runtime": "service",
          "capabilities": ["devices.read"],
          "service": { "startupTimeoutMs": 3000, "shutdownTimeoutMs": 1500, "restartPolicy": "onFailure" },
          "platforms": {
            "macos": { "command": ["/bin/sh", "./run.sh"] },
            "linux": { "command": ["/bin/sh", "./run.sh"] }
          }
        }"#;
        std::fs::write(dir.join(MANIFEST_FILE_NAME), manifest_v2).unwrap();
        repo.reload().await;

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(text) = std::fs::read_to_string(&reasons_log)
                    && text.contains("\"reason\":\"reload\"")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("expected reload shutdown reason");

        wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;
        assert_eq!(registry.active_count(), 1);
        supervisor.stop().await;
    }

    #[tokio::test]
    async fn clean_exit_after_ready_stops_without_restarting() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let count_file = tmp.path().join("clean_starts.txt");
        let script = format!(
            r#"
IFS= read -r _
echo x >> "{count}"
printf '{{"type":"ready","summary":"done"}}\n'
exit 0
"#,
            count = count_file.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "clean-exit",
            "com.example.clean",
            "1.0.0",
            &script,
            "onFailure",
            500,
        );

        let timing = ServiceSupervisorTiming {
            backoff_schedule: vec![Duration::from_millis(20)],
            crash_window: Duration::from_secs(10),
            max_crashes_in_window: 3,
            healthy_reset_duration: Duration::from_secs(30),
        };
        let (repo, registry, supervisor) = make_supervisor(tmp.path().to_path_buf(), timing);
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;

        let stopped = wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Stopped
                && std::fs::read_to_string(&count_file).is_ok()
        })
        .await;
        assert_eq!(stopped.restart_count, 0);
        assert_eq!(registry.active_count(), 0);

        tokio::time::sleep(Duration::from_millis(120)).await;
        let starts = std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count();
        assert_eq!(starts, 1, "clean exit 0 after ready must not restart");
        supervisor.stop().await;
    }

    #[tokio::test]
    async fn stdout_eof_does_not_block_shutdown_and_helper_pipe_does_not_mask_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");

        // Case A: child closes stdout immediately while still alive waiting on stdin.
        let eof_script = r#"
IFS= read -r _
exec 1>&-
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#;
        let eof_dir = write_service_plugin(
            &plugins_dir,
            "eof-alive",
            "com.example.eof",
            "1.0.0",
            eof_script,
            "never",
            1000,
        );
        let (repo, registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &eof_dir).await;
        wait_for_state(&supervisor, &eof_dir, |s| {
            s.state == ServiceLifecycleState::Starting
        })
        .await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        let stop_started = Instant::now();
        supervisor.stop().await;
        assert!(stop_started.elapsed() < Duration::from_secs(2));
        assert_eq!(registry.active_count(), 0);

        // Case B: main child exits non-zero while helper keeps stdout open.
        let helper_script = r#"
IFS= read -r _
printf '{"type":"ready","summary":"up"}\n'
sleep 30 &
exit 7
"#;
        let helper_dir = write_service_plugin(
            &plugins_dir,
            "helper-pipe",
            "com.example.helperpipe",
            "1.0.0",
            helper_script,
            "never",
            500,
        );
        let (repo2, registry2, supervisor2) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor2.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo2, &helper_dir).await;
        let crashed = wait_for_state(&supervisor2, &helper_dir, |s| {
            s.state == ServiceLifecycleState::Crashed
        })
        .await;
        assert!(
            crashed
                .status_message
                .as_deref()
                .is_some_and(|m| m.contains("exit 7")),
            "{crashed:?}"
        );
        assert_eq!(registry2.active_count(), 0);
        supervisor2.stop().await;
    }

    #[tokio::test]
    async fn normal_exit_cleans_up_unix_process_group_helpers() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let marker = tmp.path().join("helper-survived");
        let script = format!(
            r#"
IFS= read -r _
(sleep 0.4; : > "{marker}") </dev/null >/dev/null 2>&1 &
printf '{{"type":"ready","summary":"up"}}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
            marker = marker.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "normal-helper",
            "com.example.normalhelper",
            "1.0.0",
            &script,
            "onFailure",
            1500,
        );
        let (repo, _registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;
        wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;

        supervisor.stop().await;
        tokio::time::sleep(Duration::from_millis(550)).await;
        assert!(
            !marker.exists(),
            "grandchild helper in plugin process group must be killed on normal shutdown"
        );
    }

    #[tokio::test]
    async fn split_ready_frame_survives_interleaved_locale_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let started_marker = tmp.path().join("partial-sent");
        let release_marker = tmp.path().join("release-rest");
        let script = format!(
            r#"
IFS= read -r _
printf '{{"type":"ready","hasSettings'
: > "{started}"
while [ ! -f "{release}" ]; do sleep 0.01; done
printf 'Ui":true,"summary":"split-ok"}}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
            started = started_marker.display(),
            release = release_marker.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "split-ready",
            "com.example.splitready",
            "1.0.0",
            &script,
            "onFailure",
            1500,
        );
        let (repo, _registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;

        tokio::time::timeout(Duration::from_secs(3), async {
            while !started_marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        supervisor.notify_locale_changed("ja");
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::fs::write(&release_marker, b"go").unwrap();

        let running = wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;
        assert!(running.has_settings_ui);
        assert_eq!(running.status_message.as_deref(), Some("split-ok"));
        supervisor.stop().await;
    }

    #[tokio::test]
    async fn child_exit_with_helper_holding_stdout_revokes_session_and_cleans_helper_immediately() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let marker = tmp.path().join("stdout-helper-survived");
        let script = format!(
            r#"
IFS= read -r _
printf '{{"type":"ready","summary":"up"}}\n'
(sleep 0.25; : > "{marker}") &
exit 7
"#,
            marker = marker.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "stdout-helper-exit",
            "com.example.stdouthelper",
            "1.0.0",
            &script,
            "never",
            150,
        );
        let (repo, registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;

        let started = Instant::now();
        let crashed = tokio::time::timeout(
            Duration::from_secs(1),
            wait_for_state(&supervisor, &dir, |s| {
                s.state == ServiceLifecycleState::Crashed
            }),
        )
        .await
        .expect("supervisor must detect child exit promptly despite helper holding stdout");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(
            crashed
                .status_message
                .as_deref()
                .is_some_and(|m| m.contains("exit 7")),
            "{crashed:?}"
        );
        assert_eq!(registry.active_count(), 0);

        let stop_started = Instant::now();
        supervisor.stop().await;
        assert!(stop_started.elapsed() < Duration::from_millis(500));

        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(
            !marker.exists(),
            "helper holding stdout must be terminated immediately on main child exit"
        );
    }

    #[tokio::test]
    async fn manual_restart_revives_crashed_service_plugin_and_resets_restart_count() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let gate_file = tmp.path().join("allow-run");
        let script = format!(
            r#"
IFS= read -r _
if [ ! -f "{gate}" ]; then
  exit 1
fi
printf '{{"type":"ready","hasSettingsUi":true,"summary":"healthy"}}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
            gate = gate_file.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "revivable",
            "com.example.revivable",
            "1.0.0",
            &script,
            "onFailure",
            1000,
        );
        let timing = ServiceSupervisorTiming {
            backoff_schedule: vec![Duration::from_millis(20)],
            crash_window: Duration::from_secs(10),
            max_crashes_in_window: 2,
            healthy_reset_duration: Duration::from_secs(30),
        };
        let (repo, registry, supervisor) = make_supervisor(tmp.path().to_path_buf(), timing);
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;

        let crashed = wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Crashed
        })
        .await;
        assert!(crashed.restart_count >= 1);
        assert_eq!(registry.active_count(), 0);

        std::fs::write(&gate_file, b"ok").unwrap();
        supervisor.restart(&dir).await.unwrap();

        let running = wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;
        assert_eq!(running.restart_count, 0);
        assert!(running.has_settings_ui);
        assert_eq!(registry.active_count(), 1);

        supervisor.stop().await;
        assert_eq!(registry.active_count(), 0);
    }

    #[tokio::test]
    async fn manual_restart_aborts_if_disabled_during_slow_shutdown() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let count_file = tmp.path().join("starts.log");
        let stopping_marker = tmp.path().join("stopping");
        let script = format!(
            r#"
IFS= read -r _
echo start >> "{count}"
printf '{{"type":"ready","summary":"up"}}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*)
      : > "{stopping}"
      sleep 0.25
      exit 0
      ;;
  esac
done
"#,
            count = count_file.display(),
            stopping = stopping_marker.display()
        );
        let dir = write_service_plugin(
            &plugins_dir,
            "slow-stop",
            "com.example.slowstop",
            "1.0.0",
            &script,
            "onFailure",
            1500,
        );
        let (repo, registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        let supervisor = Arc::new(supervisor);
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &dir).await;
        wait_for_state(&supervisor, &dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;

        let sup_for_restart = supervisor.clone();
        let dir_for_restart = dir.clone();
        let restart_task =
            tokio::spawn(async move { sup_for_restart.restart(&dir_for_restart).await });

        tokio::time::timeout(Duration::from_secs(2), async {
            while !stopping_marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("old worker should enter shutdown before disabling");

        repo.set_enabled(&dir, false, None).await;
        let restart_result = restart_task.await.unwrap();
        assert!(
            restart_result.is_err(),
            "restart must fail instead of respawning a disabled plugin"
        );

        tokio::time::sleep(Duration::from_millis(150)).await;
        let starts = std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count();
        assert_eq!(starts, 1, "disabled plugin must not be respawned");
        assert_eq!(registry.active_count(), 0);
        let final_state = supervisor.current_states()[&dir].clone();
        assert_eq!(final_state.state, ServiceLifecycleState::Stopped);

        supervisor.stop().await;
    }

    #[tokio::test]
    async fn account_changed_pushes_only_to_plugins_declaring_account_read_and_buffers_until_ready()
    {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let with_cap_log = tmp.path().join("with_cap.log");
        let without_cap_log = tmp.path().join("without_cap.log");
        let release_ready = tmp.path().join("release_ready");
        let started_marker = tmp.path().join("started");

        let with_cap_script = format!(
            r#"
IFS= read -r boot
printf '%s\n' "$boot" > "{log}"
: > "{started}"
while [ ! -f "{release}" ]; do sleep 0.01; done
printf '{{"type":"ready","hasSettingsUi":false}}\n'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
            log = with_cap_log.display(),
            started = started_marker.display(),
            release = release_ready.display(),
        );
        let with_cap_dir = plugins_dir.join("with-account-read");
        std::fs::create_dir_all(&with_cap_dir).unwrap();
        let with_cap_sh = with_cap_dir.join("run.sh");
        std::fs::write(&with_cap_sh, with_cap_script).unwrap();
        std::fs::set_permissions(&with_cap_sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            with_cap_dir.join(MANIFEST_FILE_NAME),
            r#"{
              "id": "com.crosspaste.mouse",
              "version": "1.0.0",
              "name": { "en": "Mouse" },
              "runtime": "service",
              "capabilities": ["devices.read", "account.read"],
              "service": { "startupTimeoutMs": 3000, "shutdownTimeoutMs": 1500, "restartPolicy": "onFailure" },
              "platforms": {
                "macos": { "command": ["/bin/sh", "run.sh"] },
                "linux": { "command": ["/bin/sh", "run.sh"] }
              }
            }"#,
        )
        .unwrap();

        let without_cap_script = format!(
            r#"
IFS= read -r boot
printf '%s\n' "$boot" > "{log}"
printf '{{"type":"ready","hasSettingsUi":false}}\n'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
            log = without_cap_log.display(),
        );
        let without_cap_dir = write_service_plugin(
            &plugins_dir,
            "without-account-read",
            "com.example.nocap",
            "1.0.0",
            &without_cap_script,
            "onFailure",
            1500,
        );

        let (repo, _registry, supervisor) =
            make_supervisor(tmp.path().to_path_buf(), ServiceSupervisorTiming::default());
        supervisor.start("/tmp/test-plugin.sock".to_owned());
        enable_plugin(&repo, &with_cap_dir).await;
        enable_plugin(&repo, &without_cap_dir).await;

        wait_for_state(&supervisor, &without_cap_dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while !started_marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        // Notify while `with_cap` is still in Phase 1 (before Ready) -> buffered & flushed after Ready.
        supervisor.notify_account_changed(true);
        tokio::time::sleep(Duration::from_millis(30)).await;
        std::fs::write(&release_ready, b"go").unwrap();

        wait_for_state(&supervisor, &with_cap_dir, |s| {
            s.state == ServiceLifecycleState::Running
        })
        .await;
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Notify sign-out in steady state.
        supervisor.notify_account_changed(false);
        tokio::time::sleep(Duration::from_millis(30)).await;

        supervisor.stop().await;

        let with_cap_logged = std::fs::read_to_string(&with_cap_log).unwrap();
        assert!(
            with_cap_logged.contains(r#"{"type":"accountChanged","signedIn":true}"#),
            "{with_cap_logged}"
        );
        assert!(
            with_cap_logged.contains(r#"{"type":"accountChanged","signedIn":false}"#),
            "{with_cap_logged}"
        );

        let without_cap_logged = std::fs::read_to_string(&without_cap_log).unwrap();
        assert!(
            !without_cap_logged.contains("accountChanged"),
            "plugin without account.read must never receive accountChanged: {without_cap_logged}"
        );
    }
}
