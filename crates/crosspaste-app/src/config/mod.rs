//! Cross-platform structured application configuration (`config.json` v2), atomic persistence
//! (`ConfigStore` / `JsonConfigStore`), observable `ConfigManager`, legacy `appConfig.json`
//! one-way migration, and CLI key mapping.

pub mod cli_keys;
pub mod migration;
pub mod schema;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

pub use crate::persist::SyncedBackupUpdateError;
use crate::persist::{AtomicJsonFile, LoadOutcome};

pub use self::migration::{load_or_migrate_owner, load_readonly, migrate_legacy_value};
pub use self::schema::{
    AndroidConfig, AppConfig, AppearanceConfig, BlacklistEntry, CONFIG_FILE_NAME,
    CONFIG_SCHEMA_VERSION, ContentTypeFlags, ContentTypesConfig, DEFAULT_PORT,
    DEFAULT_SEARCH_WINDOW_HEIGHT, DesktopConfig, ExpirationCleanupConfig, GeneralConfig, IosConfig,
    LEGACY_CONFIG_FILE_NAME, LinuxConfig, MacosConfig, McpConfig, PastePanelButtonSize,
    PasteSyncConfig, PasteboardConfig, PlatformConfig, ProxyConfig, ProxyType, StorageConfig,
    SyncConfig, SyncContentTypesConfig, SyncFileSizeLimitConfig, ThemeMode, ThresholdCleanupConfig,
    WindowsConfig, decode_app_config_value, encode_app_config_value,
};

/// Abstract persistence backend for [`AppConfig`].
pub trait ConfigStore: Send + Sync {
    /// Loads the current [`AppConfig`] from the backing store.
    fn load(&self) -> io::Result<AppConfig>;

    /// Atomically applies a typed read-modify-write mutation and returns the committed
    /// [`AppConfig`]. Returning `Err` from `mutator` aborts without touching disk.
    fn update(
        &self,
        mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<()> + Send),
    ) -> io::Result<AppConfig>;

    /// Conditionally applies `mutator` against the latest locked on-disk [`AppConfig`].
    /// Returning `Ok(false)` skips disk writes and returns `(false, latest)`.
    /// When neither primary nor `.bak` exists on disk yet, uses `missing_baseline` (or defaults).
    fn update_if(
        &self,
        missing_baseline: Option<&AppConfig>,
        mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<bool> + Send),
    ) -> io::Result<(bool, AppConfig)>;

    /// Atomically updates both `.bak` and primary to the committed [`AppConfig`] under one lock
    /// acquisition, rolling `.bak` back if writing primary fails.
    fn update_with_synced_backup(
        &self,
        missing_baseline: Option<&AppConfig>,
        mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<()> + Send),
    ) -> Result<AppConfig, SyncedBackupUpdateError> {
        let mut conditional = |cfg: &mut AppConfig| -> io::Result<bool> {
            mutator(cfg)?;
            Ok(true)
        };
        self.update_if(missing_baseline, &mut conditional)
            .map(|(_, cfg)| cfg)
            .map_err(SyncedBackupUpdateError::RolledBack)
    }
}

/// Cross-process locked, crash-safe `config.json` (v2) implementation of [`ConfigStore`].
pub struct JsonConfigStore {
    file: AtomicJsonFile,
}

impl JsonConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            file: AtomicJsonFile::new(path),
        }
    }

    pub fn for_user_dir(user_dir: &Path) -> Self {
        Self::new(user_dir.join(CONFIG_FILE_NAME))
    }

    pub fn path(&self) -> &Path {
        self.file.path()
    }

    pub fn exists(&self) -> bool {
        self.file.exists() || self.file.bak_path().exists()
    }

    /// Writes `config` atomically (used for initial migration and corrupt-recovery resets).
    pub fn save(&self, config: &AppConfig) -> io::Result<()> {
        let value = encode_app_config_value(config)?;
        self.file.save_raw(&value)
    }

    /// Reads `config.json` without modifying disk or quarantining corrupt files.
    ///
    /// Falls back to `config.json.bak` on missing, syntactically corrupt, or schema-invalid
    /// primary files.
    pub fn load_readonly(&self) -> AppConfig {
        match self.file.read_typed_readonly(decode_app_config_value) {
            Ok(Some(cfg)) => cfg,
            Ok(None) => AppConfig::default(),
            Err(err) => {
                tracing::error!(
                    "failed to read app config {} ({err}); using defaults without modifying disk",
                    self.file.path().display()
                );
                AppConfig::default()
            }
        }
    }
}

