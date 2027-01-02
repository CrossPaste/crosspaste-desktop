//! Port of Kotlin `com.crosspaste.plugin.PluginRepository`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_core::platform::Platform;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::path::{AppFileType, UserDataPathProvider, is_inside};
use crosspaste_storage::plugin::{PluginApprovalRecord, PluginState, PluginStateDao};
use tokio::sync::{Mutex, watch};

use super::compatibility::{
    PluginEnvironment, PluginProblem, check_plugin_compatibility_for_source,
    is_newer_plugin_version,
};
use super::executor::{
    allows_macos_bundle_parent_traversal, is_symlink_or_reparse_point,
    validate_plugin_command_boundary,
};
use super::manifest::{PluginManifest, PluginPlatform};
use super::requirements::{find_missing_executables, plugin_extra_path_dirs};

pub const MANIFEST_FILE_NAME: &str = "manifest.json";
/// Hard byte cap for reading `manifest.json` during background repository scanning.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Environment variable overriding the read-only app-bundled plugins directory for local
/// development and testing. Setting it to an empty string disables app-bundled discovery.
pub const BUNDLED_PLUGINS_DIR_ENV: &str = "CROSSPASTE_BUNDLED_PLUGINS_DIR";

/// Environment variable overriding the detected packaging channel (e.g. `msstore` to simulate
/// Microsoft Store MSIX mode in local tests, or `direct` to force standalone behavior).
pub const PACKAGING_CHANNEL_ENV: &str = "CROSSPASTE_PACKAGING_CHANNEL";

/// Optional developer override (`1`/`true`) preferring a user-installed plugin directory over an
/// equal-or-higher-version app-bundled plugin in non-Store builds.
pub const PREFER_USER_PLUGINS_ENV: &str = "CROSSPASTE_PREFER_USER_PLUGINS";

/// Origin of a discovered plugin directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PluginSource {
    /// Plugin installed inside the user-writable `<storage_root>/plugins` directory.
    #[default]
    UserInstalled,
    /// Read-only official plugin bundled inside the CrossPaste application installation.
    AppBundled,
}

/// Distribution channel governing whether in-app remote plugin binary downloads are allowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PackagingChannel {
    /// Standalone installer, DMG, portable archive, deb/rpm, AppImage, or source build.
    #[default]
    Direct,
    /// Windows Microsoft Store (MSIX) package: updates are delivered strictly via Microsoft Store
    /// whole-package updates; in-app executable downloads and user-dir overrides of bundled
    /// plugins are disabled.
    MicrosoftStore,
}

impl PackagingChannel {
    pub fn allows_remote_plugin_downloads(self) -> bool {
        !matches!(self, Self::MicrosoftStore)
    }

    pub fn is_store_managed(self) -> bool {
        matches!(self, Self::MicrosoftStore)
    }

    pub fn detect() -> Self {
        Self::detect_with(
            std::env::var(PACKAGING_CHANNEL_ENV).ok().as_deref(),
            crosspaste_platform::packaging::is_windows_msstore_distribution(),
        )
    }

    pub fn detect_with_exe(
        env_override: Option<&str>,
        is_msix: bool,
        current_exe: Option<&Path>,
    ) -> Self {
        Self::detect_with(
            env_override,
            is_msix || crosspaste_platform::packaging::has_msstore_channel_marker_at(current_exe),
        )
    }

    pub fn detect_with(env_override: Option<&str>, is_msix: bool) -> Self {
        if let Some(raw) = env_override {
            match raw.trim().to_ascii_lowercase().as_str() {
                "msstore" | "msix" | "store" => return Self::MicrosoftStore,
                "direct" | "standalone" | "installer" | "portable" => return Self::Direct,
                _ => {}
            }
        }
        if is_msix {
            Self::MicrosoftStore
        } else {
            Self::Direct
        }
    }
}

fn env_flag_enabled(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Resolves the read-only app-bundled plugins directory for the current process, honoring
/// `CROSSPASTE_BUNDLED_PLUGINS_DIR` when set.
pub fn resolve_default_app_bundled_plugins_dir(platform: &Platform) -> Option<PathBuf> {
    let env_override = std::env::var(BUNDLED_PLUGINS_DIR_ENV).ok();
    let current_exe = std::env::current_exe().ok();
    let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
    resolve_app_bundled_plugins_dir_from(
        platform,
        current_exe.as_deref(),
        env_override.as_deref(),
        appdir.as_deref(),
    )
}

/// Pure, testable app-bundled plugins directory resolver covering macOS `.app`, Windows
/// (Inno Setup, Portable ZIP, MSIX), and Linux (deb/rpm `/usr/lib/crosspaste/plugins`,
/// portable `.tar.gz`, AppImage).
pub fn resolve_app_bundled_plugins_dir_from(
    platform: &Platform,
    current_exe: Option<&Path>,
    env_override: Option<&str>,
    appdir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(raw) = env_override {
        let trimmed = raw.trim();
        return if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        };
    }

    let exe = current_exe?;
    let exe_dir = exe.parent()?;

    if platform.is_macos() {
        // CrossPaste.app/Contents/MacOS/CrossPaste -> CrossPaste.app/Contents/Resources/plugins
        if exe_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("MacOS"))
            && let Some(contents) = exe_dir.parent()
            && contents
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Contents"))
            && contents
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".app"))
        {
            let candidate = contents.join("Resources").join("plugins");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
        // CrossPaste.app/Contents/Resources/bin/crosspaste-cli -> CrossPaste.app/Contents/Resources/plugins
        if exe_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && let Some(resources) = exe_dir.parent()
            && resources
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Resources"))
            && let Some(contents) = resources.parent()
            && contents
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Contents"))
            && contents
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".app"))
        {
            let candidate = resources.join("plugins");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
        return None;
    }

    if platform.is_windows() {
        // Primary layout across Inno Setup, Portable ZIP (`<root>\bin\CrossPaste.exe`), and MSIX:
        // `<ExeDir>\plugins\` alongside `CrossPaste.exe` (and `bin\crosspaste-cli.exe`).
        let direct = exe_dir.join("plugins");
        if direct.is_dir() {
            return Some(direct);
        }
        // Fallback when launched from `bin\crosspaste-cli.exe` (Inno Setup / MSIX) or when
        // Portable ZIP places `plugins\` at `<root>\plugins\` next to `bin\CrossPaste.exe`.
        if exe_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && let Some(parent) = exe_dir.parent()
        {
            let parent_plugins = parent.join("plugins");
            if parent_plugins.is_dir() {
                return Some(parent_plugins);
            }
            // Portable ZIP CLI (`<root>\app\bin\crosspaste-cli.exe`): check `<root>\bin\plugins`
            // then `<root>\plugins`.
            if parent
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("app"))
                && let Some(zip_root) = parent.parent()
            {
                let bin_plugins = zip_root.join("bin").join("plugins");
                if bin_plugins.is_dir() {
                    return Some(bin_plugins);
                }
                let root_plugins = zip_root.join("plugins");
                if root_plugins.is_dir() {
                    return Some(root_plugins);
                }
            }
        }
        return None;
    }

    if platform.is_linux() {
        // AppImage mount: `$APPDIR/usr/lib/crosspaste/plugins`, `$APPDIR/usr/plugins`, `$APPDIR/plugins`.
        if let Some(dir) = appdir
            && dir.is_absolute()
            && dir.is_dir()
            && is_inside(exe, dir)
        {
            for candidate in [
                dir.join("usr")
                    .join("lib")
                    .join("crosspaste")
                    .join("plugins"),
                dir.join("usr").join("plugins"),
                dir.join("plugins"),
            ] {
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }

        // Standard deb/rpm (`/usr/lib/crosspaste/bin/crosspaste-linux` -> `/usr/lib/crosspaste/plugins`),
        // symlinked `/usr/bin/crosspaste-linux` -> `/usr/lib/crosspaste/plugins`, and
        // portable `.tar.gz` (`<root>/bin/crosspaste-linux` -> `<root>/plugins`).
        if exe_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "bin")
            && let Some(parent) = exe_dir.parent()
        {
            let lib_plugins = parent.join("lib").join("crosspaste").join("plugins");
            if lib_plugins.is_dir() {
                return Some(lib_plugins);
            }
            let sibling_plugins = parent.join("plugins");
            if sibling_plugins.is_dir() {
                return Some(sibling_plugins);
            }
        }

        let direct = exe_dir.join("plugins");
        if direct.is_dir() {
            return Some(direct);
        }

        // Usrmerge fallback (`/bin/crosspaste-linux` -> `/usr/lib/crosspaste/plugins`) without
        // leaking a system install into Cargo `target/` or temporary test directories.
        if exe.starts_with("/usr/") || exe.starts_with("/bin/") {
            let system_dir = Path::new("/usr/lib/crosspaste/plugins");
            if system_dir.is_dir() {
                return Some(system_dir.to_path_buf());
            }
        }
    }

    None
}

/// Exact manifest properties the user reviewed and confirmed in the enable dialog.
///
/// Checked under the repository lock before persisting `enabled = true` so a background reload
/// that replaced the directory with a newer version or changed permissions cannot be silently
/// authorized by a stale dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginEnableApproval {
    pub id: String,
    pub version: String,
    pub runtime: String,
    pub paste_types: Vec<String>,
    pub hosts: Vec<String>,
    pub capabilities: Vec<String>,
}

impl PluginEnableApproval {
    pub fn from_manifest(manifest: &PluginManifest) -> Self {
        Self {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            runtime: manifest.runtime.clone(),
            paste_types: manifest.paste_types.clone(),
            hosts: manifest.hosts.clone(),
            capabilities: manifest.capabilities.clone(),
        }
    }

