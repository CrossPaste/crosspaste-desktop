//! Application configuration model (`AppConfig`, matching Kotlin `DesktopAppConfig`) and
//! abstracted config persistence (`ConfigStore` / `ConfigManager`).
//!
//! Reads and updates are routed through [`ConfigStore`] so all desktop shells share a single
//! typed config layer today (backed by Kotlin's legacy `appConfig.json` via [`JsonConfigStore`])
//! while enabling a clean migration to a new config storage format in a future release.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crosspaste_core::paste::{PasteData, PasteItem, PasteType};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::persist::OneFilePersist;

pub const CONFIG_FILE_NAME: &str = "appConfig.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    /// UI language code stored in `appConfig.json` (Kotlin legacy codes: `en`, `zh`, `zh_hant`, …).
    /// `None` when the user has not explicitly saved a language preference yet, allowing first-launch
    /// detection from the OS preferred locale.
    #[serde(default)]
    pub language: Option<String>,
    /// Optional custom UI font family name (`""` means system default).
    #[serde(default)]
    pub font: String,
    /// Whether the GUI app registers itself to launch at login (Kotlin `enableAutoStartUp`).
    #[serde(default = "default_true")]
    pub enable_auto_start_up: bool,
    /// Whether in-app updaters automatically download newer releases in the background
    /// (Kotlin `autoDownloadUpdate`, default `true`).
    #[serde(default = "default_true")]
    pub auto_download_update: bool,
    /// Whether debug UI indicators are shown (Kotlin `enableDebugMode`).
    #[serde(default)]
    pub enable_debug_mode: bool,
    /// Whether UI theme follows the OS appearance (Kotlin `isFollowSystemTheme`).
    #[serde(default = "default_true")]
    pub is_follow_system_theme: bool,
    /// Explicit dark theme flag when `is_follow_system_theme` is `false` (Kotlin `isDarkTheme`).
    #[serde(default)]
    pub is_dark_theme: bool,
    /// macOS only: show the app icon in the Dock while the main window is open.
    #[serde(default = "default_true")]
    pub show_dock_icon: bool,
    /// Whether the edge-docked floating paste panel button is shown.
    #[serde(default)]
    pub show_paste_panel_button: bool,
    /// Floating paste panel button size (`"normal"` or `"small"`).
    #[serde(default = "default_paste_panel_button_size")]
    pub paste_panel_button_size: String,
    /// Whether paste sound effects are enabled.
    #[serde(default = "default_true")]
    pub enable_sound_effect: bool,
    /// Whether URL OpenGraph / favicon preview fetching is enabled.
    #[serde(default = "default_true")]
    pub enable_url_preview: bool,
    /// Whether time-based expiration cleanup is enabled.
    #[serde(default = "default_true")]
    pub enable_expiration_cleanup: bool,
    /// Image expiration index (Kotlin `imageCleanTimeIndex`, default `6`).
    #[serde(default = "default_clean_time_index")]
    pub image_clean_time_index: i32,
    /// File expiration index (Kotlin `fileCleanTimeIndex`, default `6`).
    #[serde(default = "default_clean_time_index")]
    pub file_clean_time_index: i32,
    /// Whether storage-threshold cleanup is enabled.
    #[serde(default = "default_true")]
    pub enable_threshold_cleanup: bool,
    /// Maximum managed storage in MiB (Kotlin `maxStorage`, default `2048`).
    #[serde(default = "default_max_storage")]
    pub max_storage: i64,
    /// Percentage of storage cleaned when threshold is exceeded (Kotlin `cleanupPercentage`, default `20`).
    #[serde(default = "default_cleanup_percentage")]
    pub cleanup_percentage: i32,
    /// Whether the sidebar tutorial button is shown.
    #[serde(default = "default_true")]
    pub show_tutorial: bool,
    /// Highest version whose changelog the user has seen.
    #[serde(default)]
    pub last_seen_changelog_version: String,
    /// Fingerprint of the most recently dismissed Windows network-blocking diagnosis
    /// (`"profile|mDnsAllowed"`), or empty when not dismissed.
    #[serde(default)]
    pub network_blocking_dismissed_fingerprint: String,
    #[serde(default = "default_true")]
    pub use_default_storage_path: bool,
    #[serde(default)]
    pub storage_path: String,
    /// The paste server port. An `Int` in Kotlin; checked when the server binds it.
    #[serde(default = "default_port")]
    pub port: i32,
    /// Whether this device is discoverable on the network at all.
    #[serde(default = "default_true")]
    pub enable_discovery: bool,
    /// The interface names the user chose, as a JSON array inside a string (Kotlin stores it
    /// so); `[]` lets the app pick one.
    #[serde(default = "default_empty_json_list")]
    pub use_network_interfaces: String,
    /// Blocked nearby devices stored as a JSON array of `SyncInfo` inside a string
    /// (matching Kotlin `CommonConfig.blacklist`).
    #[serde(default = "default_empty_json_list")]
    pub blacklist: String,
    #[serde(default = "default_true")]
    pub enable_auto_paste_pull: bool,
    /// Whether the newest item from a history pull is written to the system clipboard.
    #[serde(default)]
    pub enable_auto_pull_write_clipboard: bool,
    #[serde(default)]
    pub enable_encrypt_sync: bool,
    #[serde(default)]
    pub enable_clipboard_relay: bool,
    /// Maximum size in MiB of an individual non-file flavor in a received paste.
    #[serde(default = "default_max_non_file_paste_size")]
    pub max_non_file_paste_size: i64,
    /// File items larger than this many MiB are received outside managed storage.
    #[serde(default = "default_max_backup_file_size")]
    pub max_backup_file_size: i64,
    #[serde(default)]
    pub large_file_destination_path: String,
    /// Whether a nearby device may ask this one to show its pairing PIN
    /// (`/sync/showPairingCode`), which opens the pairing v3 acceptance window.
    #[serde(default = "default_true")]
    pub enable_remote_show_pairing_code: bool,
    /// Whether the clipboard is captured at all.
    #[serde(default = "default_true")]
    pub enable_pasteboard_listening: bool,
    /// When true, clipboard writes include only items in the primary item's category (files vs
    /// non-file content); when false, every item is offered.
    #[serde(default = "default_true")]
    pub paste_primary_type_only: bool,
    /// Windows only: supplement ANSI `CF_TEXT` (and `CF_LOCALE`) alongside `CF_UNICODETEXT`
    /// when writing text to the clipboard for legacy non-Unicode applications
    /// (Kotlin `DesktopAppConfig.legacySoftwareCompatibility`, default `false`).
    #[serde(default)]
    pub legacy_software_compatibility: bool,
    /// The macOS change count when capture last stopped (Kotlin writes it; -1 before that).
    #[serde(default = "default_last_pasteboard_change_count")]
    pub last_pasteboard_change_count: i64,
    /// Applications never captured from: exact names, as a JSON array inside a string.
    #[serde(default = "default_empty_json_list")]
    pub source_exclusions: String,
    /// Case-insensitive substrings of excluded application names, as a JSON array inside a
    /// string.
    #[serde(default = "default_empty_json_list")]
    pub source_exclusion_patterns: String,
    /// Height in logical units (dp/pt) of the bottom horizontal search window (Kotlin default 332).
    #[serde(default = "default_search_window_height")]
    pub search_window_height: i32,
    /// Whether the clipboard search window plays a slide-in animation when opening
    /// (Kotlin `DesktopAppConfig.enableSearchWindowAnimation`, default `true`, `#5384`).
    #[serde(default = "default_true")]
    pub enable_search_window_animation: bool,
    /// Windows only: allow the bottom-docked search window to cover the taskbar instead of
    /// docking inside the monitor work area. Defaults to `false` so the taskbar never obscures
    /// the search window.
    #[serde(default)]
    pub search_window_cover_taskbar: bool,
    /// `+`-separated OCR language codes (Kotlin `ocrLanguage`, e.g. `"eng+chi_sim"`).
    #[serde(default)]
    pub ocr_language: String,
    /// Whether outbound extension/update requests use manual proxy settings.
    #[serde(default)]
    pub use_manual_proxy: bool,
    /// Manual proxy protocol (`"HTTP"` or `"SOCKS"`, Kotlin `proxyType`).
    #[serde(default = "default_proxy_type")]
    pub proxy_type: String,
    /// Manual proxy host (Kotlin `proxyHost`, default `"127.0.0.1"`).
    #[serde(default = "default_proxy_host")]
    pub proxy_host: String,
    /// Manual proxy port string (Kotlin `proxyPort`, default `"7890"`).
    #[serde(default = "default_proxy_port")]
    pub proxy_port: String,
    /// One-time macOS prompt asking the user to grant Accessibility permission
    /// (Kotlin `DesktopAppConfig.showGrantAccessibility`, default `true`).
    #[serde(default = "default_true")]
    pub show_grant_accessibility: bool,
    /// One-time macOS prompt offering to install the `/usr/local/bin/crosspaste` CLI symlink.
    #[serde(default = "default_true")]
    pub show_install_cli_prompt: bool,
    /// Whether the built-in MCP server is enabled (Kotlin `DesktopAppConfig.enableMcpServer`).
    #[serde(default)]
    pub enable_mcp_server: bool,
    /// Configured MCP server port (Kotlin `DesktopAppConfig.mcpServerPort`, `0` = default `13130`).
    #[serde(default)]
    pub mcp_server_port: i32,
    /// Linux/Wayland: single-use token handed back by `org.freedesktop.portal.RemoteDesktop`
    /// so subsequent keyboard paste-injection sessions restore without prompting again
    /// (Kotlin `DesktopAppConfig.linuxRemoteDesktopRestoreToken`).
    #[serde(default)]
    pub linux_remote_desktop_restore_token: String,
    #[serde(flatten)]
    pub paste_sync: PasteSyncConfig,
}

