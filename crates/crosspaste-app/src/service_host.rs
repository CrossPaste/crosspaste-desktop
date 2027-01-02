//! Unified in-process service host shared by the CLI/headless daemon and native GUI shells.
//!
//! Owns the Tokio runtime, single-instance lock (`app.lock`), PID file lifecycle (via
//! [`AppModule`]), bootstrap metadata, and the strict startup/shutdown sequence:
//!
//! - Startup acquires `app.lock` before identity/key-store initialization, opens SQLite, and
//!   starts services according to [`LaunchMode`]. Fatal startup failures tear down any services
//!   already started, drop [`AppModule`], shut down the runtime (closing SQLite), and release
//!   `app.lock`.
//! - In [`LaunchMode::Gui`], a sync listener bind failure tears down sync/discovery cleanly and
//!   degrades to [`SyncStartupState::Unavailable`] so local clipboard history remains usable.
//! - Shutdown always stops services first, drops [`AppModule`], shuts down the Tokio runtime
//!   (draining any remaining aborted task references and closing the SQLite database), and
//!   releases `app.lock` last.

use std::fmt;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use tokio::runtime::{Handle, Runtime};

use crate::app_lock::AppLock;
pub use crate::app_module::LaunchMode;
use crate::app_module::{AppModule, SyncStartupState};
use crate::app_startup::sync_launch_at_login_on_startup_with_state;
use crate::bootstrap::{self, BootstrapError, SingleInstanceBootstrap};

/// Maximum time [`ServiceHost::shutdown`] waits for background runtime threads after
/// [`AppModule::shutdown`] has already stopped every managed service.
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum time [`ServiceHost::shutdown_and_migrate`] waits after Tokio runtime shutdown for any
/// detached blocking worker to drop its last `Arc<Database>` before aborting migration.
const DATABASE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const DATABASE_DRAIN_POLL_INTERVAL: Duration = Duration::from_millis(20);

fn take_exclusive_database(
    mut db: Arc<crosspaste_storage::Database>,
    timeout: Duration,
) -> Result<crosspaste_storage::Database, Arc<crosspaste_storage::Database>> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match Arc::try_unwrap(db) {
            Ok(owned) => return Ok(owned),
            Err(shared) => {
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(shared);
                }
                db = shared;
                std::thread::sleep(DATABASE_DRAIN_POLL_INTERVAL.min(deadline - now));
            }
        }
    }
}

/// Lower and upper bounds for the background Tokio worker pool.
///
/// Desktop clipboard sync, LAN HTTP/WS, mDNS, and UI history subscriptions are I/O-light; capping
/// worker threads avoids spawning 16+ idle OS threads (and their per-thread stacks/queues) on
/// high-core-count machines while keeping concurrent requests responsive.
const MIN_SERVICE_WORKER_THREADS: usize = 2;
const MAX_SERVICE_WORKER_THREADS: usize = 4;

fn service_worker_thread_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| {
            n.get()
                .clamp(MIN_SERVICE_WORKER_THREADS, MAX_SERVICE_WORKER_THREADS)
        })
        .unwrap_or(MIN_SERVICE_WORKER_THREADS)
}

fn build_service_runtime() -> io::Result<Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(service_worker_thread_count())
        .enable_all()
        .build()
}

/// Fatal startup errors returned by [`ServiceHost::start`].
#[derive(Debug)]
pub enum ServiceHostError {
    /// Another CrossPaste instance (GUI or headless) already holds `app.lock`.
    AlreadyRunning { running_pid: Option<String> },
    /// Failed to create the Tokio runtime.
    Runtime(io::Error),
    /// Bootstrap failed (directories, metadata, or key store).
    Bootstrap(io::Error),
    /// Opening or migrating the SQLite database failed.
    Database {
        data_dir: PathBuf,
        source: crosspaste_storage::Error,
    },
    /// Fatal service startup failure (for example, sync listener bind failure in headless mode
    /// or PID file write failure).
    Startup(io::Error),
}

impl fmt::Display for ServiceHostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning {
                running_pid: Some(pid),
            } => write!(
                f,
                "another CrossPaste instance is already running (pid {pid})"
            ),
            Self::AlreadyRunning { running_pid: None } => {
                write!(f, "another CrossPaste instance is already running")
            }
            Self::Runtime(error) => write!(f, "failed to start the async runtime: {error}"),
            Self::Bootstrap(error) => write!(f, "CrossPaste failed to bootstrap: {error}"),
            Self::Database { data_dir, source } => write!(
                f,
                "CrossPaste failed to open the database in {}: {source}",
                data_dir.display()
            ),
            Self::Startup(error) => write!(f, "CrossPaste failed to start: {error}"),
        }
    }
}

impl std::error::Error for ServiceHostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::AlreadyRunning { .. } => None,
            Self::Runtime(error) | Self::Bootstrap(error) | Self::Startup(error) => Some(error),
            Self::Database { source, .. } => Some(source),
        }
    }
}