    pub fn matches(&self, manifest: &PluginManifest) -> bool {
        self.id == manifest.id
            && self.version == manifest.version
            && self.runtime == manifest.runtime
            && self.paste_types == manifest.paste_types
            && self.hosts == manifest.hosts
            && self.capabilities == manifest.capabilities
    }
}

/// Returns `true` when upgrading from persisted `record` to `next` changes the plugin identity or
/// runtime, or expands `capabilities`, `hosts`, `pasteTypes`, or `output` beyond what the user
/// originally approved.
///
/// Legacy v10 rows that did not persist `hosts`, `pasteTypes`, or `output` fail closed whenever
/// `next` declares any non-empty `hosts`/`pasteTypes` or runs as a `process` plugin.
pub fn approval_permissions_expanded(record: &PluginApprovalRecord, next: &PluginManifest) -> bool {
    if record.id != next.id || record.runtime != next.runtime {
        return true;
    }
    let approved_caps: HashSet<&str> = record.capabilities.iter().map(String::as_str).collect();
    if next
        .capabilities
        .iter()
        .any(|cap| !approved_caps.contains(cap.as_str()))
    {
        return true;
    }
    match &record.hosts {
        Some(approved_hosts) => {
            let host_set: HashSet<&str> = approved_hosts.iter().map(String::as_str).collect();
            if next
                .hosts
                .iter()
                .any(|host| !host_set.contains(host.as_str()))
            {
                return true;
            }
        }
        None if !next.hosts.is_empty() => return true,
        None => {}
    }
    match &record.paste_types {
        Some(approved_types) => {
            let type_set: HashSet<&str> = approved_types.iter().map(String::as_str).collect();
            if next
                .paste_types
                .iter()
                .any(|ty| !type_set.contains(ty.as_str()))
            {
                return true;
            }
        }
        None if !next.paste_types.is_empty() => return true,
        None => {}
    }
    if next.is_process() {
        match &record.output {
            Some(approved_output) if approved_output == &next.output => {}
            _ => return true,
        }
    }
    false
}

fn approval_matches_same_version(
    approval: Option<&PluginApprovalRecord>,
    manifest: &PluginManifest,
) -> bool {
    match approval {
        Some(record) => {
            record.id == manifest.id
                && record.version == manifest.version
                && record.runtime == manifest.runtime
                && record.capabilities == manifest.capabilities
                && record.hosts.as_ref().is_none_or(|h| h == &manifest.hosts)
                && record
                    .paste_types
                    .as_ref()
                    .is_none_or(|pt| pt == &manifest.paste_types)
                && record
                    .output
                    .as_ref()
                    .is_none_or(|out| out == &manifest.output)
        }
        // Legacy rows written before v10 have no PluginApprovalEntity row: treat them as approved
        // solely for `runtime: "process"` with no capabilities.
        None => manifest.is_process() && manifest.capabilities.is_empty(),
    }
}

/// Returns `true` when the persisted `PluginStateEntity.source` is allowed to authorize a
/// same-version plugin discovered from `candidate_source`.
///
/// - A `UserInstalled` copy must never silently inherit an approval granted to `AppBundled`
///   (e.g. when switching to an unbundled build or preferring user plugins). Explicit installer
///   upgrades from `AppBundled` -> `UserInstalled` persist `SOURCE_OFFICIAL`, which satisfies
///   this check.
/// - An `AppBundled` copy may match an approval granted to `AppBundled` or `SOURCE_OFFICIAL`,
///   but never an arbitrary hand-installed `SOURCE_LOCAL` plugin.
fn same_version_source_compatible(persisted_source: &str, candidate_source: PluginSource) -> bool {
    match candidate_source {
        PluginSource::UserInstalled => persisted_source != PluginState::SOURCE_APP_BUNDLED,
        PluginSource::AppBundled => matches!(
            persisted_source,
            PluginState::SOURCE_APP_BUNDLED | PluginState::SOURCE_OFFICIAL
        ),
    }
}

fn can_auto_inherit_app_bundled_approval(
    persisted_source: &str,
    approval: Option<&PluginApprovalRecord>,
    previous_version: &str,
    manifest: &PluginManifest,
) -> bool {
    if !matches!(
        persisted_source,
        PluginState::SOURCE_APP_BUNDLED | PluginState::SOURCE_OFFICIAL
    ) {
        return false;
    }
    let Some(record) = approval else {
        return false;
    };
    record.version == previous_version && !approval_permissions_expanded(record, manifest)
}

/// A plugin directory as found on disk, with everything the UI and the menu need to know about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPlugin {
    pub directory: PathBuf,
    pub source: PluginSource,
    /// `None` when `manifest.json` is missing or unreadable; [`Self::problem`] then says why.
    pub manifest: Option<PluginManifest>,
    pub problem: Option<PluginProblem>,
    pub missing_requirements: Vec<String>,
    pub enabled: bool,
}

impl LocalPlugin {
    pub fn is_app_bundled(&self) -> bool {
        self.source == PluginSource::AppBundled
    }

    pub fn is_user_installed(&self) -> bool {
        self.source == PluginSource::UserInstalled
    }

    pub fn is_runnable(&self) -> bool {
        self.enabled && self.problem.is_none() && self.missing_requirements.is_empty()
    }

    pub fn is_process(&self) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(PluginManifest::is_process)
    }

    pub fn is_service(&self) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(PluginManifest::is_service)
    }

    pub fn platform<'a>(&'a self, environment: &PluginEnvironment) -> Option<&'a PluginPlatform> {
        let key = super::compatibility::plugin_platform_key(&environment.platform)?;
        self.manifest.as_ref()?.platforms.get(key)
    }

    pub fn directory_name(&self) -> String {
        self.directory
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.directory.to_string_lossy().into_owned())
    }
}

pub type RequirementChecker = Arc<dyn Fn(&[String]) -> Vec<String> + Send + Sync>;

/// Scans the user plugins directory and optional read-only app-bundled plugins directory into an
/// observable list. Readers (the context menu) only ever see this cached list; disk is touched
/// only by [`Self::reload`].
pub struct PluginRepository {
    environment: PluginEnvironment,
    plugin_state_dao: Arc<PluginStateDao>,
    user_data_path_provider: Arc<UserDataPathProvider>,
    app_bundled_plugins_dir: Option<PathBuf>,
    packaging_channel: PackagingChannel,
    prefer_user_plugins: bool,
    find_missing_requirements: RequirementChecker,
    reload_mutex: Mutex<()>,
    plugins_tx: watch::Sender<Vec<LocalPlugin>>,
}

impl PluginRepository {
    pub fn new(
        environment: PluginEnvironment,
        plugin_state_dao: Arc<PluginStateDao>,
        user_data_path_provider: Arc<UserDataPathProvider>,
    ) -> Self {
        let extra_dirs = plugin_extra_path_dirs(&environment.platform);
        let is_windows = environment.platform.is_windows();
        let checker: RequirementChecker = Arc::new(move |requires| {
            let env: HashMap<String, String> = std::env::vars().collect();
            find_missing_executables(requires, &env, is_windows, &extra_dirs)
        });
        Self::with_requirement_checker(
            environment,
            plugin_state_dao,
            user_data_path_provider,
            checker,
        )
    }

    pub fn with_requirement_checker(
        environment: PluginEnvironment,
        plugin_state_dao: Arc<PluginStateDao>,
        user_data_path_provider: Arc<UserDataPathProvider>,
        find_missing_requirements: RequirementChecker,
    ) -> Self {
        let (plugins_tx, _) = watch::channel(Vec::new());
        Self {
            environment,
            plugin_state_dao,
            user_data_path_provider,
            app_bundled_plugins_dir: None,
            packaging_channel: PackagingChannel::Direct,
            prefer_user_plugins: false,
            find_missing_requirements,
            reload_mutex: Mutex::new(()),
            plugins_tx,
        }
    }