/// The sender-side paste settings from Kotlin `DesktopAppConfig`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PasteSyncConfig {
    pub enable_sync_text: bool,
    pub enable_sync_url: bool,
    pub enable_sync_html: bool,
    pub enable_sync_rtf: bool,
    pub enable_sync_image: bool,
    pub enable_sync_file: bool,
    pub enable_sync_color: bool,
    pub enabled_sync_file_size_limit: bool,
    /// MiB, as stored in `appConfig.json`.
    pub max_sync_file_size: i64,
}

impl PasteSyncConfig {
    pub(crate) fn allows_paste(&self, paste: &PasteData) -> bool {
        let type_enabled = match paste.paste_type() {
            PasteType::TEXT => self.enable_sync_text,
            PasteType::URL => self.enable_sync_url,
            PasteType::HTML => self.enable_sync_html,
            PasteType::RTF => self.enable_sync_rtf,
            PasteType::IMAGE => self.enable_sync_image,
            PasteType::FILE => self.enable_sync_file,
            PasteType::COLOR => self.enable_sync_color,
            _ => true,
        };
        if !type_enabled || !self.enabled_sync_file_size_limit {
            return type_enabled;
        }
        let max_file_size = paste
            .appear_items()
            .filter_map(|item| match item {
                PasteItem::Files(files) | PasteItem::Images(files) => Some(files.size),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        // Kotlin stores the threshold in MiB and treats equality as over the limit.
        max_file_size < self.max_sync_file_size.max(0).saturating_mul(1024 * 1024)
    }
}

impl Default for PasteSyncConfig {
    fn default() -> Self {
        Self {
            enable_sync_text: true,
            enable_sync_url: true,
            enable_sync_html: true,
            enable_sync_rtf: true,
            enable_sync_image: true,
            enable_sync_file: true,
            enable_sync_color: true,
            enabled_sync_file_size_limit: true,
            max_sync_file_size: 512,
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: None,
            font: String::new(),
            enable_auto_start_up: true,
            auto_download_update: true,
            enable_debug_mode: false,
            is_follow_system_theme: true,
            is_dark_theme: false,
            show_dock_icon: true,
            show_paste_panel_button: false,
            paste_panel_button_size: default_paste_panel_button_size(),
            enable_sound_effect: true,
            enable_url_preview: true,
            enable_expiration_cleanup: true,
            image_clean_time_index: default_clean_time_index(),
            file_clean_time_index: default_clean_time_index(),
            enable_threshold_cleanup: true,
            max_storage: default_max_storage(),
            cleanup_percentage: default_cleanup_percentage(),
            show_tutorial: true,
            last_seen_changelog_version: String::new(),
            network_blocking_dismissed_fingerprint: String::new(),
            use_default_storage_path: true,
            storage_path: String::new(),
            port: DEFAULT_PORT.into(),
            enable_discovery: true,
            use_network_interfaces: default_empty_json_list(),
            blacklist: default_empty_json_list(),
            enable_auto_paste_pull: true,
            enable_auto_pull_write_clipboard: false,
            enable_encrypt_sync: false,
            enable_clipboard_relay: false,
            max_non_file_paste_size: default_max_non_file_paste_size(),
            max_backup_file_size: default_max_backup_file_size(),
            large_file_destination_path: String::new(),
            enable_remote_show_pairing_code: true,
            enable_pasteboard_listening: true,
            paste_primary_type_only: true,
            legacy_software_compatibility: false,
            last_pasteboard_change_count: default_last_pasteboard_change_count(),
            source_exclusions: default_empty_json_list(),
            source_exclusion_patterns: default_empty_json_list(),
            search_window_height: default_search_window_height(),
            enable_search_window_animation: true,
            search_window_cover_taskbar: false,
            ocr_language: String::new(),
            use_manual_proxy: false,
            proxy_type: default_proxy_type(),
            proxy_host: default_proxy_host(),
            proxy_port: default_proxy_port(),
            show_grant_accessibility: true,
            show_install_cli_prompt: true,
            enable_mcp_server: false,
            mcp_server_port: 0,
            linux_remote_desktop_restore_token: String::new(),
            paste_sync: PasteSyncConfig::default(),
        }
    }
}

fn default_proxy_type() -> String {
    "HTTP".into()
}

fn default_proxy_host() -> String {
    "127.0.0.1".into()
}

fn default_proxy_port() -> String {
    "7890".into()
}

fn default_empty_json_list() -> String {
    "[]".into()
}

fn default_paste_panel_button_size() -> String {
    "normal".into()
}

fn default_clean_time_index() -> i32 {
    6
}

fn default_max_storage() -> i64 {
    2048
}

fn default_cleanup_percentage() -> i32 {
    20
}

/// Kotlin `DesktopAppConfig.port` default.
pub const DEFAULT_PORT: u16 = 13129;

fn default_port() -> i32 {
    DEFAULT_PORT.into()
}

fn default_true() -> bool {
    true
}

fn default_last_pasteboard_change_count() -> i64 {
    -1
}

fn default_max_non_file_paste_size() -> i64 {
    8
}

fn default_max_backup_file_size() -> i64 {
    32
}

/// Kotlin `DesktopAppConfig.searchWindowHeight` default.
pub const DEFAULT_SEARCH_WINDOW_HEIGHT: i32 = 332;

fn default_search_window_height() -> i32 {
    DEFAULT_SEARCH_WINDOW_HEIGHT
}

/// Typed value persisted through [`ConfigStore`].
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigValue {
    Bool(bool),
    Int(i64),
    String(String),
}

impl ConfigValue {
    fn to_json_value(&self) -> serde_json::Value {
        match self {
            Self::Bool(v) => serde_json::Value::Bool(*v),
            Self::Int(v) => serde_json::Value::Number((*v).into()),
            Self::String(v) => serde_json::Value::String(v.clone()),
        }
    }
}

/// Abstract persistence backend for [`AppConfig`].
///
/// Keeping reads and updates behind this trait allows all OS shells to share a single typed
/// config layer today (backed by Kotlin's legacy `appConfig.json` via [`JsonConfigStore`]) while
/// making it straightforward to migrate to a new config storage format in a future release without
/// changing `crosspaste-ui-core`, `crosspaste-ffi`, or any native shell.
pub trait ConfigStore: Send + Sync {
    /// Loads the current [`AppConfig`] from the backing store.
    fn load(&self) -> io::Result<AppConfig>;

    /// Applies one or more `(key, ConfigValue)` updates to the backing store, preserving any
    /// unmodeled legacy fields, and returns the resulting [`AppConfig`].
    fn update_fields(&self, updates: &[(&str, ConfigValue)]) -> io::Result<AppConfig>;
}

/// Legacy Kotlin-compatible `appConfig.json` implementation of [`ConfigStore`].
///
/// Serializes read-modify-write updates in-process with a mutex and preserves unknown keys written
/// by the Kotlin desktop app.
pub struct JsonConfigStore {
    persist: OneFilePersist,
    write_lock: Mutex<()>,
}

impl JsonConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            persist: OneFilePersist::new(path),
            write_lock: Mutex::new(()),
        }
    }

    pub fn for_user_dir(user_dir: &Path) -> Self {
        Self::new(user_dir.join(CONFIG_FILE_NAME))
    }

    pub fn path(&self) -> &Path {
        self.persist.path()
    }
}