impl From<BootstrapError> for ServiceHostError {
    fn from(error: BootstrapError) -> Self {
        match error {
            BootstrapError::AlreadyRunning { running_pid } => Self::AlreadyRunning { running_pid },
            BootstrapError::Io(error) => Self::Bootstrap(error),
        }
    }
}

/// Options controlling host-level OS side effects during startup.
#[derive(Clone)]
pub struct ServiceHostOptions {
    /// Whether startup should synchronize the OS launch-at-login registration (for example,
    /// macOS `SMAppService.mainApp` or Windows `StartupTask` / `HKCU\...\Run`) with `config.json`.
    ///
    /// Defaults to `true` for [`LaunchMode::Gui`] and `false` for [`LaunchMode::Headless`].
    /// Tests can disable this explicitly so `--release` test runs never touch the host user's
    /// login items.
    pub apply_launch_at_login: bool,
    /// Whether GUI startup should register the `com.crosspaste.desktop` Chrome Native Messaging
    /// Host manifests / Windows HKCU registry keys.
    ///
    /// Defaults to `true` for [`LaunchMode::Gui`] (unless disabled via
    /// `CROSSPASTE_DISABLE_NATIVE_MESSAGING_HOST_REGISTRATION`) and `false` for
    /// [`LaunchMode::Headless`].
    pub register_native_messaging_host: bool,
    /// Optional clipboard backend override. When `None`, uses the platform system clipboard.
    /// Tests can pass an isolated or mock [`crosspaste_platform::pasteboard::Pasteboard`] so test
    /// runs never overwrite the host user's clipboard.
    pub pasteboard: Option<std::sync::Arc<dyn crosspaste_platform::pasteboard::Pasteboard>>,
    /// Whether runtime storage directory migration is permitted.
    ///
    /// Defaults to `false` in debug builds (because `paths::storage_root` pins debug builds to
    /// `.dev-data` and ignores `storagePath`), and `true` in release builds. Tests may override
    /// this explicitly to exercise migration flows.
    pub allow_storage_migration: bool,
    /// Whether startup should initialize/attach the global rolling file logger at
    /// `<user_dir>/logs/crosspaste.log`, install the panic hook, and watch
    /// `general.enableDebugMode` for live log-level switching.
    ///
    /// Defaults to `true` in [`Self::for_mode`]. Unit tests passing custom options set this to
    /// `false` so isolated test hosts do not contend for the process-global subscriber.
    pub init_logging: bool,
}

/// Environment variable that disables OS launch-at-login synchronization when set to `1`,
/// `true`, or `yes`. Intended for automated Release FFI / packaging smoke tests so isolated
/// test hosts never touch the host user's login items or Windows `HKCU\...\Run` registry.
pub const DISABLE_AUTO_START_SYNC_ENV: &str = "CROSSPASTE_DISABLE_AUTO_START_SYNC";

