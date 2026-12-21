use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crosspaste_app::app_startup::sync_launch_at_login_from_config;
use crosspaste_app::config::{AppConfig, ConfigManager, ConfigValue};
use crosspaste_app::net::network_interface::NetworkInterfaceService;
use crosspaste_app::paste::source_exclusion::DesktopSourceExclusionService;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::changelog::should_show_changelog_badge;
use crate::error::UiError;
use crate::i18n::I18nCatalog;
use crate::model::{
    DEFAULT_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT,
};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};
use crate::updates::{is_valid_proxy_port, normalize_proxy_type};

/// UI theme selection mapped to Kotlin `isFollowSystemTheme` + `isDarkTheme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    System,
    Dark,
}

impl ThemeMode {
    pub fn from_config(is_follow_system: bool, is_dark: bool) -> Self {
        if is_follow_system {
            Self::System
        } else if is_dark {
            Self::Dark
        } else {
            Self::Light
        }
    }

    pub fn to_config_flags(self) -> (bool, bool) {
        match self {
            Self::Light => (false, false),
            Self::System => (true, false),
            Self::Dark => (false, true),
        }
    }
}

/// Floating paste panel button size mapped to Kotlin `pastePanelButtonSize` (`"normal"` / `"small"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PastePanelButtonSize {
    Normal,
    Small,
}

impl PastePanelButtonSize {
    pub fn from_config(raw: &str) -> Self {
        if raw.eq_ignore_ascii_case("small") {
            Self::Small
        } else {
            Self::Normal
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Small => "small",
        }
    }
}

/// Startup appearance preferences pre-read from disk before [`AppHost`] finishes booting, so
/// native shells that present the Search Window prior to host startup honor persisted window
/// height and animation preferences on the very first open without modifying `appConfig.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchWindowStartupPrefs {
    pub search_window_height: u32,
    pub enable_search_window_animation: bool,
}

impl Default for SearchWindowStartupPrefs {
    fn default() -> Self {
        Self {
            search_window_height: DEFAULT_SEARCH_WINDOW_HEIGHT,
            enable_search_window_animation: true,
        }
    }
}

/// Reads persisted search-window startup preferences from the default user config directory
/// without modifying disk. Falls back to [`SearchWindowStartupPrefs::default`] if unavailable.
pub fn load_search_window_startup_prefs() -> SearchWindowStartupPrefs {
    let Ok(user_dir) = crosspaste_app::paths::user_dir() else {
        return SearchWindowStartupPrefs::default();
    };
    load_search_window_startup_prefs_from_dir(&user_dir)
}

/// Reads persisted search-window startup preferences from `user_dir/appConfig.json` without
/// modifying disk.
pub fn load_search_window_startup_prefs_from_dir(
    user_dir: &std::path::Path,
) -> SearchWindowStartupPrefs {
    let persist = crosspaste_app::persist::OneFilePersist::new(
        user_dir.join(crosspaste_app::config::CONFIG_FILE_NAME),
    );
    let config = crosspaste_app::config::load_app_config_readonly(&persist);
    SearchWindowStartupPrefs {
        search_window_height: config.search_window_height.clamp(
            MIN_SEARCH_WINDOW_HEIGHT as i32,
            MAX_SEARCH_WINDOW_HEIGHT as i32,
        ) as u32,
        enable_search_window_animation: config.enable_search_window_animation,
    }
}

/// Self-contained, revisioned snapshot of user settings for native desktop shells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsSnapshot {
    pub revision: u64,
    pub app_version: String,
    pub language_code: Option<String>,
    pub font: String,
    pub theme_mode: ThemeMode,
    pub enable_auto_start_up: bool,
    pub auto_download_update: bool,
    pub enable_debug_mode: bool,
    pub search_window_height: u32,
    pub enable_search_window_animation: bool,
    pub search_window_cover_taskbar: bool,
    pub show_dock_icon: bool,
    pub show_paste_panel_button: bool,
    pub paste_panel_button_size: PastePanelButtonSize,
    pub enable_pasteboard_listening: bool,
    pub paste_primary_type_only: bool,
    pub legacy_software_compatibility: bool,
    pub enable_url_preview: bool,
    pub enable_sound_effect: bool,
    pub source_exclusions: Vec<String>,
    pub source_exclusion_patterns: Vec<String>,
    pub max_non_file_paste_size_mib: i64,
    pub max_backup_file_size_mib: i64,
    pub large_file_destination_path: String,
    pub resolved_large_file_destination_path: String,
    pub port: u16,
    pub enable_discovery: bool,
    pub use_network_interfaces: Vec<String>,
    pub unresolved_legacy_network_interfaces: Vec<String>,
    pub enable_encrypt_sync: bool,
    pub enable_clipboard_relay: bool,
    pub enable_auto_paste_pull: bool,
    pub enable_auto_pull_write_clipboard: bool,
    pub enable_remote_show_pairing_code: bool,
    pub enable_sync_text: bool,
    pub enable_sync_url: bool,
    pub enable_sync_html: bool,
    pub enable_sync_rtf: bool,
    pub enable_sync_image: bool,
    pub enable_sync_file: bool,
    pub enable_sync_color: bool,
    pub enabled_sync_file_size_limit: bool,
    pub max_sync_file_size_mib: i64,
    pub use_default_storage_path: bool,
    pub storage_path: String,
    pub effective_storage_path: String,
    pub enable_expiration_cleanup: bool,
    pub image_clean_time_index: i32,
    pub file_clean_time_index: i32,
    pub enable_threshold_cleanup: bool,
    pub max_storage_mib: i64,
    pub cleanup_percentage: i32,
    pub show_tutorial: bool,
    pub last_seen_changelog_version: String,
    pub show_changelog_badge: bool,
    pub ocr_language: String,
    pub use_manual_proxy: bool,
    pub proxy_type: String,
    pub proxy_host: String,
    pub proxy_port: String,
    pub show_grant_accessibility: bool,
    pub show_install_cli_prompt: bool,
    pub enable_mcp_server: bool,
    pub mcp_server_port: u16,
    pub linux_remote_desktop_restore_token: String,
}