impl ConfigStore for JsonConfigStore {
    fn load(&self) -> io::Result<AppConfig> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(load_app_config(&self.persist))
    }

    fn update_fields(&self, updates: &[(&str, ConfigValue)]) -> io::Result<AppConfig> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let apply_updates = |mut map: serde_json::Map<String, serde_json::Value>| {
            for (key, value) in updates {
                map.insert((*key).to_owned(), value.to_json_value());
            }
            let decoded: Result<AppConfig, _> =
                serde_json::from_value(serde_json::Value::Object(map.clone()));
            decoded.map(|cfg| (map, cfg))
        };

        let decode_err = |e: serde_json::Error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "failed to decode updated app config {}: {e}",
                    self.persist.path().display()
                ),
            )
        };

        let existing_result = self
            .persist
            .read::<serde_json::Map<String, serde_json::Value>>();
        let (map, decoded, corrupt_reason) = match existing_result {
            Ok(Some(existing)) => {
                let existing_corrupt = serde_json::from_value::<AppConfig>(
                    serde_json::Value::Object(existing.clone()),
                )
                .err()
                .map(|e| e.to_string());
                match apply_updates(existing) {
                    Ok((merged, cfg)) => (merged, cfg, existing_corrupt),
                    Err(merged_err) => {
                        if let Some(reason) = existing_corrupt {
                            let (fresh, cfg) =
                                apply_updates(serde_json::Map::new()).map_err(decode_err)?;
                            (fresh, cfg, Some(reason))
                        } else {
                            return Err(decode_err(merged_err));
                        }
                    }
                }
            }
            Ok(None) => {
                let (fresh, cfg) = apply_updates(serde_json::Map::new()).map_err(decode_err)?;
                (fresh, cfg, None)
            }
            Err(crate::persist::ReadError::Io(e)) => return Err(e),
            Err(crate::persist::ReadError::Corrupt(e)) => {
                let (fresh, cfg) = apply_updates(serde_json::Map::new()).map_err(decode_err)?;
                (fresh, cfg, Some(e.to_string()))
            }
        };
        if let Some(reason) = corrupt_reason {
            let backup = self.persist.quarantine()?;
            tracing::error!(
                "app config {} is corrupt ({reason}); backed it up to {} before applying update",
                self.persist.path().display(),
                backup
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            );
        }
        self.persist.save(&map)?;
        Ok(decoded)
    }
}

