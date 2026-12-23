//! Local process-plugin runtime ported from Kotlin `com.crosspaste.plugin.*`.
//!
//! Covers manifest parsing, compatibility validation, PATH requirement probing,
//! bundled sample plugin installation, repository scanning + SQLite enable state,
//! sandboxed process execution, and paste input/output application.

pub mod bundled;
pub mod compatibility;
pub mod executor;
pub mod manifest;
pub mod repository;
pub mod requirements;
pub mod runner;
pub mod service;
pub mod session;

pub use bundled::{BUNDLED_PLUGINS, BundledPlugin, BundledPluginInstaller, INSTALLED_MARKER};
pub use compatibility::{
    PluginEnvironment, PluginProblem, RUNTIME_PROCESS, RUNTIME_SERVICE, check_plugin_compatibility,
    normalize_plugin_arch, plugin_platform_key,
};
pub use executor::{
    DEFAULT_PIPE_DRAIN_TIMEOUT, DEFAULT_TIMEOUT, MAX_STDERR_BYTES, MAX_STDOUT_BYTES, PipeCapture,
    PluginProcessResult, ProcessPluginExecutor, configure_plugin_environment, decode_plugin_output,
    resolve_plugin_command,
};
pub use manifest::{
    DEFAULT_SHUTDOWN_TIMEOUT_MS, DEFAULT_STARTUP_TIMEOUT_MS, MAX_SHUTDOWN_TIMEOUT_MS,
    MAX_STARTUP_TIMEOUT_MS, MIN_SHUTDOWN_TIMEOUT_MS, MIN_STARTUP_TIMEOUT_MS, PluginAction,
    PluginManifest, PluginOutput, PluginPlatform, PluginServiceConfig, ServiceRestartPolicy,
    capability,
};
pub use repository::{LocalPlugin, MANIFEST_FILE_NAME, PluginEnableApproval, PluginRepository};
pub use requirements::{find_missing_executables, plugin_extra_path_dirs};
pub use runner::{
    PluginExecutionOutcome, PluginFailureKind, PluginPasteInputDto, PluginPasteSink,
    PluginRunContext, ProcessPluginRunner, build_paste_input_dto,
};
pub use service::{
    HostToPluginMessage, MAX_CONTROL_LINE_BYTES, MAX_STDERR_LINES, PluginApiBootstrap,
    PluginNotifyLevel, PluginToHostMessage, ReportedServiceState, SERVICE_PROTOCOL_VERSION,
    ServiceLifecycleState, ServicePluginNotification, ServicePluginRuntimeState,
    ServicePluginSupervisor, ServiceSupervisorTiming, ShutdownReason,
};
pub use session::{PluginSession, PluginSessionRegistry};