impl ConfigStore for JsonConfigStore {
    fn load(&self) -> io::Result<AppConfig> {
        match self.file.load_or_recover(decode_app_config_value) {
            Ok(LoadOutcome::Loaded(cfg)) => Ok(cfg),
            Ok(LoadOutcome::Missing) => Ok(AppConfig::default()),
            Ok(LoadOutcome::RecoveredFromBackup {
                value,
                corrupt_backup,
                reason,
            }) => {
                tracing::warn!(
                    "app config {} was corrupt ({reason}); quarantined to {} and recovered from backup",
                    self.file.path().display(),
                    corrupt_backup
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                );
                Ok(value)
            }
            Ok(LoadOutcome::CorruptNoBackup {
                corrupt_backup,
                reason,
            }) => {
                tracing::error!(
                    "app config {} is corrupt ({reason}); backed it up to {} and reset to defaults",
                    self.file.path().display(),
                    corrupt_backup
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                );
                let defaults = AppConfig::default();
                if let Err(save_err) = self.save(&defaults) {
                    tracing::error!(
                        "failed to write clean app config after quarantine ({save_err})"
                    );
                }
                Ok(defaults)
            }
            Err(e) => {
                tracing::error!(
                    "failed to read app config {} ({e})",
                    self.file.path().display()
                );
                Err(e)
            }
        }
    }

    fn update(
        &self,
        mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<()> + Send),
    ) -> io::Result<AppConfig> {
        let mut conditional = |cfg: &mut AppConfig| -> io::Result<bool> {
            mutator(cfg)?;
            Ok(true)
        };
        let (_, updated) = self.update_if(None, &mut conditional)?;
        Ok(updated)
    }

    fn update_if(
        &self,
        missing_baseline: Option<&AppConfig>,
        mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<bool> + Send),
    ) -> io::Result<(bool, AppConfig)> {
        let ((applied, snapshot), meta) = self.file.update_typed_conditional(
            decode_app_config_value,
            |is_corrupt| {
                if is_corrupt {
                    AppConfig::default()
                } else {
                    missing_baseline.cloned().unwrap_or_default()
                }
            },
            encode_app_config_value,
            |mut current| {
                let applied = mutator(&mut current)?;
                let snapshot = current.clone();
                if applied {
                    Ok((Some(current), (true, snapshot)))
                } else {
                    Ok((None, (false, snapshot)))
                }
            },
        )?;
        if let Some(reason) = meta.corrupt_reason {
            let backup = meta
                .corrupt_backup
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if meta.recovered_from_backup {
                tracing::warn!(
                    "app config {} was corrupt ({reason}); quarantined to {backup} and recovered from backup before applying update",
                    self.file.path().display()
                );
            } else {
                tracing::error!(
                    "app config {} is corrupt ({reason}); backed it up to {backup} before applying update",
                    self.file.path().display()
                );
            }
        }
        Ok((applied, snapshot))
    }

    fn update_with_synced_backup(
        &self,
        missing_baseline: Option<&AppConfig>,
        mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<()> + Send),
    ) -> Result<AppConfig, SyncedBackupUpdateError> {
        let (updated, meta) = self.file.update_typed_and_sync_backup(
            decode_app_config_value,
            |is_corrupt| {
                if is_corrupt {
                    AppConfig::default()
                } else {
                    missing_baseline.cloned().unwrap_or_default()
                }
            },
            encode_app_config_value,
            |mut current| {
                mutator(&mut current)?;
                let snapshot = current.clone();
                Ok((current, snapshot))
            },
        )?;
        if let Some(reason) = meta.corrupt_reason {
            let backup = meta
                .corrupt_backup
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if meta.recovered_from_backup {
                tracing::warn!(
                    "app config {} was corrupt ({reason}); quarantined to {backup} and recovered from backup before synced-backup update",
                    self.file.path().display()
                );
            } else {
                tracing::error!(
                    "app config {} is corrupt ({reason}); backed it up to {backup} before synced-backup update",
                    self.file.path().display()
                );
            }
        }
        Ok(updated)
    }
}