/// Observable in-process configuration manager (mirroring Kotlin `DesktopConfigManager`).
///
/// Serializes updates against the backing [`ConfigStore`], assigns one monotonic revision per
/// committed update, and publishes coalesced `(revision, AppConfig)` snapshots via a Tokio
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

    pub fn update_fields(&self, updates: &[(&str, ConfigValue)]) -> io::Result<AppConfig> {
        self.update_fields_with_revision(updates)
            .map(|(_, cfg)| cfg)
    }

    pub fn update_fields_with_revision(
        &self,
        updates: &[(&str, ConfigValue)],
    ) -> io::Result<(u64, AppConfig)> {
        let _guard = self
            .update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if updates.is_empty() {
            return Ok(self.current_with_revision());
        }
        let updated = self.store.update_fields(updates)?;
        let next_rev = self.tx.borrow().0.saturating_add(1);
        self.tx.send_replace((next_rev, updated.clone()));
        Ok((next_rev, updated))
    }

    /// Conditionally applies `updates` while holding `update_lock` iff `predicate(&current)` holds.
    /// Returns `(true, updated)` when written, or `(false, current)` when skipped because a
    /// concurrent update changed the configuration before this call acquired the lock.
    pub fn update_fields_if<F>(
        &self,
        predicate: F,
        updates: &[(&str, ConfigValue)],
    ) -> io::Result<(bool, AppConfig)>
    where
        F: FnOnce(&AppConfig) -> bool,
    {
        let _guard = self
            .update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = self.tx.borrow().1.clone();
        if !predicate(&current) {
            return Ok((false, current));
        }
        if updates.is_empty() {
            return Ok((true, current));
        }
        let updated = self.store.update_fields(updates)?;
        let next_rev = self.tx.borrow().0.saturating_add(1);
        self.tx.send_replace((next_rev, updated.clone()));
        Ok((true, updated))
    }
}

