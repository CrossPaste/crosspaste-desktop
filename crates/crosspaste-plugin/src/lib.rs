//! Local process-plugin runtime ported from Kotlin `com.crosspaste.plugin.*`.
//!
//! Covers manifest parsing, compatibility validation, PATH requirement probing,
//! bundled sample plugin installation, repository scanning + SQLite enable state,
//! sandboxed process execution, and paste input/output application.

pub mod bundled;
pub mod catalog;
pub mod compatibility;
pub mod executor;
pub mod installer;
pub mod manifest;
pub mod repository;
pub mod requirements;
pub mod runner;
pub mod service;
pub mod session;

pub use bundled::{BUNDLED_PLUGINS, BundledPlugin, BundledPluginInstaller, INSTALLED_MARKER};
pub use catalog::{
    ArchiveFormat, CATALOG_SCHEMA_VERSION, CROSSMOUSE_MANIFEST_URL_ENV, CatalogError,
    MAX_PLUGIN_ARCHIVE_BYTES, MAX_PLUGIN_CHECKSUMS_BYTES, MAX_PLUGIN_MANIFEST_BYTES,
    MatchedReleaseArtifact, OFFICIAL_CROSSMOUSE_MANIFEST_URL, OFFICIAL_CROSSMOUSE_PLUGIN_ID,
    PLUGIN_CATALOG_URL_ENV, ParsedCatalogDocument, PluginCatalogEntry, PluginCatalogIndex,
    RELEASE_MANIFEST_SCHEMA_VERSION, ReleaseArtifact, ReleaseManifest, is_safe_single_filename,
    is_valid_sha256_hex, match_release_artifact, parse_catalog_document, parse_sha256sums,
    resolve_official_catalog_url, resolve_safe_asset_url, sha256_hex, validate_catalog_index,
    validate_endpoint_url, validate_release_manifest, verify_manifest_against_sha256sums,
};
pub use compatibility::{
    PluginEnvironment, PluginProblem, RUNTIME_PROCESS, RUNTIME_SERVICE, check_min_app_version,
    check_plugin_compatibility, compare_plugin_versions, is_newer_plugin_version,
    is_valid_plugin_id, normalize_plugin_arch, plugin_platform_key,
};
pub use executor::{
    DEFAULT_PIPE_DRAIN_TIMEOUT, DEFAULT_TIMEOUT, MAX_STDERR_BYTES, MAX_STDOUT_BYTES, PipeCapture,
    PluginProcessResult, ProcessPluginExecutor, allowed_command_root, configure_plugin_environment,
    decode_plugin_output, resolve_plugin_command,
};
pub use installer::{
    DEFAULT_MAX_ARCHIVE_ENTRIES, DEFAULT_MAX_ARCHIVE_ENTRY_BYTES, DEFAULT_MAX_ARCHIVE_PATH_DEPTH,
    DEFAULT_MAX_ARCHIVE_TOTAL_BYTES, ExtractionSummary, InstalledPluginOutcome,
    PluginArchiveLimits, PluginInstallError, cleanup_stale_installer_dirs,
    compute_file_sha256_and_size, create_staging_dir, extract_archive_safely,
    install_staged_plugin_atomically, permissions_expanded, resolve_install_target_dir,
    uninstall_plugin_by_id, validate_archive_entry_path, validate_extracted_plugin,
    verify_archive_integrity,
};
pub use manifest::{
    DEFAULT_SHUTDOWN_TIMEOUT_MS, DEFAULT_STARTUP_TIMEOUT_MS, MAX_SHUTDOWN_TIMEOUT_MS,
    MAX_STARTUP_TIMEOUT_MS, MIN_SHUTDOWN_TIMEOUT_MS, MIN_STARTUP_TIMEOUT_MS, PluginAction,
    PluginManifest, PluginOutput, PluginPlatform, PluginServiceConfig, ServiceRestartPolicy,
    capability,
};
pub use repository::{
    BUNDLED_PLUGINS_DIR_ENV, LocalPlugin, MANIFEST_FILE_NAME, MAX_MANIFEST_BYTES,
    PACKAGING_CHANNEL_ENV, PREFER_USER_PLUGINS_ENV, PackagingChannel, PluginEnableApproval,
    PluginRepository, PluginSource, approval_permissions_expanded,
    resolve_app_bundled_plugins_dir_from, resolve_default_app_bundled_plugins_dir,
};
pub use requirements::{find_missing_executables, plugin_extra_path_dirs};
pub use runner::{
    PluginExecutionOutcome, PluginFailureKind, PluginPasteInputDto, PluginPasteSink,
    PluginRunContext, ProcessPluginRunner, build_paste_input_dto, validate_open_url,
};
pub use service::{
    HostToPluginMessage, MAX_CONTROL_LINE_BYTES, MAX_STDERR_LINES, PluginApiBootstrap,
    PluginNotifyLevel, PluginToHostMessage, ReportedServiceState, SERVICE_PROTOCOL_VERSION,
    ServiceLifecycleState, ServicePluginNotification, ServicePluginRuntimeState,
    ServicePluginSupervisor, ServiceSupervisorTiming, ShutdownReason,
};
pub use session::{PluginSession, PluginSessionRegistry};
