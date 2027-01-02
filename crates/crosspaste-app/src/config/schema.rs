//! Structured cross-platform application configuration schema (`config.json` v2).
//!
//! Shared contract across macOS, Windows, Linux, Android, and iOS (documented in
//! `docs/config-storage.md` and `crates/crosspaste-app/schemas/config.v2.schema.json`).
//! Every object preserves unknown keys via `extra` so downgrading from a newer release never
//! drops future settings.

use std::ops::{Deref, DerefMut};

use crosspaste_core::dto::sync::SyncInfo;
use crosspaste_core::paste::{PasteData, PasteItem, PasteType};
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

pub const CONFIG_FILE_NAME: &str = "config.json";
pub const LEGACY_CONFIG_FILE_NAME: &str = "appConfig.json";
pub const CONFIG_SCHEMA_VERSION: u32 = 2;

/// Default sync listener port (matching Kotlin `DesktopAppConfig.port`).
pub const DEFAULT_PORT: u16 = crosspaste_cli_protocol::manual_add::DEFAULT_PORT;

/// Default height in logical units of the bottom horizontal search window.
pub const DEFAULT_SEARCH_WINDOW_HEIGHT: i32 = 332;

/// Auto-upload size threshold (in MiB) for cloud image/file sync.
pub const DEFAULT_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB: i64 = 25;
pub const MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB: i64 = 1;
pub const MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB: i64 = 100;

/// UI theme selection replacing legacy coupled `isFollowSystemTheme` + `isDarkTheme` booleans.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn from_legacy_flags(is_follow_system: bool, is_dark: bool) -> Self {
        if is_follow_system {
            Self::System
        } else if is_dark {
            Self::Dark
        } else {
            Self::Light
        }
    }

    pub fn to_legacy_flags(self) -> (bool, bool) {
        match self {
            Self::System => (true, false),
            Self::Light => (false, false),
            Self::Dark => (false, true),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

/// Edge-docked floating paste panel button size (`"normal"` or `"small"`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PastePanelButtonSize {
    #[default]
    Normal,
    Small,
}

impl PastePanelButtonSize {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Small => "small",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "normal" => Some(Self::Normal),
            "small" => Some(Self::Small),
            _ => None,
        }
    }

    pub fn from_str_lenient(raw: &str) -> Self {
        Self::parse_str(raw).unwrap_or(Self::Normal)
    }
}

/// Manual outbound proxy protocol (`"HTTP"` or `"SOCKS"`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyType {
    #[default]
    #[serde(rename = "HTTP")]
    Http,
    #[serde(rename = "SOCKS")]
    Socks,
}

impl ProxyType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Socks => "SOCKS",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "HTTP" => Some(Self::Http),
            "SOCKS" => Some(Self::Socks),
            _ => None,
        }
    }

    pub fn from_str_lenient(raw: &str) -> Self {
        Self::parse_str(raw).unwrap_or(Self::Http)
    }
}