/// Reads `appConfig.json` without modifying or quarantining the file on disk.
///
/// Used by lock-free short-lived CLI commands (`pair`, `send-file`) so they never race with
/// the single-instance daemon's corrupt-config recovery or overwrite its `.corrupt` backup.
pub fn load_app_config_readonly(persist: &OneFilePersist) -> AppConfig {
    match persist.read() {
        Ok(config) => config.unwrap_or_default(),
        Err(e) => {
            tracing::error!(
                "failed to read app config {} ({e:?}); using defaults without modifying disk",
                persist.path().display()
            );
            AppConfig::default()
        }
    }
}

/// Reads `appConfig.json` for the single-instance owner, quarantining corrupt content to
/// `appConfig.json.corrupt` and resetting to `{}` so subsequent setting saves succeed.
pub fn load_app_config(persist: &OneFilePersist) -> AppConfig {
    match persist.read() {
        Ok(config) => config.unwrap_or_default(),
        Err(crate::persist::ReadError::Io(e)) => {
            tracing::error!(
                "failed to read app config {} ({e}); using defaults",
                persist.path().display()
            );
            AppConfig::default()
        }
        Err(crate::persist::ReadError::Corrupt(e)) => {
            match persist.quarantine() {
                Ok(backup) => {
                    tracing::error!(
                        "app config {} is corrupt ({e}); backed it up to {} and reset to defaults",
                        persist.path().display(),
                        backup
                            .as_deref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default()
                    );
                    if let Err(save_err) =
                        persist.save(&serde_json::Map::<String, serde_json::Value>::new())
                    {
                        tracing::error!(
                            "failed to write clean app config after quarantine ({save_err})"
                        );
                    }
                }
                Err(quarantine_err) => {
                    tracing::error!(
                        "app config {} is corrupt ({e}) and could not be quarantined ({quarantine_err}); using defaults",
                        persist.path().display()
                    );
                }
            }
            AppConfig::default()
        }
    }
}