    pub fn with_app_bundled_plugins_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.app_bundled_plugins_dir = dir;
        self
    }

    pub fn with_packaging_channel(mut self, channel: PackagingChannel) -> Self {
        self.packaging_channel = channel;
        self
    }

    pub fn with_prefer_user_plugins(mut self, prefer: bool) -> Self {
        self.prefer_user_plugins = prefer;
        self
    }

    pub fn with_env_prefer_user_plugins(self) -> Self {
        let prefer = env_flag_enabled(std::env::var(PREFER_USER_PLUGINS_ENV).ok().as_deref());
        self.with_prefer_user_plugins(prefer)
    }

    pub fn environment(&self) -> &PluginEnvironment {
        &self.environment
    }

    pub fn plugins_directory(&self) -> PathBuf {
        self.user_data_path_provider.resolve(AppFileType::Plugin)
    }

    pub fn app_bundled_plugins_directory(&self) -> Option<&Path> {
        self.app_bundled_plugins_dir.as_deref()
    }

    pub fn packaging_channel(&self) -> PackagingChannel {
        self.packaging_channel
    }

    pub fn current_plugins(&self) -> Vec<LocalPlugin> {
        self.plugins_tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Vec<LocalPlugin>> {
        self.plugins_tx.subscribe()
    }

    pub async fn reload(&self) -> Vec<LocalPlugin> {
        let _guard = self.reload_mutex.lock().await;
        let dao = self.plugin_state_dao.clone();
        let plugins_dir = self.plugins_directory();
        let app_bundled_dir = self.app_bundled_plugins_dir.clone();
        let packaging_channel = self.packaging_channel;
        let prefer_user_plugins = self.prefer_user_plugins;
        let environment = self.environment.clone();
        let checker = self.find_missing_requirements.clone();

        let scanned = tokio::task::spawn_blocking(move || {
            let states: HashMap<String, PluginState> = dao
                .get_all()
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "Failed to read plugin states from database");
                    Vec::new()
                })
                .into_iter()
                .map(|state| (state.id.clone(), state))
                .collect();
            let approvals: HashMap<String, PluginApprovalRecord> = dao
                .get_all_approvals()
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "Failed to read plugin approvals from database");
                    Vec::new()
                })
                .into_iter()
                .map(|record| (record.id.clone(), record))
                .collect();
            scan_plugins(
                &plugins_dir,
                app_bundled_dir.as_deref(),
                packaging_channel,
                prefer_user_plugins,
                &environment,
                &states,
                &approvals,
                dao.as_ref(),
                checker.as_ref(),
            )
        })
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "Plugin reload worker failed");
            Vec::new()
        });

        let runnable_count = scanned.iter().filter(|p| p.is_runnable()).count();
        tracing::info!(
            "Loaded {} plugins, {} runnable",
            scanned.len(),
            runnable_count
        );
        let _ = self.plugins_tx.send_replace(scanned.clone());
        scanned
    }

    /// Records the user's decision. Enabling binds consent to the approved manifest identity,
    /// version, paste types, and network hosts: a plugin replaced by another version or changed
    /// permissions stays disabled until the user confirms again.
    pub async fn set_enabled(
        &self,
        directory: &Path,
        enabled: bool,
        approval: Option<&PluginEnableApproval>,
    ) -> Vec<LocalPlugin> {
        let _guard = self.reload_mutex.lock().await;
        let current = self.plugins_tx.borrow().clone();
        let Some(plugin) = current.iter().find(|p| p.directory == directory) else {
            return current;
        };
        let Some(manifest) = &plugin.manifest else {
            return current;
        };
        // A duplicate shares its id's state with the first directory; changing it here would toggle that one.
        if matches!(plugin.problem, Some(PluginProblem::DuplicateId(_))) {
            return current;
        }
        // Disabling stays possible so a plugin that broke after being enabled can still be turned off.
        if enabled {
            if plugin.problem.is_some() {
                return current;
            }
            let Some(approval) = approval else {
                tracing::warn!(
                    plugin_id = %manifest.id,
                    "Refusing to enable plugin without explicit manifest approval"
                );
                return current;
            };
            if !approval.matches(manifest) {
                tracing::warn!(
                    plugin_id = %manifest.id,
                    current_version = %manifest.version,
                    approved_id = %approval.id,
                    approved_version = %approval.version,
                    "Refusing to enable plugin because manifest changed after dialog opened"
                );
                return current;
            }
        }

        let plugin_source = plugin.source;
        let plugin_id = manifest.id.clone();
        let plugin_version = manifest.version.clone();
        let approval_record = if enabled {
            let approval = approval.expect("checked above");
            Some(PluginApprovalRecord {
                id: approval.id.clone(),
                version: approval.version.clone(),
                runtime: approval.runtime.clone(),
                capabilities: approval.capabilities.clone(),
                hosts: Some(approval.hosts.clone()),
                paste_types: Some(approval.paste_types.clone()),
                output: Some(manifest.output.clone()),
            })
        } else {
            None
        };
        let dao = self.plugin_state_dao.clone();
        let upsert_result = tokio::task::spawn_blocking(move || {
            let resolved_source = match plugin_source {
                PluginSource::AppBundled => PluginState::SOURCE_APP_BUNDLED.to_owned(),
                PluginSource::UserInstalled => {
                    // Preserve `official` origin when confirming or toggling the exact same
                    // version installed by the official plugin installer so later app-bundled
                    // host upgrades can still inherit approval seamlessly.
                    match dao.get_by_id(&plugin_id)? {
                        Some(existing)
                            if existing.source == PluginState::SOURCE_OFFICIAL
                                && existing.version == plugin_version =>
                        {
                            PluginState::SOURCE_OFFICIAL.to_owned()
                        }
                        _ => PluginState::SOURCE_LOCAL.to_owned(),
                    }
                }
            };
            let state = PluginState {
                id: plugin_id,
                version: plugin_version,
                enabled,
                source: resolved_source,
                installed_at: now_epoch_millis(),
            };
            dao.upsert_with_approval(&state, approval_record.as_ref())
        })
        .await;
        match upsert_result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, "Failed to persist plugin enabled state");
                return current;
            }
            Err(error) => {
                tracing::warn!(%error, "Plugin state worker failed");
                return current;
            }
        }

        let updated: Vec<LocalPlugin> = current
            .into_iter()
            .map(|mut item| {
                if item.directory == directory {
                    item.enabled = enabled;
                }
                item
            })
            .collect();
        let _ = self.plugins_tx.send_replace(updated.clone());
        updated
    }

    /// Persists official-plugin enablement & approval metadata directly into SQLite (used by the
    /// official plugin installer during atomic upgrades/installs right before [`Self::reload`]).
    pub async fn persist_official_state(
        &self,
        id: &str,
        version: &str,
        enabled: bool,
        approval: Option<&PluginEnableApproval>,
        output: Option<&str>,
    ) -> Result<(), String> {
        let _guard = self.reload_mutex.lock().await;
        if enabled && approval.is_none() {
            return Err("cannot persist enabled plugin state without approval".to_owned());
        }
        let state = PluginState {
            id: id.to_owned(),
            version: version.to_owned(),
            enabled,
            source: PluginState::SOURCE_OFFICIAL.to_owned(),
            installed_at: now_epoch_millis(),
        };
        let approval_record = approval.map(|a| PluginApprovalRecord {
            id: a.id.clone(),
            version: a.version.clone(),
            runtime: a.runtime.clone(),
            capabilities: a.capabilities.clone(),
            hosts: Some(a.hosts.clone()),
            paste_types: Some(a.paste_types.clone()),
            output: Some(output.unwrap_or_default().to_owned()),
        });
        let dao = self.plugin_state_dao.clone();
        tokio::task::spawn_blocking(move || {
            dao.upsert_with_approval(&state, approval_record.as_ref())
        })
        .await
        .map_err(|e| format!("plugin state worker failed: {e}"))?
        .map_err(|e| format!("failed to persist plugin state: {e}"))
    }

    /// Removes persisted state & approval rows for an uninstalled plugin id.
    pub async fn delete_plugin_state(&self, id: &str) -> Result<(), String> {
        let _guard = self.reload_mutex.lock().await;
        let dao = self.plugin_state_dao.clone();
        let id_owned = id.to_owned();
        tokio::task::spawn_blocking(move || dao.delete_by_id(&id_owned))
            .await
            .map_err(|e| format!("plugin state worker failed: {e}"))?
            .map_err(|e| format!("failed to delete plugin state: {e}"))
    }
}

struct ScannedCandidate {
    directory: PathBuf,
    source: PluginSource,
    manifest: Option<PluginManifest>,
    problem: Option<PluginProblem>,
}

fn is_same_directory(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(ca), Ok(cb)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return ca == cb;
    }
    false
}

fn scan_directory_root(
    root_dir: &Path,
    source: PluginSource,
    environment: &PluginEnvironment,
) -> Vec<ScannedCandidate> {
    let mut directories: Vec<PathBuf> = match std::fs::read_dir(root_dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                let Some(file_name) = path.file_name() else {
                    return false;
                };
                let Ok(meta) = std::fs::symlink_metadata(path) else {
                    return false;
                };
                if is_symlink_or_reparse_point(&meta) {
                    tracing::warn!(
                        path = %path.display(),
                        "Ignoring symbolic link or reparse point in plugins directory"
                    );
                    return false;
                }
                if !meta.is_dir() {
                    return false;
                }
                if !is_valid_plugin_directory_name(file_name) {
                    tracing::warn!(
                        name = %file_name.to_string_lossy(),
                        "Ignoring hidden or abnormal plugin directory"
                    );
                    return false;
                }
                true
            })
            .collect(),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, dir = %root_dir.display(), "Failed to list plugins directory");
            }
            Vec::new()
        }
    };
    directories.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

    let mut seen_ids = HashSet::new();
    let platform_key = super::compatibility::plugin_platform_key(&environment.platform);
    directories
        .into_iter()
        .map(|directory| {
            let manifest = match read_manifest(&directory) {
                Ok(manifest) => manifest,
                Err(detail) => {
                    return ScannedCandidate {
                        directory,
                        source,
                        manifest: None,
                        problem: Some(PluginProblem::InvalidManifest(detail)),
                    };
                }
            };
            let allow_bundle_parent_traversal =
                allows_macos_bundle_parent_traversal(&directory, source);
            let mut problem = if !seen_ids.insert(manifest.id.clone()) {
                Some(PluginProblem::DuplicateId(manifest.id.clone()))
            } else {
                check_plugin_compatibility_for_source(
                    &manifest,
                    environment,
                    allow_bundle_parent_traversal,
                )
            };
            if problem.is_none()
                && let Some(key) = platform_key
                && let Some(platform) = manifest.platforms.get(key)
                && let Err(reason) =
                    validate_plugin_command_boundary(&directory, &platform.command, source)
            {
                problem = Some(PluginProblem::InvalidManifest(reason));
            }
            ScannedCandidate {
                directory,
                source,
                manifest: Some(manifest),
                problem,
            }
        })
        .collect()
}