/// Partial settings update applied through [`SettingsService::update`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsPatch {
    pub font: Option<String>,
    pub theme_mode: Option<ThemeMode>,
    pub enable_auto_start_up: Option<bool>,
    pub auto_download_update: Option<bool>,
    pub enable_debug_mode: Option<bool>,
    pub search_window_height: Option<u32>,
    pub enable_search_window_animation: Option<bool>,
    pub search_window_cover_taskbar: Option<bool>,
    pub show_dock_icon: Option<bool>,
    pub show_paste_panel_button: Option<bool>,
    pub paste_panel_button_size: Option<PastePanelButtonSize>,
    pub enable_pasteboard_listening: Option<bool>,
    pub paste_primary_type_only: Option<bool>,
    pub legacy_software_compatibility: Option<bool>,
    pub enable_url_preview: Option<bool>,
    pub enable_sound_effect: Option<bool>,
    pub source_exclusions: Option<Vec<String>>,
    pub source_exclusion_patterns: Option<Vec<String>>,
    pub max_non_file_paste_size_mib: Option<i64>,
    pub max_backup_file_size_mib: Option<i64>,
    pub large_file_destination_path: Option<String>,
    pub port: Option<u16>,
    pub enable_discovery: Option<bool>,
    pub use_network_interfaces: Option<Vec<String>>,
    pub enable_encrypt_sync: Option<bool>,
    pub enable_clipboard_relay: Option<bool>,
    pub enable_auto_paste_pull: Option<bool>,
    pub enable_auto_pull_write_clipboard: Option<bool>,
    pub enable_remote_show_pairing_code: Option<bool>,
    pub enable_sync_text: Option<bool>,
    pub enable_sync_url: Option<bool>,
    pub enable_sync_html: Option<bool>,
    pub enable_sync_rtf: Option<bool>,
    pub enable_sync_image: Option<bool>,
    pub enable_sync_file: Option<bool>,
    pub enable_sync_color: Option<bool>,
    pub enabled_sync_file_size_limit: Option<bool>,
    pub max_sync_file_size_mib: Option<i64>,
    pub enable_expiration_cleanup: Option<bool>,
    pub image_clean_time_index: Option<i32>,
    pub file_clean_time_index: Option<i32>,
    pub enable_threshold_cleanup: Option<bool>,
    pub max_storage_mib: Option<i64>,
    pub cleanup_percentage: Option<i32>,
    pub show_tutorial: Option<bool>,
    pub last_seen_changelog_version: Option<String>,
    pub ocr_language: Option<String>,
    pub use_manual_proxy: Option<bool>,
    pub proxy_type: Option<String>,
    pub proxy_host: Option<String>,
    pub proxy_port: Option<String>,
    pub show_grant_accessibility: Option<bool>,
    pub show_install_cli_prompt: Option<bool>,
    pub enable_mcp_server: Option<bool>,
    pub mcp_server_port: Option<u16>,
    pub linux_remote_desktop_restore_token: Option<String>,
}

/// Callback receiving coalesced [`SettingsSnapshot`] updates.
pub trait SettingsListener: Send + Sync + 'static {
    fn on_snapshot(&self, snapshot: SettingsSnapshot);
}

/// Cancels a settings subscription when dropped or when [`Self::cancel`] is called.
pub struct SettingsSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
}

impl SettingsSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send(true);
        }
    }
}

impl Drop for SettingsSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Presentation-layer facade over [`ConfigManager`].
///
/// Maps raw [`AppConfig`] fields into typed UI snapshots, validates patches, applies OS-level
/// side effects (such as launch-at-login), and delivers coalesced snapshots to native shells.
pub struct SettingsService {
    config_manager: Arc<ConfigManager>,
    effective_storage_path: String,
    app_version: String,
    apply_launch_at_login: bool,
    server_port: Option<watch::Receiver<u16>>,
    network_interfaces: Option<Arc<NetworkInterfaceService>>,
    host_cancel_tx: watch::Sender<bool>,
    runtime: Handle,
}