/// Observable in-process configuration manager (mirroring Kotlin `DesktopConfigManager`).
///
/// Serializes typed updates against the backing [`ConfigStore`], assigns one monotonic revision
/// per committed update, and publishes coalesced `(revision, AppConfig)` snapshots via a Tokio
/// `watch` channel so services and UI layers stay in sync.
pub struct ConfigManager {
    store: Arc<dyn ConfigStore>,
    update_lock: Mutex<()>,
    tx: watch::Sender<(u64, AppConfig)>,
}

impl ConfigManager {
    pub fn new(store: Arc<dyn ConfigStore>, initial: AppConfig) -> Self {
        let (tx, _) = watch::channel((1, initial));
        Self {
            store,
            update_lock: Mutex::new(()),
            tx,
        }
    }

    pub fn for_user_dir(user_dir: &Path, initial: AppConfig) -> Self {
        Self::new(Arc::new(JsonConfigStore::for_user_dir(user_dir)), initial)
    }

    pub fn current(&self) -> AppConfig {
        self.tx.borrow().1.clone()
    }

    pub fn current_with_revision(&self) -> (u64, AppConfig) {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<(u64, AppConfig)> {
        self.tx.subscribe()
    }

    /// Atomically applies `mutate` to the latest persisted config, commits to disk, increments
    /// revision, and notifies subscribers.
    pub fn update<F>(&self, mutate: F) -> io::Result<AppConfig>
    where
        F: FnOnce(&mut AppConfig) + Send,
    {
        self.try_update_with_revision(|cfg| {
            mutate(cfg);
            Ok(())
        })
        .map(|(_, cfg)| cfg)
    }

    pub fn update_with_revision<F>(&self, mutate: F) -> io::Result<(u64, AppConfig)>
    where
        F: FnOnce(&mut AppConfig) + Send,
    {
        self.try_update_with_revision(|cfg| {
            mutate(cfg);
            Ok(())
        })
    }

    /// Fallible variant of [`Self::update_with_revision`]: returning `Err` from `mutate` aborts
    /// without writing disk or incrementing the revision.
    pub fn try_update_with_revision<F>(&self, mutate: F) -> io::Result<(u64, AppConfig)>
    where
        F: FnOnce(&mut AppConfig) -> io::Result<()> + Send,
    {
        let _guard = self
            .update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let baseline = self.tx.borrow().1.clone();
        let mut mutate = Some(mutate);
        let mut thunk = |cfg: &mut AppConfig| -> io::Result<bool> {
            (mutate.take().expect("config mutator called once"))(cfg)?;
            Ok(true)
        };
        let (_, updated) = self.store.update_if(Some(&baseline), &mut thunk)?;
        let next_rev = self.tx.borrow().0.saturating_add(1);
        self.tx.send_replace((next_rev, updated.clone()));
        Ok((next_rev, updated))
    }

    /// Conditionally applies `mutate` inside the locked store transaction iff `predicate(&latest)`
    /// holds against the freshly read on-disk configuration.
    ///
    /// Returns `(true, updated)` when applied, or `(false, latest)` when skipped (updating the
    /// in-memory snapshot if another process had committed newer values).
    pub fn update_if<P, F>(&self, predicate: P, mutate: F) -> io::Result<(bool, AppConfig)>
    where
        P: FnOnce(&AppConfig) -> bool + Send,
        F: FnOnce(&mut AppConfig) + Send,
    {
        let _guard = self
            .update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev = self.tx.borrow().1.clone();
        let mut predicate = Some(predicate);
        let mut mutate = Some(mutate);
        let mut thunk = |cfg: &mut AppConfig| -> io::Result<bool> {
            let pred = predicate.take().expect("config predicate called once");
            if !pred(cfg) {
                return Ok(false);
            }
            (mutate.take().expect("config mutator called once"))(cfg);
            Ok(true)
        };
        let (applied, latest) = self.store.update_if(Some(&prev), &mut thunk)?;
        if applied || latest != prev {
            let next_rev = self.tx.borrow().0.saturating_add(1);
            self.tx.send_replace((next_rev, latest.clone()));
        }
        Ok((applied, latest))
    }

    /// Atomically commits `mutate` to both `config.json.bak` and `config.json` under one lock
    /// acquisition, rolling `.bak` back if committing `config.json` fails.
    pub fn update_with_synced_backup<F>(
        &self,
        mutate: F,
    ) -> Result<AppConfig, SyncedBackupUpdateError>
    where
        F: FnOnce(&mut AppConfig) + Send,
    {
        let _guard = self
            .update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let baseline = self.tx.borrow().1.clone();
        let mut mutate = Some(mutate);
        let mut thunk = |cfg: &mut AppConfig| -> io::Result<()> {
            (mutate.take().expect("config mutator called once"))(cfg);
            Ok(())
        };
        let updated = self
            .store
            .update_with_synced_backup(Some(&baseline), &mut thunk)?;
        let next_rev = self.tx.borrow().0.saturating_add(1);
        self.tx.send_replace((next_rev, updated.clone()));
        Ok(updated)
    }
}

/// Reads the user directory's config without modifying or quarantining files on disk.
pub fn load_app_config_readonly_from_dir(user_dir: &Path) -> AppConfig {
    load_readonly(user_dir).0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::STATE_FILE_NAME;
    use serde_json::{Value, json};

    #[test]
    fn migration_golden_fixtures_match_exactly() {
        let raw = include_str!("../../tests/fixtures/migration_golden_v1_to_v2.json");
        let fixture: Value = serde_json::from_str(raw).unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert!(!cases.is_empty());

        for case in cases {
            let name = case["name"].as_str().unwrap();
            let (cfg, state) = migrate_legacy_value(&case["legacy"]).unwrap();
            let actual_cfg = encode_app_config_value(&cfg).unwrap();
            let actual_state = crate::state::encode_app_state_value(&state).unwrap();
            assert_eq!(
                actual_cfg, case["expectedConfig"],
                "config mismatch in golden case {name}"
            );
            assert_eq!(
                actual_state, case["expectedState"],
                "state mismatch in golden case {name}"
            );
        }
    }

    #[test]
    fn owner_migration_is_one_way_idempotent_and_preserves_legacy_file_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_path = dir.path().join(LEGACY_CONFIG_FILE_NAME);
        let legacy_bytes = br#"{"language":"zh","port":13131,"lastPasteboardChangeCount":99,"showGrantAccessibility":false,"customLegacy":123}"#;
        std::fs::write(&legacy_path, legacy_bytes).unwrap();

        let (cfg, state) = load_or_migrate_owner(dir.path()).unwrap();
        assert_eq!(cfg.general.language.as_deref(), Some("zh"));
        assert_eq!(cfg.sync.port, 13131);
        assert_eq!(state.last_pasteboard_change_count, 99);
        assert!(!state.platform.macos.show_grant_accessibility);
        assert!(dir.path().join(CONFIG_FILE_NAME).is_file());
        assert!(dir.path().join(STATE_FILE_NAME).is_file());
        // Legacy file remains byte-for-byte untouched.
        assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy_bytes);