fn should_prefer_user_over_bundled(
    user: &ScannedCandidate,
    bundled: &ScannedCandidate,
    packaging_channel: PackagingChannel,
    prefer_user_plugins: bool,
) -> bool {
    // Microsoft Store (MSIX) builds always run the Store-packaged bundled plugin and never let a
    // user-directory copy shadow or hot-replace it.
    if packaging_channel.is_store_managed() {
        return false;
    }
    if bundled.problem.is_some() && user.problem.is_none() {
        return true;
    }
    if user.problem.is_some() && bundled.problem.is_none() {
        return false;
    }
    if prefer_user_plugins {
        return true;
    }
    match (&user.manifest, &bundled.manifest) {
        (Some(u), Some(b)) => is_newer_plugin_version(&u.version, &b.version),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_plugins(
    plugins_dir: &Path,
    app_bundled_dir: Option<&Path>,
    packaging_channel: PackagingChannel,
    prefer_user_plugins: bool,
    environment: &PluginEnvironment,
    states: &HashMap<String, PluginState>,
    approvals: &HashMap<String, PluginApprovalRecord>,
    dao: &PluginStateDao,
    find_missing_requirements: &(dyn Fn(&[String]) -> Vec<String> + Send + Sync),
) -> Vec<LocalPlugin> {
    let mut user_candidates =
        scan_directory_root(plugins_dir, PluginSource::UserInstalled, environment);
    let mut bundled_candidates = match app_bundled_dir {
        Some(dir) if !is_same_directory(dir, plugins_dir) => {
            scan_directory_root(dir, PluginSource::AppBundled, environment)
        }
        _ => Vec::new(),
    };

    // Arbitrate same-ID collisions between user-installed and app-bundled directories without
    // emitting false `DuplicateId` errors.
    let mut bundled_canonical_by_id: HashMap<String, usize> = HashMap::new();
    for (idx, candidate) in bundled_candidates.iter().enumerate() {
        if !matches!(candidate.problem, Some(PluginProblem::DuplicateId(_)))
            && let Some(manifest) = &candidate.manifest
        {
            bundled_canonical_by_id.insert(manifest.id.clone(), idx);
        }
    }

    let mut drop_user_indices = HashSet::new();
    let mut drop_bundled_indices = HashSet::new();
    for (user_idx, user) in user_candidates.iter().enumerate() {
        if matches!(user.problem, Some(PluginProblem::DuplicateId(_))) {
            continue;
        }
        let Some(manifest) = &user.manifest else {
            continue;
        };
        let Some(&bundled_idx) = bundled_canonical_by_id.get(&manifest.id) else {
            continue;
        };
        let bundled = &bundled_candidates[bundled_idx];
        if should_prefer_user_over_bundled(user, bundled, packaging_channel, prefer_user_plugins) {
            drop_bundled_indices.insert(bundled_idx);
        } else {
            drop_user_indices.insert(user_idx);
        }
    }

    let mut combined: Vec<ScannedCandidate> = Vec::with_capacity(
        user_candidates.len() + bundled_candidates.len()
            - drop_user_indices.len()
            - drop_bundled_indices.len(),
    );
    for (idx, candidate) in user_candidates.drain(..).enumerate() {
        if !drop_user_indices.contains(&idx) {
            combined.push(candidate);
        }
    }
    for (idx, candidate) in bundled_candidates.drain(..).enumerate() {
        if !drop_bundled_indices.contains(&idx) {
            combined.push(candidate);
        }
    }

    combined.sort_by(|a, b| {
        a.directory
            .file_name()
            .cmp(&b.directory.file_name())
            .then_with(|| a.directory.cmp(&b.directory))
    });

    combined
        .into_iter()
        .map(|candidate| {
            let ScannedCandidate {
                directory,
                source,
                manifest,
                problem,
            } = candidate;
            let Some(manifest) = manifest else {
                return LocalPlugin {
                    directory,
                    source,
                    manifest: None,
                    problem,
                    missing_requirements: Vec::new(),
                    enabled: false,
                };
            };

            let enabled = if matches!(problem, Some(PluginProblem::DuplicateId(_))) {
                false
            } else if let Some(state) = states.get(&manifest.id) {
                if !state.enabled {
                    false
                } else if state.version == manifest.version {
                    same_version_source_compatible(&state.source, source)
                        && approval_matches_same_version(approvals.get(&manifest.id), &manifest)
                } else if source == PluginSource::AppBundled
                    && problem.is_none()
                    && is_newer_plugin_version(&manifest.version, &state.version)
                    && can_auto_inherit_app_bundled_approval(
                        &state.source,
                        approvals.get(&manifest.id),
                        &state.version,
                        &manifest,
                    )
                {
                    let upgraded_state = PluginState {
                        id: manifest.id.clone(),
                        version: manifest.version.clone(),
                        enabled: true,
                        source: PluginState::SOURCE_APP_BUNDLED.to_owned(),
                        installed_at: now_epoch_millis(),
                    };
                    let upgraded_approval = PluginApprovalRecord {
                        id: manifest.id.clone(),
                        version: manifest.version.clone(),
                        runtime: manifest.runtime.clone(),
                        capabilities: manifest.capabilities.clone(),
                        hosts: Some(manifest.hosts.clone()),
                        paste_types: Some(manifest.paste_types.clone()),
                        output: Some(manifest.output.clone()),
                    };
                    match dao.upsert_with_approval(&upgraded_state, Some(&upgraded_approval)) {
                        Ok(()) => {
                            tracing::info!(
                                plugin_id = %manifest.id,
                                previous_version = %state.version,
                                new_version = %manifest.version,
                                "Auto-inherited approval across app-bundled plugin upgrade"
                            );
                            true
                        }
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                plugin_id = %manifest.id,
                                "Failed to persist upgraded app-bundled plugin approval; disabling"
                            );
                            false
                        }
                    }
                } else {
                    false
                }
            } else {
                false
            };

            let mut plugin = LocalPlugin {
                directory,
                source,
                manifest: Some(manifest),
                problem: problem.clone(),
                missing_requirements: Vec::new(),
                enabled,
            };
            if problem.is_none()
                && let Some(platform) = plugin.platform(environment)
            {
                let mut seen_missing = HashSet::new();
                let missing = find_missing_requirements(&platform.requires)
                    .into_iter()
                    .filter(|req| seen_missing.insert(req.clone()))
                    .collect();
                plugin.missing_requirements = missing;
            }
            plugin
        })
        .collect()
}

fn is_valid_plugin_directory_name(name: &std::ffi::OsStr) -> bool {
    let Some(text) = name.to_str() else {
        return false;
    };
    !text.is_empty() && !text.starts_with('.') && !text.chars().any(char::is_control)
}