impl SettingsService {
    pub fn new(
        config_manager: Arc<ConfigManager>,
        effective_storage_root: PathBuf,
        app_version: impl Into<String>,
        apply_launch_at_login: bool,
        runtime: Handle,
    ) -> Self {
        let (host_cancel_tx, _) = watch::channel(false);
        Self {
            config_manager,
            effective_storage_path: effective_storage_root.to_string_lossy().into_owned(),
            app_version: app_version.into(),
            apply_launch_at_login,
            server_port: None,
            network_interfaces: None,
            host_cancel_tx,
            runtime,
        }
    }

    /// Cancels all active subscriptions spawned by this service (called from `AppHost::shutdown`).
    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
    }

    /// Attaches the live paste server port channel so `SettingsSnapshot.port` reflects the
    /// actual bound port (including ephemeral `port == 0` binds and `0` when sync is unavailable).
    pub fn with_server_port(mut self, server_port: watch::Receiver<u16>) -> Self {
        self.server_port = Some(server_port);
        self
    }

    /// Attaches [`NetworkInterfaceService`] so `SettingsSnapshot.unresolved_legacy_network_interfaces`
    /// stays synchronized with Windows Kotlin-migration adapter resolution.
    pub fn with_network_interfaces(
        mut self,
        network_interfaces: Arc<NetworkInterfaceService>,
    ) -> Self {
        self.network_interfaces = Some(network_interfaces);
        self
    }

    pub fn app_version(&self) -> &str {
        &self.app_version
    }

    pub fn current_snapshot(&self) -> SettingsSnapshot {
        let (rev, cfg) = self.config_manager.current_with_revision();
        self.build_snapshot(&cfg, rev)
    }

    pub fn update(&self, patch: SettingsPatch) -> Result<SettingsSnapshot, UiError> {
        let mut updates: Vec<(&str, ConfigValue)> = Vec::new();
        let discovery_selection_changed =
            patch.enable_discovery.is_some() || patch.use_network_interfaces.is_some();

        if let Some(font) = patch.font {
            updates.push(("font", ConfigValue::String(font)));
        }
        if let Some(theme_mode) = patch.theme_mode {
            let (follow_system, is_dark) = theme_mode.to_config_flags();
            updates.push(("isFollowSystemTheme", ConfigValue::Bool(follow_system)));
            updates.push(("isDarkTheme", ConfigValue::Bool(is_dark)));
        }
        if let Some(enabled) = patch.enable_auto_start_up {
            updates.push(("enableAutoStartUp", ConfigValue::Bool(enabled)));
        }
        if let Some(enabled) = patch.auto_download_update {
            updates.push(("autoDownloadUpdate", ConfigValue::Bool(enabled)));
        }
        if let Some(enabled) = patch.enable_debug_mode {
            updates.push(("enableDebugMode", ConfigValue::Bool(enabled)));
        }
        if let Some(height) = patch.search_window_height {
            let clamped = height.clamp(MIN_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT);
            updates.push(("searchWindowHeight", ConfigValue::Int(i64::from(clamped))));
        }
        if let Some(enabled) = patch.enable_search_window_animation {
            updates.push(("enableSearchWindowAnimation", ConfigValue::Bool(enabled)));
        }
        if let Some(cover_taskbar) = patch.search_window_cover_taskbar {
            updates.push(("searchWindowCoverTaskbar", ConfigValue::Bool(cover_taskbar)));
        }
        if let Some(show_dock) = patch.show_dock_icon {
            updates.push(("showDockIcon", ConfigValue::Bool(show_dock)));
        }
        if let Some(show_panel_btn) = patch.show_paste_panel_button {
            updates.push(("showPastePanelButton", ConfigValue::Bool(show_panel_btn)));
        }
        if let Some(size) = patch.paste_panel_button_size {
            updates.push((
                "pastePanelButtonSize",
                ConfigValue::String(size.as_config_str().to_owned()),
            ));
        }
        if let Some(v) = patch.enable_pasteboard_listening {
            updates.push(("enablePasteboardListening", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.paste_primary_type_only {
            updates.push(("pastePrimaryTypeOnly", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.legacy_software_compatibility {
            updates.push(("legacySoftwareCompatibility", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_url_preview {
            updates.push(("enableUrlPreview", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_sound_effect {
            updates.push(("enableSoundEffect", ConfigValue::Bool(v)));
        }
        if let Some(exclusions) = patch.source_exclusions {
            let encoded =
                DesktopSourceExclusionService::encode_exclusions(exclusions).map_err(|e| {
                    UiError::InvalidInput(format!("failed to encode source_exclusions: {e}"))
                })?;
            updates.push(("sourceExclusions", ConfigValue::String(encoded)));
        }
        if let Some(patterns) = patch.source_exclusion_patterns {
            let encoded =
                DesktopSourceExclusionService::encode_patterns(patterns).map_err(|e| {
                    UiError::InvalidInput(format!(
                        "failed to encode source_exclusion_patterns: {e}"
                    ))
                })?;
            updates.push(("sourceExclusionPatterns", ConfigValue::String(encoded)));
        }
        if let Some(v) = patch.max_non_file_paste_size_mib {
            if !(1..=64).contains(&v) {
                return Err(UiError::InvalidInput(
                    "max_non_file_paste_size_mib must be between 1 and 64".into(),
                ));
            }
            updates.push(("maxNonFilePasteSize", ConfigValue::Int(v)));
        }
        if let Some(v) = patch.max_backup_file_size_mib {
            if v < 0 {
                return Err(UiError::InvalidInput(
                    "max_backup_file_size_mib must be at least 0".into(),
                ));
            }
            updates.push(("maxBackupFileSize", ConfigValue::Int(v)));
        }
        if let Some(path) = patch.large_file_destination_path {
            updates.push(("largeFileDestinationPath", ConfigValue::String(path)));
        }
        if let Some(port) = patch.port {
            if port < 1024 {
                return Err(UiError::InvalidInput(
                    "port must be between 1024 and 65535".into(),
                ));
            }
            updates.push(("port", ConfigValue::Int(i64::from(port))));
        }
        if let Some(v) = patch.enable_discovery {
            updates.push(("enableDiscovery", ConfigValue::Bool(v)));
        }
        if let Some(interfaces) = patch.use_network_interfaces {
            let mut normalized: Vec<String> = Vec::new();
            for name in interfaces {
                let trimmed = name.trim();
                if trimmed.is_empty() || normalized.iter().any(|existing| existing == trimmed) {
                    continue;
                }
                normalized.push(trimmed.to_owned());
            }
            let encoded = serde_json::to_string(&normalized).map_err(|e| {
                UiError::InvalidInput(format!("failed to encode use_network_interfaces: {e}"))
            })?;
            updates.push(("useNetworkInterfaces", ConfigValue::String(encoded)));
        }
        if let Some(v) = patch.enable_encrypt_sync {
            updates.push(("enableEncryptSync", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_clipboard_relay {
            updates.push(("enableClipboardRelay", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_auto_paste_pull {
            updates.push(("enableAutoPastePull", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_auto_pull_write_clipboard {
            updates.push(("enableAutoPullWriteClipboard", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_remote_show_pairing_code {
            updates.push(("enableRemoteShowPairingCode", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_sync_text {
            updates.push(("enableSyncText", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_sync_url {
            updates.push(("enableSyncUrl", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_sync_html {
            updates.push(("enableSyncHtml", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_sync_rtf {
            updates.push(("enableSyncRtf", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_sync_image {
            updates.push(("enableSyncImage", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_sync_file {
            updates.push(("enableSyncFile", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_sync_color {
            updates.push(("enableSyncColor", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enabled_sync_file_size_limit {
            updates.push(("enabledSyncFileSizeLimit", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.max_sync_file_size_mib {
            if v < 0 {
                return Err(UiError::InvalidInput(
                    "max_sync_file_size_mib must be at least 0".into(),
                ));
            }
            updates.push(("maxSyncFileSize", ConfigValue::Int(v)));
        }
        if let Some(v) = patch.enable_expiration_cleanup {
            updates.push(("enableExpirationCleanup", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.image_clean_time_index {
            let clamped = v.clamp(
                0,
                (crosspaste_app::clean::CLEAN_TIME_OPTIONS.len() - 1) as i32,
            );
            updates.push(("imageCleanTimeIndex", ConfigValue::Int(i64::from(clamped))));
        }
        if let Some(v) = patch.file_clean_time_index {
            let clamped = v.clamp(
                0,
                (crosspaste_app::clean::CLEAN_TIME_OPTIONS.len() - 1) as i32,
            );
            updates.push(("fileCleanTimeIndex", ConfigValue::Int(i64::from(clamped))));
        }
        if let Some(v) = patch.enable_threshold_cleanup {
            updates.push(("enableThresholdCleanup", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.max_storage_mib {
            if v < 256 {
                return Err(UiError::InvalidInput(
                    "max_storage_mib must be at least 256".into(),
                ));
            }
            updates.push(("maxStorage", ConfigValue::Int(v)));
        }
        if let Some(v) = patch.cleanup_percentage {
            let clamped = v.clamp(10, 50);
            updates.push(("cleanupPercentage", ConfigValue::Int(i64::from(clamped))));
        }
        if let Some(v) = patch.show_tutorial {
            updates.push(("showTutorial", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.last_seen_changelog_version {
            updates.push(("lastSeenChangelogVersion", ConfigValue::String(v)));
        }
        if let Some(v) = patch.ocr_language {
            updates.push(("ocrLanguage", ConfigValue::String(v)));
        }
        if let Some(v) = patch.use_manual_proxy {
            updates.push(("useManualProxy", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.proxy_type {
            updates.push((
                "proxyType",
                ConfigValue::String(normalize_proxy_type(&v).to_owned()),
            ));
        }
        if let Some(v) = patch.proxy_host {
            updates.push(("proxyHost", ConfigValue::String(v.trim().to_owned())));
        }
        if let Some(v) = patch.proxy_port {
            let trimmed = v.trim();
            if !trimmed.is_empty() && !is_valid_proxy_port(trimmed) {
                return Err(UiError::InvalidInput(
                    "proxy_port must be between 1 and 65535".into(),
                ));
            }
            updates.push(("proxyPort", ConfigValue::String(trimmed.to_owned())));
        }
        if let Some(v) = patch.show_grant_accessibility {
            updates.push(("showGrantAccessibility", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.show_install_cli_prompt {
            updates.push(("showInstallCliPrompt", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.enable_mcp_server {
            updates.push(("enableMcpServer", ConfigValue::Bool(v)));
        }
        if let Some(v) = patch.mcp_server_port {
            if v < 1024 {
                return Err(UiError::InvalidInput(
                    "mcp_server_port must be between 1024 and 65535".into(),
                ));
            }
            updates.push(("mcpServerPort", ConfigValue::Int(i64::from(v))));
        }
        if let Some(v) = patch.linux_remote_desktop_restore_token {
            updates.push(("linuxRemoteDesktopRestoreToken", ConfigValue::String(v)));
        }

        if updates.is_empty() {
            return Ok(self.current_snapshot());
        }

        let (rev, updated) = self
            .config_manager
            .update_fields_with_revision(&updates)
            .map_err(|e| UiError::InvalidInput(format!("failed to persist settings: {e}")))?;

        if discovery_selection_changed && let Some(ni) = &self.network_interfaces {
            ni.refresh_unresolved_legacy_interfaces();
        }

        if patch.enable_auto_start_up.is_some() && self.apply_launch_at_login {
            sync_launch_at_login_from_config(&self.config_manager);
        }

        Ok(self.build_snapshot(&updated, rev))
    }

    pub fn subscribe(&self, listener: Arc<dyn SettingsListener>) -> SettingsSubscriptionHandle {
        let mut rx = self.config_manager.subscribe();
        let (initial_rev, initial_cfg) = rx.borrow_and_update().clone();
        let mut port_rx = self.server_port.clone();
        let initial_live_port = port_rx.as_mut().map(|p| *p.borrow_and_update());
        let mut unresolved_rx = self
            .network_interfaces
            .as_ref()
            .map(|ni| ni.subscribe_unresolved_legacy_interfaces());
        let initial_unresolved = unresolved_rx
            .as_mut()
            .map(|u| u.borrow_and_update().clone())
            .unwrap_or_default();
        let initial = snapshot_from_config(
            &initial_cfg,
            initial_rev,
            &self.app_version,
            &self.effective_storage_path,
            initial_live_port,
            initial_unresolved,
        );
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return SettingsSubscriptionHandle {
                cancelled,
                cancel_tx: None,
            };
        }
        let cancelled_for_task = cancelled.clone();
        let effective_storage_path = self.effective_storage_path.clone();
        let app_version = self.app_version.clone();

        self.runtime.spawn(async move {
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_for_task,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_snapshot(initial),
            )
            .await
            {
                return;
            }
            loop {
                let next_snap = tokio::select! {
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
                        let (rev, cfg) = rx.borrow_and_update().clone();
                        let live_port = port_rx.as_ref().map(|p| *p.borrow());
                        let unresolved = unresolved_rx
                            .as_ref()
                            .map(|u| u.borrow().clone())
                            .unwrap_or_default();
                        snapshot_from_config(
                            &cfg,
                            rev,
                            &app_version,
                            &effective_storage_path,
                            live_port,
                            unresolved,
                        )
                    }
                    port_changed = async {
                        match port_rx.as_mut() {
                            Some(p) => p.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if port_changed.is_err() {
                            port_rx = None;
                            continue;
                        }
                        if cancelled_for_task.load(Ordering::SeqCst) {
                            break;
                        }
                        let (rev, cfg) = rx.borrow().clone();
                        let live_port = port_rx.as_mut().map(|p| *p.borrow_and_update());
                        let unresolved = unresolved_rx
                            .as_ref()
                            .map(|u| u.borrow().clone())
                            .unwrap_or_default();
                        snapshot_from_config(
                            &cfg,
                            rev,
                            &app_version,
                            &effective_storage_path,
                            live_port,
                            unresolved,
                        )
                    }
                    unresolved_changed = async {
                        match unresolved_rx.as_mut() {
                            Some(u) => u.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if unresolved_changed.is_err() {
                            unresolved_rx = None;
                            continue;
                        }
                        if cancelled_for_task.load(Ordering::SeqCst) {
                            break;
                        }
                        let (rev, cfg) = rx.borrow().clone();
                        let live_port = port_rx.as_ref().map(|p| *p.borrow());
                        let unresolved = unresolved_rx
                            .as_mut()
                            .map(|u| u.borrow_and_update().clone())
                            .unwrap_or_default();
                        snapshot_from_config(
                            &cfg,
                            rev,
                            &app_version,
                            &effective_storage_path,
                            live_port,
                            unresolved,
                        )
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &cancelled_for_task,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_snapshot(next_snap),
                )
                .await
                {
                    break;
                }
            }
        });

        SettingsSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
        }
    }

    fn build_snapshot(&self, cfg: &AppConfig, revision: u64) -> SettingsSnapshot {
        let live_port = self.server_port.as_ref().map(|p| *p.borrow());
        let unresolved = self
            .network_interfaces
            .as_ref()
            .map(|ni| ni.unresolved_legacy_interfaces())
            .unwrap_or_default();
        snapshot_from_config(
            cfg,
            revision,
            &self.app_version,
            &self.effective_storage_path,
            live_port,
            unresolved,
        )
    }
}

fn snapshot_from_config(
    cfg: &AppConfig,
    revision: u64,
    app_version: &str,
    effective_storage_path: &str,
    live_port: Option<u16>,
    unresolved_legacy_network_interfaces: Vec<String>,
) -> SettingsSnapshot {
    let language_code = cfg
        .language
        .as_deref()
        .and_then(|raw| I18nCatalog::global().locale_info(raw).map(|info| info.code));
    let search_window_height = cfg.search_window_height.clamp(
        MIN_SEARCH_WINDOW_HEIGHT as i32,
        MAX_SEARCH_WINDOW_HEIGHT as i32,
    ) as u32;
    let port = match live_port {
        Some(p) => p,
        None if cfg.port <= 0 => 0,
        None => u16::try_from(cfg.port).unwrap_or(0),
    };

    SettingsSnapshot {
        revision,
        app_version: app_version.to_owned(),
        language_code,
        font: cfg.font.clone(),
        theme_mode: ThemeMode::from_config(cfg.is_follow_system_theme, cfg.is_dark_theme),
        enable_auto_start_up: cfg.enable_auto_start_up,
        auto_download_update: cfg.auto_download_update,
        enable_debug_mode: cfg.enable_debug_mode,
        search_window_height,
        enable_search_window_animation: cfg.enable_search_window_animation,
        search_window_cover_taskbar: cfg.search_window_cover_taskbar,
        show_dock_icon: cfg.show_dock_icon,
        show_paste_panel_button: cfg.show_paste_panel_button,
        paste_panel_button_size: PastePanelButtonSize::from_config(&cfg.paste_panel_button_size),
        enable_pasteboard_listening: cfg.enable_pasteboard_listening,
        paste_primary_type_only: cfg.paste_primary_type_only,
        legacy_software_compatibility: cfg.legacy_software_compatibility,
        enable_url_preview: cfg.enable_url_preview,
        enable_sound_effect: cfg.enable_sound_effect,
        source_exclusions: DesktopSourceExclusionService::decode_list(&cfg.source_exclusions),
        source_exclusion_patterns: DesktopSourceExclusionService::decode_list(
            &cfg.source_exclusion_patterns,
        ),
        max_non_file_paste_size_mib: cfg.max_non_file_paste_size,
        max_backup_file_size_mib: cfg.max_backup_file_size,
        large_file_destination_path: cfg.large_file_destination_path.clone(),
        resolved_large_file_destination_path:
            crosspaste_app::storage_migration::resolve_large_file_destination(cfg)
                .to_string_lossy()
                .into_owned(),
        port,
        enable_discovery: cfg.enable_discovery,
        use_network_interfaces: serde_json::from_str::<Vec<String>>(&cfg.use_network_interfaces)
            .unwrap_or_default(),
        unresolved_legacy_network_interfaces,
        enable_encrypt_sync: cfg.enable_encrypt_sync,
        enable_clipboard_relay: cfg.enable_clipboard_relay,
        enable_auto_paste_pull: cfg.enable_auto_paste_pull,
        enable_auto_pull_write_clipboard: cfg.enable_auto_pull_write_clipboard,
        enable_remote_show_pairing_code: cfg.enable_remote_show_pairing_code,
        enable_sync_text: cfg.paste_sync.enable_sync_text,
        enable_sync_url: cfg.paste_sync.enable_sync_url,
        enable_sync_html: cfg.paste_sync.enable_sync_html,
        enable_sync_rtf: cfg.paste_sync.enable_sync_rtf,
        enable_sync_image: cfg.paste_sync.enable_sync_image,
        enable_sync_file: cfg.paste_sync.enable_sync_file,
        enable_sync_color: cfg.paste_sync.enable_sync_color,
        enabled_sync_file_size_limit: cfg.paste_sync.enabled_sync_file_size_limit,
        max_sync_file_size_mib: cfg.paste_sync.max_sync_file_size,
        use_default_storage_path: cfg.use_default_storage_path,
        storage_path: cfg.storage_path.clone(),
        effective_storage_path: effective_storage_path.to_owned(),
        enable_expiration_cleanup: cfg.enable_expiration_cleanup,
        image_clean_time_index: cfg.image_clean_time_index,
        file_clean_time_index: cfg.file_clean_time_index,
        enable_threshold_cleanup: cfg.enable_threshold_cleanup,
        max_storage_mib: cfg.max_storage,
        cleanup_percentage: cfg.cleanup_percentage,
        show_tutorial: cfg.show_tutorial,
        last_seen_changelog_version: cfg.last_seen_changelog_version.clone(),
        show_changelog_badge: should_show_changelog_badge(
            &cfg.last_seen_changelog_version,
            app_version,
        ),
        ocr_language: cfg.ocr_language.clone(),
        use_manual_proxy: cfg.use_manual_proxy,
        proxy_type: normalize_proxy_type(&cfg.proxy_type).to_owned(),
        proxy_host: cfg.proxy_host.clone(),
        proxy_port: cfg.proxy_port.clone(),
        show_grant_accessibility: cfg.show_grant_accessibility,
        show_install_cli_prompt: cfg.show_install_cli_prompt,
        enable_mcp_server: cfg.enable_mcp_server,
        mcp_server_port: u16::try_from(cfg.mcp_server_port)
            .ok()
            .filter(|&p| p >= 1024)
            .unwrap_or(crosspaste_app::mcp::DEFAULT_PORT),
        linux_remote_desktop_restore_token: cfg.linux_remote_desktop_restore_token.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use crosspaste_app::config::{ConfigStore, JsonConfigStore};

    use super::*;

    struct CollectingListener(Mutex<Vec<SettingsSnapshot>>);

    impl SettingsListener for CollectingListener {
        fn on_snapshot(&self, snapshot: SettingsSnapshot) {
            self.0.lock().unwrap().push(snapshot);
        }
    }

    #[test]
    fn settings_service_updates_clamps_and_notifies() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let manager = Arc::new(ConfigManager::new(store, AppConfig::default()));
        let service = SettingsService::new(
            manager,
            dir.path().to_path_buf(),
            "2.4.0",
            false,
            rt.handle().clone(),
        );

        let listener = Arc::new(CollectingListener(Mutex::new(Vec::new())));
        let _handle = service.subscribe(listener.clone());

        let updated = service
            .update(SettingsPatch {
                theme_mode: Some(ThemeMode::Dark),
                search_window_height: Some(999),
                enable_search_window_animation: Some(false),
                search_window_cover_taskbar: Some(true),
                show_dock_icon: Some(false),
                paste_panel_button_size: Some(PastePanelButtonSize::Small),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(updated.theme_mode, ThemeMode::Dark);
        assert_eq!(updated.search_window_height, MAX_SEARCH_WINDOW_HEIGHT);
        assert!(!updated.enable_search_window_animation);
        assert!(updated.search_window_cover_taskbar);
        assert!(!updated.show_dock_icon);
        assert_eq!(updated.paste_panel_button_size, PastePanelButtonSize::Small);
        assert_eq!(updated.app_version, "2.4.0");

        let invalid = service.update(SettingsPatch {
            port: Some(80),
            ..Default::default()
        });
        assert!(matches!(invalid, Err(UiError::InvalidInput(_))));

        // Allow async subscriber task to receive the update.
        std::thread::sleep(Duration::from_millis(40));
        let received = listener.0.lock().unwrap();
        assert!(!received.is_empty());
        assert_eq!(received.last().unwrap().theme_mode, ThemeMode::Dark);
    }

    #[test]
    fn settings_service_normalizes_and_persists_source_exclusions() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let manager = Arc::new(ConfigManager::new(store.clone(), AppConfig::default()));
        let service = SettingsService::new(
            manager,
            dir.path().to_path_buf(),
            "3.0.0",
            false,
            rt.handle().clone(),
        );

        let updated = service
            .update(SettingsPatch {
                source_exclusions: Some(vec![
                    "1Password".into(),
                    "".into(),
                    "1Password".into(),
                    "Bitwarden".into(),
                ]),
                source_exclusion_patterns: Some(vec![
                    "  pass  ".into(),
                    "".into(),
                    "   ".into(),
                    "PASS".into(),
                    "vault".into(),
                ]),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(updated.source_exclusions, vec!["1Password", "Bitwarden"]);
        assert_eq!(updated.source_exclusion_patterns, vec!["pass", "vault"]);

        let persisted = store.load().unwrap();
        assert_eq!(persisted.source_exclusions, r#"["1Password","Bitwarden"]"#);
        assert_eq!(persisted.source_exclusion_patterns, r#"["pass","vault"]"#);
    }

    #[test]
    fn settings_service_allows_zero_max_sync_file_size_and_maps_non_positive_port_to_zero() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let manager = Arc::new(ConfigManager::new(
            store,
            AppConfig {
                port: -1,
                ..AppConfig::default()
            },
        ));
        let service = SettingsService::new(
            manager,
            dir.path().to_path_buf(),
            "3.0.0",
            false,
            rt.handle().clone(),
        );

        assert_eq!(service.current_snapshot().port, 0);

        let zero_limit = service
            .update(SettingsPatch {
                max_sync_file_size_mib: Some(0),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(zero_limit.max_sync_file_size_mib, 0);

        let negative_limit = service.update(SettingsPatch {
            max_sync_file_size_mib: Some(-1),
            ..Default::default()
        });
        assert!(matches!(negative_limit, Err(UiError::InvalidInput(_))));
    }

    #[test]
    fn settings_service_reflects_live_server_port_channel() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let manager = Arc::new(ConfigManager::new(store, AppConfig::default()));
        let (port_tx, port_rx) = watch::channel(0u16);
        let service = SettingsService::new(
            manager,
            dir.path().to_path_buf(),
            "3.0.0",
            false,
            rt.handle().clone(),
        )
        .with_server_port(port_rx);

        assert_eq!(service.current_snapshot().port, 0);

        let listener = Arc::new(CollectingListener(Mutex::new(Vec::new())));
        let _handle = service.subscribe(listener.clone());
        port_tx.send_replace(56349);
        assert_eq!(service.current_snapshot().port, 56349);

        std::thread::sleep(Duration::from_millis(40));
        let received = listener.0.lock().unwrap();
        assert_eq!(received.last().unwrap().port, 56349);
    }

    #[test]
    fn settings_service_persists_legacy_software_compatibility() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let manager = Arc::new(ConfigManager::new(store.clone(), AppConfig::default()));
        let service = SettingsService::new(
            manager,
            dir.path().to_path_buf(),
            "3.0.0",
            false,
            rt.handle().clone(),
        );

        assert!(!service.current_snapshot().legacy_software_compatibility);

        let updated = service
            .update(SettingsPatch {
                legacy_software_compatibility: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert!(updated.legacy_software_compatibility);

        let reloaded = store.load().unwrap();
        assert!(reloaded.legacy_software_compatibility);
    }

    #[test]
    fn settings_service_surfaces_and_clears_unresolved_legacy_network_interfaces() {
        use crosspaste_app::net::network_interface::{
            DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceKind,
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let initial = AppConfig {
            enable_discovery: true,
            use_network_interfaces: r#"["eth1"]"#.into(),
            ..AppConfig::default()
        };
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let manager = Arc::new(ConfigManager::new(store, initial.clone()));
        let ni = Arc::new(
            NetworkInterfaceService::with_enumerate(
                DiscoverySelection {
                    enable_discovery: true,
                    use_network_interfaces: initial.use_network_interfaces,
                },
                Box::new(|| {
                    vec![
                        NetworkInterfaceInfo {
                            name: "以太网".into(),
                            network_prefix_length: 24,
                            host_address: "192.168.1.10".into(),
                            is_likely_virtual: false,
                            kind: NetworkInterfaceKind::Ethernet,
                        },
                        NetworkInterfaceInfo {
                            name: "以太网 2".into(),
                            network_prefix_length: 24,
                            host_address: "10.0.0.20".into(),
                            is_likely_virtual: false,
                            kind: NetworkInterfaceKind::Ethernet,
                        },
                    ]
                }),
            )
            .with_windows_legacy_migration(true)
            .with_config_manager(manager.clone()),
        );
        let service = SettingsService::new(
            manager,
            dir.path().to_path_buf(),
            "3.0.0",
            false,
            rt.handle().clone(),
        )
        .with_network_interfaces(ni.clone());

        assert!(ni.resolve_network_interfaces().is_empty());
        assert_eq!(
            service
                .current_snapshot()
                .unresolved_legacy_network_interfaces,
            vec!["eth1"]
        );

        let updated = service
            .update(SettingsPatch {
                use_network_interfaces: Some(vec!["以太网 2".into()]),
                ..Default::default()
            })
            .unwrap();
        assert!(updated.unresolved_legacy_network_interfaces.is_empty());
        assert_eq!(updated.use_network_interfaces, vec!["以太网 2"]);
    }

    #[test]
    fn load_search_window_startup_prefs_reads_persisted_values_readonly() {
        let dir = tempfile::tempdir().unwrap();
        // Missing config file yields defaults without creating a file.
        let defaults = load_search_window_startup_prefs_from_dir(dir.path());
        assert_eq!(defaults, SearchWindowStartupPrefs::default());
        assert!(
            !dir.path()
                .join(crosspaste_app::config::CONFIG_FILE_NAME)
                .exists()
        );

        // Persisted false animation & custom height are honored and clamped.
        std::fs::write(
            dir.path().join(crosspaste_app::config::CONFIG_FILE_NAME),
            br#"{"enableSearchWindowAnimation":false,"searchWindowHeight":390}"#,
        )
        .unwrap();
        let loaded = load_search_window_startup_prefs_from_dir(dir.path());
        assert_eq!(
            loaded,
            SearchWindowStartupPrefs {
                search_window_height: 390,
                enable_search_window_animation: false,
            }
        );

        // Out-of-range height is clamped to [MIN, MAX].
        std::fs::write(
            dir.path().join(crosspaste_app::config::CONFIG_FILE_NAME),
            br#"{"enableSearchWindowAnimation":true,"searchWindowHeight":999}"#,
        )
        .unwrap();
        let clamped = load_search_window_startup_prefs_from_dir(dir.path());
        assert_eq!(clamped.search_window_height, MAX_SEARCH_WINDOW_HEIGHT);
        assert!(clamped.enable_search_window_animation);
    }
}