fn parse_disable_auto_start_sync(raw: Option<&str>) -> bool {
    raw.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

fn auto_start_sync_disabled_by_env() -> bool {
    parse_disable_auto_start_sync(std::env::var(DISABLE_AUTO_START_SYNC_ENV).ok().as_deref())
}

impl ServiceHostOptions {
    pub fn for_mode(mode: LaunchMode) -> Self {
        Self {
            apply_launch_at_login: mode == LaunchMode::Gui && !auto_start_sync_disabled_by_env(),
            register_native_messaging_host: mode == LaunchMode::Gui
                && crate::native_messaging::should_register_native_messaging_host_for_env(),
            pasteboard: None,
            allow_storage_migration: !cfg!(debug_assertions),
            init_logging: true,
        }
    }
}

/// Long-lived in-process CrossPaste service host.
///
/// Must be created and shut down/dropped outside an existing Tokio runtime context because it
/// owns its own [`tokio::runtime::Runtime`].
pub struct ServiceHost {
    mode: LaunchMode,
    user_dir: PathBuf,
    data_dir: PathBuf,
    app_instance_id: String,
    first_launch: bool,
    apply_launch_at_login: bool,
    allow_storage_migration: bool,
    owns_file_logger: bool,
    sync_state: SyncStartupState,
    debug_mode_watcher: Option<tokio::task::AbortHandle>,
    // Ordered teardown in `shutdown_with_hook` / `Drop`:
    // 1. `app.shutdown().await` on `runtime`
    // 2. `drop(app)` (releases module-owned handles)
    // 3. `runtime.shutdown_timeout(...)` (drains remaining aborted tasks and closes SQLite)
    // 4. flush/detach file logger & `app_lock.release_lock()` (releases `app.lock` last)
    app: Option<AppModule>,
    runtime: Option<Runtime>,
    app_lock: Option<AppLock>,
}

impl ServiceHost {
    /// Acquires `app.lock`, bootstraps identity/config/key-pair, opens the database, and starts
    /// all services for `mode`.
    pub fn start(mode: LaunchMode) -> Result<Self, ServiceHostError> {
        let single = match bootstrap::bootstrap_single_instance() {
            Ok(single) => single,
            Err(BootstrapError::AlreadyRunning { running_pid }) => {
                return Err(ServiceHostError::AlreadyRunning { running_pid });
            }
            Err(BootstrapError::Io(error)) => {
                let summary = format!("CrossPaste failed to bootstrap: {error}");
                let _ = crate::logging::record_startup_failure(None, &summary);
                return Err(ServiceHostError::Bootstrap(error));
            }
        };
        Self::start_with_single_instance(mode, single)
    }

    /// Starts a host from an already-bootstrapped [`SingleInstanceBootstrap`] using the default
    /// [`ServiceHostOptions`] for `mode`.
    ///
    /// On any fatal error, any services already started are shut down, [`AppModule`] is dropped,
    /// the runtime is stopped (closing SQLite), and `app.lock` is released before returning.
    pub fn start_with_single_instance(
        mode: LaunchMode,
        single: SingleInstanceBootstrap,
    ) -> Result<Self, ServiceHostError> {
        Self::start_with_options(mode, single, ServiceHostOptions::for_mode(mode))
    }

    /// Starts a host from an already-bootstrapped [`SingleInstanceBootstrap`] with explicit
    /// [`ServiceHostOptions`].
    pub fn start_with_options(
        mode: LaunchMode,
        single: SingleInstanceBootstrap,
        options: ServiceHostOptions,
    ) -> Result<Self, ServiceHostError> {
        Self::start_with_options_mut(mode, single, options, |_| {})
    }

    fn start_with_options_mut<F>(
        mode: LaunchMode,
        single: SingleInstanceBootstrap,
        options: ServiceHostOptions,
        before_start: F,
    ) -> Result<Self, ServiceHostError>
    where
        F: FnOnce(&mut AppModule),
    {
        let first_launch = single.first_launch();
        let (bootstrap, mut app_lock) = single.into_parts();
        let user_dir = bootstrap.user_dir.clone();
        let data_dir = bootstrap.data_dir.clone();
        let app_instance_id = bootstrap.app_instance_id.clone();
        let initial_debug_mode = bootstrap.config.general.enable_debug_mode;

        let mut owns_file_logger = false;
        let attached_log_path = if options.init_logging {
            let mirror_stderr = mode == LaunchMode::Headless
                || (cfg!(debug_assertions) && !cfg!(test))
                || std::env::var_os("RUST_LOG").is_some();
            match crate::logging::attach_file_logger(&user_dir, initial_debug_mode, mirror_stderr) {
                Ok(path) => {
                    owns_file_logger = true;
                    Some(path)
                }
                Err(error) => {
                    eprintln!(
                        "Warning: failed to initialize CrossPaste log file in {}: {error}",
                        crate::paths::logs_dir(&user_dir).display()
                    );
                    None
                }
            }
        } else {
            None
        };

        let log_path_display = attached_log_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<unattached>".to_owned());

        tracing::info!(
            version = env!("CARGO_PKG_VERSION"),
            os = std::env::consts::OS,
            arch = std::env::consts::ARCH,
            ?mode,
            first_launch,
            debug_mode = initial_debug_mode,
            app_instance_id = %app_instance_id,
            user_dir = %user_dir.display(),
            data_dir = %data_dir.display(),
            log_path = %log_path_display,
            sign_public_key = STANDARD.encode(bootstrap.secure_key_pair.sign_public_key_bytes()),
            crypt_public_key = STANDARD.encode(bootstrap.secure_key_pair.crypt_public_key_bytes()),
            "CrossPaste service host starting"
        );

        let runtime = match build_service_runtime() {
            Ok(runtime) => runtime,
            Err(error) => {
                let err = ServiceHostError::Runtime(error);
                tracing::error!("{err}");
                if options.init_logging {
                    let _ =
                        crate::logging::record_startup_failure(Some(&user_dir), &err.to_string());
                    if owns_file_logger {
                        crate::logging::detach_file_logger();
                    }
                }
                app_lock.release_lock();
                return Err(err);
            }
        };

        let pasteboard = options.pasteboard.or_else(crate::paste::system_pasteboard);
        let mut app = match AppModule::new_with_pasteboard(bootstrap, pasteboard) {
            Ok(app) => app,
            Err(source) => {
                let err = ServiceHostError::Database { data_dir, source };
                tracing::error!("{err}");
                if options.init_logging {
                    let _ =
                        crate::logging::record_startup_failure(Some(&user_dir), &err.to_string());
                    if owns_file_logger {
                        crate::logging::detach_file_logger();
                    }
                }
                runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
                app_lock.release_lock();
                return Err(err);
            }
        };

        before_start(&mut app);
        // Sync launch-at-login before starting services and publishing `cli-endpoint.json`,
        // reading the latest committed config under the shared launch-at-login sync lock.
        if options.apply_launch_at_login {
            sync_launch_at_login_on_startup_with_state(
                app.config_manager(),
                app.state_manager(),
                first_launch,
            );
        } else if first_launch
            && cfg!(target_os = "macos")
            && !cfg!(debug_assertions)
            && !auto_start_sync_disabled_by_env()
            && app.config_manager().current().general.enable_auto_start_up
        {
            // Headless first launch created `app.lock` without running GUI login-item registration;
            // remember to attempt initial registration on the first interactive GUI launch.
            let _ = app.state_manager().update(|st| {
                st.platform.macos.pending_login_item_registration = true;
            });
        }

        app.cli_server()
            .set_apply_launch_at_login(options.apply_launch_at_login);
        app.set_register_native_messaging_host(options.register_native_messaging_host);
        let sync_state = match runtime.block_on(app.start_with_mode(mode)) {
            Ok(sync_state) => sync_state,
            Err(error) => {
                let err = ServiceHostError::Startup(error);
                tracing::error!("{err}");
                if options.init_logging {
                    let _ =
                        crate::logging::record_startup_failure(Some(&user_dir), &err.to_string());
                }
                runtime.block_on(app.shutdown());
                drop(app);
                runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
                if owns_file_logger {
                    crate::logging::detach_file_logger();
                }
                app_lock.release_lock();
                return Err(err);
            }
        };

        // Mirror Kotlin `DesktopCrossPasteLogger`: observe `config.general.enableDebugMode` and
        // switch live log levels immediately without restarting when toggled via the About logo
        // multi-tap or `crosspaste config set enableDebugMode ...`.
        let debug_mode_watcher = if options.init_logging {
            let mut rx = app.config_manager().subscribe();
            let mut last_debug = rx.borrow().1.general.enable_debug_mode;
            Some(
                runtime
                    .spawn(async move {
                        while rx.changed().await.is_ok() {
                            let next = rx.borrow_and_update().1.general.enable_debug_mode;
                            if next != last_debug {
                                last_debug = next;
                                crate::logging::set_debug_mode(next);
                            }
                        }
                    })
                    .abort_handle(),
            )
        } else {
            None
        };

        tracing::info!(
            ?mode,
            sync_state = ?sync_state,
            debug_mode = initial_debug_mode,
            "CrossPaste service host started"
        );

        Ok(Self {
            mode,
            user_dir,
            data_dir,
            app_instance_id,
            first_launch,
            apply_launch_at_login: options.apply_launch_at_login,
            allow_storage_migration: options.allow_storage_migration,
            owns_file_logger,
            sync_state,
            debug_mode_watcher,
            app: Some(app),
            runtime: Some(runtime),
            app_lock: Some(app_lock),
        })
    }

    pub fn mode(&self) -> LaunchMode {
        self.mode
    }

    pub fn user_dir(&self) -> &Path {
        &self.user_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn app_instance_id(&self) -> &str {
        &self.app_instance_id
    }

    pub fn first_launch(&self) -> bool {
        self.first_launch
    }

    pub fn apply_launch_at_login(&self) -> bool {
        self.apply_launch_at_login
    }

    pub fn is_storage_migration_allowed(&self) -> bool {
        self.allow_storage_migration
    }

    pub fn sync_state(&self) -> &SyncStartupState {
        &self.sync_state
    }

    pub fn is_running(&self) -> bool {
        self.app.is_some()
    }

    pub fn app(&self) -> Option<&AppModule> {
        self.app.as_ref()
    }

    pub fn runtime_handle(&self) -> Option<Handle> {
        self.runtime.as_ref().map(Runtime::handle).cloned()
    }

    /// Runs a future to completion on the host's Tokio runtime. Returns `None` after shutdown.
    pub fn block_on<F: Future>(&self, future: F) -> Option<F::Output> {
        self.runtime.as_ref().map(|rt| rt.block_on(future))
    }

    /// Stops all services, drops [`AppModule`], shuts down the Tokio runtime (closing SQLite),
    /// migrates managed storage into `target_path` while still holding `app.lock`, and finally
    /// releases `app.lock`.
    ///
    /// Returns an error if the host is already stopped or migration fails (leaving the origin
    /// store and config untouched so the caller can exit or recover safely).
    pub fn shutdown_and_migrate(&mut self, target_path: PathBuf) -> Result<(), String> {
        if !self.allow_storage_migration {
            return Err(crate::storage_migration::DEBUG_MIGRATION_DISABLED_MESSAGE.into());
        }
        let Some(mut app) = self.app.take() else {
            return Err("service host is already stopped".into());
        };
        if let Some(watcher) = self.debug_mode_watcher.take() {
            watcher.abort();
        }
        let current_storage_root = app.effective_storage_root().to_path_buf();
        let config_manager = app.config_manager().clone();
        // Retain a strong reference so this thread—rather than a background worker—becomes the
        // sole owner via `Arc::try_unwrap` and synchronously completes `Database::drop` (closing
        // all pooled readers + final writer WAL checkpoint) before `migrate_storage` copies files.
        let owned_db_handle = app.database().clone();

        tracing::info!(
            origin = %current_storage_root.display(),
            target = %target_path.display(),
            "Stopping services for storage migration"
        );

        if let Some(runtime) = self.runtime.as_ref() {
            runtime.block_on(app.shutdown());
        }
        drop(app);
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
        }

        let migration_result = match take_exclusive_database(
            owned_db_handle,
            DATABASE_DRAIN_TIMEOUT,
        ) {
            Err(shared_db) => {
                let active_external_refs = Arc::strong_count(&shared_db).saturating_sub(1);
                tracing::error!(
                    active_external_refs,
                    target = %target_path.display(),
                    "Database still has active references after runtime shutdown; aborting storage migration to protect data integrity"
                );
                drop(shared_db);
                Err(
                    "Database is still in use by background tasks; aborted storage migration. Please try again."
                        .into(),
                )
            }
            Ok(exclusive_db) => {
                // Synchronously close the read pool and writer connection on this thread so the
                // final SQLite WAL checkpoint and `-wal`/`-shm` cleanup finish before copying.
                drop(exclusive_db);
                // Run migration while `app.lock` is still held and SQLite is completely closed.
                let result = crate::storage_migration::migrate_storage(
                    &current_storage_root,
                    &target_path,
                    &config_manager,
                );
                match &result {
                    Ok(()) => {
                        tracing::info!(target = %target_path.display(), "Storage migration completed")
                    }
                    Err(err) => {
                        tracing::error!(target = %target_path.display(), error = %err, "Storage migration failed")
                    }
                }
                result
            }
        };

        if self.owns_file_logger {
            self.owns_file_logger = false;
            crate::logging::detach_file_logger();
        }
        if let Some(mut app_lock) = self.app_lock.take() {
            app_lock.release_lock();
        }
        migration_result
    }

    /// Stops all services, drops [`AppModule`], shuts down the Tokio runtime (draining any
    /// remaining task references and closing SQLite), and releases `app.lock` last. Safe to
    /// call more than once.
    ///
    /// This method is **blocking** (sending peer exit notices may take up to 5 s and runtime
    /// shutdown up to 5 s) and must **not** be called from inside a Tokio runtime thread.
    /// Native GUI shells should invoke it on a background thread.
    pub fn shutdown(&mut self) {
        self.shutdown_with_hook(|_| {});
    }

    fn shutdown_with_hook(&mut self, mut on_phase: impl FnMut(ShutdownPhase)) {
        if let Some(watcher) = self.debug_mode_watcher.take() {
            watcher.abort();
        }
        let had_active_host = self.app.is_some();
        if had_active_host {
            tracing::info!(mode = ?self.mode, "CrossPaste service host shutting down");
        }
        if let Some(mut app) = self.app.take() {
            if let Some(runtime) = self.runtime.as_ref() {
                runtime.block_on(app.shutdown());
            }
            on_phase(ShutdownPhase::ServicesStopped);
            drop(app);
            on_phase(ShutdownPhase::ModuleDropped);
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
            on_phase(ShutdownPhase::RuntimeStopped);
        }
        if had_active_host {
            tracing::info!(mode = ?self.mode, "CrossPaste service host stopped");
        }
        if self.owns_file_logger {
            self.owns_file_logger = false;
            crate::logging::detach_file_logger();
        }
        if let Some(mut app_lock) = self.app_lock.take() {
            app_lock.release_lock();
            on_phase(ShutdownPhase::LockReleased);
        }
    }
}

impl Drop for ServiceHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShutdownPhase {
    ServicesStopped,
    ModuleDropped,
    RuntimeStopped,
    LockReleased,
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, paste_state};
    use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
    use crosspaste_storage::DB_NAME;

    use crate::app_lock::AppLock;
    use crate::bootstrap::{Bootstrap, BootstrapError, bootstrap_single_instance_in};
    use crate::config::AppConfig;
    use crate::pid_file::PID_FILE_NAME;
    use crate::secure_store::{PlainProtector, Protector};
    use crate::state::AppState;

    use super::*;

    fn plain_protector(_: &str) -> io::Result<Box<dyn Protector>> {
        Ok(Box::new(PlainProtector))
    }

    fn single_instance_for(dir: &Path, config: AppConfig) -> SingleInstanceBootstrap {
        let mut app_lock = AppLock::new(dir);
        let state = app_lock.acquire_lock();
        assert!(state.acquired_lock, "expected to acquire test app.lock");
        let bootstrap = Bootstrap {
            user_dir: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
            app_instance_id: "host-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config,
            state: AppState::default(),
        };
        SingleInstanceBootstrap::from_parts(bootstrap, app_lock, state.first_launch)
    }

    fn test_config(port: u16) -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.sync.port = port;
        cfg.sync.enable_discovery = false;
        cfg.pasteboard.listening = false;
        cfg.general.enable_auto_start_up = false;
        cfg
    }

    fn start_test_host(
        mode: LaunchMode,
        single: SingleInstanceBootstrap,
    ) -> Result<ServiceHost, ServiceHostError> {
        ServiceHost::start_with_options(
            mode,
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                register_native_messaging_host: false,
                pasteboard: None,
                allow_storage_migration: !cfg!(debug_assertions),
                init_logging: false,
            },
        )
    }

    fn start_test_host_with_port_override(
        mode: LaunchMode,
        single: SingleInstanceBootstrap,
        override_port: i32,
    ) -> Result<ServiceHost, ServiceHostError> {
        ServiceHost::start_with_options_mut(
            mode,
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                register_native_messaging_host: false,
                pasteboard: None,
                allow_storage_migration: !cfg!(debug_assertions),
                init_logging: false,
            },
            |app| app.set_server_port_for_test(override_port),
        )
    }

    #[test]
    fn headless_lifecycle_starts_serves_writes_pid_and_releases_lock_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join(PID_FILE_NAME);
        let single = single_instance_for(dir.path(), test_config(0));

        let mut host =
            start_test_host(LaunchMode::Headless, single).expect("headless host should start");
        assert_eq!(host.mode(), LaunchMode::Headless);
        assert!(host.first_launch());
        assert!(host.is_running());

        let SyncStartupState::Running { port } = *host.sync_state() else {
            panic!("expected sync server to run, got {:?}", host.sync_state());
        };
        assert_ne!(port, 0);
        assert_eq!(
            fs::read_to_string(&pid_path).unwrap(),
            std::process::id().to_string()
        );

        // A second single-instance bootstrap must be rejected with the running PID.
        let conflict = bootstrap_single_instance_in(
            dir.path().to_path_buf(),
            || Ok("other".into()),
            plain_protector,
        )
        .err()
        .unwrap();
        assert!(matches!(
            conflict,
            BootstrapError::AlreadyRunning {
                running_pid: Some(ref pid)
            } if pid == &std::process::id().to_string()
        ));

        // Server is live on the bound port.
        let status = host
            .block_on(async {
                reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap()
                    .post(format!("http://127.0.0.1:{port}/sync/pairing/v3/cancel"))
                    .header("appInstanceId", "peer")
                    .json(&serde_json::json!({"sessionId": "AAAAAAAAAAAAAAAAAAAAAA=="}))
                    .send()
                    .await
                    .unwrap()
                    .status()
            })
            .unwrap();
        assert_eq!(status, 200);

        let weak_db = Arc::downgrade(host.app().unwrap().database());
        assert!(weak_db.upgrade().is_some());

        host.shutdown();
        // Second shutdown is an idempotent no-op.
        host.shutdown();

        assert!(!host.is_running());
        assert!(host.app().is_none());
        assert!(host.runtime_handle().is_none());
        assert!(!pid_path.exists());
        assert!(
            weak_db.upgrade().is_none(),
            "database must be closed after shutdown"
        );

        // Lock is now released and can be acquired by a new instance.
        let mut next_lock = AppLock::new(dir.path());
        assert!(next_lock.acquire_lock().acquired_lock);
    }

    #[test]
    fn busy_configured_port_falls_back_and_persists_resolved_port() {
        let blocker = std::net::TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let busy_port = blocker.local_addr().unwrap().port();

        let dir = tempfile::tempdir().unwrap();
        let single = single_instance_for(dir.path(), test_config(busy_port));
        let mut host = start_test_host(LaunchMode::Gui, single)
            .expect("host should fall back to an ephemeral port when configured port is busy");

        let SyncStartupState::Running { port } = *host.sync_state() else {
            panic!("expected sync server to run, got {:?}", host.sync_state());
        };
        assert_ne!(port, 0);
        assert_ne!(port, busy_port);
        assert_eq!(
            host.app().unwrap().config_manager().current().sync.port,
            port
        );

        host.shutdown();
        drop(blocker);
    }

    #[test]
    fn gui_degrades_gracefully_when_sync_port_cannot_bind_and_keeps_local_history_usable() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join(PID_FILE_NAME);
        // Port 70_000 is outside u16 and deterministically fails PasteServer::start().
        let single = single_instance_for(dir.path(), test_config(0));

        let mut host = start_test_host_with_port_override(LaunchMode::Gui, single, 70_000)
            .expect("GUI host should degrade instead of failing when sync port cannot bind");
        assert_eq!(host.mode(), LaunchMode::Gui);
        assert!(matches!(
            host.sync_state(),
            SyncStartupState::Unavailable { reason } if !reason.is_empty()
        ));
        assert_eq!(
            fs::read_to_string(&pid_path).unwrap(),
            std::process::id().to_string()
        );

        let app = host.app().unwrap();
        // Sync services, auto-sync queue, and WebSocket sessions are cleanly disabled.
        assert!(!app.has_sync_queue());
        assert!(!app.paste_sync().is_auto_sync_enabled());
        assert!(app.paste_sync().is_sync_queue_closed());
        assert!(app.sync_manager().get_sync_handlers().is_empty());
        assert!(!app.ws_sessions().is_connected("any-peer"));

        // Local history remains fully usable in degraded GUI mode.
        let paste_dao = app.paste_dao();
        let paste = PasteData {
            app_instance_id: host.app_instance_id().into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "local history survives sync failure".into(),
                None,
            ))),
            ..Default::default()
        };
        let id = paste_dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap();
        // Releasing a local paste in degraded mode silently skips enqueueing instead of
        // growing an unbounded queue or warning on every capture.
        app.paste_sync()
            .enqueue_local_sync(id, crate::sync::TargetSelection::AllEligible);
        let rows = paste_dao.get_paste_data_list(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);

        let weak_db = Arc::downgrade(app.database());
        host.shutdown();

        assert!(!pid_path.exists());
        assert!(weak_db.upgrade().is_none());
        let mut next_lock = AppLock::new(dir.path());
        assert!(next_lock.acquire_lock().acquired_lock);
    }

    #[test]
    fn headless_fails_and_releases_lock_when_sync_port_cannot_bind() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join(PID_FILE_NAME);
        let single = single_instance_for(dir.path(), test_config(0));

        let error = start_test_host_with_port_override(LaunchMode::Headless, single, 70_000)
            .err()
            .expect("headless host must fail when sync port cannot bind");
        assert!(matches!(error, ServiceHostError::Startup(_)));
        assert!(!pid_path.exists());

        let mut next_lock = AppLock::new(dir.path());
        assert!(
            next_lock.acquire_lock().acquired_lock,
            "app.lock must be released after headless startup failure"
        );
    }

    #[test]
    fn database_open_failure_releases_lock() {
        let dir = tempfile::tempdir().unwrap();
        // Blocking crosspaste.db with a directory forces Database::open to fail.
        fs::create_dir(dir.path().join(DB_NAME)).unwrap();
        let single = single_instance_for(dir.path(), test_config(0));

        let error = start_test_host(LaunchMode::Gui, single)
            .err()
            .expect("database open failure must abort startup");
        assert!(matches!(error, ServiceHostError::Database { .. }));

        let mut next_lock = AppLock::new(dir.path());
        assert!(
            next_lock.acquire_lock().acquired_lock,
            "app.lock must be released when opening the database fails"
        );
    }

    #[test]
    fn drop_runs_ordered_shutdown_closes_database_and_releases_lock() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join(PID_FILE_NAME);
        let weak_db;
        {
            let single = single_instance_for(dir.path(), test_config(0));
            let host = start_test_host(LaunchMode::Gui, single).unwrap();
            weak_db = Arc::downgrade(host.app().unwrap().database());
            assert!(pid_path.exists());
            assert!(weak_db.upgrade().is_some());
        }

        assert!(!pid_path.exists());
        assert!(
            weak_db.upgrade().is_none(),
            "dropping ServiceHost must close the database"
        );
        let mut next_lock = AppLock::new(dir.path());
        assert!(
            next_lock.acquire_lock().acquired_lock,
            "dropping ServiceHost must release app.lock"
        );
    }

    #[test]
    fn shutdown_stops_services_and_closes_db_before_releasing_lock() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join(PID_FILE_NAME);
        let single = single_instance_for(dir.path(), test_config(0));
        let mut host = start_test_host(LaunchMode::Gui, single).unwrap();
        let weak_db = Arc::downgrade(host.app().unwrap().database());

        let mut phases = Vec::new();
        host.shutdown_with_hook(|phase| {
            phases.push(phase);
            let mut probe = AppLock::new(dir.path());
            let lock_acquired = probe.acquire_lock().acquired_lock;
            match phase {
                ShutdownPhase::ServicesStopped => {
                    assert!(
                        !pid_path.exists(),
                        "PID file must be removed when services stop"
                    );
                    assert!(
                        weak_db.upgrade().is_some(),
                        "database is still open until AppModule is dropped"
                    );
                    assert!(
                        !lock_acquired,
                        "app.lock must still be held after services stop"
                    );
                }
                ShutdownPhase::ModuleDropped => {
                    assert!(
                        !lock_acquired,
                        "app.lock must still be held until runtime stops"
                    );
                }
                ShutdownPhase::RuntimeStopped => {
                    assert!(
                        weak_db.upgrade().is_none(),
                        "database must be closed once runtime stops and before releasing app.lock"
                    );
                    assert!(
                        !lock_acquired,
                        "app.lock must still be held until lock release phase"
                    );
                }
                ShutdownPhase::LockReleased => {
                    assert!(lock_acquired, "app.lock must be acquirable once released");
                }
            }
        });

        assert_eq!(
            phases,
            vec![
                ShutdownPhase::ServicesStopped,
                ShutdownPhase::ModuleDropped,
                ShutdownPhase::RuntimeStopped,
                ShutdownPhase::LockReleased,
            ]
        );
    }

    #[test]
    fn debug_build_rejects_storage_migration_without_stopping_host() {
        if !cfg!(debug_assertions) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        let single = single_instance_for(dir.path(), test_config(0));

        let mut host = start_test_host(LaunchMode::Gui, single).unwrap();
        assert!(!host.is_storage_migration_allowed());

        let err = host.shutdown_and_migrate(target.clone()).unwrap_err();
        assert_eq!(
            err,
            crate::storage_migration::DEBUG_MIGRATION_DISABLED_MESSAGE
        );
        assert!(
            host.is_running(),
            "host must remain running after debug rejection"
        );
        assert!(
            host.data_dir().join(DB_NAME).exists(),
            "origin database must stay untouched"
        );
        assert!(
            !target.join("data").exists(),
            "target directory must remain untouched"
        );
        host.shutdown();
    }

    #[test]
    fn disable_auto_start_sync_env_parsing_accepts_truthy_values_only() {
        for truthy in ["1", "true", "TRUE", " yes ", "Yes"] {
            assert!(
                parse_disable_auto_start_sync(Some(truthy)),
                "expected truthy value: {truthy:?}"
            );
        }
        for falsy in [None, Some(""), Some("0"), Some("false"), Some("no")] {
            assert!(
                !parse_disable_auto_start_sync(falsy),
                "expected falsy value: {falsy:?}"
            );
        }
    }

    #[test]
    fn shutdown_and_migrate_aborts_if_database_arc_is_still_held() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        let single = single_instance_for(dir.path(), test_config(0));

        let mut host = ServiceHost::start_with_options(
            LaunchMode::Gui,
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: None,
                allow_storage_migration: true,
                init_logging: false,
                register_native_messaging_host: false,
            },
        )
        .unwrap();

        // Simulate an un-drained background task still holding an `Arc<Database>` across shutdown.
        let leaked_db = host.app().unwrap().database().clone();
        let err = host.shutdown_and_migrate(target.clone()).unwrap_err();
        assert!(
            err.contains("Database is still in use"),
            "expected drain-abort error, got: {err}"
        );
        assert!(
            dir.path().join(DB_NAME).exists(),
            "origin database must stay intact when migration aborts"
        );
        assert!(
            !target.join(DB_NAME).exists(),
            "target directory must not receive partial copy when migration aborts"
        );
        drop(leaked_db);
    }

    #[test]
    fn shutdown_and_migrate_waits_for_delayed_external_db_release_and_checkpoints_wal_before_copy()
    {
        let origin_dir = tempfile::tempdir().unwrap();
        let target_dir = tempfile::tempdir().unwrap();
        let data_dir = origin_dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let mut app_lock = AppLock::new(origin_dir.path());
        let state = app_lock.acquire_lock();
        assert!(state.acquired_lock);
        let bootstrap = Bootstrap {
            user_dir: origin_dir.path().to_path_buf(),
            data_dir: data_dir.clone(),
            app_instance_id: "host-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: test_config(0),
            state: AppState::default(),
        };
        let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, state.first_launch);

        let mut host = ServiceHost::start_with_options(
            LaunchMode::Gui,
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: None,
                allow_storage_migration: true,
                init_logging: false,
                register_native_messaging_host: false,
            },
        )
        .unwrap();

        let external_db = host.app().unwrap().database().clone();
        // Pin a read snapshot so subsequent committed writes stay in `-wal` until `external_db`
        // releases the reader and `Database::drop` runs the final WAL checkpoint.
        let mut pinned_reader = external_db.read_connection().unwrap();
        let pinned_tx = pinned_reader.read_transaction().unwrap();
        let marker_count: i64 = pinned_tx
            .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(marker_count, 0);

        // Commit a substantial WAL payload (multiple megabytes so final checkpoint takes real I/O)
        // plus sentinel rows that MUST survive migration.
        {
            let writer = external_db.write_connection();
            writer.execute_batch("BEGIN IMMEDIATE;").unwrap();
            let blob = "x".repeat(64 * 1024);
            for idx in 1..=64_i64 {
                let name = format!("tag-{idx}-{blob}");
                writer
                    .execute(
                        "INSERT INTO TagEntity (id, name, color, sortOrder) VALUES (?1, ?2, 0, ?1)",
                        (&idx, &name),
                    )
                    .unwrap();
            }
            writer.execute_batch("COMMIT;").unwrap();
        }
        assert!(
            data_dir.join(format!("{DB_NAME}-wal")).exists(),
            "committed writes must reside in WAL while read snapshot is pinned"
        );
        drop(pinned_tx);
        drop(pinned_reader);

        // Release the external `Arc<Database>` asynchronously while migration is waiting, so
        // `take_exclusive_database` must take ownership via `Arc::try_unwrap` and synchronously
        // finish `Database::drop` + WAL checkpoint before copying files.
        let releaser = std::thread::spawn(move || {
            let mut reader_hold = external_db.read_connection().unwrap();
            let tx_hold = reader_hold.read_transaction().unwrap();
            let _: i64 = tx_hold
                .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
                .unwrap();
            std::thread::sleep(Duration::from_millis(120));
            drop(tx_hold);
            drop(reader_hold);
            drop(external_db);
        });

        host.shutdown_and_migrate(target_dir.path().to_path_buf())
            .expect("migration must succeed after delayed external DB release");
        releaser.join().unwrap();

        let migrated_db =
            crosspaste_storage::Database::open(&target_dir.path().join("data").join(DB_NAME))
                .unwrap();
        let migrated_count: i64 = migrated_db
            .read_connection()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            migrated_count, 64,
            "all WAL-committed rows must be checkpointed into the migrated database"
        );
    }
}