fn read_manifest(directory: &Path) -> Result<PluginManifest, String> {
    let path = directory.join(MANIFEST_FILE_NAME);
    let text =
        crosspaste_core::file_utils::read_regular_file_to_string_bounded(&path, MAX_MANIFEST_BYTES)
            .map_err(|error| error.to_string())?;
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use crosspaste_core::platform::Platform;
    use crosspaste_storage::Database;

    use super::*;
    use crate::compatibility::RUNTIME_PROCESS;

    fn test_env() -> PluginEnvironment {
        PluginEnvironment {
            platform: Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            app_version: "2.3.0".to_owned(),
            runtimes: HashSet::from([RUNTIME_PROCESS.to_owned()]),
        }
    }

    fn write_plugin(
        plugins_dir: &Path,
        dir_name: &str,
        id: &str,
        version: &str,
        requires: &[&str],
        platform_key: &str,
    ) {
        let dir = plugins_dir.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        let req_json = requires
            .iter()
            .map(|r| format!("\"{r}\""))
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{
              "id": "{id}", "version": "{version}", "name": {{ "en": "{dir_name}" }},
              "pasteTypes": ["text"], "runtime": "process", "output": "replaceClipboard",
              "platforms": {{ "{platform_key}": {{ "command": ["/bin/sh", "run.sh"], "requires": [{req_json}] }} }}
            }}"#
        );
        std::fs::write(dir.join(MANIFEST_FILE_NAME), json).unwrap();
    }

    fn make_repo(
        storage_root: &Path,
        dao: Arc<PluginStateDao>,
        checker: RequirementChecker,
    ) -> PluginRepository {
        let provider = Arc::new(UserDataPathProvider::new(storage_root.to_path_buf()));
        PluginRepository::with_requirement_checker(test_env(), dao, provider, checker)
    }

    #[tokio::test]
    async fn scans_plugin_directories_in_name_order_and_reports_broken_ones() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(
            &plugins_dir,
            "b-plugin",
            "com.example.b",
            "1.0.0",
            &[],
            "macos",
        );
        write_plugin(
            &plugins_dir,
            "a-plugin",
            "com.example.a",
            "1.0.0",
            &[],
            "macos",
        );
        std::fs::create_dir_all(plugins_dir.join("no-manifest")).unwrap();
        std::fs::write(plugins_dir.join("stray-file.txt"), "x").unwrap();

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao, Arc::new(|_| Vec::new()));
        let plugins = repo.reload().await;

        let names: Vec<String> = plugins.iter().map(LocalPlugin::directory_name).collect();
        assert_eq!(names, vec!["a-plugin", "b-plugin", "no-manifest"]);
        assert_eq!(plugins[0].problem, None);
        assert!(!plugins[0].is_runnable(), "plugins start disabled");
        assert!(plugins[2].manifest.is_none());
        assert!(matches!(
            plugins[2].problem,
            Some(PluginProblem::InvalidManifest(_))
        ));
    }

    #[tokio::test]
    async fn duplicate_ids_keep_the_first_directory() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(&plugins_dir, "a", "com.example.same", "1.0.0", &[], "macos");
        write_plugin(&plugins_dir, "b", "com.example.same", "1.0.0", &[], "macos");

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao, Arc::new(|_| Vec::new()));
        let plugins = repo.reload().await;

        assert_eq!(plugins[0].problem, None);
        assert_eq!(
            plugins[1].problem,
            Some(PluginProblem::DuplicateId("com.example.same".to_owned()))
        );
    }

    #[tokio::test]
    async fn missing_requirements_block_running_but_not_enabling() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(
            &plugins_dir,
            "needs-jq",
            "com.example.jq",
            "1.0.0",
            &["jq", "curl"],
            "macos",
        );

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(
            dir.path(),
            dao,
            Arc::new(|reqs| {
                reqs.iter()
                    .filter(|r| r.as_str() == "jq")
                    .cloned()
                    .collect()
            }),
        );
        repo.reload().await;
        let plugin = repo.current_plugins().pop().unwrap();
        let approval = PluginEnableApproval::from_manifest(plugin.manifest.as_ref().unwrap());
        let updated = repo
            .set_enabled(&plugin.directory, true, Some(&approval))
            .await;

        assert_eq!(updated[0].missing_requirements, vec!["jq"]);
        assert!(updated[0].enabled);
        assert!(!updated[0].is_runnable());
    }

    #[tokio::test]
    async fn enabled_state_persists_and_is_bound_to_approved_version() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(&plugins_dir, "p", "com.example.p", "1.0.0", &[], "macos");

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao.clone(), Arc::new(|_| Vec::new()));
        repo.reload().await;
        let p = repo.current_plugins()[0].clone();
        let approval_v1 = PluginEnableApproval::from_manifest(p.manifest.as_ref().unwrap());
        repo.set_enabled(&p.directory, true, Some(&approval_v1))
            .await;
        assert!(repo.current_plugins()[0].is_runnable());

        let reopened = make_repo(dir.path(), dao.clone(), Arc::new(|_| Vec::new()));
        reopened.reload().await;
        assert!(reopened.current_plugins()[0].is_runnable());

        write_plugin(&plugins_dir, "p", "com.example.p", "1.1.0", &[], "macos");
        reopened.reload().await;
        assert!(
            !reopened.current_plugins()[0].enabled,
            "a new version needs a new confirmation"
        );

        let p_v2 = reopened.current_plugins()[0].clone();
        let approval_v2 = PluginEnableApproval::from_manifest(p_v2.manifest.as_ref().unwrap());
        reopened
            .set_enabled(&p_v2.directory, true, Some(&approval_v2))
            .await;
        reopened.reload().await;
        assert!(reopened.current_plugins()[0].is_runnable());
    }

    #[tokio::test]
    async fn stale_approval_cannot_enable_updated_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(&plugins_dir, "p", "com.example.p", "1.0.0", &[], "macos");

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao.clone(), Arc::new(|_| Vec::new()));
        repo.reload().await;
        let initial = repo.current_plugins()[0].clone();
        let stale_approval =
            PluginEnableApproval::from_manifest(initial.manifest.as_ref().unwrap());

        // Replace on disk with a newer version and reload before the user confirms the stale dialog.
        write_plugin(&plugins_dir, "p", "com.example.p", "2.0.0", &[], "macos");
        repo.reload().await;

        let after = repo
            .set_enabled(&initial.directory, true, Some(&stale_approval))
            .await;
        assert!(!after[0].enabled);
        assert!(!after[0].is_runnable());
        assert!(dao.get_all().unwrap().is_empty());

        // Missing approval is also refused.
        let after_none = repo.set_enabled(&initial.directory, true, None).await;
        assert!(!after_none[0].enabled);
        assert!(dao.get_all().unwrap().is_empty());
    }

    #[tokio::test]
    async fn set_enabled_refuses_plugins_with_problems() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(&plugins_dir, "a", "com.example.same", "1.0.0", &[], "macos");
        write_plugin(&plugins_dir, "b", "com.example.same", "1.0.0", &[], "macos");

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao.clone(), Arc::new(|_| Vec::new()));
        repo.reload().await;

        let dup = repo.current_plugins()[1].clone();
        let approval = PluginEnableApproval::from_manifest(dup.manifest.as_ref().unwrap());
        assert_eq!(
            dup.problem,
            Some(PluginProblem::DuplicateId("com.example.same".to_owned()))
        );
        repo.set_enabled(&dup.directory, true, Some(&approval))
            .await;
        assert!(!repo.current_plugins()[1].enabled);
        assert!(dao.get_all().unwrap().is_empty());
    }

    #[tokio::test]
    async fn plugin_that_broke_after_being_enabled_can_still_be_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(&plugins_dir, "p", "com.example.p", "1.0.0", &[], "macos");

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao.clone(), Arc::new(|_| Vec::new()));
        repo.reload().await;
        let p = repo.current_plugins()[0].clone();
        let approval = PluginEnableApproval::from_manifest(p.manifest.as_ref().unwrap());
        repo.set_enabled(&p.directory, true, Some(&approval)).await;

        write_plugin(&plugins_dir, "p", "com.example.p", "1.0.0", &[], "linux");
        repo.reload().await;
        let broken = repo.current_plugins()[0].clone();
        assert!(matches!(
            broken.problem,
            Some(PluginProblem::UnsupportedPlatform(_))
        ));
        assert!(broken.enabled);

        repo.set_enabled(&broken.directory, false, None).await;
        assert!(!repo.current_plugins()[0].enabled);
        assert!(!dao.get_all().unwrap()[0].enabled);
    }

    #[tokio::test]
    async fn disabling_a_duplicate_leaves_first_plugin_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(&plugins_dir, "a", "com.example.same", "1.0.0", &[], "macos");

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao.clone(), Arc::new(|_| Vec::new()));
        repo.reload().await;
        let a = repo.current_plugins()[0].clone();
        let approval = PluginEnableApproval::from_manifest(a.manifest.as_ref().unwrap());
        repo.set_enabled(&a.directory, true, Some(&approval)).await;

        write_plugin(&plugins_dir, "b", "com.example.same", "1.0.0", &[], "macos");
        repo.reload().await;
        let b_dir = repo.current_plugins()[1].directory.clone();
        repo.set_enabled(&b_dir, false, None).await;

        assert!(repo.current_plugins()[0].is_runnable());
        assert!(dao.get_all().unwrap()[0].enabled);
    }

    #[tokio::test]
    async fn missing_requirements_are_deduplicated() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(
            &plugins_dir,
            "dup-reqs",
            "com.example.dup",
            "1.0.0",
            &["jq", "curl", "jq"],
            "macos",
        );

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(
            dir.path(),
            dao,
            Arc::new(|reqs| {
                reqs.iter()
                    .filter(|r| r.as_str() == "jq")
                    .cloned()
                    .collect()
            }),
        );
        repo.reload().await;
        assert_eq!(repo.current_plugins()[0].missing_requirements, vec!["jq"]);
    }

    #[tokio::test]
    async fn approval_rejects_runtime_or_capability_escalation() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        let plugin_dir = plugins_dir.join("mouse");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let manifest_v1 = r#"{
          "id": "com.crosspaste.mouse", "version": "1.0.0", "name": { "en": "Mouse" },
          "runtime": "service", "capabilities": ["devices.read"],
          "platforms": { "macos": { "command": ["/bin/sh", "run.sh"] } }
        }"#;
        std::fs::write(plugin_dir.join(MANIFEST_FILE_NAME), manifest_v1).unwrap();

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            "3.0.0",
        );
        let repo = PluginRepository::with_requirement_checker(
            env,
            dao.clone(),
            provider,
            Arc::new(|_| Vec::new()),
        );
        repo.reload().await;
        let initial = repo.current_plugins()[0].clone();
        let approved = PluginEnableApproval::from_manifest(initial.manifest.as_ref().unwrap());

        let mut wrong_runtime = approved.clone();
        wrong_runtime.runtime = crate::manifest::RUNTIME_PROCESS.to_owned();
        repo.set_enabled(&plugin_dir, true, Some(&wrong_runtime))
            .await;
        assert!(!repo.current_plugins()[0].enabled);

        // Silently add `peer.psk` while keeping the same version on disk.
        let manifest_escalated = r#"{
          "id": "com.crosspaste.mouse", "version": "1.0.0", "name": { "en": "Mouse" },
          "runtime": "service", "capabilities": ["devices.read", "peer.psk"],
          "platforms": { "macos": { "command": ["/bin/sh", "run.sh"] } }
        }"#;
        std::fs::write(plugin_dir.join(MANIFEST_FILE_NAME), manifest_escalated).unwrap();
        repo.reload().await;
        repo.set_enabled(&plugin_dir, true, Some(&approved)).await;
        assert!(!repo.current_plugins()[0].enabled);
        assert!(dao.get_all().unwrap().is_empty());
    }

    #[tokio::test]
    async fn reload_disables_enabled_plugin_when_same_version_changes_runtime_or_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        let plugin_dir = plugins_dir.join("mouse");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let manifest_v1 = r#"{
          "id": "com.crosspaste.mouse", "version": "1.0.0", "name": { "en": "Mouse" },
          "runtime": "service", "capabilities": ["devices.read"],
          "platforms": { "macos": { "command": ["/bin/sh", "run.sh"] } }
        }"#;
        std::fs::write(plugin_dir.join(MANIFEST_FILE_NAME), manifest_v1).unwrap();

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            "3.0.0",
        );
        let repo = PluginRepository::with_requirement_checker(
            env.clone(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        );
        repo.reload().await;
        let approval = PluginEnableApproval::from_manifest(
            repo.current_plugins()[0].manifest.as_ref().unwrap(),
        );
        repo.set_enabled(&plugin_dir, true, Some(&approval)).await;
        assert!(repo.current_plugins()[0].is_runnable());

        // Same version on disk silently escalates capabilities -> reload & restart must disable it.
        let manifest_escalated = r#"{
          "id": "com.crosspaste.mouse", "version": "1.0.0", "name": { "en": "Mouse" },
          "runtime": "service", "capabilities": ["devices.read", "peer.psk"],
          "platforms": { "macos": { "command": ["/bin/sh", "run.sh"] } }
        }"#;
        std::fs::write(plugin_dir.join(MANIFEST_FILE_NAME), manifest_escalated).unwrap();
        let reloaded = repo.reload().await;
        assert!(!reloaded[0].enabled);
        assert!(!reloaded[0].is_runnable());

        let reopened = PluginRepository::with_requirement_checker(
            env.clone(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        );
        assert!(!reopened.reload().await[0].enabled);

        // Legacy v9 row without PluginApprovalEntity stays enabled only for process + empty caps.
        let legacy_dir = plugins_dir.join("legacy");
        std::fs::create_dir_all(&legacy_dir).unwrap();
        let legacy_process = r#"{
          "id": "com.example.legacy", "version": "1.0.0", "name": { "en": "Legacy" },
          "pasteTypes": ["text"], "runtime": "process", "output": "notification",
          "platforms": { "macos": { "command": ["/bin/sh", "run.sh"] } }
        }"#;
        std::fs::write(legacy_dir.join(MANIFEST_FILE_NAME), legacy_process).unwrap();
        dao.upsert(&PluginState {
            id: "com.example.legacy".into(),
            version: "1.0.0".into(),
            enabled: true,
            source: PluginState::SOURCE_LOCAL.into(),
            installed_at: 1,
        })
        .unwrap();
        let loaded_legacy = reopened.reload().await;
        let leg = loaded_legacy
            .iter()
            .find(|p| p.directory == legacy_dir)
            .unwrap();
        assert!(leg.enabled);

        let legacy_swapped_to_service = r#"{
          "id": "com.example.legacy", "version": "1.0.0", "name": { "en": "Legacy" },
          "runtime": "service", "capabilities": ["devices.read"],
          "platforms": { "macos": { "command": ["/bin/sh", "run.sh"] } }
        }"#;
        std::fs::write(
            legacy_dir.join(MANIFEST_FILE_NAME),
            legacy_swapped_to_service,
        )
        .unwrap();
        let reloaded_legacy = reopened.reload().await;
        let leg_after = reloaded_legacy
            .iter()
            .find(|p| p.directory == legacy_dir)
            .unwrap();
        assert!(!leg_after.enabled);
    }

    #[test]
    fn resolves_app_bundled_plugins_dir_for_all_desktop_packaging_layouts() {
        let tmp = tempfile::tempdir().unwrap();

        // Explicit env override takes precedence; empty string disables discovery.
        let mac_platform = Platform {
            name: Platform::MACOS.to_owned(),
            arch: "aarch64".to_owned(),
            bit_mode: 64,
            version: "15".to_owned(),
        };
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &mac_platform,
                None,
                Some("/custom/bundled/plugins"),
                None,
            ),
            Some(PathBuf::from("/custom/bundled/plugins"))
        );
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(&mac_platform, None, Some("   "), None),
            None
        );

        // macOS .app bundle (GUI exe + bundled CLI exe)
        let mac_contents = tmp.path().join("CrossPaste.app/Contents");
        let mac_plugins = mac_contents.join("Resources/plugins");
        std::fs::create_dir_all(mac_contents.join("MacOS")).unwrap();
        std::fs::create_dir_all(mac_contents.join("Resources/bin")).unwrap();
        std::fs::create_dir_all(&mac_plugins).unwrap();
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &mac_platform,
                Some(&mac_contents.join("MacOS/CrossPaste")),
                None,
                None,
            ),
            Some(mac_plugins.clone())
        );
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &mac_platform,
                Some(&mac_contents.join("Resources/bin/crosspaste-cli")),
                None,
                None,
            ),
            Some(mac_plugins)
        );

        // Windows Inno Setup / MSIX (`<InstallDir>\CrossPaste.exe` + `<InstallDir>\plugins\`)
        let win_platform = Platform {
            name: Platform::WINDOWS.to_owned(),
            arch: "x86_64".to_owned(),
            bit_mode: 64,
            version: "11".to_owned(),
        };
        let win_install = tmp.path().join("win-inno");
        let win_plugins = win_install.join("plugins");
        std::fs::create_dir_all(win_install.join("bin")).unwrap();
        std::fs::create_dir_all(&win_plugins).unwrap();
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &win_platform,
                Some(&win_install.join("CrossPaste.exe")),
                None,
                None,
            ),
            Some(win_plugins.clone())
        );
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &win_platform,
                Some(&win_install.join("bin/crosspaste-cli.exe")),
                None,
                None,
            ),
            Some(win_plugins)
        );

        // Windows Portable ZIP (`<ZipRoot>\bin\CrossPaste.exe` + `<ZipRoot>\bin\plugins\`,
        // CLI at `<ZipRoot>\app\bin\crosspaste-cli.exe`)
        let win_portable = tmp.path().join("win-portable");
        let win_portable_plugins = win_portable.join("bin/plugins");
        std::fs::create_dir_all(&win_portable_plugins).unwrap();
        std::fs::create_dir_all(win_portable.join("app/bin")).unwrap();
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &win_platform,
                Some(&win_portable.join("bin/CrossPaste.exe")),
                None,
                None,
            ),
            Some(win_portable_plugins.clone())
        );
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &win_platform,
                Some(&win_portable.join("app/bin/crosspaste-cli.exe")),
                None,
                None,
            ),
            Some(win_portable_plugins)
        );

        // Linux deb/rpm (`/usr/lib/crosspaste/bin/crosspaste-linux` -> `/usr/lib/crosspaste/plugins`)
        let linux_platform = Platform {
            name: Platform::LINUX.to_owned(),
            arch: "x86_64".to_owned(),
            bit_mode: 64,
            version: "6.8".to_owned(),
        };
        let linux_pkg = tmp.path().join("linux-pkg/usr/lib/crosspaste");
        let linux_pkg_plugins = linux_pkg.join("plugins");
        std::fs::create_dir_all(linux_pkg.join("bin")).unwrap();
        std::fs::create_dir_all(&linux_pkg_plugins).unwrap();
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &linux_platform,
                Some(&linux_pkg.join("bin/crosspaste-linux")),
                None,
                None,
            ),
            Some(linux_pkg_plugins)
        );

        // Linux AppImage (`$APPDIR/usr/bin/crosspaste-linux` -> `$APPDIR/usr/lib/crosspaste/plugins`)
        let appdir = tmp.path().join("CrossPaste.AppDir");
        let appimage_plugins = appdir.join("usr/lib/crosspaste/plugins");
        std::fs::create_dir_all(appdir.join("usr/bin")).unwrap();
        std::fs::create_dir_all(&appimage_plugins).unwrap();
        assert_eq!(
            resolve_app_bundled_plugins_dir_from(
                &linux_platform,
                Some(&appdir.join("usr/bin/crosspaste-linux")),
                None,
                Some(&appdir),
            ),
            Some(appimage_plugins)
        );
    }

    #[test]
    fn packaging_channel_detects_msstore_env_and_msix_identity() {
        assert_eq!(
            PackagingChannel::detect_with(None, false),
            PackagingChannel::Direct
        );
        assert_eq!(
            PackagingChannel::detect_with(None, true),
            PackagingChannel::MicrosoftStore
        );
        assert_eq!(
            PackagingChannel::detect_with(Some("msstore"), false),
            PackagingChannel::MicrosoftStore
        );
        assert_eq!(
            PackagingChannel::detect_with(Some("MSIX"), false),
            PackagingChannel::MicrosoftStore
        );
        assert_eq!(
            PackagingChannel::detect_with(Some("direct"), true),
            PackagingChannel::Direct
        );
        assert!(PackagingChannel::Direct.allows_remote_plugin_downloads());
        assert!(!PackagingChannel::MicrosoftStore.allows_remote_plugin_downloads());

        // In-package `packaging-channel.txt` marker injected by package-msix.ps1 must also force
        // MicrosoftStore channel for both `CrossPaste.exe` and `bin/crosspaste-cli.exe`.
        let tmp = tempfile::tempdir().unwrap();
        let pkg_root = tmp.path().join("msix-root");
        let cli_dir = pkg_root.join("bin");
        std::fs::create_dir_all(&cli_dir).unwrap();
        let gui_exe = pkg_root.join("CrossPaste.exe");
        let cli_exe = cli_dir.join("crosspaste-cli.exe");
        std::fs::write(&gui_exe, b"").unwrap();
        std::fs::write(&cli_exe, b"").unwrap();
        assert_eq!(
            PackagingChannel::detect_with_exe(None, false, Some(&gui_exe)),
            PackagingChannel::Direct
        );
        std::fs::write(
            pkg_root.join(crosspaste_platform::packaging::PACKAGING_CHANNEL_MARKER_FILE),
            "msstore\n",
        )
        .unwrap();
        assert_eq!(
            PackagingChannel::detect_with_exe(None, false, Some(&gui_exe)),
            PackagingChannel::MicrosoftStore
        );
        assert_eq!(
            PackagingChannel::detect_with_exe(None, false, Some(&cli_exe)),
            PackagingChannel::MicrosoftStore
        );
        // Explicit `direct` env override still works for local diagnostics.
        assert_eq!(
            PackagingChannel::detect_with_exe(Some("direct"), false, Some(&gui_exe)),
            PackagingChannel::Direct
        );
    }

    fn write_service_plugin(
        root: &Path,
        dir_name: &str,
        id: &str,
        version: &str,
        capabilities: &[&str],
        hosts: &[&str],
        command: &[&str],
    ) -> PathBuf {
        let dir = root.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        let caps_json = capabilities
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(",");
        let hosts_json = hosts
            .iter()
            .map(|h| format!("\"{h}\""))
            .collect::<Vec<_>>()
            .join(",");
        let cmd_json = command
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{
              "id": "{id}",
              "version": "{version}",
              "name": {{ "en": "CrossMouse" }},
              "runtime": "service",
              "capabilities": [{caps_json}],
              "hosts": [{hosts_json}],
              "platforms": {{ "macos": {{ "command": [{cmd_json}] }} }}
            }}"#
        );
        std::fs::write(dir.join(MANIFEST_FILE_NAME), json).unwrap();
        dir
    }

    fn desktop_mac_env() -> PluginEnvironment {
        PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            "3.0.1",
        )
    }

    #[tokio::test]
    async fn arbitrates_same_id_across_app_bundled_and_user_directories_without_duplicate_id() {
        let dir = tempfile::tempdir().unwrap();
        let user_plugins_dir = dir.path().join("plugins");
        let bundled_dir = dir.path().join("CrossPaste.app/Contents/Resources/plugins");

        let bundled_mouse = write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.0",
            &["devices.read"],
            &[],
            &["../../../Helpers/CrossMouse.app/Contents/MacOS/crossmouse"],
        );
        let user_mouse = write_service_plugin(
            &user_plugins_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.0",
            &["devices.read"],
            &[],
            &["./CrossMouse.app/Contents/MacOS/crossmouse"],
        );

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));

        // Equal version in Direct channel -> AppBundled wins cleanly, zero DuplicateId.
        let repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir.clone()));
        let plugins = repo.reload().await;
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].source, PluginSource::AppBundled);
        assert_eq!(plugins[0].directory, bundled_mouse);
        assert_eq!(plugins[0].problem, None);

        // Developer override flag prefers UserInstalled even at equal version in Direct mode.
        let dev_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir.clone()))
        .with_prefer_user_plugins(true);
        let dev_plugins = dev_repo.reload().await;
        assert_eq!(dev_plugins.len(), 1);
        assert_eq!(dev_plugins[0].source, PluginSource::UserInstalled);
        assert_eq!(dev_plugins[0].directory, user_mouse);

        // Higher version in user dir -> UserInstalled wins in Direct mode.
        write_service_plugin(
            &user_plugins_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.2.0",
            &["devices.read"],
            &[],
            &["./CrossMouse.app/Contents/MacOS/crossmouse"],
        );
        let upgraded_user_plugins = repo.reload().await;
        assert_eq!(upgraded_user_plugins.len(), 1);
        assert_eq!(upgraded_user_plugins[0].source, PluginSource::UserInstalled);
        assert_eq!(
            upgraded_user_plugins[0]
                .manifest
                .as_ref()
                .map(|m| m.version.as_str()),
            Some("0.2.0")
        );

        // Microsoft Store channel ALWAYS prefers AppBundled even when user dir has a higher version.
        let store_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao,
            provider,
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir))
        .with_packaging_channel(PackagingChannel::MicrosoftStore)
        .with_prefer_user_plugins(true);
        let store_plugins = store_repo.reload().await;
        assert_eq!(store_plugins.len(), 1);
        assert_eq!(store_plugins[0].source, PluginSource::AppBundled);
        assert_eq!(store_plugins[0].directory, bundled_mouse);
        assert_eq!(
            store_plugins[0]
                .manifest
                .as_ref()
                .map(|m| m.version.as_str()),
            Some("0.1.0")
        );
    }

    #[tokio::test]
    async fn app_bundled_upgrade_auto_inherits_approval_without_expansion_and_fails_closed_on_escalation()
     {
        let dir = tempfile::tempdir().unwrap();
        let bundled_dir = dir.path().join("bundled");
        let mouse_dir = write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.0",
            &["devices.read", "peer.psk"],
            &["api.crosspastecloud.com"],
            &["/bin/sh", "run.sh"],
        );

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir.clone()));

        let initial = repo.reload().await;
        assert_eq!(initial.len(), 1);
        assert!(initial[0].is_app_bundled());
        assert!(!initial[0].enabled, "app-bundled plugins start disabled");

        let approval = PluginEnableApproval::from_manifest(initial[0].manifest.as_ref().unwrap());
        repo.set_enabled(&mouse_dir, true, Some(&approval)).await;
        assert!(repo.current_plugins()[0].enabled);

        // Simulate CrossPaste upgrade bumping bundled CrossMouse 0.1.0 -> 0.1.1 with narrowed hosts
        // and unchanged capabilities: must stay enabled AND advance persisted SQLite version.
        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.1",
            &["devices.read", "peer.psk"],
            &[],
            &["/bin/sh", "run.sh"],
        );
        let after_patch = repo.reload().await;
        assert!(
            after_patch[0].enabled,
            "non-escalating app-bundled upgrade must remain enabled"
        );
        let persisted_state = dao.get_all().unwrap();
        assert_eq!(persisted_state[0].version, "0.1.1");
        assert!(persisted_state[0].enabled);
        let persisted_approval = dao.get_all_approvals().unwrap();
        assert_eq!(persisted_approval[0].version, "0.1.1");
        assert_eq!(persisted_approval[0].hosts, Some(Vec::new()));

        // Re-adding a previously dropped host in 0.1.2 counts as host expansion -> fail closed!
        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.2",
            &["devices.read", "peer.psk"],
            &["api.crosspastecloud.com"],
            &["/bin/sh", "run.sh"],
        );
        let after_host_escalation = repo.reload().await;
        assert!(
            !after_host_escalation[0].enabled,
            "adding a network host on upgrade must fail closed and require re-approval"
        );

        // User re-approves 0.1.2, then 0.2.0 adds a new capability -> fail closed!
        let approval_012 = PluginEnableApproval::from_manifest(
            after_host_escalation[0].manifest.as_ref().unwrap(),
        );
        repo.set_enabled(&mouse_dir, true, Some(&approval_012))
            .await;
        assert!(repo.current_plugins()[0].enabled);

        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.2.0",
            &["devices.read", "peer.psk", "account.read"],
            &["api.crosspastecloud.com"],
            &["/bin/sh", "run.sh"],
        );
        let after_cap_escalation = repo.reload().await;
        assert!(
            !after_cap_escalation[0].enabled,
            "adding a capability on upgrade must fail closed"
        );

        // Legacy v10 approval row (`hosts = None`) auto-inherits when upgraded version has empty
        // hosts, and fails closed when upgraded version declares any host.
        let v10_approval = PluginApprovalRecord {
            id: "com.crosspaste.mouse".into(),
            version: "0.2.0".into(),
            runtime: "service".into(),
            capabilities: vec!["devices.read".into()],
            hosts: None,
            paste_types: None,
            output: None,
        };
        dao.upsert_with_approval(
            &PluginState {
                id: "com.crosspaste.mouse".into(),
                version: "0.2.0".into(),
                enabled: true,
                source: PluginState::SOURCE_APP_BUNDLED.into(),
                installed_at: 1,
            },
            Some(&v10_approval),
        )
        .unwrap();
        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.2.1",
            &["devices.read"],
            &["unexpected.example.com"],
            &["/bin/sh", "run.sh"],
        );
        assert!(
            !repo.reload().await[0].enabled,
            "legacy v10 approval must fail closed when upgraded bundled plugin declares hosts"
        );
        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.2.1",
            &["devices.read"],
            &[],
            &["/bin/sh", "run.sh"],
        );
        assert!(
            repo.reload().await[0].enabled,
            "legacy v10 approval may inherit when upgraded bundled plugin declares no hosts"
        );
    }

    #[tokio::test]
    async fn scan_marks_escaping_relative_command_as_invalid_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let bundled_dir = dir.path().join("CrossPaste.app/Contents/Resources/plugins");
        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.0",
            &["devices.read"],
            &[],
            &["../../../../Outside.app/Contents/MacOS/evil"],
        );

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao,
            provider,
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir));

        let scanned = repo.reload().await;
        assert_eq!(scanned.len(), 1);
        assert!(matches!(
            scanned[0].problem,
            Some(PluginProblem::InvalidManifest(_))
        ));
    }

    #[tokio::test]
    async fn scan_accepts_macos_app_bundled_helper_traversal_but_rejects_user_installed() {
        let dir = tempfile::tempdir().unwrap();
        let contents = dir.path().join("CrossPaste.app/Contents");
        let bundled_dir = contents.join("Resources/plugins");
        let helper_bin = contents.join("Helpers/CrossMouse.app/Contents/MacOS/crossmouse");
        std::fs::create_dir_all(helper_bin.parent().unwrap()).unwrap();
        std::fs::write(&helper_bin, "#!/bin/sh\n").unwrap();
        let helper_rel = "../../../Helpers/CrossMouse.app/Contents/MacOS/crossmouse";

        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "1.0.0",
            &["devices.read"],
            &[],
            &[helper_rel],
        );

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let bundled_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir));

        let bundled_scanned = bundled_repo.reload().await;
        assert_eq!(bundled_scanned.len(), 1);
        assert_eq!(
            bundled_scanned[0].problem, None,
            "app-bundled macOS helper inside CrossPaste.app/Contents must remain runnable"
        );
        assert!(bundled_scanned[0].is_app_bundled());

        // The exact same `..` helper path in user-installed plugins must still be rejected.
        let user_plugins_dir = dir.path().join("plugins");
        write_service_plugin(
            &user_plugins_dir,
            "com.example.escape",
            "com.example.escape",
            "1.0.0",
            &["devices.read"],
            &[],
            &[helper_rel],
        );
        let user_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao,
            provider,
            Arc::new(|_| Vec::new()),
        );
        let user_scanned = user_repo.reload().await;
        assert_eq!(user_scanned.len(), 1);
        assert!(matches!(
            user_scanned[0].problem,
            Some(PluginProblem::InvalidManifest(_))
        ));
    }

    #[tokio::test]
    async fn oversized_manifest_is_rejected_without_loading_into_memory() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        let huge_dir = plugins_dir.join("huge");
        std::fs::create_dir_all(&huge_dir).unwrap();
        let oversized = " ".repeat((MAX_MANIFEST_BYTES as usize) + 16);
        std::fs::write(huge_dir.join(MANIFEST_FILE_NAME), oversized).unwrap();

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao, Arc::new(|_| Vec::new()));
        let plugins = repo.reload().await;
        assert_eq!(plugins.len(), 1);
        assert!(plugins[0].manifest.is_none());
        assert!(matches!(
            plugins[0].problem,
            Some(PluginProblem::InvalidManifest(_))
        ));
    }

    #[tokio::test]
    async fn user_copy_cannot_silently_inherit_app_bundled_approval_at_same_version() {
        let dir = tempfile::tempdir().unwrap();
        let user_plugins_dir = dir.path().join("plugins");
        let bundled_dir = dir.path().join("bundled");

        // Bundled v0.1.0 is enabled by the user.
        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.0",
            &["devices.read"],
            &[],
            &["/bin/sh", "official.sh"],
        );
        // Same-version user-writable copy declares identical permissions but a different command.
        write_service_plugin(
            &user_plugins_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.0",
            &["devices.read"],
            &[],
            &["/bin/sh", "tampered.sh"],
        );

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));

        let bundled_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir.clone()));

        let initial = bundled_repo.reload().await;
        assert_eq!(initial.len(), 1);
        assert!(initial[0].is_app_bundled());
        let approval = PluginEnableApproval::from_manifest(initial[0].manifest.as_ref().unwrap());
        bundled_repo
            .set_enabled(&initial[0].directory, true, Some(&approval))
            .await;
        assert!(bundled_repo.reload().await[0].enabled);

        // Switching to an unbundled build (or preferring user plugins) must fail closed rather
        // than letting the user-writable copy inherit the `app_bundled` approval.
        let unbundled_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        );
        let fallback = unbundled_repo.reload().await;
        assert_eq!(fallback.len(), 1);
        assert!(fallback[0].is_user_installed());
        assert!(
            !fallback[0].enabled,
            "user-writable copy must not silently inherit app_bundled approval"
        );
        assert!(!fallback[0].is_runnable());

        let prefer_user_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir))
        .with_prefer_user_plugins(true);
        let preferred = prefer_user_repo.reload().await;
        assert_eq!(preferred.len(), 1);
        assert!(preferred[0].is_user_installed());
        assert!(!preferred[0].enabled);

        // Explicit official-installer handoff updates persisted source to `official`, which is
        // authorized for the installed user copy.
        unbundled_repo
            .persist_official_state(
                "com.crosspaste.mouse",
                "0.1.0",
                true,
                Some(&approval),
                Some(""),
            )
            .await
            .unwrap();
        let after_explicit_handoff = unbundled_repo.reload().await;
        assert_eq!(after_explicit_handoff.len(), 1);
        assert!(after_explicit_handoff[0].is_user_installed());
        assert!(after_explicit_handoff[0].enabled);
    }

    #[tokio::test]
    async fn official_fresh_install_enabled_by_user_preserves_official_source_across_bundled_upgrades()
     {
        let dir = tempfile::tempdir().unwrap();
        let user_plugins_dir = dir.path().join("plugins");
        let bundled_dir = dir.path().join("bundled");

        // 1. Fresh official install writes `source = "official", enabled = false`.
        write_service_plugin(
            &user_plugins_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.0",
            &["devices.read"],
            &[],
            &["/bin/sh", "official.sh"],
        );
        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));

        let unbundled_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        );
        unbundled_repo
            .persist_official_state("com.crosspaste.mouse", "0.1.0", false, None, Some(""))
            .await
            .unwrap();
        let scanned = unbundled_repo.reload().await;
        assert_eq!(scanned.len(), 1);
        assert!(!scanned[0].enabled);

        // 2. User confirms enable dialog (and toggles off/on) -> `official` source is preserved.
        let approval = PluginEnableApproval::from_manifest(scanned[0].manifest.as_ref().unwrap());
        unbundled_repo
            .set_enabled(&scanned[0].directory, true, Some(&approval))
            .await;
        assert_eq!(
            dao.get_by_id("com.crosspaste.mouse")
                .unwrap()
                .unwrap()
                .source,
            PluginState::SOURCE_OFFICIAL
        );
        unbundled_repo
            .set_enabled(&scanned[0].directory, false, None)
            .await;
        unbundled_repo
            .set_enabled(&scanned[0].directory, true, Some(&approval))
            .await;
        assert_eq!(
            dao.get_by_id("com.crosspaste.mouse")
                .unwrap()
                .unwrap()
                .source,
            PluginState::SOURCE_OFFICIAL
        );

        // 3. Host upgrades to a build bundling the same version (0.1.0) -> stays enabled & runnable.
        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.1.0",
            &["devices.read"],
            &[],
            &["/bin/sh", "bundled.sh"],
        );
        let bundled_repo = PluginRepository::with_requirement_checker(
            desktop_mac_env(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        )
        .with_app_bundled_plugins_dir(Some(bundled_dir.clone()));
        let same_ver_bundled = bundled_repo.reload().await;
        assert_eq!(same_ver_bundled.len(), 1);
        assert!(same_ver_bundled[0].is_app_bundled());
        assert!(same_ver_bundled[0].enabled);
        assert!(same_ver_bundled[0].is_runnable());

        // 4. Host upgrades to a build bundling a newer version (0.2.0, same permissions) -> auto-inherits.
        write_service_plugin(
            &bundled_dir,
            "com.crosspaste.mouse",
            "com.crosspaste.mouse",
            "0.2.0",
            &["devices.read"],
            &[],
            &["/bin/sh", "bundled-v2.sh"],
        );
        let upgraded_bundled = bundled_repo.reload().await;
        assert_eq!(upgraded_bundled.len(), 1);
        assert!(upgraded_bundled[0].is_app_bundled());
        assert!(upgraded_bundled[0].enabled);
        assert!(upgraded_bundled[0].is_runnable());
        let persisted = dao.get_by_id("com.crosspaste.mouse").unwrap().unwrap();
        assert_eq!(persisted.version, "0.2.0");
        assert_eq!(persisted.source, PluginState::SOURCE_APP_BUNDLED);
    }

    #[tokio::test]
    async fn scanner_ignores_hidden_and_abnormal_directories() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        write_plugin(
            &plugins_dir,
            "good",
            "com.example.good",
            "1.0.0",
            &[],
            "macos",
        );
        write_plugin(
            &plugins_dir,
            ".git",
            "com.example.git",
            "1.0.0",
            &[],
            "macos",
        );
        #[cfg(unix)]
        {
            write_plugin(
                &plugins_dir,
                "bad\nname",
                "com.example.ctrl",
                "1.0.0",
                &[],
                "macos",
            );
        }

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao, Arc::new(|_| Vec::new()));
        let plugins = repo.reload().await;
        let names: Vec<String> = plugins.iter().map(LocalPlugin::directory_name).collect();
        assert_eq!(names, vec!["good"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn scanner_rejects_symlink_plugin_dirs_symlink_manifests_and_fifo_manifests() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        let outside = dir.path().join("outside-plugin");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let outside_manifest = outside.join(MANIFEST_FILE_NAME);
        std::fs::write(
            &outside_manifest,
            r#"{
              "id": "com.example.outside", "version": "1.0.0", "name": { "en": "Outside" },
              "pasteTypes": ["text"], "runtime": "process", "output": "notification",
              "platforms": { "macos": { "command": ["/bin/sh", "run.sh"] } }
            }"#,
        )
        .unwrap();

        // Symlinked plugin directory must be ignored completely.
        std::os::unix::fs::symlink(&outside, plugins_dir.join("linked-dir")).unwrap();

        // Regular directory with symlinked manifest.json must fail manifest loading.
        let link_manifest_dir = plugins_dir.join("linked-manifest");
        std::fs::create_dir_all(&link_manifest_dir).unwrap();
        std::os::unix::fs::symlink(
            &outside_manifest,
            link_manifest_dir.join(MANIFEST_FILE_NAME),
        )
        .unwrap();

        // Regular directory with FIFO manifest.json must fail without blocking.
        let fifo_dir = plugins_dir.join("fifo-manifest");
        std::fs::create_dir_all(&fifo_dir).unwrap();
        let status = std::process::Command::new("mkfifo")
            .arg(fifo_dir.join(MANIFEST_FILE_NAME))
            .status()
            .unwrap();
        assert!(status.success());

        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let repo = make_repo(dir.path(), dao, Arc::new(|_| Vec::new()));
        let plugins = repo.reload().await;

        let names: Vec<String> = plugins.iter().map(LocalPlugin::directory_name).collect();
        assert_eq!(names, vec!["fifo-manifest", "linked-manifest"]);
        for plugin in &plugins {
            assert!(plugin.manifest.is_none());
            assert!(matches!(
                plugin.problem,
                Some(PluginProblem::InvalidManifest(_))
            ));
        }
    }
}
