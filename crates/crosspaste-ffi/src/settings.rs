use std::sync::Arc;

use crosspaste_ui_core as ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ThemeMode {
    Light,
    System,
    Dark,
}

impl From<ui::ThemeMode> for ThemeMode {
    fn from(mode: ui::ThemeMode) -> Self {
        match mode {
            ui::ThemeMode::Light => Self::Light,
            ui::ThemeMode::System => Self::System,
            ui::ThemeMode::Dark => Self::Dark,
        }
    }
}

impl From<ThemeMode> for ui::ThemeMode {
    fn from(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::Light,
            ThemeMode::System => Self::System,
            ThemeMode::Dark => Self::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PastePanelButtonSize {
    Normal,
    Small,
}

impl From<ui::PastePanelButtonSize> for PastePanelButtonSize {
    fn from(size: ui::PastePanelButtonSize) -> Self {
        match size {
            ui::PastePanelButtonSize::Normal => Self::Normal,
            ui::PastePanelButtonSize::Small => Self::Small,
        }
    }
}

impl From<PastePanelButtonSize> for ui::PastePanelButtonSize {
    fn from(size: PastePanelButtonSize) -> Self {
        match size {
            PastePanelButtonSize::Normal => Self::Normal,
            PastePanelButtonSize::Small => Self::Small,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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
}

impl From<ui::SettingsSnapshot> for SettingsSnapshot {
    fn from(s: ui::SettingsSnapshot) -> Self {
        Self {
            revision: s.revision,
            app_version: s.app_version,
            language_code: s.language_code,
            font: s.font,
            theme_mode: s.theme_mode.into(),
            enable_auto_start_up: s.enable_auto_start_up,
            auto_download_update: s.auto_download_update,
            enable_debug_mode: s.enable_debug_mode,
            search_window_height: s.search_window_height,
            enable_search_window_animation: s.enable_search_window_animation,
            search_window_cover_taskbar: s.search_window_cover_taskbar,
            show_dock_icon: s.show_dock_icon,
            show_paste_panel_button: s.show_paste_panel_button,
            paste_panel_button_size: s.paste_panel_button_size.into(),
            enable_pasteboard_listening: s.enable_pasteboard_listening,
            paste_primary_type_only: s.paste_primary_type_only,
            legacy_software_compatibility: s.legacy_software_compatibility,
            enable_url_preview: s.enable_url_preview,
            enable_sound_effect: s.enable_sound_effect,
            source_exclusions: s.source_exclusions,
            source_exclusion_patterns: s.source_exclusion_patterns,
            enable_record_text: s.enable_record_text,
            enable_record_url: s.enable_record_url,
            enable_record_html: s.enable_record_html,
            enable_record_rtf: s.enable_record_rtf,
            enable_record_image: s.enable_record_image,
            enable_record_file: s.enable_record_file,
            enable_record_color: s.enable_record_color,
            max_non_file_paste_size_mib: s.max_non_file_paste_size_mib,
            max_backup_file_size_mib: s.max_backup_file_size_mib,
            large_file_destination_path: s.large_file_destination_path,
            resolved_large_file_destination_path: s.resolved_large_file_destination_path,
            port: s.port,
            enable_discovery: s.enable_discovery,
            use_network_interfaces: s.use_network_interfaces,
            unresolved_legacy_network_interfaces: s.unresolved_legacy_network_interfaces,
            enable_encrypt_sync: s.enable_encrypt_sync,
            enable_clipboard_relay: s.enable_clipboard_relay,
            enable_auto_paste_pull: s.enable_auto_paste_pull,
            enable_auto_pull_write_clipboard: s.enable_auto_pull_write_clipboard,
            enable_remote_show_pairing_code: s.enable_remote_show_pairing_code,
            enable_cloud_sync: s.enable_cloud_sync,
            cloud_allow_send: s.cloud_allow_send,
            cloud_allow_receive: s.cloud_allow_receive,
            enable_cloud_history_backup: s.enable_cloud_history_backup,
            auto_download_cloud_original_image: s.auto_download_cloud_original_image,
            cloud_auto_upload_max_size_mib: s.cloud_auto_upload_max_size_mib,
            enable_sync_text: s.enable_sync_text,
            enable_sync_url: s.enable_sync_url,
            enable_sync_html: s.enable_sync_html,
            enable_sync_rtf: s.enable_sync_rtf,
            enable_sync_image: s.enable_sync_image,
            enable_sync_file: s.enable_sync_file,
            enable_sync_color: s.enable_sync_color,
            enabled_sync_file_size_limit: s.enabled_sync_file_size_limit,
            max_sync_file_size_mib: s.max_sync_file_size_mib,
            use_default_storage_path: s.use_default_storage_path,
            storage_path: s.storage_path,
            effective_storage_path: s.effective_storage_path,
            enable_expiration_cleanup: s.enable_expiration_cleanup,
            image_clean_time_index: s.image_clean_time_index,
            file_clean_time_index: s.file_clean_time_index,
            text_retention_minutes: s.text_retention_minutes,
            clear_system_clipboard_on_expire: s.clear_system_clipboard_on_expire,
            enable_threshold_cleanup: s.enable_threshold_cleanup,
            max_storage_mib: s.max_storage_mib,
            cleanup_percentage: s.cleanup_percentage,
            show_tutorial: s.show_tutorial,
            last_seen_changelog_version: s.last_seen_changelog_version,
            show_changelog_badge: s.show_changelog_badge,
            ocr_language: s.ocr_language,
            use_manual_proxy: s.use_manual_proxy,
            proxy_type: s.proxy_type,
            proxy_host: s.proxy_host,
            proxy_port: s.proxy_port,
            show_grant_accessibility: s.show_grant_accessibility,
            show_install_cli_prompt: s.show_install_cli_prompt,
            enable_mcp_server: s.enable_mcp_server,
            mcp_server_port: s.mcp_server_port,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct SettingsPatch {
    #[uniffi(default = None)]
    pub font: Option<String>,
    #[uniffi(default = None)]
    pub theme_mode: Option<ThemeMode>,
    #[uniffi(default = None)]
    pub enable_auto_start_up: Option<bool>,
    #[uniffi(default = None)]
    pub auto_download_update: Option<bool>,
    #[uniffi(default = None)]
    pub enable_debug_mode: Option<bool>,
    #[uniffi(default = None)]
    pub search_window_height: Option<u32>,
    #[uniffi(default = None)]
    pub enable_search_window_animation: Option<bool>,
    #[uniffi(default = None)]
    pub search_window_cover_taskbar: Option<bool>,
    #[uniffi(default = None)]
    pub show_dock_icon: Option<bool>,
    #[uniffi(default = None)]
    pub show_paste_panel_button: Option<bool>,
    #[uniffi(default = None)]
    pub paste_panel_button_size: Option<PastePanelButtonSize>,
    #[uniffi(default = None)]
    pub enable_pasteboard_listening: Option<bool>,
    #[uniffi(default = None)]
    pub paste_primary_type_only: Option<bool>,
    #[uniffi(default = None)]
    pub legacy_software_compatibility: Option<bool>,
    #[uniffi(default = None)]
    pub enable_url_preview: Option<bool>,
    #[uniffi(default = None)]
    pub enable_sound_effect: Option<bool>,
    #[uniffi(default = None)]
    pub source_exclusions: Option<Vec<String>>,
    #[uniffi(default = None)]
    pub source_exclusion_patterns: Option<Vec<String>>,
    #[uniffi(default = None)]
    pub enable_record_text: Option<bool>,
    #[uniffi(default = None)]
    pub enable_record_url: Option<bool>,
    #[uniffi(default = None)]
    pub enable_record_html: Option<bool>,
    #[uniffi(default = None)]
    pub enable_record_rtf: Option<bool>,
    #[uniffi(default = None)]
    pub enable_record_image: Option<bool>,
    #[uniffi(default = None)]
    pub enable_record_file: Option<bool>,
    #[uniffi(default = None)]
    pub enable_record_color: Option<bool>,
    #[uniffi(default = None)]
    pub max_non_file_paste_size_mib: Option<i64>,
    #[uniffi(default = None)]
    pub max_backup_file_size_mib: Option<i64>,
    #[uniffi(default = None)]
    pub large_file_destination_path: Option<String>,
    #[uniffi(default = None)]
    pub port: Option<u16>,
    #[uniffi(default = None)]
    pub enable_discovery: Option<bool>,
    #[uniffi(default = None)]
    pub use_network_interfaces: Option<Vec<String>>,
    #[uniffi(default = None)]
    pub enable_encrypt_sync: Option<bool>,
    #[uniffi(default = None)]
    pub enable_clipboard_relay: Option<bool>,
    #[uniffi(default = None)]
    pub enable_auto_paste_pull: Option<bool>,
    #[uniffi(default = None)]
    pub enable_auto_pull_write_clipboard: Option<bool>,
    #[uniffi(default = None)]
    pub enable_remote_show_pairing_code: Option<bool>,
    #[uniffi(default = None)]
    pub enable_cloud_sync: Option<bool>,
    #[uniffi(default = None)]
    pub cloud_allow_send: Option<bool>,
    #[uniffi(default = None)]
    pub cloud_allow_receive: Option<bool>,
    #[uniffi(default = None)]
    pub enable_cloud_history_backup: Option<bool>,
    #[uniffi(default = None)]
    pub auto_download_cloud_original_image: Option<bool>,
    #[uniffi(default = None)]
    pub cloud_auto_upload_max_size_mib: Option<i64>,
    #[uniffi(default = None)]
    pub enable_sync_text: Option<bool>,
    #[uniffi(default = None)]
    pub enable_sync_url: Option<bool>,
    #[uniffi(default = None)]
    pub enable_sync_html: Option<bool>,
    #[uniffi(default = None)]
    pub enable_sync_rtf: Option<bool>,
    #[uniffi(default = None)]
    pub enable_sync_image: Option<bool>,
    #[uniffi(default = None)]
    pub enable_sync_file: Option<bool>,
    #[uniffi(default = None)]
    pub enable_sync_color: Option<bool>,
    #[uniffi(default = None)]
    pub enabled_sync_file_size_limit: Option<bool>,
    #[uniffi(default = None)]
    pub max_sync_file_size_mib: Option<i64>,
    #[uniffi(default = None)]
    pub enable_expiration_cleanup: Option<bool>,
    #[uniffi(default = None)]
    pub image_clean_time_index: Option<i32>,
    #[uniffi(default = None)]
    pub file_clean_time_index: Option<i32>,
    #[uniffi(default = None)]
    pub text_retention_minutes: Option<i32>,
    #[uniffi(default = None)]
    pub clear_system_clipboard_on_expire: Option<bool>,
    #[uniffi(default = None)]
    pub enable_threshold_cleanup: Option<bool>,
    #[uniffi(default = None)]
    pub max_storage_mib: Option<i64>,
    #[uniffi(default = None)]
    pub cleanup_percentage: Option<i32>,
    #[uniffi(default = None)]
    pub show_tutorial: Option<bool>,
    #[uniffi(default = None)]
    pub last_seen_changelog_version: Option<String>,
    #[uniffi(default = None)]
    pub ocr_language: Option<String>,
    #[uniffi(default = None)]
    pub use_manual_proxy: Option<bool>,
    #[uniffi(default = None)]
    pub proxy_type: Option<String>,
    #[uniffi(default = None)]
    pub proxy_host: Option<String>,
    #[uniffi(default = None)]
    pub proxy_port: Option<String>,
    #[uniffi(default = None)]
    pub show_grant_accessibility: Option<bool>,
    #[uniffi(default = None)]
    pub show_install_cli_prompt: Option<bool>,
    #[uniffi(default = None)]
    pub enable_mcp_server: Option<bool>,
    #[uniffi(default = None)]
    pub mcp_server_port: Option<u16>,
}

impl From<SettingsPatch> for ui::SettingsPatch {
    fn from(p: SettingsPatch) -> Self {
        Self {
            font: p.font,
            theme_mode: p.theme_mode.map(Into::into),
            enable_auto_start_up: p.enable_auto_start_up,
            auto_download_update: p.auto_download_update,
            enable_debug_mode: p.enable_debug_mode,
            search_window_height: p.search_window_height,
            enable_search_window_animation: p.enable_search_window_animation,
            search_window_cover_taskbar: p.search_window_cover_taskbar,
            show_dock_icon: p.show_dock_icon,
            show_paste_panel_button: p.show_paste_panel_button,
            paste_panel_button_size: p.paste_panel_button_size.map(Into::into),
            enable_pasteboard_listening: p.enable_pasteboard_listening,
            paste_primary_type_only: p.paste_primary_type_only,
            legacy_software_compatibility: p.legacy_software_compatibility,
            enable_url_preview: p.enable_url_preview,
            enable_sound_effect: p.enable_sound_effect,
            source_exclusions: p.source_exclusions,
            source_exclusion_patterns: p.source_exclusion_patterns,
            enable_record_text: p.enable_record_text,
            enable_record_url: p.enable_record_url,
            enable_record_html: p.enable_record_html,
            enable_record_rtf: p.enable_record_rtf,
            enable_record_image: p.enable_record_image,
            enable_record_file: p.enable_record_file,
            enable_record_color: p.enable_record_color,
            max_non_file_paste_size_mib: p.max_non_file_paste_size_mib,
            max_backup_file_size_mib: p.max_backup_file_size_mib,
            large_file_destination_path: p.large_file_destination_path,
            port: p.port,
            enable_discovery: p.enable_discovery,
            use_network_interfaces: p.use_network_interfaces,
            enable_encrypt_sync: p.enable_encrypt_sync,
            enable_clipboard_relay: p.enable_clipboard_relay,
            enable_auto_paste_pull: p.enable_auto_paste_pull,
            enable_auto_pull_write_clipboard: p.enable_auto_pull_write_clipboard,
            enable_remote_show_pairing_code: p.enable_remote_show_pairing_code,
            enable_cloud_sync: p.enable_cloud_sync,
            cloud_allow_send: p.cloud_allow_send,
            cloud_allow_receive: p.cloud_allow_receive,
            enable_cloud_history_backup: p.enable_cloud_history_backup,
            auto_download_cloud_original_image: p.auto_download_cloud_original_image,
            cloud_auto_upload_max_size_mib: p.cloud_auto_upload_max_size_mib,
            enable_sync_text: p.enable_sync_text,
            enable_sync_url: p.enable_sync_url,
            enable_sync_html: p.enable_sync_html,
            enable_sync_rtf: p.enable_sync_rtf,
            enable_sync_image: p.enable_sync_image,
            enable_sync_file: p.enable_sync_file,
            enable_sync_color: p.enable_sync_color,
            enabled_sync_file_size_limit: p.enabled_sync_file_size_limit,
            max_sync_file_size_mib: p.max_sync_file_size_mib,
            enable_expiration_cleanup: p.enable_expiration_cleanup,
            image_clean_time_index: p.image_clean_time_index,
            file_clean_time_index: p.file_clean_time_index,
            text_retention_minutes: p.text_retention_minutes,
            clear_system_clipboard_on_expire: p.clear_system_clipboard_on_expire,
            enable_threshold_cleanup: p.enable_threshold_cleanup,
            max_storage_mib: p.max_storage_mib,
            cleanup_percentage: p.cleanup_percentage,
            show_tutorial: p.show_tutorial,
            last_seen_changelog_version: p.last_seen_changelog_version,
            ocr_language: p.ocr_language,
            use_manual_proxy: p.use_manual_proxy,
            proxy_type: p.proxy_type,
            proxy_host: p.proxy_host,
            proxy_port: p.proxy_port,
            show_grant_accessibility: p.show_grant_accessibility,
            show_install_cli_prompt: p.show_install_cli_prompt,
            enable_mcp_server: p.enable_mcp_server,
            mcp_server_port: p.mcp_server_port,
            linux_remote_desktop_restore_token: None,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait SettingsListener: Send + Sync {
    fn on_snapshot(&self, snapshot: SettingsSnapshot);
}

pub(crate) struct SettingsListenerBridge {
    pub(crate) foreign: Arc<dyn SettingsListener>,
}

impl ui::SettingsListener for SettingsListenerBridge {
    fn on_snapshot(&self, snapshot: ui::SettingsSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct SettingsSubscriptionHandle {
    pub(crate) inner: ui::SettingsSubscriptionHandle,
}

#[uniffi::export]
impl SettingsSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

// MARK: - Network Interfaces FFI

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NetworkInterfaceViewModel {
    pub name: String,
    pub host_address: String,
    pub network_prefix_length: i16,
    pub is_likely_virtual: bool,
}

impl From<ui::NetworkInterfaceViewModel> for NetworkInterfaceViewModel {
    fn from(v: ui::NetworkInterfaceViewModel) -> Self {
        Self {
            name: v.name,
            host_address: v.host_address,
            network_prefix_length: v.network_prefix_length,
            is_likely_virtual: v.is_likely_virtual,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NetworkInterfacesSnapshot {
    pub revision: u64,
    pub interfaces: Vec<NetworkInterfaceViewModel>,
}

impl From<ui::NetworkInterfacesSnapshot> for NetworkInterfacesSnapshot {
    fn from(s: ui::NetworkInterfacesSnapshot) -> Self {
        Self {
            revision: s.revision,
            interfaces: s.interfaces.into_iter().map(Into::into).collect(),
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait NetworkInterfacesListener: Send + Sync {
    fn on_snapshot(&self, snapshot: NetworkInterfacesSnapshot);
}

pub(crate) struct NetworkInterfacesListenerBridge {
    pub(crate) foreign: Arc<dyn NetworkInterfacesListener>,
}

impl ui::NetworkInterfacesListener for NetworkInterfacesListenerBridge {
    fn on_snapshot(&self, snapshot: ui::NetworkInterfacesSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct NetworkInterfacesSubscriptionHandle {
    pub(crate) inner: ui::NetworkInterfacesSubscriptionHandle,
}

#[uniffi::export]
impl NetworkInterfacesSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

// MARK: - Windows Network / Firewall Diagnosis FFI

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NetworkProfile {
    Public,
    Private,
    DomainAuthenticated,
    Unknown,
    NotApplicable,
}

impl From<ui::NetworkProfile> for NetworkProfile {
    fn from(profile: ui::NetworkProfile) -> Self {
        match profile {
            ui::NetworkProfile::Public => Self::Public,
            ui::NetworkProfile::Private => Self::Private,
            ui::NetworkProfile::DomainAuthenticated => Self::DomainAuthenticated,
            ui::NetworkProfile::Unknown => Self::Unknown,
            ui::NetworkProfile::NotApplicable => Self::NotApplicable,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NetworkProfileSnapshot {
    pub revision: u64,
    pub profile: NetworkProfile,
    pub mdns_allowed: Option<bool>,
    pub is_likely_blocking: bool,
    pub is_warning_dismissed: bool,
    pub is_warning_dialog_visible: bool,
}

impl From<ui::NetworkProfileSnapshot> for NetworkProfileSnapshot {
    fn from(snapshot: ui::NetworkProfileSnapshot) -> Self {
        Self {
            revision: snapshot.revision,
            profile: snapshot.profile.into(),
            mdns_allowed: snapshot.m_dns_allowed,
            is_likely_blocking: snapshot.is_likely_blocking,
            is_warning_dismissed: snapshot.is_warning_dismissed,
            is_warning_dialog_visible: snapshot.is_warning_dialog_visible,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait NetworkProfileListener: Send + Sync {
    fn on_snapshot(&self, snapshot: NetworkProfileSnapshot);
}

pub(crate) struct NetworkProfileListenerBridge {
    pub(crate) foreign: Arc<dyn NetworkProfileListener>,
}

impl ui::NetworkProfileListener for NetworkProfileListenerBridge {
    fn on_snapshot(&self, snapshot: ui::NetworkProfileSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct NetworkProfileSubscriptionHandle {
    pub(crate) inner: ui::NetworkProfileSubscriptionHandle,
}

#[uniffi::export]
impl NetworkProfileSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

// MARK: - Sync Progress FFI

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct PasteSyncProgressItem {
    pub paste_id: i64,
    pub progress: f32,
}

impl From<ui::PasteSyncProgressItem> for PasteSyncProgressItem {
    fn from(item: ui::PasteSyncProgressItem) -> Self {
        Self {
            paste_id: item.paste_id,
            progress: item.progress,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SyncProgressSnapshot {
    pub revision: u64,
    pub items: Vec<PasteSyncProgressItem>,
}

impl From<ui::SyncProgressSnapshot> for SyncProgressSnapshot {
    fn from(snapshot: ui::SyncProgressSnapshot) -> Self {
        Self {
            revision: snapshot.revision,
            items: snapshot.items.into_iter().map(Into::into).collect(),
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait SyncProgressListener: Send + Sync {
    fn on_snapshot(&self, snapshot: SyncProgressSnapshot);
}

pub(crate) struct SyncProgressListenerBridge {
    pub(crate) foreign: Arc<dyn SyncProgressListener>,
}

impl ui::SyncProgressListener for SyncProgressListenerBridge {
    fn on_snapshot(&self, snapshot: ui::SyncProgressSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct SyncProgressSubscriptionHandle {
    pub(crate) inner: ui::SyncProgressSubscriptionHandle,
}

#[uniffi::export]
impl SyncProgressSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}
