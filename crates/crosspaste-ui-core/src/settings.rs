use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crosspaste_app::app_startup::{
    reconcile_launch_at_login_from_os_with_state, update_launch_at_login_atomically,
};
use crosspaste_app::config::{
    AppConfig, ConfigManager, MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
    MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB, PastePanelButtonSize as ConfigButtonSize, ProxyType,
    ThemeMode as ConfigThemeMode,
};
use crosspaste_app::net::network_interface::NetworkInterfaceService;
use crosspaste_app::paste::source_exclusion::DesktopSourceExclusionService;
use crosspaste_app::state::{AppState, StateManager};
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

    fn from_app_theme(mode: ConfigThemeMode) -> Self {
        match mode {
            ConfigThemeMode::System => Self::System,
            ConfigThemeMode::Light => Self::Light,
            ConfigThemeMode::Dark => Self::Dark,
        }
    }

    fn to_app_theme(self) -> ConfigThemeMode {
        match self {
            Self::System => ConfigThemeMode::System,
            Self::Light => ConfigThemeMode::Light,
            Self::Dark => ConfigThemeMode::Dark,
        }
    }
}

/// Floating paste panel button size mapped to `desktop.pastePanelButtonSize` (`"normal"` / `"small"`).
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

    fn from_app_size(size: ConfigButtonSize) -> Self {
        match size {
            ConfigButtonSize::Normal => Self::Normal,
            ConfigButtonSize::Small => Self::Small,
        }
    }

    fn to_app_size(self) -> ConfigButtonSize {
        match self {
            Self::Normal => ConfigButtonSize::Normal,
            Self::Small => ConfigButtonSize::Small,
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

/// Reads persisted search-window startup preferences from `user_dir` (`config.json`, falling back
/// to legacy `appConfig.json` in memory) without modifying disk.
pub fn load_search_window_startup_prefs_from_dir(
    user_dir: &std::path::Path,
) -> SearchWindowStartupPrefs {
    let config = crosspaste_app::config::load_app_config_readonly_from_dir(user_dir);
    SearchWindowStartupPrefs {
        search_window_height: config.desktop.search_window_height.clamp(
            MIN_SEARCH_WINDOW_HEIGHT as i32,
            MAX_SEARCH_WINDOW_HEIGHT as i32,
        ) as u32,
        enable_search_window_animation: config.desktop.enable_search_window_animation,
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
    pub enable_record_text: bool,
    pub enable_record_url: bool,
    pub enable_record_html: bool,
    pub enable_record_rtf: bool,
    pub enable_record_image: bool,
    pub enable_record_file: bool,
    pub enable_record_color: bool,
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
    pub enable_cloud_sync: bool,
    pub cloud_allow_send: bool,
    pub cloud_allow_receive: bool,
    pub enable_cloud_history_backup: bool,
    pub auto_download_cloud_original_image: bool,
    pub cloud_auto_upload_max_size_mib: i64,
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
    pub text_retention_minutes: i32,
    pub clear_system_clipboard_on_expire: bool,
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
    pub enable_record_text: Option<bool>,
    pub enable_record_url: Option<bool>,
    pub enable_record_html: Option<bool>,
    pub enable_record_rtf: Option<bool>,
    pub enable_record_image: Option<bool>,
    pub enable_record_file: Option<bool>,
    pub enable_record_color: Option<bool>,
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
    pub enable_cloud_sync: Option<bool>,
    pub cloud_allow_send: Option<bool>,
    pub cloud_allow_receive: Option<bool>,
    pub enable_cloud_history_backup: Option<bool>,
    pub auto_download_cloud_original_image: Option<bool>,
    pub cloud_auto_upload_max_size_mib: Option<i64>,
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
    pub text_retention_minutes: Option<i32>,
    pub clear_system_clipboard_on_expire: Option<bool>,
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

/// Presentation-layer facade over [`ConfigManager`] and [`StateManager`].
///
/// Maps structured [`AppConfig`] and runtime [`AppState`] fields into typed UI snapshots,
/// validates patches, applies OS-level side effects (such as launch-at-login), and delivers
/// coalesced snapshots to native shells.
pub struct SettingsService {
    config_manager: Arc<ConfigManager>,
    state_manager: Arc<StateManager>,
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
        state_manager: Arc<StateManager>,
        effective_storage_root: PathBuf,
        app_version: impl Into<String>,
        apply_launch_at_login: bool,
        runtime: Handle,
    ) -> Self {
        let (host_cancel_tx, _) = watch::channel(false);
        Self {
            config_manager,
            state_manager,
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
        let (cfg_rev, cfg) = self.config_manager.current_with_revision();
        let (state_rev, state) = self.state_manager.current_with_revision();
        self.build_snapshot(&cfg, &state, combine_revisions(cfg_rev, state_rev))
    }

    /// Reconciles `enable_auto_start_up` against the live OS login-item / StartupTask state
    /// without invoking `register()`/`unregister()`, returning the latest snapshot.
    pub fn refresh_launch_at_login(&self) -> SettingsSnapshot {
        if self.apply_launch_at_login {
            let _ = reconcile_launch_at_login_from_os_with_state(
                &self.config_manager,
                &self.state_manager,
            );
        }
        self.current_snapshot()
    }

    pub fn update(&self, patch: SettingsPatch) -> Result<SettingsSnapshot, UiError> {
        // Validate every constrained field before writing either store so a rejected patch never
        // partially persists.
        if let Some(v) = patch.max_non_file_paste_size_mib
            && !(1..=64).contains(&v)
        {
            return Err(UiError::InvalidInput(
                "max_non_file_paste_size_mib must be between 1 and 64".into(),
            ));
        }
        if let Some(v) = patch.max_backup_file_size_mib
            && v < 0
        {
            return Err(UiError::InvalidInput(
                "max_backup_file_size_mib must be at least 0".into(),
            ));
        }
        if let Some(port) = patch.port
            && port < 1024
        {
            return Err(UiError::InvalidInput(
                "port must be between 1024 and 65535".into(),
            ));
        }
        if let Some(v) = patch.max_sync_file_size_mib
            && v < 0
        {
            return Err(UiError::InvalidInput(
                "max_sync_file_size_mib must be at least 0".into(),
            ));
        }
        if let Some(v) = patch.cloud_auto_upload_max_size_mib
            && !(MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB..=MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB)
                .contains(&v)
        {
            return Err(UiError::InvalidInput(format!(
                "cloud_auto_upload_max_size_mib must be between {MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB} and {MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB}"
            )));
        }
        if let Some(v) = patch.max_storage_mib
            && v < 256
        {
            return Err(UiError::InvalidInput(
                "max_storage_mib must be at least 256".into(),
            ));
        }
        if let Some(v) = patch.text_retention_minutes
            && !(crosspaste_app::clean::MIN_TEXT_RETENTION_MINUTES
                ..=crosspaste_app::clean::MAX_TEXT_RETENTION_MINUTES)
                .contains(&v)
        {
            return Err(UiError::InvalidInput(format!(
                "text_retention_minutes must be between {} and {}",
                crosspaste_app::clean::MIN_TEXT_RETENTION_MINUTES,
                crosspaste_app::clean::MAX_TEXT_RETENTION_MINUTES
            )));
        }
        if let Some(ref v) = patch.proxy_port {
            let trimmed = v.trim();
            if !trimmed.is_empty() && !is_valid_proxy_port(trimmed) {
                return Err(UiError::InvalidInput(
                    "proxy_port must be between 1 and 65535".into(),
                ));
            }
        }
        if let Some(v) = patch.mcp_server_port
            && v < 1024
        {
            return Err(UiError::InvalidInput(
                "mcp_server_port must be between 1024 and 65535".into(),
            ));
        }

        let discovery_selection_changed =
            patch.enable_discovery.is_some() || patch.use_network_interfaces.is_some();

        let has_config_update = patch.font.is_some()
            || patch.theme_mode.is_some()
            || patch.enable_auto_start_up.is_some()
            || patch.auto_download_update.is_some()
            || patch.enable_debug_mode.is_some()
            || patch.search_window_height.is_some()
            || patch.enable_search_window_animation.is_some()
            || patch.search_window_cover_taskbar.is_some()
            || patch.show_dock_icon.is_some()
            || patch.show_paste_panel_button.is_some()
            || patch.paste_panel_button_size.is_some()
            || patch.enable_pasteboard_listening.is_some()
            || patch.paste_primary_type_only.is_some()
            || patch.legacy_software_compatibility.is_some()
            || patch.enable_url_preview.is_some()
            || patch.enable_sound_effect.is_some()
            || patch.source_exclusions.is_some()
            || patch.source_exclusion_patterns.is_some()
            || patch.enable_record_text.is_some()
            || patch.enable_record_url.is_some()
            || patch.enable_record_html.is_some()
            || patch.enable_record_rtf.is_some()
            || patch.enable_record_image.is_some()
            || patch.enable_record_file.is_some()
            || patch.enable_record_color.is_some()
            || patch.max_non_file_paste_size_mib.is_some()
            || patch.max_backup_file_size_mib.is_some()
            || patch.large_file_destination_path.is_some()
            || patch.port.is_some()
            || patch.enable_discovery.is_some()
            || patch.use_network_interfaces.is_some()
            || patch.enable_encrypt_sync.is_some()
            || patch.enable_clipboard_relay.is_some()
            || patch.enable_auto_paste_pull.is_some()
            || patch.enable_auto_pull_write_clipboard.is_some()
            || patch.enable_remote_show_pairing_code.is_some()
            || patch.enable_cloud_sync.is_some()
            || patch.cloud_allow_send.is_some()
            || patch.cloud_allow_receive.is_some()
            || patch.enable_cloud_history_backup.is_some()
            || patch.auto_download_cloud_original_image.is_some()
            || patch.cloud_auto_upload_max_size_mib.is_some()
            || patch.enable_sync_text.is_some()
            || patch.enable_sync_url.is_some()
            || patch.enable_sync_html.is_some()
            || patch.enable_sync_rtf.is_some()
            || patch.enable_sync_image.is_some()
            || patch.enable_sync_file.is_some()
            || patch.enable_sync_color.is_some()
            || patch.enabled_sync_file_size_limit.is_some()
            || patch.max_sync_file_size_mib.is_some()
            || patch.enable_expiration_cleanup.is_some()
            || patch.image_clean_time_index.is_some()
            || patch.file_clean_time_index.is_some()
            || patch.text_retention_minutes.is_some()
            || patch.clear_system_clipboard_on_expire.is_some()
            || patch.enable_threshold_cleanup.is_some()
            || patch.max_storage_mib.is_some()
            || patch.cleanup_percentage.is_some()
            || patch.show_tutorial.is_some()
            || patch.ocr_language.is_some()
            || patch.use_manual_proxy.is_some()
            || patch.proxy_type.is_some()
            || patch.proxy_host.is_some()
            || patch.proxy_port.is_some()
            || patch.enable_mcp_server.is_some()
            || patch.mcp_server_port.is_some();

        let has_state_update = patch.last_seen_changelog_version.is_some()
            || patch.show_grant_accessibility.is_some()
            || patch.show_install_cli_prompt.is_some()
            || patch.linux_remote_desktop_restore_token.is_some();

        if !has_config_update && !has_state_update {
            return Ok(self.current_snapshot());
        }

        let SettingsPatch {
            font,
            theme_mode,
            enable_auto_start_up,
            auto_download_update,
            enable_debug_mode,
            search_window_height,
            enable_search_window_animation,
            search_window_cover_taskbar,
            show_dock_icon,
            show_paste_panel_button,
            paste_panel_button_size,
            enable_pasteboard_listening,
            paste_primary_type_only,
            legacy_software_compatibility,
            enable_url_preview,
            enable_sound_effect,
            source_exclusions,
            source_exclusion_patterns,
            enable_record_text,
            enable_record_url,
            enable_record_html,
            enable_record_rtf,
            enable_record_image,
            enable_record_file,
            enable_record_color,
            max_non_file_paste_size_mib,
            max_backup_file_size_mib,
            large_file_destination_path,
            port,
            enable_discovery,
            use_network_interfaces,
            enable_encrypt_sync,
            enable_clipboard_relay,
            enable_auto_paste_pull,
            enable_auto_pull_write_clipboard,
            enable_remote_show_pairing_code,
            enable_cloud_sync,
            cloud_allow_send,
            cloud_allow_receive,
            enable_cloud_history_backup,
            auto_download_cloud_original_image,
            cloud_auto_upload_max_size_mib,
            enable_sync_text,
            enable_sync_url,
            enable_sync_html,
            enable_sync_rtf,
            enable_sync_image,
            enable_sync_file,
            enable_sync_color,
            enabled_sync_file_size_limit,
            max_sync_file_size_mib,
            enable_expiration_cleanup,
            image_clean_time_index,
            file_clean_time_index,
            text_retention_minutes,
            clear_system_clipboard_on_expire,
            enable_threshold_cleanup,
            max_storage_mib,
            cleanup_percentage,
            show_tutorial,
            last_seen_changelog_version,
            ocr_language,
            use_manual_proxy,
            proxy_type,
            proxy_host,
            proxy_port,
            show_grant_accessibility,
            show_install_cli_prompt,
            enable_mcp_server,
            mcp_server_port,
            linux_remote_desktop_restore_token,
        } = patch;

        let apply_non_auto_start_config = |cfg: &mut AppConfig| {
            if let Some(font) = font {
                cfg.appearance.font = font;
            }
            if let Some(mode) = theme_mode {
                cfg.appearance.theme_mode = mode.to_app_theme();
            }
            if let Some(v) = auto_download_update {
                cfg.general.auto_download_update = v;
            }
            if let Some(v) = enable_debug_mode {
                cfg.general.enable_debug_mode = v;
            }
            if let Some(height) = search_window_height {
                let clamped = height.clamp(MIN_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT);
                cfg.desktop.search_window_height = clamped as i32;
            }
            if let Some(v) = enable_search_window_animation {
                cfg.desktop.enable_search_window_animation = v;
            }
            if let Some(v) = search_window_cover_taskbar {
                cfg.platform.windows.search_window_cover_taskbar = v;
            }
            if let Some(v) = show_dock_icon {
                cfg.platform.macos.show_dock_icon = v;
            }
            if let Some(v) = show_paste_panel_button {
                cfg.desktop.show_paste_panel_button = v;
            }
            if let Some(size) = paste_panel_button_size {
                cfg.desktop.paste_panel_button_size = size.to_app_size();
            }
            if let Some(v) = enable_pasteboard_listening {
                cfg.pasteboard.listening = v;
            }
            if let Some(v) = paste_primary_type_only {
                cfg.pasteboard.primary_type_only = v;
            }
            if let Some(v) = legacy_software_compatibility {
                cfg.platform.windows.legacy_software_compatibility = v;
            }
            if let Some(v) = enable_url_preview {
                cfg.general.enable_url_preview = v;
            }
            if let Some(v) = enable_sound_effect {
                cfg.general.enable_sound_effect = v;
            }
            if let Some(exclusions) = source_exclusions {
                cfg.pasteboard.source_exclusions =
                    DesktopSourceExclusionService::normalize_exclusions(exclusions);
            }
            if let Some(patterns) = source_exclusion_patterns {
                cfg.pasteboard.source_exclusion_patterns =
                    DesktopSourceExclusionService::normalize_patterns(patterns);
            }
            if let Some(v) = enable_record_text {
                cfg.pasteboard.content_types.text = v;
            }
            if let Some(v) = enable_record_url {
                cfg.pasteboard.content_types.url = v;
            }
            if let Some(v) = enable_record_html {
                cfg.pasteboard.content_types.html = v;
            }
            if let Some(v) = enable_record_rtf {
                cfg.pasteboard.content_types.rtf = v;
            }
            if let Some(v) = enable_record_image {
                cfg.pasteboard.content_types.image = v;
            }
            if let Some(v) = enable_record_file {
                cfg.pasteboard.content_types.file = v;
            }
            if let Some(v) = enable_record_color {
                cfg.pasteboard.content_types.color = v;
            }
            if let Some(v) = max_non_file_paste_size_mib {
                cfg.sync.max_non_file_paste_size_mib = v;
            }
            if let Some(v) = max_backup_file_size_mib {
                cfg.sync.max_backup_file_size_mib = v;
            }
            if let Some(path) = large_file_destination_path {
                cfg.sync.large_file_destination_path = path;
            }
            if let Some(port) = port {
                cfg.sync.port = port;
            }
            if let Some(v) = enable_discovery {
                cfg.sync.enable_discovery = v;
            }
            if let Some(interfaces) = use_network_interfaces {
                let mut normalized: Vec<String> = Vec::new();
                for name in interfaces {
                    let trimmed = name.trim();
                    if trimmed.is_empty() || normalized.iter().any(|existing| existing == trimmed) {
                        continue;
                    }
                    normalized.push(trimmed.to_owned());
                }
                cfg.sync.network_interfaces = normalized;
            }
            if let Some(v) = enable_encrypt_sync {
                cfg.sync.enable_encrypt_sync = v;
            }
            if let Some(v) = enable_clipboard_relay {
                cfg.sync.enable_clipboard_relay = v;
            }
            if let Some(v) = enable_auto_paste_pull {
                cfg.sync.enable_auto_paste_pull = v;
            }
            if let Some(v) = enable_auto_pull_write_clipboard {
                cfg.sync.enable_auto_pull_write_clipboard = v;
            }
            if let Some(v) = enable_remote_show_pairing_code {
                cfg.sync.enable_remote_show_pairing_code = v;
            }
            let was_cloud_sync_enabled = cfg.sync.enable_cloud_sync;
            if let Some(v) = enable_cloud_sync {
                cfg.sync.enable_cloud_sync = v;
                // Re-enabling the master toggle when both directions were turned off restores
                // bidirectional defaults so toggling the master switch is never a no-op.
                if v && !cfg.sync.cloud_allow_send
                    && !cfg.sync.cloud_allow_receive
                    && cloud_allow_send.is_none()
                    && cloud_allow_receive.is_none()
                {
                    cfg.sync.cloud_allow_send = true;
                    cfg.sync.cloud_allow_receive = true;
                }
            }
            if enable_cloud_sync.is_none()
                && !was_cloud_sync_enabled
                && (cloud_allow_send == Some(true) || cloud_allow_receive == Some(true))
            {
                // Enabling one direction from Local Device Detail while the master switch was off
                // re-activates cloud sync with only the explicitly requested direction(s).
                cfg.sync.enable_cloud_sync = true;
                cfg.sync.cloud_allow_send = cloud_allow_send.unwrap_or(false);
                cfg.sync.cloud_allow_receive = cloud_allow_receive.unwrap_or(false);
            } else {
                if let Some(v) = cloud_allow_send {
                    cfg.sync.cloud_allow_send = v;
                }
                if let Some(v) = cloud_allow_receive {
                    cfg.sync.cloud_allow_receive = v;
                }
            }
            if let Some(v) = enable_cloud_history_backup {
                cfg.sync.enable_cloud_history_backup = v;
            }
            if let Some(v) = auto_download_cloud_original_image {
                cfg.sync.auto_download_cloud_original_image = v;
            }
            if let Some(v) = cloud_auto_upload_max_size_mib {
                cfg.sync.cloud_auto_upload_max_size_mib = v;
            }
            if let Some(v) = enable_sync_text {
                cfg.sync.content_types.text = v;
            }
            if let Some(v) = enable_sync_url {
                cfg.sync.content_types.url = v;
            }
            if let Some(v) = enable_sync_html {
                cfg.sync.content_types.html = v;
            }
            if let Some(v) = enable_sync_rtf {
                cfg.sync.content_types.rtf = v;
            }
            if let Some(v) = enable_sync_image {
                cfg.sync.content_types.image = v;
            }
            if let Some(v) = enable_sync_file {
                cfg.sync.content_types.file = v;
            }
            if let Some(v) = enable_sync_color {
                cfg.sync.content_types.color = v;
            }
            if let Some(v) = enabled_sync_file_size_limit {
                cfg.sync.file_size_limit.enabled = v;
            }
            if let Some(v) = max_sync_file_size_mib {
                cfg.sync.file_size_limit.max_size_mib = v;
            }
            if let Some(v) = enable_expiration_cleanup {
                cfg.storage.expiration_cleanup.enabled = v;
            }
            if let Some(v) = image_clean_time_index {
                let clamped = v.clamp(
                    0,
                    (crosspaste_app::clean::CLEAN_TIME_OPTIONS.len() - 1) as i32,
                );
                cfg.storage.expiration_cleanup.image_clean_time_index = clamped;
            }
            if let Some(v) = file_clean_time_index {
                let clamped = v.clamp(
                    0,
                    (crosspaste_app::clean::CLEAN_TIME_OPTIONS.len() - 1) as i32,
                );
                cfg.storage.expiration_cleanup.file_clean_time_index = clamped;
            }
            if let Some(v) = text_retention_minutes {
                cfg.storage.expiration_cleanup.text_retention_minutes =
                    crosspaste_app::clean::clamp_text_retention_minutes(v);
            }
            if let Some(v) = clear_system_clipboard_on_expire {
                cfg.storage.expiration_cleanup.clear_system_clipboard = v;
            }
            if let Some(v) = enable_threshold_cleanup {
                cfg.storage.threshold_cleanup.enabled = v;
            }
            if let Some(v) = max_storage_mib {
                cfg.storage.threshold_cleanup.max_storage_mib = v;
            }
            if let Some(v) = cleanup_percentage {
                cfg.storage.threshold_cleanup.cleanup_percentage = v.clamp(10, 50);
            }
            if let Some(v) = show_tutorial {
                cfg.general.show_tutorial = v;
            }
            if let Some(v) = ocr_language {
                cfg.general.ocr_language = v;
            }
            if let Some(v) = use_manual_proxy {
                cfg.proxy.use_manual = v;
            }
            if let Some(v) = proxy_type {
                cfg.proxy.proxy_type = ProxyType::from_str_lenient(normalize_proxy_type(&v));
            }
            if let Some(v) = proxy_host {
                cfg.proxy.host = v.trim().to_owned();
            }
            if let Some(v) = proxy_port {
                cfg.proxy.port = v.trim().to_owned();
            }
            if let Some(v) = enable_mcp_server {
                cfg.mcp.enabled = v;
            }
            if let Some(v) = mcp_server_port {
                cfg.mcp.port = v;
            }
        };

        let (cfg_rev, updated_cfg) = if let Some(requested_auto_start) = enable_auto_start_up {
            let (rev, cfg, outcome) = update_launch_at_login_atomically(
                &self.config_manager,
                requested_auto_start,
                self.apply_launch_at_login,
                apply_non_auto_start_config,
            )
            .map_err(|e| UiError::InvalidInput(format!("failed to persist settings: {e}")))?;
            if outcome.effective_enabled.is_some()
                && self
                    .state_manager
                    .current()
                    .platform
                    .macos
                    .pending_login_item_registration
            {
                let _ = self.state_manager.update(|st| {
                    st.platform.macos.pending_login_item_registration = false;
                });
            }
            if let Some(reason) = outcome.rejection_message() {
                return Err(UiError::InvalidInput(reason));
            }
            (rev, cfg)
        } else if has_config_update {
            self.config_manager
                .update_with_revision(apply_non_auto_start_config)
                .map_err(|e| UiError::InvalidInput(format!("failed to persist settings: {e}")))?
        } else {
            self.config_manager.current_with_revision()
        };

        let (state_rev, updated_state) = if has_state_update {
            self.state_manager
                .update_with_revision(|st| {
                    if let Some(v) = last_seen_changelog_version {
                        st.last_seen_changelog_version = v;
                    }
                    if let Some(v) = show_grant_accessibility {
                        st.platform.macos.show_grant_accessibility = v;
                    }
                    if let Some(v) = show_install_cli_prompt {
                        st.platform.macos.show_install_cli_prompt = v;
                    }
                    if let Some(v) = linux_remote_desktop_restore_token {
                        st.platform.linux.remote_desktop_restore_token = v;
                    }
                })
                .map_err(|e| UiError::InvalidInput(format!("failed to persist state: {e}")))?
        } else {
            self.state_manager.current_with_revision()
        };

        if discovery_selection_changed && let Some(ni) = &self.network_interfaces {
            ni.refresh_unresolved_legacy_interfaces();
        }

        Ok(self.build_snapshot(
            &updated_cfg,
            &updated_state,
            combine_revisions(cfg_rev, state_rev),
        ))
    }

    pub fn subscribe(&self, listener: Arc<dyn SettingsListener>) -> SettingsSubscriptionHandle {
        let mut rx = self.config_manager.subscribe();
        let (initial_cfg_rev, initial_cfg) = rx.borrow_and_update().clone();
        let mut state_rx = self.state_manager.subscribe();
        let (initial_state_rev, initial_state) = state_rx.borrow_and_update().clone();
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
            &initial_state,
            combine_revisions(initial_cfg_rev, initial_state_rev),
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
                        let (cfg_rev, cfg) = rx.borrow_and_update().clone();
                        let (state_rev, state) = state_rx.borrow().clone();
                        let live_port = port_rx.as_ref().map(|p| *p.borrow());
                        let unresolved = unresolved_rx
                            .as_ref()
                            .map(|u| u.borrow().clone())
                            .unwrap_or_default();
                        snapshot_from_config(
                            &cfg,
                            &state,
                            combine_revisions(cfg_rev, state_rev),
                            &app_version,
                            &effective_storage_path,
                            live_port,
                            unresolved,
                        )
                    }
                    state_changed = state_rx.changed() => {
                        if state_changed.is_err() || cancelled_for_task.load(Ordering::SeqCst) {
                            break;
                        }
                        let (cfg_rev, cfg) = rx.borrow().clone();
                        let (state_rev, state) = state_rx.borrow_and_update().clone();
                        let live_port = port_rx.as_ref().map(|p| *p.borrow());
                        let unresolved = unresolved_rx
                            .as_ref()
                            .map(|u| u.borrow().clone())
                            .unwrap_or_default();
                        snapshot_from_config(
                            &cfg,
                            &state,
                            combine_revisions(cfg_rev, state_rev),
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
                        let (cfg_rev, cfg) = rx.borrow().clone();
                        let (state_rev, state) = state_rx.borrow().clone();
                        let live_port = port_rx.as_mut().map(|p| *p.borrow_and_update());
                        let unresolved = unresolved_rx
                            .as_ref()
                            .map(|u| u.borrow().clone())
                            .unwrap_or_default();
                        snapshot_from_config(
                            &cfg,
                            &state,
                            combine_revisions(cfg_rev, state_rev),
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
                        let (cfg_rev, cfg) = rx.borrow().clone();
                        let (state_rev, state) = state_rx.borrow().clone();
                        let live_port = port_rx.as_ref().map(|p| *p.borrow());
                        let unresolved = unresolved_rx
                            .as_mut()
                            .map(|u| u.borrow_and_update().clone())
                            .unwrap_or_default();
                        snapshot_from_config(
                            &cfg,
                            &state,
                            combine_revisions(cfg_rev, state_rev),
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

    fn build_snapshot(&self, cfg: &AppConfig, state: &AppState, revision: u64) -> SettingsSnapshot {
        let live_port = self.server_port.as_ref().map(|p| *p.borrow());
        let unresolved = self
            .network_interfaces
            .as_ref()
            .map(|ni| ni.unresolved_legacy_interfaces())
            .unwrap_or_default();
        snapshot_from_config(
            cfg,
            state,
            revision,
            &self.app_version,
            &self.effective_storage_path,
            live_port,
            unresolved,
        )
    }
}

fn combine_revisions(config_rev: u64, state_rev: u64) -> u64 {
    config_rev.saturating_add(state_rev).saturating_sub(1)
}

fn snapshot_from_config(
    cfg: &AppConfig,
    state: &AppState,
    revision: u64,
    app_version: &str,
    effective_storage_path: &str,
    live_port: Option<u16>,
    unresolved_legacy_network_interfaces: Vec<String>,
) -> SettingsSnapshot {
    let language_code = cfg
        .general
        .language
        .as_deref()
        .and_then(|raw| I18nCatalog::global().locale_info(raw).map(|info| info.code));
    let search_window_height = cfg.desktop.search_window_height.clamp(
        MIN_SEARCH_WINDOW_HEIGHT as i32,
        MAX_SEARCH_WINDOW_HEIGHT as i32,
    ) as u32;
    let port = live_port.unwrap_or(cfg.sync.port);

    SettingsSnapshot {
        revision,
        app_version: app_version.to_owned(),
        language_code,
        font: cfg.appearance.font.clone(),
        theme_mode: ThemeMode::from_app_theme(cfg.appearance.theme_mode),
        enable_auto_start_up: cfg.general.enable_auto_start_up,
        auto_download_update: cfg.general.auto_download_update,
        enable_debug_mode: cfg.general.enable_debug_mode,
        search_window_height,
        enable_search_window_animation: cfg.desktop.enable_search_window_animation,
        search_window_cover_taskbar: cfg.platform.windows.search_window_cover_taskbar,
        show_dock_icon: cfg.platform.macos.show_dock_icon,
        show_paste_panel_button: cfg.desktop.show_paste_panel_button,
        paste_panel_button_size: PastePanelButtonSize::from_app_size(
            cfg.desktop.paste_panel_button_size,
        ),
        enable_pasteboard_listening: cfg.pasteboard.listening,
        paste_primary_type_only: cfg.pasteboard.primary_type_only,
        legacy_software_compatibility: cfg.platform.windows.legacy_software_compatibility,
        enable_url_preview: cfg.general.enable_url_preview,
        enable_sound_effect: cfg.general.enable_sound_effect,
        source_exclusions: cfg.pasteboard.source_exclusions.clone(),
        source_exclusion_patterns: cfg.pasteboard.source_exclusion_patterns.clone(),
        enable_record_text: cfg.pasteboard.content_types.text,
        enable_record_url: cfg.pasteboard.content_types.url,
        enable_record_html: cfg.pasteboard.content_types.html,
        enable_record_rtf: cfg.pasteboard.content_types.rtf,
        enable_record_image: cfg.pasteboard.content_types.image,
        enable_record_file: cfg.pasteboard.content_types.file,
        enable_record_color: cfg.pasteboard.content_types.color,
        max_non_file_paste_size_mib: cfg.sync.max_non_file_paste_size_mib,
        max_backup_file_size_mib: cfg.sync.max_backup_file_size_mib,
        large_file_destination_path: cfg.sync.large_file_destination_path.clone(),
        resolved_large_file_destination_path:
            crosspaste_app::storage_migration::resolve_large_file_destination(cfg)
                .to_string_lossy()
                .into_owned(),
        port,
        enable_discovery: cfg.sync.enable_discovery,
        use_network_interfaces: cfg.sync.network_interfaces.clone(),
        unresolved_legacy_network_interfaces,
        enable_encrypt_sync: cfg.sync.enable_encrypt_sync,
        enable_clipboard_relay: cfg.sync.enable_clipboard_relay,
        enable_auto_paste_pull: cfg.sync.enable_auto_paste_pull,
        enable_auto_pull_write_clipboard: cfg.sync.enable_auto_pull_write_clipboard,
        enable_remote_show_pairing_code: cfg.sync.enable_remote_show_pairing_code,
        enable_cloud_sync: cfg.sync.enable_cloud_sync,
        cloud_allow_send: cfg.sync.cloud_allow_send,
        cloud_allow_receive: cfg.sync.cloud_allow_receive,
        enable_cloud_history_backup: cfg.sync.enable_cloud_history_backup,
        auto_download_cloud_original_image: cfg.sync.auto_download_cloud_original_image,
        cloud_auto_upload_max_size_mib: cfg.sync.cloud_auto_upload_max_size_mib.clamp(
            MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
            MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
        ),
        enable_sync_text: cfg.sync.content_types.text,
        enable_sync_url: cfg.sync.content_types.url,
        enable_sync_html: cfg.sync.content_types.html,
        enable_sync_rtf: cfg.sync.content_types.rtf,
        enable_sync_image: cfg.sync.content_types.image,
        enable_sync_file: cfg.sync.content_types.file,
        enable_sync_color: cfg.sync.content_types.color,
        enabled_sync_file_size_limit: cfg.sync.file_size_limit.enabled,
        max_sync_file_size_mib: cfg.sync.file_size_limit.max_size_mib,
        use_default_storage_path: cfg.storage.use_default_path,
        storage_path: cfg.storage.custom_path.clone(),
        effective_storage_path: effective_storage_path.to_owned(),
        enable_expiration_cleanup: cfg.storage.expiration_cleanup.enabled,
        image_clean_time_index: cfg.storage.expiration_cleanup.image_clean_time_index,
        file_clean_time_index: cfg.storage.expiration_cleanup.file_clean_time_index,
        text_retention_minutes: crosspaste_app::clean::clamp_text_retention_minutes(
            cfg.storage.expiration_cleanup.text_retention_minutes,
        ),
        clear_system_clipboard_on_expire: cfg.storage.expiration_cleanup.clear_system_clipboard,
        enable_threshold_cleanup: cfg.storage.threshold_cleanup.enabled,
        max_storage_mib: cfg.storage.threshold_cleanup.max_storage_mib,
        cleanup_percentage: cfg.storage.threshold_cleanup.cleanup_percentage,
        show_tutorial: cfg.general.show_tutorial,
        last_seen_changelog_version: state.last_seen_changelog_version.clone(),
        show_changelog_badge: should_show_changelog_badge(
            &state.last_seen_changelog_version,
            app_version,
        ),
        ocr_language: cfg.general.ocr_language.clone(),
        use_manual_proxy: cfg.proxy.use_manual,
        proxy_type: cfg.proxy.proxy_type.as_str().to_owned(),
        proxy_host: cfg.proxy.host.clone(),
        proxy_port: cfg.proxy.port.clone(),
        show_grant_accessibility: state.platform.macos.show_grant_accessibility,
        show_install_cli_prompt: state.platform.macos.show_install_cli_prompt,
        enable_mcp_server: cfg.mcp.enabled,
        mcp_server_port: if cfg.mcp.port >= 1024 {
            cfg.mcp.port
        } else {
            crosspaste_app::mcp::DEFAULT_PORT
        },
        linux_remote_desktop_restore_token: state
            .platform
            .linux
            .remote_desktop_restore_token
            .clone(),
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
        let state_manager = Arc::new(StateManager::for_user_dir(dir.path(), AppState::default()));
        let service = SettingsService::new(
            manager,
            state_manager,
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

        assert!(matches!(
            service.update(SettingsPatch {
                text_retention_minutes: Some(-1),
                ..Default::default()
            }),
            Err(UiError::InvalidInput(_))
        ));
        assert!(matches!(
            service.update(SettingsPatch {
                text_retention_minutes: Some(crosspaste_app::clean::MAX_TEXT_RETENTION_MINUTES + 1),
                ..Default::default()
            }),
            Err(UiError::InvalidInput(_))
        ));
        let text_updated = service
            .update(SettingsPatch {
                text_retention_minutes: Some(5),
                clear_system_clipboard_on_expire: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(text_updated.text_retention_minutes, 5);
        assert!(text_updated.clear_system_clipboard_on_expire);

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
        let state_manager = Arc::new(StateManager::for_user_dir(dir.path(), AppState::default()));
        let service = SettingsService::new(
            manager,
            state_manager,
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
        assert_eq!(
            persisted.pasteboard.source_exclusions,
            vec!["1Password", "Bitwarden"]
        );
        assert_eq!(
            persisted.pasteboard.source_exclusion_patterns,
            vec!["pass", "vault"]
        );
    }

    #[test]
    fn settings_service_allows_zero_max_sync_file_size_and_maps_zero_port() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let mut cfg = AppConfig::default();
        cfg.sync.port = 0;
        let manager = Arc::new(ConfigManager::new(store, cfg));
        let state_manager = Arc::new(StateManager::for_user_dir(dir.path(), AppState::default()));
        let service = SettingsService::new(
            manager,
            state_manager,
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
        let state_manager = Arc::new(StateManager::for_user_dir(dir.path(), AppState::default()));
        let (port_tx, port_rx) = watch::channel(0u16);
        let service = SettingsService::new(
            manager,
            state_manager,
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
        let state_manager = Arc::new(StateManager::for_user_dir(dir.path(), AppState::default()));
        let service = SettingsService::new(
            manager,
            state_manager,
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
        assert!(reloaded.platform.windows.legacy_software_compatibility);
    }

    #[test]
    fn settings_service_surfaces_and_clears_unresolved_legacy_network_interfaces() {
        use crosspaste_app::net::network_interface::{
            DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceKind,
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.sync.enable_discovery = true;
        initial.sync.network_interfaces = vec!["eth1".into()];
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let manager = Arc::new(ConfigManager::new(store, initial.clone()));
        let state_manager = Arc::new(StateManager::for_user_dir(dir.path(), AppState::default()));
        let ni = Arc::new(
            NetworkInterfaceService::with_enumerate(
                DiscoverySelection {
                    enable_discovery: true,
                    network_interfaces: initial.sync.network_interfaces,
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
            state_manager,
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

        // Persisted v2 false animation & custom height are honored and clamped.
        std::fs::write(
            dir.path().join(crosspaste_app::config::CONFIG_FILE_NAME),
            br#"{"schemaVersion":2,"desktop":{"enableSearchWindowAnimation":false,"searchWindowHeight":390}}"#,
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
            br#"{"schemaVersion":2,"desktop":{"enableSearchWindowAnimation":true,"searchWindowHeight":999}}"#,
        )
        .unwrap();
        let clamped = load_search_window_startup_prefs_from_dir(dir.path());
        assert_eq!(clamped.search_window_height, MAX_SEARCH_WINDOW_HEIGHT);
        assert!(clamped.enable_search_window_animation);

        // Legacy appConfig.json is also honored readonly when config.json does not exist yet.
        let legacy_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            legacy_dir
                .path()
                .join(crosspaste_app::config::LEGACY_CONFIG_FILE_NAME),
            br#"{"enableSearchWindowAnimation":false,"searchWindowHeight":360}"#,
        )
        .unwrap();
        let from_legacy = load_search_window_startup_prefs_from_dir(legacy_dir.path());
        assert_eq!(
            from_legacy,
            SearchWindowStartupPrefs {
                search_window_height: 360,
                enable_search_window_animation: false,
            }
        );
        assert!(
            !legacy_dir
                .path()
                .join(crosspaste_app::config::CONFIG_FILE_NAME)
                .exists()
        );
    }

    #[test]
    fn settings_service_persists_and_validates_cloud_sync_settings() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonConfigStore::for_user_dir(dir.path()));
        let manager = Arc::new(ConfigManager::new(store.clone(), AppConfig::default()));
        let state_manager = Arc::new(StateManager::for_user_dir(dir.path(), AppState::default()));
        let service = SettingsService::new(
            manager,
            state_manager,
            dir.path().to_path_buf(),
            "3.0.0",
            false,
            rt.handle().clone(),
        );

        let initial = service.current_snapshot();
        assert!(initial.enable_cloud_sync);
        assert!(initial.cloud_allow_send);
        assert!(initial.cloud_allow_receive);
        assert!(!initial.enable_cloud_history_backup);
        assert!(initial.auto_download_cloud_original_image);
        assert_eq!(initial.cloud_auto_upload_max_size_mib, 25);

        let updated = service
            .update(SettingsPatch {
                enable_cloud_sync: Some(false),
                enable_cloud_history_backup: Some(true),
                auto_download_cloud_original_image: Some(false),
                cloud_auto_upload_max_size_mib: Some(50),
                ..Default::default()
            })
            .unwrap();
        assert!(!updated.enable_cloud_sync);
        assert!(updated.enable_cloud_history_backup);
        assert!(!updated.auto_download_cloud_original_image);
        assert_eq!(updated.cloud_auto_upload_max_size_mib, 50);

        // Enabling only cloud_allow_receive while master switch was off re-enables cloud sync
        // with only receive active (never silently re-enabling send).
        let recv_only = service
            .update(SettingsPatch {
                cloud_allow_receive: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert!(recv_only.enable_cloud_sync);
        assert!(!recv_only.cloud_allow_send);
        assert!(recv_only.cloud_allow_receive);

        // Disabling both directions pauses cloud sync, then toggling master back on restores both.
        let paused = service
            .update(SettingsPatch {
                cloud_allow_receive: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(paused.enable_cloud_sync);
        assert!(!paused.cloud_allow_send);
        assert!(!paused.cloud_allow_receive);

        let restored = service
            .update(SettingsPatch {
                enable_cloud_sync: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert!(restored.enable_cloud_sync);
        assert!(restored.cloud_allow_send);
        assert!(restored.cloud_allow_receive);

        // Leave disabled to verify final persistence matches below assertions.
        service
            .update(SettingsPatch {
                enable_cloud_sync: Some(false),
                ..Default::default()
            })
            .unwrap();

        assert!(matches!(
            service.update(SettingsPatch {
                cloud_auto_upload_max_size_mib: Some(0),
                ..Default::default()
            }),
            Err(UiError::InvalidInput(_))
        ));
        assert!(matches!(
            service.update(SettingsPatch {
                cloud_auto_upload_max_size_mib: Some(101),
                ..Default::default()
            }),
            Err(UiError::InvalidInput(_))
        ));

        let persisted = store.load().unwrap();
        assert!(!persisted.sync.enable_cloud_sync);
        assert!(persisted.sync.enable_cloud_history_backup);
        assert!(!persisted.sync.auto_download_cloud_original_image);
        assert_eq!(persisted.sync.cloud_auto_upload_max_size_mib, 50);
    }
}
