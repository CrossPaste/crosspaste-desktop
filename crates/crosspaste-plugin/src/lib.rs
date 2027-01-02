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

pub use bundled::{BUNDLED_PLUGINS, BundledPlugin, BundledPluginInstaller, INSTALLED_MARKER};
pub use compatibility::{
    PluginEnvironment, PluginProblem, RUNTIME_PROCESS, check_plugin_compatibility,
    normalize_plugin_arch, plugin_platform_key,
};
pub use executor::{
    DEFAULT_PIPE_DRAIN_TIMEOUT, DEFAULT_TIMEOUT, MAX_STDERR_BYTES, MAX_STDOUT_BYTES, PipeCapture,
    PluginProcessResult, ProcessPluginExecutor, configure_plugin_environment, decode_plugin_output,
    resolve_plugin_command,
};
pub use manifest::{PluginAction, PluginManifest, PluginOutput, PluginPlatform};
pub use repository::{
    LocalPlugin, MANIFEST_FILE_NAME, MAX_MANIFEST_BYTES, PluginEnableApproval, PluginRepository,
};
pub use requirements::{find_missing_executables, plugin_extra_path_dirs};
pub use runner::{
    PluginExecutionOutcome, PluginFailureKind, PluginPasteInputDto, PluginPasteSink,
    PluginRunContext, ProcessPluginRunner, build_paste_input_dto, validate_open_url,
};