        // Subsequent mutations write to config.json only and never overwrite appConfig.json.
        let manager = ConfigManager::for_user_dir(dir.path(), cfg);
        manager
            .update(|c| {
                c.appearance.theme_mode = ThemeMode::Dark;
                c.desktop.search_window_height = 420;
            })
            .unwrap();
        assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy_bytes);

        // Reloading reads config.json and ignores appConfig.json.
        let (reloaded, reloaded_state) = load_or_migrate_owner(dir.path()).unwrap();
        assert_eq!(reloaded.appearance.theme_mode, ThemeMode::Dark);
        assert_eq!(reloaded.desktop.search_window_height, 420);
        assert_eq!(reloaded.extra.get("customLegacy"), Some(&json!(123)));
        assert_eq!(reloaded_state.last_pasteboard_change_count, 99);
    }

    #[test]
    fn readonly_load_migrates_legacy_in_memory_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_path = dir.path().join(LEGACY_CONFIG_FILE_NAME);
        std::fs::write(
            &legacy_path,
            br#"{"searchWindowHeight":410,"enableSearchWindowAnimation":false}"#,
        )
        .unwrap();

        let (cfg, _) = load_readonly(dir.path());
        assert_eq!(cfg.desktop.search_window_height, 410);
        assert!(!cfg.desktop.enable_search_window_animation);
        assert!(!dir.path().join(CONFIG_FILE_NAME).exists());
        assert!(!dir.path().join(STATE_FILE_NAME).exists());
    }

    #[test]
    fn corrupt_v2_config_recovers_from_backup_or_resets_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonConfigStore::for_user_dir(dir.path());
        store
            .update(&mut |c| {
                c.sync.port = 13140;
                Ok(())
            })
            .unwrap();
        store
            .update(&mut |c| {
                c.sync.port = 13141;
                Ok(())
            })
            .unwrap();

        // Corrupt primary; backup (13140) is restored cleanly.
        std::fs::write(store.path(), b"{ broken json").unwrap();
        let recovered = store.load().unwrap();
        assert_eq!(recovered.sync.port, 13140);
        assert_eq!(
            std::fs::read(dir.path().join("config.json.corrupt")).unwrap(),
            b"{ broken json"
        );

        // Corrupt both primary and backup -> quarantines and resets to valid default v2 file.
        std::fs::write(
            store.path(),
            br#"{"schemaVersion":2,"sync":{"port":"bad"}}"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("config.json.bak"), b"also bad").unwrap();
        let reset = store.load().unwrap();
        assert_eq!(reset, AppConfig::default());
        assert_eq!(store.load().unwrap(), AppConfig::default());
    }

    #[test]
    fn future_schema_version_and_unknown_nested_fields_survive_updates() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonConfigStore::for_user_dir(dir.path());
        std::fs::write(
            store.path(),
            r#"{
                "schemaVersion": 99,
                "futureRoot": [1, 2],
                "appearance": {
                    "themeMode": "dark",
                    "futureAccent": "purple"
                }
            }"#,
        )
        .unwrap();

        let loaded = store.load().unwrap();
        assert_eq!(loaded.schema_version, 99);
        assert_eq!(loaded.appearance.theme_mode, ThemeMode::Dark);

        let manager = ConfigManager::for_user_dir(dir.path(), loaded);
        let updated = manager
            .update(|c| {
                c.appearance.font = "JetBrains Mono".into();
            })
            .unwrap();
        assert_eq!(updated.schema_version, 99);

        let raw: Value =
            serde_json::from_str(&std::fs::read_to_string(store.path()).unwrap()).unwrap();
        assert_eq!(raw["schemaVersion"], 99);
        assert_eq!(raw["futureRoot"], json!([1, 2]));
        assert_eq!(raw["appearance"]["futureAccent"], "purple");
        assert_eq!(raw["appearance"]["font"], "JetBrains Mono");
    }

    #[test]
    fn config_manager_accepts_custom_store_backend_and_notifies_watchers() {
        struct InMemoryStore(Mutex<AppConfig>);
        impl ConfigStore for InMemoryStore {
            fn load(&self) -> io::Result<AppConfig> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn update(
                &self,
                mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<()> + Send),
            ) -> io::Result<AppConfig> {
                let mut cfg = self.0.lock().unwrap();
                mutator(&mut cfg)?;
                Ok(cfg.clone())
            }
            fn update_if(
                &self,
                _missing_baseline: Option<&AppConfig>,
                mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<bool> + Send),
            ) -> io::Result<(bool, AppConfig)> {
                let mut cfg = self.0.lock().unwrap();
                let applied = mutator(&mut cfg)?;
                Ok((applied, cfg.clone()))
            }
        }

        let store = Arc::new(InMemoryStore(Mutex::new(AppConfig::default())));
        let manager = ConfigManager::new(store, AppConfig::default());
        let rx = manager.subscribe();
        assert!(manager.current().platform.macos.show_dock_icon);

        let updated = manager
            .update(|c| {
                c.platform.macos.show_dock_icon = false;
                c.appearance.theme_mode = ThemeMode::Dark;
            })
            .unwrap();
        assert!(!updated.platform.macos.show_dock_icon);
        assert_eq!(updated.appearance.theme_mode, ThemeMode::Dark);
        assert_eq!(rx.borrow().0, 2);
        assert_eq!(rx.borrow().1, updated);
    }

    #[test]
    fn adversarial_invalid_json_and_null_fields_are_rejected() {
        for corrupt in [
            b"".as_slice(),
            b"   ",
            b"null",
            b"[]",
            b"{}",
            br#"{"schemaVersion":null}"#,
            br#"{"schemaVersion":0}"#,
            br#"{"schemaVersion":1}"#,
            br#"{"schemaVersion":2,"sync":{"port":null}}"#,
            br#"{"schemaVersion":2,"sync":{"port":"13129"}}"#,
            br#"{"schemaVersion":2,"sync":{"port":70000}}"#,
            br#"{"schemaVersion":2,"appearance":{"themeMode":"neon"}}"#,
            br#"{"schemaVersion":2,"appearance":{"font":null}}"#,
            br#"{"schemaVersion":2,"storage":{"thresholdCleanup":{"maxStorageMib":null}}}"#,
        ] {
            let parsed = serde_json::from_slice::<Value>(corrupt)
                .map_err(|e| e.to_string())
                .and_then(decode_app_config_value);
            assert!(
                parsed.is_err(),
                "expected config decode to reject {:?}",
                String::from_utf8_lossy(corrupt)
            );
        }
    }

    #[test]
    fn cli_keys_resolve_canonical_aliases_theme_and_flatten() {
        use cli_keys::*;

        assert_eq!(
            resolve_cli_key("sync.port"),
            Some(ResolvedCliKey::Canonical("sync.port"))
        );
        assert_eq!(
            resolve_cli_key("maxStorage"),
            Some(ResolvedCliKey::Alias {
                alias: "maxStorage",
                canonical: "storage.thresholdCleanup.maxStorageMib"
            })
        );
        assert!(blocked_key_hint(resolve_cli_key("port").unwrap()).is_some());
        assert!(blocked_key_hint(resolve_cli_key("sync.port").unwrap()).is_some());
        assert!(
            blocked_key_hint(resolve_cli_key("pasteboard.skipPreLaunchContent").unwrap()).is_some()
        );
        assert!(
            blocked_key_hint(resolve_cli_key("enableSkipPreLaunchPasteboardContent").unwrap())
                .is_some()
        );

        let mut cfg = AppConfig::default();
        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("isFollowSystemTheme").unwrap(),
            "false",
        )
        .unwrap();
        assert_eq!(cfg.appearance.theme_mode, ThemeMode::Light);
        apply_cli_config_set(&mut cfg, resolve_cli_key("isDarkTheme").unwrap(), "true").unwrap();
        assert_eq!(cfg.appearance.theme_mode, ThemeMode::Dark);
        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("appearance.themeMode").unwrap(),
            "system",
        )
        .unwrap();
        assert_eq!(cfg.appearance.theme_mode, ThemeMode::System);

        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("useNetworkInterfaces").unwrap(),
            r#"["en0","eth0"]"#,
        )
        .unwrap();
        assert_eq!(cfg.sync.network_interfaces, vec!["en0", "eth0"]);

        let val = encode_app_config_value(&cfg).unwrap();
        let flat = flatten_config_json(val.as_object().unwrap());
        assert!(!flat.contains_key("schemaVersion"));
        assert_eq!(flat.get("sync.port"), Some(&json!(13129)));
        assert_eq!(flat.get("appearance.themeMode"), Some(&json!("system")));
        assert_eq!(
            flat.get("sync.networkInterfaces"),
            Some(&json!(["en0", "eth0"]))
        );
    }

    #[test]
    fn allows_paste_handles_extreme_max_sync_file_size_safely() {
        use crosspaste_core::paste::{FileInfoTree, PasteData, PasteItem, PasteType};
        use indexmap::IndexMap;

        let file_paste = PasteData {
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
                Vec::new(),
                None,
                vec!["a.bin".into()],
                IndexMap::from([(
                    "a.bin".to_owned(),
                    FileInfoTree::File {
                        size: 1024,
                        hash: "h".into(),
                    },
                )]),
                None,
            ))),
            ..PasteData::default()
        };

        let mut sync = SyncConfig::default();
        sync.file_size_limit.max_size_mib = i64::MAX;
        assert!(sync.allows_paste(&file_paste));
        sync.file_size_limit.max_size_mib = i64::MIN;
        assert!(!sync.allows_paste(&file_paste));
        sync.file_size_limit.max_size_mib = -9_000_000_000_000;
        assert!(!sync.allows_paste(&file_paste));
    }

    #[test]
    fn owner_migration_propagates_legacy_io_error_without_creating_config() {
        let dir = tempfile::tempdir().unwrap();
        // Make legacy appConfig.json a directory so reading it produces an I/O error portably.
        std::fs::create_dir(dir.path().join(LEGACY_CONFIG_FILE_NAME)).unwrap();

        assert!(load_or_migrate_owner(dir.path()).is_err());
        assert!(!dir.path().join(CONFIG_FILE_NAME).exists());
    }

    #[test]
    fn update_if_evaluates_predicate_against_latest_locked_disk_state() {
        let dir = tempfile::tempdir().unwrap();
        let store_a = ConfigManager::for_user_dir(dir.path(), AppConfig::default());
        let store_b = ConfigManager::for_user_dir(dir.path(), AppConfig::default());

        // Manager B persists user selection `["en5"]`.
        store_b
            .update(|cfg| cfg.sync.network_interfaces = vec!["en5".into()])
            .unwrap();

        // Manager A still holds stale empty `network_interfaces` in memory, so `update_if` must
        // re-check against disk under lock, skip writing, and refresh A's snapshot.
        let (applied, latest) = store_a
            .update_if(
                |cfg| cfg.sync.network_interfaces.is_empty(),
                |cfg| cfg.sync.network_interfaces = vec!["en0".into()],
            )
            .unwrap();
        assert!(!applied);
        assert_eq!(latest.sync.network_interfaces, vec!["en5"]);
        assert_eq!(store_a.current().sync.network_interfaces, vec!["en5"]);
        assert_eq!(
            JsonConfigStore::for_user_dir(dir.path())
                .load()
                .unwrap()
                .sync
                .network_interfaces,
            vec!["en5"]
        );
    }

    #[test]
    fn readonly_load_recovers_from_backup_on_schema_error_and_missing_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonConfigStore::for_user_dir(dir.path());
        store
            .update(&mut |cfg| {
                cfg.storage.use_default_path = false;
                cfg.storage.custom_path = "/custom-data".into();
                cfg.pasteboard.listening = false;
                Ok(())
            })
            .unwrap();
        // Rotate `/custom-data` into `.bak`.
        store
            .update(&mut |cfg| {
                cfg.appearance.font = "Inter".into();
                Ok(())
            })
            .unwrap();

        // Valid JSON but wrong field type -> readonly falls back to `.bak` without modifying disk.
        std::fs::write(
            store.path(),
            br#"{"schemaVersion":2,"sync":{"port":"bad"}}"#,
        )
        .unwrap();
        let (readonly_cfg, _) = load_readonly(dir.path());
        assert_eq!(readonly_cfg.storage.custom_path, "/custom-data");
        assert!(!dir.path().join("config.json.corrupt").exists());

        // Missing required `schemaVersion` (`{}`) -> owner load recovers `.bak` instead of defaults.
        std::fs::write(store.path(), b"{}").unwrap();
        let recovered = store.load().unwrap();
        assert_eq!(recovered.storage.custom_path, "/custom-data");
        assert!(!recovered.pasteboard.listening);
    }

    #[test]
    fn legacy_migration_isolates_conflicting_v2_reserved_root_keys() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(LEGACY_CONFIG_FILE_NAME),
            br#"{"schemaVersion":1,"general":"legacy-string","enablePasteboardListening":false}"#,
        )
        .unwrap();

        let (migrated, _) = load_or_migrate_owner(dir.path()).unwrap();
        assert_eq!(migrated.schema_version, CONFIG_SCHEMA_VERSION);
        assert!(!migrated.pasteboard.listening);

        // Second launch must decode cleanly without reverting to defaults.
        let (reloaded, _) = load_or_migrate_owner(dir.path()).unwrap();
        assert_eq!(reloaded.schema_version, CONFIG_SCHEMA_VERSION);
        assert!(!reloaded.pasteboard.listening);
        assert_eq!(
            reloaded.extra["legacyConflictingKeys"]["schemaVersion"],
            json!(1)
        );
        assert_eq!(
            reloaded.extra["legacyConflictingKeys"]["general"],
            json!("legacy-string")
        );
    }

    #[test]
    fn blacklist_preserves_nested_unknown_fields_and_respects_removal() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonConfigStore::for_user_dir(dir.path());
        std::fs::write(
            store.path(),
            r#"{
                "schemaVersion": 2,
                "sync": {
                    "blacklist": [
                        {
                            "futureEntryFlag": true,
                            "appInfo": {
                                "appInstanceId": "peer-1",
                                "appVersion": "3.0.0",
                                "appRevision": "100",
                                "userName": "u",
                                "pairingVersion": 3,
                                "futureAppKey": "keep-app"
                            },
                            "endpointInfo": {
                                "deviceId": "d1",
                                "deviceName": "Phone",
                                "platform": {
                                    "name": "Android",
                                    "arch": "arm64",
                                    "bitMode": 64,
                                    "version": "15",
                                    "futurePlatformKey": 42
                                },
                                "hostInfoList": [
                                    {
                                        "networkPrefixLength": 24,
                                        "hostAddress": "192.168.1.5",
                                        "lastSeen": 0,
                                        "futureHostKey": "keep-host"
                                    }
                                ],
                                "port": 13129,
                                "futureEndpointKey": "keep-endpoint"
                            }
                        }
                    ]
                }
            }"#,
        )
        .unwrap();

        let loaded = store.load().unwrap();
        let manager = ConfigManager::for_user_dir(dir.path(), loaded);
        // Unrelated edit must preserve all unknown nested fields in blacklist.
        manager
            .update(|cfg| cfg.general.enable_sound_effect = false)
            .unwrap();
        let raw: Value =
            serde_json::from_str(&std::fs::read_to_string(store.path()).unwrap()).unwrap();
        let entry = &raw["sync"]["blacklist"][0];
        assert_eq!(entry["futureEntryFlag"], json!(true));
        assert_eq!(entry["appInfo"]["futureAppKey"], json!("keep-app"));
        assert_eq!(
            entry["endpointInfo"]["futureEndpointKey"],
            json!("keep-endpoint")
        );
        assert_eq!(
            entry["endpointInfo"]["platform"]["futurePlatformKey"],
            json!(42)
        );
        assert_eq!(
            entry["endpointInfo"]["hostInfoList"][0]["futureHostKey"],
            json!("keep-host")
        );

        // Removing the device cleanly deletes the entry.
        manager.update(|cfg| cfg.sync.blacklist.clear()).unwrap();
        let raw_after: Value =
            serde_json::from_str(&std::fs::read_to_string(store.path()).unwrap()).unwrap();
        assert_eq!(raw_after["sync"]["blacklist"], json!([]));
    }

    #[test]
    fn legacy_migration_normalizes_source_exclusions_and_patterns() {
        let legacy = json!({
            "sourceExclusions": r#"["Bitwarden", "", "Bitwarden", "1Password"]"#,
            "sourceExclusionPatterns": r#"["", "   ", "  pass  ", "PASS", "vault"]"#,
        });

        let (cfg, _) = migrate_legacy_value(&legacy).unwrap();
        assert_eq!(
            cfg.pasteboard.source_exclusions,
            vec!["Bitwarden", "1Password"]
        );
        assert_eq!(
            cfg.pasteboard.source_exclusion_patterns,
            vec!["pass", "vault"]
        );
    }
}