/// Root structured configuration persisted in `config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    #[serde(default = "default_config_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub general: GeneralConfig,
    #[serde(default)]
    pub appearance: AppearanceConfig,
    #[serde(default)]
    pub pasteboard: PasteboardConfig,
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub proxy: ProxyConfig,
    #[serde(default)]
    pub mcp: McpConfig,
    #[serde(default)]
    pub desktop: DesktopConfig,
    #[serde(default)]
    pub platform: PlatformConfig,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GeneralConfig {
    /// Explicit UI locale code (`en`, `zh`, `zh_hant`, …); `None` follows the OS preferred locale.
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_true")]
    pub enable_auto_start_up: bool,
    #[serde(default = "default_true")]
    pub auto_download_update: bool,
    #[serde(default)]
    pub enable_debug_mode: bool,
    #[serde(default = "default_true")]
    pub enable_sound_effect: bool,
    #[serde(default = "default_true")]
    pub enable_url_preview: bool,
    #[serde(default = "default_true")]
    pub show_tutorial: bool,
    /// `+`-separated OCR language codes (e.g. `"eng+chi_sim"`).
    #[serde(default)]
    pub ocr_language: String,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppearanceConfig {
    #[serde(default)]
    pub theme_mode: ThemeMode,
    /// Optional custom UI font family name (`""` means system default).
    #[serde(default)]
    pub font: String,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PasteboardConfig {
    #[serde(default = "default_true")]
    pub listening: bool,
    #[serde(default = "default_true")]
    pub primary_type_only: bool,
    #[serde(default = "default_true")]
    pub skip_pre_launch_content: bool,
    /// Exact application names excluded from clipboard capture.
    #[serde(default)]
    pub source_exclusions: Vec<String>,
    /// Case-insensitive substrings of excluded application names.
    #[serde(default)]
    pub source_exclusion_patterns: Vec<String>,
    /// Per-type local clipboard recording toggles (independent of `sync.contentTypes`).
    #[serde(default)]
    pub content_types: ContentTypesConfig,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl PasteboardConfig {
    pub fn content_type_flags(&self) -> ContentTypeFlags {
        self.content_types.flags()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncConfig {
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_true")]
    pub enable_discovery: bool,
    /// User-selected network interface names; empty means auto-select.
    #[serde(default)]
    pub network_interfaces: Vec<String>,
    /// Blocked nearby devices (preserves unknown nested JSON fields across updates).
    #[serde(default)]
    pub blacklist: Vec<BlacklistEntry>,
    #[serde(default)]
    pub enable_encrypt_sync: bool,
    #[serde(default)]
    pub enable_clipboard_relay: bool,
    #[serde(default = "default_true")]
    pub enable_auto_paste_pull: bool,
    #[serde(default)]
    pub enable_auto_pull_write_clipboard: bool,
    #[serde(default = "default_true")]
    pub enable_remote_show_pairing_code: bool,
    #[serde(default = "default_true")]
    pub enable_cloud_sync: bool,
    #[serde(default = "default_true")]
    pub cloud_allow_send: bool,
    #[serde(default = "default_true")]
    pub cloud_allow_receive: bool,
    #[serde(default)]
    pub enable_cloud_history_backup: bool,
    #[serde(default = "default_true")]
    pub auto_download_cloud_original_image: bool,
    /// Maximum size in MiB of an image or file item automatically uploaded to CrossPaste Cloud.
    #[serde(default = "default_cloud_auto_upload_max_size_mib")]
    pub cloud_auto_upload_max_size_mib: i64,
    #[serde(default)]
    pub content_types: ContentTypesConfig,
    #[serde(default)]
    pub file_size_limit: SyncFileSizeLimitConfig,
    /// Maximum size in MiB of an individual non-file flavor in a received paste.
    #[serde(default = "default_max_non_file_paste_size")]
    pub max_non_file_paste_size_mib: i64,
    /// File items larger than this many MiB are received outside managed storage.
    #[serde(default = "default_max_backup_file_size")]
    pub max_backup_file_size_mib: i64,
    #[serde(default)]
    pub large_file_destination_path: String,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

/// Persisted per-type content toggles shared by `pasteboard.contentTypes` and `sync.contentTypes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContentTypesConfig {
    #[serde(default = "default_true")]
    pub text: bool,
    #[serde(default = "default_true")]
    pub url: bool,
    #[serde(default = "default_true")]
    pub html: bool,
    #[serde(default = "default_true")]
    pub rtf: bool,
    #[serde(default = "default_true")]
    pub image: bool,
    #[serde(default = "default_true")]
    pub file: bool,
    #[serde(default = "default_true")]
    pub color: bool,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

/// Alias retained for callers referencing the sync content types struct by its original name.
pub type SyncContentTypesConfig = ContentTypesConfig;

/// Lightweight copyable snapshot of the seven per-type boolean toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentTypeFlags {
    pub text: bool,
    pub url: bool,
    pub html: bool,
    pub rtf: bool,
    pub image: bool,
    pub file: bool,
    pub color: bool,
}

impl Default for ContentTypeFlags {
    fn default() -> Self {
        Self::all_enabled()
    }
}

impl ContentTypeFlags {
    pub const fn all_enabled() -> Self {
        Self {
            text: true,
            url: true,
            html: true,
            rtf: true,
            image: true,
            file: true,
            color: true,
        }
    }

    pub const fn all_disabled() -> Self {
        Self {
            text: false,
            url: false,
            html: false,
            rtf: false,
            image: false,
            file: false,
            color: false,
        }
    }

    pub const fn is_all_disabled(self) -> bool {
        !self.text
            && !self.url
            && !self.html
            && !self.rtf
            && !self.image
            && !self.file
            && !self.color
    }

    pub fn allows_paste_type(self, paste_type: PasteType) -> bool {
        match paste_type {
            PasteType::TEXT => self.text,
            PasteType::URL => self.url,
            PasteType::HTML => self.html,
            PasteType::RTF => self.rtf,
            PasteType::IMAGE => self.image,
            PasteType::FILE => self.file,
            PasteType::COLOR => self.color,
            _ => true,
        }
    }
}

impl ContentTypesConfig {
    pub const fn flags(&self) -> ContentTypeFlags {
        ContentTypeFlags {
            text: self.text,
            url: self.url,
            html: self.html,
            rtf: self.rtf,
            image: self.image,
            file: self.file,
            color: self.color,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncFileSizeLimitConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Threshold in MiB; sizes equal to or exceeding this limit are not synced.
    #[serde(default = "default_max_sync_file_size")]
    pub max_size_mib: i64,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

/// Sender-side paste sync filter (replaces legacy flat `PasteSyncConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteSyncConfig {
    pub enable_sync_text: bool,
    pub enable_sync_url: bool,
    pub enable_sync_html: bool,
    pub enable_sync_rtf: bool,
    pub enable_sync_image: bool,
    pub enable_sync_file: bool,
    pub enable_sync_color: bool,
    pub enabled_sync_file_size_limit: bool,
    pub max_sync_file_size: i64,
}

impl SyncConfig {
    pub fn paste_sync_policy(&self) -> PasteSyncConfig {
        PasteSyncConfig {
            enable_sync_text: self.content_types.text,
            enable_sync_url: self.content_types.url,
            enable_sync_html: self.content_types.html,
            enable_sync_rtf: self.content_types.rtf,
            enable_sync_image: self.content_types.image,
            enable_sync_file: self.content_types.file,
            enable_sync_color: self.content_types.color,
            enabled_sync_file_size_limit: self.file_size_limit.enabled,
            max_sync_file_size: self.file_size_limit.max_size_mib,
        }
    }

    pub fn allows_paste(&self, paste: &PasteData) -> bool {
        self.paste_sync_policy().allows_paste(paste)
    }

    pub fn effective_cloud_allow_send(&self) -> bool {
        self.enable_cloud_sync && self.cloud_allow_send
    }

    pub fn effective_cloud_allow_receive(&self) -> bool {
        self.enable_cloud_sync && self.cloud_allow_receive
    }

    pub fn is_cloud_sync_active(&self) -> bool {
        self.enable_cloud_sync && (self.cloud_allow_send || self.cloud_allow_receive)
    }
}

impl PasteSyncConfig {
    pub fn allows_paste(&self, paste: &PasteData) -> bool {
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
            max_sync_file_size: default_max_sync_file_size(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageConfig {
    #[serde(default = "default_true")]
    pub use_default_path: bool,
    #[serde(default)]
    pub custom_path: String,
    #[serde(default)]
    pub expiration_cleanup: ExpirationCleanupConfig,
    #[serde(default)]
    pub threshold_cleanup: ThresholdCleanupConfig,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExpirationCleanupConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_clean_time_index")]
    pub image_clean_time_index: i32,
    #[serde(default = "default_clean_time_index")]
    pub file_clean_time_index: i32,
    /// Auto-expiration retention window in minutes for untagged text-based items
    /// (`TEXT`, `URL`, `HTML`, `RTF`, `COLOR`). `0` disables text expiration ("Forever").
    #[serde(default)]
    pub text_retention_minutes: i32,
    /// When `true` and `text_retention_minutes > 0`, also clears the OS system clipboard
    /// if the active clipboard content still matches an expired text item.
    #[serde(default)]
    pub clear_system_clipboard: bool,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ThresholdCleanupConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_max_storage")]
    pub max_storage_mib: i64,
    #[serde(default = "default_cleanup_percentage")]
    pub cleanup_percentage: i32,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProxyConfig {
    #[serde(default)]
    pub use_manual: bool,
    #[serde(default, rename = "type")]
    pub proxy_type: ProxyType,
    #[serde(default = "default_proxy_host")]
    pub host: String,
    #[serde(default = "default_proxy_port")]
    pub port: String,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpConfig {
    #[serde(default)]
    pub enabled: bool,
    /// `0` means default MCP port `13130`.
    #[serde(default)]
    pub port: u16,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesktopConfig {
    #[serde(default = "default_search_window_height")]
    pub search_window_height: i32,
    #[serde(default = "default_true")]
    pub enable_search_window_animation: bool,
    #[serde(default)]
    pub show_paste_panel_button: bool,
    #[serde(default)]
    pub paste_panel_button_size: PastePanelButtonSize,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlatformConfig {
    pub macos: MacosConfig,
    pub windows: WindowsConfig,
    pub linux: LinuxConfig,
    pub android: AndroidConfig,
    pub ios: IosConfig,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MacosConfig {
    #[serde(default = "default_true")]
    pub show_dock_icon: bool,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowsConfig {
    #[serde(default)]
    pub legacy_software_compatibility: bool,
    #[serde(default)]
    pub search_window_cover_taskbar: bool,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LinuxConfig {
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AndroidConfig {
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IosConfig {
    #[serde(default = "default_true")]
    pub enable_auto_pull_pasteboard: bool,
    #[serde(default = "default_true")]
    pub show_usage_tips_entry: bool,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            general: GeneralConfig::default(),
            appearance: AppearanceConfig::default(),
            pasteboard: PasteboardConfig::default(),
            sync: SyncConfig::default(),
            storage: StorageConfig::default(),
            proxy: ProxyConfig::default(),
            mcp: McpConfig::default(),
            desktop: DesktopConfig::default(),
            platform: PlatformConfig::default(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            language: None,
            enable_auto_start_up: true,
            auto_download_update: true,
            enable_debug_mode: false,
            enable_sound_effect: true,
            enable_url_preview: true,
            show_tutorial: true,
            ocr_language: String::new(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for PasteboardConfig {
    fn default() -> Self {
        Self {
            listening: true,
            primary_type_only: true,
            skip_pre_launch_content: true,
            source_exclusions: Vec::new(),
            source_exclusion_patterns: Vec::new(),
            content_types: ContentTypesConfig::default(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            enable_discovery: true,
            network_interfaces: Vec::new(),
            blacklist: Vec::new(),
            enable_encrypt_sync: false,
            enable_clipboard_relay: false,
            enable_auto_paste_pull: true,
            enable_auto_pull_write_clipboard: false,
            enable_remote_show_pairing_code: true,
            enable_cloud_sync: true,
            cloud_allow_send: true,
            cloud_allow_receive: true,
            enable_cloud_history_backup: false,
            auto_download_cloud_original_image: true,
            cloud_auto_upload_max_size_mib: default_cloud_auto_upload_max_size_mib(),
            content_types: ContentTypesConfig::default(),
            file_size_limit: SyncFileSizeLimitConfig::default(),
            max_non_file_paste_size_mib: default_max_non_file_paste_size(),
            max_backup_file_size_mib: default_max_backup_file_size(),
            large_file_destination_path: String::new(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for ContentTypesConfig {
    fn default() -> Self {
        Self {
            text: true,
            url: true,
            html: true,
            rtf: true,
            image: true,
            file: true,
            color: true,
            extra: IndexMap::new(),
        }
    }
}

impl Default for SyncFileSizeLimitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_size_mib: default_max_sync_file_size(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            use_default_path: true,
            custom_path: String::new(),
            expiration_cleanup: ExpirationCleanupConfig::default(),
            threshold_cleanup: ThresholdCleanupConfig::default(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for ExpirationCleanupConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            image_clean_time_index: default_clean_time_index(),
            file_clean_time_index: default_clean_time_index(),
            text_retention_minutes: 0,
            clear_system_clipboard: false,
            extra: IndexMap::new(),
        }
    }
}

impl Default for ThresholdCleanupConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_storage_mib: default_max_storage(),
            cleanup_percentage: default_cleanup_percentage(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            use_manual: false,
            proxy_type: ProxyType::Http,
            host: default_proxy_host(),
            port: default_proxy_port(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            search_window_height: DEFAULT_SEARCH_WINDOW_HEIGHT,
            enable_search_window_animation: true,
            show_paste_panel_button: false,
            paste_panel_button_size: PastePanelButtonSize::Normal,
            extra: IndexMap::new(),
        }
    }
}

impl Default for MacosConfig {
    fn default() -> Self {
        Self {
            show_dock_icon: true,
            extra: IndexMap::new(),
        }
    }
}

impl Default for IosConfig {
    fn default() -> Self {
        Self {
            enable_auto_pull_pasteboard: true,
            show_usage_tips_entry: true,
            extra: IndexMap::new(),
        }
    }
}

fn default_config_schema_version() -> u32 {
    CONFIG_SCHEMA_VERSION
}

fn default_proxy_host() -> String {
    "127.0.0.1".into()
}

fn default_proxy_port() -> String {
    "7890".into()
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

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_true() -> bool {
    true
}

fn default_max_non_file_paste_size() -> i64 {
    8
}

fn default_max_backup_file_size() -> i64 {
    32
}

fn default_cloud_auto_upload_max_size_mib() -> i64 {
    DEFAULT_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB
}

fn default_max_sync_file_size() -> i64 {
    512
}

fn default_search_window_height() -> i32 {
    DEFAULT_SEARCH_WINDOW_HEIGHT
}

/// Persisted `sync.blacklist` entry pairing a typed [`SyncInfo`] with its original JSON object so
/// unrecognized fields at any nested depth (`appInfo`, `endpointInfo`, `platform`, `hostInfoList`)
/// survive read-modify-write updates verbatim while removals and known-field updates apply cleanly.
#[derive(Debug, Clone)]
pub struct BlacklistEntry {
    pub info: SyncInfo,
    raw_base: Option<Map<String, Value>>,
}

impl BlacklistEntry {
    pub fn new(info: SyncInfo) -> Self {
        Self {
            info,
            raw_base: None,
        }
    }

    pub fn into_sync_info(self) -> SyncInfo {
        self.info
    }

    fn to_merged_value(&self) -> Result<Value, serde_json::Error> {
        let typed = serde_json::to_value(&self.info)?;
        let Some(base) = &self.raw_base else {
            return Ok(typed);
        };
        let mut merged = merge_json_objects(base, typed);
        // If known optional `skip_serializing_if = "Option::is_none"` fields on `AppInfo` are
        // `None`, ensure stale values from `raw_base` are not resurrected.
        if let Some(app_obj) = merged.get_mut("appInfo").and_then(Value::as_object_mut) {
            if self.info.app_info.max_transport_version.is_none() {
                app_obj.shift_remove("maxTransportVersion");
            }
            if self.info.app_info.tls_cert_spki_sha256.is_none() {
                app_obj.shift_remove("tlsCertSpkiSha256");
            }
        }
        Ok(merged)
    }
}

impl From<SyncInfo> for BlacklistEntry {
    fn from(info: SyncInfo) -> Self {
        Self::new(info)
    }
}

impl From<BlacklistEntry> for SyncInfo {
    fn from(entry: BlacklistEntry) -> Self {
        entry.info
    }
}

impl Deref for BlacklistEntry {
    type Target = SyncInfo;

    fn deref(&self) -> &Self::Target {
        &self.info
    }
}

impl DerefMut for BlacklistEntry {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.info
    }
}

impl AsRef<SyncInfo> for BlacklistEntry {
    fn as_ref(&self) -> &SyncInfo {
        &self.info
    }
}

impl PartialEq for BlacklistEntry {
    fn eq(&self, other: &Self) -> bool {
        if self.info != other.info {
            return false;
        }
        match (self.to_merged_value(), other.to_merged_value()) {
            (Ok(a), Ok(b)) => a == b,
            _ => true,
        }
    }
}

impl Eq for BlacklistEntry {}

impl Serialize for BlacklistEntry {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let merged = self.to_merged_value().map_err(serde::ser::Error::custom)?;
        merged.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BlacklistEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let Some(raw_map) = value.as_object().cloned() else {
            return Err(serde::de::Error::custom(
                "blacklist entry must be a JSON object",
            ));
        };
        let info: SyncInfo = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        Ok(Self {
            info,
            raw_base: Some(raw_map),
        })
    }
}

fn merge_json_objects(base: &Map<String, Value>, typed: Value) -> Value {
    let Value::Object(typed_map) = typed else {
        return typed;
    };
    let mut out = base.clone();
    for (k, typed_val) in typed_map {
        match (out.get(&k), &typed_val) {
            (Some(Value::Object(base_child)), Value::Object(_)) => {
                let merged_child = merge_json_objects(base_child, typed_val);
                out.insert(k, merged_child);
            }
            (Some(Value::Array(base_arr)), Value::Array(_)) if k == "hostInfoList" => {
                let merged_arr = merge_host_info_arrays(base_arr, typed_val);
                out.insert(k, merged_arr);
            }
            _ => {
                out.insert(k, typed_val);
            }
        }
    }
    Value::Object(out)
}

fn merge_host_info_arrays(base_arr: &[Value], typed: Value) -> Value {
    let Value::Array(typed_arr) = typed else {
        return typed;
    };
    let merged = typed_arr
        .into_iter()
        .map(|typed_item| {
            let base_match = typed_item
                .as_object()
                .and_then(|obj| {
                    let addr = obj.get("hostAddress")?;
                    let prefix = obj.get("networkPrefixLength")?;
                    base_arr.iter().find(|cand| {
                        cand.as_object().is_some_and(|c| {
                            c.get("hostAddress") == Some(addr)
                                && c.get("networkPrefixLength") == Some(prefix)
                        })
                    })
                })
                .and_then(Value::as_object);
            match base_match {
                Some(base_obj) => merge_json_objects(base_obj, typed_item),
                None => typed_item,
            }
        })
        .collect();
    Value::Array(merged)
}

/// Decodes a JSON [`Value`] into [`AppConfig`], validating root object type and explicit
/// `schemaVersion >= 2`.
///
/// Future versions (`schemaVersion > CONFIG_SCHEMA_VERSION`) are preserved verbatim alongside
/// any unrecognized fields.
pub fn decode_app_config_value(value: Value) -> Result<AppConfig, String> {
    let Some(map) = value.as_object() else {
        return Err("config root must be a JSON object".into());
    };
    let Some(version_val) = map.get("schemaVersion") else {
        return Err("missing required field schemaVersion".into());
    };
    let Some(version) = version_val.as_u64() else {
        return Err("schemaVersion must be an integer >= 2".into());
    };
    if version < u64::from(CONFIG_SCHEMA_VERSION) || u32::try_from(version).is_err() {
        return Err(format!("invalid config schemaVersion {version}"));
    }
    let cfg: AppConfig = serde_json::from_value(value).map_err(|e| e.to_string())?;
    Ok(cfg)
}

pub fn encode_app_config_value(cfg: &AppConfig) -> std::io::Result<Value> {
    serde_json::to_value(cfg).map_err(std::io::Error::other)
}