/// Updates a single string field in `appConfig.json` while preserving all other fields
/// (including Kotlin-only settings that Rust does not model yet).
pub fn update_app_config_string_field(
    persist: &OneFilePersist,
    key: &str,
    value: &str,
) -> std::io::Result<()> {
    let store = JsonConfigStore::new(persist.path().to_path_buf());
    store
        .update_fields(&[(key, ConfigValue::String(value.to_owned()))])
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(json: &[u8]) -> AppConfig {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        persist.save_bytes(json).unwrap();
        load_app_config(&persist)
    }

    #[test]
    fn reads_the_used_fields_and_ignores_the_rest() {
        let config = load(
            br#"{"language":"en","port":13130,"useDefaultStoragePath":false,"storagePath":"/data/cp",
                "enableDiscovery":false,"useNetworkInterfaces":"[\"en0\"]","enableClipboardRelay":true,
                "maxBackupFileSize":48,"largeFileDestinationPath":"/data/downloads"}"#,
        );
        assert_eq!(
            config,
            AppConfig {
                language: Some("en".to_string()),
                use_default_storage_path: false,
                storage_path: "/data/cp".to_string(),
                port: 13130,
                enable_discovery: false,
                use_network_interfaces: r#"["en0"]"#.into(),
                enable_clipboard_relay: true,
                max_backup_file_size: 48,
                large_file_destination_path: "/data/downloads".into(),
                ..AppConfig::default()
            }
        );
    }

    /// The capture settings under Kotlin's names, and Kotlin's defaults when absent.
    #[test]
    fn reads_the_capture_settings() {
        let config = load(
            br#"{"enablePasteboardListening":false,"enableSkipPreLaunchPasteboardContent":false,
                "lastPasteboardChangeCount":4711,"sourceExclusions":"[\"Bitwarden\"]",
                "sourceExclusionPatterns":"[\"pass\"]"}"#,
        );
        assert!(!config.enable_pasteboard_listening);
        assert_eq!(config.last_pasteboard_change_count, 4711);
        assert_eq!(config.source_exclusions, r#"["Bitwarden"]"#);
        assert_eq!(config.source_exclusion_patterns, r#"["pass"]"#);

        let defaults = AppConfig::default();
        assert!(defaults.enable_pasteboard_listening);
        assert_eq!(defaults.last_pasteboard_change_count, -1);
        assert_eq!(defaults.source_exclusions, "[]");
        assert_eq!(defaults.source_exclusion_patterns, "[]");
    }

    #[test]
    fn missing_fields_use_kotlin_defaults() {
        assert_eq!(load(br#"{}"#), AppConfig::default());
        assert_eq!(
            load(br#"{"language":"en"}"#),
            AppConfig {
                language: Some("en".to_string()),
                ..AppConfig::default()
            }
        );
        assert!(!AppConfig::default().enable_clipboard_relay);
    }

    #[test]
    fn reads_the_flat_kotlin_paste_sync_settings() {
        let config = load(
            br#"{"enableSyncText":false,"enableSyncUrl":false,"enableSyncHtml":false,
                "enableSyncRtf":false,"enableSyncImage":false,"enableSyncFile":false,
                "enableSyncColor":false,"enabledSyncFileSizeLimit":false,"maxSyncFileSize":8}"#,
        );
        assert_eq!(
            config.paste_sync,
            PasteSyncConfig {
                enable_sync_text: false,
                enable_sync_url: false,
                enable_sync_html: false,
                enable_sync_rtf: false,
                enable_sync_image: false,
                enable_sync_file: false,
                enable_sync_color: false,
                enabled_sync_file_size_limit: false,
                max_sync_file_size: 8,
            }
        );
    }

    #[test]
    fn reads_kotlin_pull_client_settings() {
        let config = load(
            br#"{"enableAutoPastePull":false,"enableAutoPullWriteClipboard":true,"enableEncryptSync":true,"maxNonFilePasteSize":4}"#,
        );
        assert!(!config.enable_auto_paste_pull);
        assert!(config.enable_auto_pull_write_clipboard);
        assert!(config.enable_encrypt_sync);
        assert_eq!(config.max_non_file_paste_size, 4);
        assert!(!AppConfig::default().enable_auto_pull_write_clipboard);
    }

    #[test]
    fn reads_the_remote_show_pairing_code_switch() {
        assert!(AppConfig::default().enable_remote_show_pairing_code);
        assert!(!load(br#"{"enableRemoteShowPairingCode":false}"#).enable_remote_show_pairing_code);
    }

    #[test]
    fn reads_the_auto_startup_switch() {
        assert!(AppConfig::default().enable_auto_start_up);
        assert!(!load(br#"{"enableAutoStartUp":false}"#).enable_auto_start_up);
    }

    #[test]
    fn reads_the_auto_download_update_switch() {
        assert!(AppConfig::default().auto_download_update);
        assert!(!load(br#"{"autoDownloadUpdate":false}"#).auto_download_update);
    }

    #[test]
    fn corrupt_or_missing_file_uses_defaults() {
        assert_eq!(load(b"{ broken"), AppConfig::default());
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        assert_eq!(load_app_config(&persist), AppConfig::default());
    }

    #[test]
    fn corrupt_file_is_quarantined_and_subsequent_updates_succeed() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let corrupt_path = dir.path().join(format!("{CONFIG_FILE_NAME}.corrupt"));
        let persist = OneFilePersist::new(config_path.clone());
        persist.save_bytes(b"{ broken json").unwrap();

        assert_eq!(load_app_config(&persist), AppConfig::default());
        assert_eq!(std::fs::read(&corrupt_path).unwrap(), b"{ broken json");
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), "{}");

        let store = JsonConfigStore::for_user_dir(dir.path());
        let updated = store
            .update_fields(&[("showGrantAccessibility", ConfigValue::Bool(false))])
            .unwrap();
        assert!(!updated.show_grant_accessibility);
        assert!(!store.load().unwrap().show_grant_accessibility);
    }

    #[test]
    fn corrupt_field_type_is_quarantined_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let corrupt_path = dir.path().join(format!("{CONFIG_FILE_NAME}.corrupt"));
        let persist = OneFilePersist::new(config_path.clone());
        persist.save_bytes(br#"{"port":"not-a-number"}"#).unwrap();

        assert_eq!(load_app_config(&persist), AppConfig::default());
        assert_eq!(
            std::fs::read(&corrupt_path).unwrap(),
            br#"{"port":"not-a-number"}"#
        );

        let store = JsonConfigStore::for_user_dir(dir.path());
        let updated = store
            .update_fields(&[("port", ConfigValue::Int(13131))])
            .unwrap();
        assert_eq!(updated.port, 13131);
    }

    #[test]
    fn update_fields_quarantines_corrupt_disk_file_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let corrupt_path = dir.path().join(format!("{CONFIG_FILE_NAME}.corrupt"));
        std::fs::write(&config_path, b"not valid json").unwrap();

        let store = JsonConfigStore::for_user_dir(dir.path());
        let updated = store
            .update_fields(&[("port", ConfigValue::Int(13132))])
            .unwrap();
        assert_eq!(updated.port, 13132);
        assert_eq!(std::fs::read(&corrupt_path).unwrap(), b"not valid json");
    }

    #[test]
    fn update_fields_quarantines_corrupt_known_field_type_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let corrupt_path = dir.path().join(format!("{CONFIG_FILE_NAME}.corrupt"));
        std::fs::write(&config_path, br#"{"port":"not-a-number","language":"en"}"#).unwrap();

        let store = JsonConfigStore::for_user_dir(dir.path());
        // Invalid patch is still rejected without quarantining or mutating disk.
        let err = store.update_fields(&[("port", ConfigValue::String("still-bad".into()))]);
        assert!(err.is_err());
        assert!(!corrupt_path.exists());

        // A valid update to another field quarantines the corrupt disk file and succeeds.
        let updated = store
            .update_fields(&[("showGrantAccessibility", ConfigValue::Bool(false))])
            .unwrap();
        assert!(!updated.show_grant_accessibility);
        assert_eq!(updated.port, AppConfig::default().port);
        assert_eq!(
            std::fs::read(&corrupt_path).unwrap(),
            br#"{"port":"not-a-number","language":"en"}"#
        );
        assert!(!store.load().unwrap().show_grant_accessibility);
    }

    #[test]
    fn update_fields_repairing_corrupt_field_preserves_other_valid_and_unknown_settings() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let corrupt_path = dir.path().join(format!("{CONFIG_FILE_NAME}.corrupt"));
        let original = br#"{"proxyHost":123,"language":"en","useDefaultStoragePath":false,"storagePath":"/custom/cp","customKotlinKey":42}"#;
        std::fs::write(&config_path, original).unwrap();

        let store = JsonConfigStore::for_user_dir(dir.path());
        let updated = store
            .update_fields(&[("proxyHost", ConfigValue::String("127.0.0.1".into()))])
            .unwrap();
        assert_eq!(updated.proxy_host, "127.0.0.1");
        assert_eq!(updated.language.as_deref(), Some("en"));
        assert!(!updated.use_default_storage_path);
        assert_eq!(updated.storage_path, "/custom/cp");
        assert_eq!(std::fs::read(&corrupt_path).unwrap(), original);

        let raw: serde_json::Value = OneFilePersist::new(config_path).read().unwrap().unwrap();
        assert_eq!(raw["proxyHost"], "127.0.0.1");
        assert_eq!(raw["language"], "en");
        assert_eq!(raw["useDefaultStoragePath"], false);
        assert_eq!(raw["storagePath"], "/custom/cp");
        assert_eq!(raw["customKotlinKey"], 42);
    }

    #[test]
    fn load_app_config_readonly_leaves_corrupt_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let corrupt_path = dir.path().join(format!("{CONFIG_FILE_NAME}.corrupt"));
        let persist = OneFilePersist::new(config_path.clone());
        persist.save_bytes(b"{ broken json").unwrap();

        assert_eq!(load_app_config_readonly(&persist), AppConfig::default());
        assert_eq!(std::fs::read(&config_path).unwrap(), b"{ broken json");
        assert!(!corrupt_path.exists());
    }

    #[test]
    fn update_string_field_preserves_unknown_kotlin_fields() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        persist
            .save_bytes(br#"{"language":"en","customKotlinKey":123,"port":13130}"#)
            .unwrap();

        update_app_config_string_field(&persist, "language", "zh_hant").unwrap();

        let raw: serde_json::Value = persist.read().unwrap().unwrap();
        assert_eq!(raw["language"], "zh_hant");
        assert_eq!(raw["customKotlinKey"], 123);
        assert_eq!(raw["port"], 13130);
        assert_eq!(
            load_app_config(&persist).language.as_deref(),
            Some("zh_hant")
        );
    }

    #[test]
    fn config_manager_updates_multiple_types_and_notifies_watchers() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        persist
            .save_bytes(br#"{"unknownLegacyFlag":true,"port":13129}"#)
            .unwrap();

        let initial = store.load().unwrap();
        assert!(initial.enable_search_window_animation);
        let manager = ConfigManager::new(store.clone(), initial);
        let rx = manager.subscribe();

        let updated = manager
            .update_fields(&[
                ("isFollowSystemTheme", ConfigValue::Bool(false)),
                ("isDarkTheme", ConfigValue::Bool(true)),
                ("searchWindowHeight", ConfigValue::Int(380)),
                ("enableSearchWindowAnimation", ConfigValue::Bool(false)),
                ("pastePanelButtonSize", ConfigValue::String("small".into())),
            ])
            .unwrap();

        assert!(!updated.is_follow_system_theme);
        assert!(updated.is_dark_theme);
        assert_eq!(updated.search_window_height, 380);
        assert!(!updated.enable_search_window_animation);
        assert_eq!(updated.paste_panel_button_size, "small");
        assert_eq!(rx.borrow().0, 2);
        assert_eq!(rx.borrow().1, updated);

        let raw: serde_json::Value = persist.read().unwrap().unwrap();
        assert_eq!(raw["unknownLegacyFlag"], true);
        assert_eq!(raw["isFollowSystemTheme"], false);
        assert_eq!(raw["isDarkTheme"], true);
        assert_eq!(raw["searchWindowHeight"], 380);
        assert_eq!(raw["enableSearchWindowAnimation"], false);
        assert_eq!(raw["pastePanelButtonSize"], "small");
    }

    #[test]
    fn config_manager_accepts_custom_store_backend() {
        struct InMemoryStore(Mutex<AppConfig>);
        impl ConfigStore for InMemoryStore {
            fn load(&self) -> io::Result<AppConfig> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn update_fields(&self, updates: &[(&str, ConfigValue)]) -> io::Result<AppConfig> {
                let mut cfg = self.0.lock().unwrap();
                for (key, value) in updates {
                    if *key == "showDockIcon"
                        && let ConfigValue::Bool(v) = value
                    {
                        cfg.show_dock_icon = *v;
                    }
                }
                Ok(cfg.clone())
            }
        }

        let store = Arc::new(InMemoryStore(Mutex::new(AppConfig::default())));
        let manager = ConfigManager::new(store, AppConfig::default());
        assert!(manager.current().show_dock_icon);
        let updated = manager
            .update_fields(&[("showDockIcon", ConfigValue::Bool(false))])
            .unwrap();
        assert!(!updated.show_dock_icon);
        assert!(!manager.current().show_dock_icon);
    }

    #[test]
    fn json_config_store_rejects_invalid_value_without_modifying_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonConfigStore::for_user_dir(dir.path());
        store
            .update_fields(&[("port", ConfigValue::Int(13130))])
            .unwrap();
        assert_eq!(store.load().unwrap().port, 13130);

        let err = store.update_fields(&[("port", ConfigValue::String("not-a-number".into()))]);
        assert!(err.is_err());
        assert_eq!(store.load().unwrap().port, 13130);
    }

    #[test]
    fn json_config_store_round_trips_network_blocking_dismissed_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonConfigStore::for_user_dir(dir.path());
        assert_eq!(
            store.load().unwrap().network_blocking_dismissed_fingerprint,
            ""
        );

        store
            .update_fields(&[(
                "networkBlockingDismissedFingerprint",
                ConfigValue::String("PUBLIC|false".into()),
            )])
            .unwrap();
        assert_eq!(
            store.load().unwrap().network_blocking_dismissed_fingerprint,
            "PUBLIC|false"
        );

        let raw = std::fs::read_to_string(dir.path().join(CONFIG_FILE_NAME)).unwrap();
        assert!(raw.contains("\"networkBlockingDismissedFingerprint\""));
    }

    #[test]
    fn json_config_store_round_trips_linux_remote_desktop_restore_token() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonConfigStore::for_user_dir(dir.path());
        assert_eq!(store.load().unwrap().linux_remote_desktop_restore_token, "");

        store
            .update_fields(&[(
                "linuxRemoteDesktopRestoreToken",
                ConfigValue::String("token_123".into()),
            )])
            .unwrap();
        assert_eq!(
            store.load().unwrap().linux_remote_desktop_restore_token,
            "token_123"
        );

        let raw = std::fs::read_to_string(dir.path().join(CONFIG_FILE_NAME)).unwrap();
        assert!(raw.contains("\"linuxRemoteDesktopRestoreToken\""));
    }

    #[test]
    fn adversarial_config_mutations_and_recovery() {
        use crate::paste::source_exclusion::DesktopSourceExclusionService;
        use crosspaste_core::paste::FileInfoTree;
        use indexmap::IndexMap;

        // 1. Explicit null on `language` decodes to None (never "null"), unknown legacy/future
        //    keys are ignored on load and preserved across updates, and non-BMP/RTL strings work.
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join(CONFIG_FILE_NAME);
        let persist = OneFilePersist::new(cfg_path.clone());
        persist
            .save_bytes(
                r#"{
                    "language": null,
                    "font": "Noto😀 \u202Ertl",
                    "storagePath": "/tmp/存储😀",
                    "ocrLanguage": "eng+chi_sim",
                    "port": 2147483647,
                    "maxStorage": -9223372036854775808,
                    "maxSyncFileSize": 9223372036854775807,
                    "sourceExclusions": "null",
                    "sourceExclusionPatterns": "[null, 123]",
                    "legacyUnknown": {"nested": [true, null]}
                }"#
                .as_bytes(),
            )
            .unwrap();
        let cfg = load_app_config_readonly(&persist);
        assert_eq!(cfg.language, None);
        assert_eq!(cfg.port, i32::MAX);
        assert_eq!(cfg.max_storage, i64::MIN);
        assert_eq!(cfg.paste_sync.max_sync_file_size, i64::MAX);

        // Malformed JSON-in-string exclusion lists exclude nothing and never panic.
        let excl = DesktopSourceExclusionService::new(
            &cfg.source_exclusions,
            &cfg.source_exclusion_patterns,
        );
        assert!(!excl.is_excluded(Some("Bitwarden")));

        // Extreme max_sync_file_size never panics in allows_paste.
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
        assert!(cfg.paste_sync.allows_paste(&file_paste));
        let min_sync = PasteSyncConfig {
            max_sync_file_size: i64::MIN,
            ..PasteSyncConfig::default()
        };
        assert!(!min_sync.allows_paste(&file_paste));
        let negative_wrap_sync = PasteSyncConfig {
            max_sync_file_size: -9_000_000_000_000,
            ..PasteSyncConfig::default()
        };
        assert!(!negative_wrap_sync.allows_paste(&file_paste));

        // Updating a field preserves unknown legacy keys without clobbering them.
        let store = JsonConfigStore::for_user_dir(dir.path());
        store
            .update_fields(&[("port", ConfigValue::Int(13129))])
            .unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(saved["port"], 13129);
        assert_eq!(
            saved["legacyUnknown"],
            serde_json::json!({"nested": [true, null]})
        );

        // 2. Explicit null on non-optional fields, type mismatches, and non-object JSON are
        //    rejected by serde, fall back cleanly on readonly load, and quarantine on owner load.
        for corrupt in [
            b"".as_slice(),
            b"   ",
            b"null",
            b"[]",
            br#"{"port":null}"#,
            br#"{"maxStorage":null}"#,
            br#"{"enableSyncText":null}"#,
            br#"{"font":null}"#,
            br#"{"port":"13129"}"#,
            br#"{"enableDiscovery":"true"}"#,
            br#"{"port":4294967296}"#,
        ] {
            assert!(
                serde_json::from_slice::<AppConfig>(corrupt).is_err(),
                "AppConfig should reject {:?}",
                String::from_utf8_lossy(corrupt)
            );
            let case_dir = tempfile::tempdir().unwrap();
            let case_persist = OneFilePersist::new(case_dir.path().join(CONFIG_FILE_NAME));
            case_persist.save_bytes(corrupt).unwrap();
            assert_eq!(
                load_app_config_readonly(&case_persist),
                AppConfig::default()
            );
            // Readonly load must not quarantine or overwrite disk.
            assert_eq!(std::fs::read(case_persist.path()).unwrap(), corrupt);

            assert_eq!(load_app_config(&case_persist), AppConfig::default());
            assert!(
                case_dir
                    .path()
                    .join(format!("{CONFIG_FILE_NAME}.corrupt"))
                    .is_file(),
                "corrupt config must be quarantined"
            );
            assert_eq!(std::fs::read_to_string(case_persist.path()).unwrap(), "{}");
        }
    }
}
