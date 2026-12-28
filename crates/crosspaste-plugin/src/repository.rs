//! Port of Kotlin `com.crosspaste.plugin.PluginRepository`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use crosspaste_storage::plugin::{PluginApprovalRecord, PluginState, PluginStateDao};
use tokio::sync::{Mutex, watch};

use super::compatibility::{PluginEnvironment, PluginProblem, check_plugin_compatibility};
use super::manifest::{PluginManifest, PluginPlatform};
use super::requirements::{find_missing_executables, plugin_extra_path_dirs};

pub const MANIFEST_FILE_NAME: &str = "manifest.json";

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

/// A plugin directory as found on disk, with everything the UI and the menu need to know about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPlugin {
    pub directory: PathBuf,
    /// `None` when `manifest.json` is missing or unreadable; [`Self::problem`] then says why.
    pub manifest: Option<PluginManifest>,
    pub problem: Option<PluginProblem>,
    pub missing_requirements: Vec<String>,
    pub enabled: bool,
}

impl LocalPlugin {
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

/// Scans the plugins directory into an observable list. Readers (the context menu) only ever see
/// this cached list; disk is touched only by [`Self::reload`].
pub struct PluginRepository {
    environment: PluginEnvironment,
    plugin_state_dao: Arc<PluginStateDao>,
    user_data_path_provider: Arc<UserDataPathProvider>,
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
            find_missing_requirements,
            reload_mutex: Mutex::new(()),
            plugins_tx,
        }
    }

    pub fn environment(&self) -> &PluginEnvironment {
        &self.environment
    }

    pub fn plugins_directory(&self) -> PathBuf {
        self.user_data_path_provider.resolve(AppFileType::Plugin)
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
                &environment,
                &states,
                &approvals,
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

        let state = PluginState {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            enabled,
            source: PluginState::SOURCE_LOCAL.to_owned(),
            installed_at: now_epoch_millis(),
        };
        let approval_record = if enabled {
            let approval = approval.expect("checked above");
            Some(PluginApprovalRecord {
                id: approval.id.clone(),
                version: approval.version.clone(),
                runtime: approval.runtime.clone(),
                capabilities: approval.capabilities.clone(),
            })
        } else {
            None
        };
        let dao = self.plugin_state_dao.clone();
        let upsert_result = tokio::task::spawn_blocking(move || {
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

fn scan_plugins(
    plugins_dir: &Path,
    environment: &PluginEnvironment,
    states: &HashMap<String, PluginState>,
    approvals: &HashMap<String, PluginApprovalRecord>,
    find_missing_requirements: &(dyn Fn(&[String]) -> Vec<String> + Send + Sync),
) -> Vec<LocalPlugin> {
    let mut directories: Vec<PathBuf> = match std::fs::read_dir(plugins_dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                // Skip hidden/internal directories (e.g. `.crosspaste-staging-*`, `.crosspaste-backup-*`, `.git`).
                let is_hidden = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with('.'));
                !is_hidden && std::fs::metadata(path).is_ok_and(|meta| meta.is_dir())
            })
            .collect(),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, "Failed to list plugins directory");
            }
            Vec::new()
        }
    };
    directories.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

    let mut seen_ids = HashSet::new();
    directories
        .into_iter()
        .map(|directory| {
            let manifest = match read_manifest(&directory) {
                Ok(manifest) => manifest,
                Err(detail) => {
                    return LocalPlugin {
                        directory,
                        manifest: None,
                        problem: Some(PluginProblem::InvalidManifest(detail)),
                        missing_requirements: Vec::new(),
                        enabled: false,
                    };
                }
            };
            let problem = if !seen_ids.insert(manifest.id.clone()) {
                Some(PluginProblem::DuplicateId(manifest.id.clone()))
            } else {
                check_plugin_compatibility(&manifest, environment)
            };
            let enabled = states.get(&manifest.id).is_some_and(|state| {
                if !state.enabled || state.version != manifest.version {
                    return false;
                }
                match approvals.get(&manifest.id) {
                    Some(record) => {
                        record.version == manifest.version
                            && record.runtime == manifest.runtime
                            && record.capabilities == manifest.capabilities
                    }
                    // Legacy rows written before v10 have no PluginApprovalEntity row: treat
                    // them as approved solely for `runtime: "process"` with no capabilities.
                    None => manifest.is_process() && manifest.capabilities.is_empty(),
                }
            });
            let mut plugin = LocalPlugin {
                directory,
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

fn read_manifest(directory: &Path) -> Result<PluginManifest, String> {
    let path = directory.join(MANIFEST_FILE_NAME);
    let text = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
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
}
