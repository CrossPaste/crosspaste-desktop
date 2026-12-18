//! Thin UniFFI bridge over `crosspaste-ui-core` for native foreign shells (Swift on macOS).
//!
//! Intentionally scoped to the minimal vertical slice:
//! - Application host start/stop handle (`AppHost`)
//! - Bounded history/search queries, `(created_at_ms, id)` pagination, and watch-coalesced
//!   subscriptions (`PasteCardViewModel`, `HistoryQuery`, `HistorySnapshot`, `HistoryListener`,
//!   `SubscriptionHandle`)
//! - Clipboard write / paste commands (`copy_paste`, `paste_selected`)
//!
//! ## Generating Swift bindings and building the macOS static library
//!
//! ```sh
//! cargo build -p crosspaste-ffi
//! cargo run -p crosspaste-ffi --features bindgen-cli --bin uniffi-bindgen -- \
//!     generate --library target/debug/libcrosspaste_ffi.a \
//!     --language swift --out-dir target/uniffi-swift
//! ```
//!
//! ### Linking from Swift on macOS
//!
//! Consumers statically linking `libcrosspaste_ffi.a` must link the macOS frameworks required by
//! `crosspaste-platform` (`CoreGraphics` and `ImageIO`, in addition to the default `Foundation` /
//! `Security` / `AppKit` frameworks used by a macOS app):
//!
//! ```sh
//! swiftc target/uniffi-swift/crosspaste_ffi.swift main.swift \
//!     -import-objc-header target/uniffi-swift/crosspaste_ffiFFI.h \
//!     target/debug/libcrosspaste_ffi.a \
//!     -framework CoreGraphics -framework ImageIO
//! ```

use std::fmt;
use std::sync::{Arc, Mutex};

use crosspaste_ui_core as ui;

uniffi::setup_scaffolding!();

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum CrossPasteError {
    AlreadyRunning { running_pid: Option<String> },
    StartupFailed { message: String },
    HostStopped,
    Database { message: String },
    PasteNotFound { paste_id: i64 },
    TagNotFound { tag_id: i64 },
    InvalidInput { message: String },
    PasteboardUnavailable,
    ClipboardWriteFailed { message: String },
    SyncFailed { message: String },
}

impl fmt::Display for CrossPasteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning {
                running_pid: Some(pid),
            } => write!(
                f,
                "another CrossPaste instance is already running (pid {pid})"
            ),
            Self::AlreadyRunning { running_pid: None } => {
                write!(f, "another CrossPaste instance is already running")
            }
            Self::StartupFailed { message } => write!(f, "CrossPaste failed to start: {message}"),
            Self::HostStopped => write!(f, "CrossPaste host is stopped"),
            Self::Database { message } => write!(f, "database error: {message}"),
            Self::PasteNotFound { paste_id } => write!(f, "paste {paste_id} was not found"),
            Self::TagNotFound { tag_id } => write!(f, "tag {tag_id} was not found"),
            Self::InvalidInput { message } => write!(f, "invalid input: {message}"),
            Self::PasteboardUnavailable => write!(f, "system clipboard is unavailable"),
            Self::ClipboardWriteFailed { message } => {
                write!(f, "failed to write paste to clipboard: {message}")
            }
            Self::SyncFailed { message } => write!(f, "sync failed: {message}"),
        }
    }
}

impl std::error::Error for CrossPasteError {}

impl From<ui::UiError> for CrossPasteError {
    fn from(error: ui::UiError) -> Self {
        match error {
            ui::UiError::AlreadyRunning { running_pid } => Self::AlreadyRunning { running_pid },
            ui::UiError::StartupFailed(message) => Self::StartupFailed { message },
            ui::UiError::HostStopped => Self::HostStopped,
            ui::UiError::Database(message) => Self::Database { message },
            ui::UiError::PasteNotFound { paste_id } => Self::PasteNotFound { paste_id },
            ui::UiError::TagNotFound { tag_id } => Self::TagNotFound { tag_id },
            ui::UiError::InvalidInput(message) => Self::InvalidInput { message },
            ui::UiError::PasteboardUnavailable => Self::PasteboardUnavailable,
            ui::UiError::ClipboardWriteFailed(message) => Self::ClipboardWriteFailed { message },
            ui::UiError::SyncFailed(message) => Self::SyncFailed { message },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SyncStatus {
    Running { port: u16 },
    Unavailable { reason: String },
}

impl From<ui::SyncStatus> for SyncStatus {
    fn from(status: ui::SyncStatus) -> Self {
        match status {
            ui::SyncStatus::Running { port } => Self::Running { port },
            ui::SyncStatus::Unavailable { reason } => Self::Unavailable { reason },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PasteKind {
    Text,
    Html,
    Url,
    Rtf,
    Image,
    File,
    Color,
    Unknown,
}

impl From<ui::PasteKind> for PasteKind {
    fn from(kind: ui::PasteKind) -> Self {
        match kind {
            ui::PasteKind::Text => Self::Text,
            ui::PasteKind::Html => Self::Html,
            ui::PasteKind::Url => Self::Url,
            ui::PasteKind::Rtf => Self::Rtf,
            ui::PasteKind::Image => Self::Image,
            ui::PasteKind::File => Self::File,
            ui::PasteKind::Color => Self::Color,
            ui::PasteKind::Unknown => Self::Unknown,
        }
    }
}

impl From<PasteKind> for ui::PasteKind {
    fn from(kind: PasteKind) -> Self {
        match kind {
            PasteKind::Text => Self::Text,
            PasteKind::Html => Self::Html,
            PasteKind::Url => Self::Url,
            PasteKind::Rtf => Self::Rtf,
            PasteKind::Image => Self::Image,
            PasteKind::File => Self::File,
            PasteKind::Color => Self::Color,
            PasteKind::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ConnectedDeviceViewModel {
    pub app_instance_id: String,
    pub display_name: String,
}

impl From<ui::ConnectedDeviceViewModel> for ConnectedDeviceViewModel {
    fn from(device: ui::ConnectedDeviceViewModel) -> Self {
        Self {
            app_instance_id: device.app_instance_id,
            display_name: device.display_name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PasteCardViewModel {
    pub id: i64,
    pub created_at_ms: i64,
    pub kind: PasteKind,
    pub preview: String,
    pub title: Option<String>,
    pub source_app: Option<String>,
    pub source_icon_path: Option<String>,
    pub thumbnail_path: Option<String>,
    pub color_argb: Option<i32>,
    pub file_count: Option<u32>,
    pub char_count: Option<u32>,
    pub url_title: Option<String>,
    pub url_raw: Option<String>,
    pub primary_file_name: Option<String>,
    pub primary_file_path: Option<String>,
    pub external_folder_name: Option<String>,
    pub is_ref_files: bool,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub rich_background_argb: Option<i32>,
    pub rich_preview_html: Option<String>,
    pub rich_preview_rtf: Option<String>,
    pub size_bytes: i64,
    pub favorite: bool,
    pub is_remote: bool,
    pub is_loading: bool,
}

impl From<ui::PasteCardViewModel> for PasteCardViewModel {
    fn from(card: ui::PasteCardViewModel) -> Self {
        Self {
            id: card.id,
            created_at_ms: card.created_at_ms,
            kind: card.kind.into(),
            preview: card.preview,
            title: card.title,
            source_app: card.source_app,
            source_icon_path: card.source_icon_path,
            thumbnail_path: card.thumbnail_path,
            color_argb: card.color_argb,
            file_count: card.file_count,
            char_count: card.char_count,
            url_title: card.url_title,
            url_raw: card.url_raw,
            primary_file_name: card.primary_file_name,
            primary_file_path: card.primary_file_path,
            external_folder_name: card.external_folder_name,
            is_ref_files: card.is_ref_files,
            image_width: card.image_width,
            image_height: card.image_height,
            rich_background_argb: card.rich_background_argb,
            rich_preview_html: card.rich_preview_html,
            rich_preview_rtf: card.rich_preview_rtf,
            size_bytes: card.size_bytes,
            favorite: card.favorite,
            is_remote: card.is_remote,
            is_loading: card.is_loading,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PasteTagViewModel {
    pub id: i64,
    pub name: String,
    pub color: i64,
    pub sort_order: i64,
}

impl From<ui::PasteTagViewModel> for PasteTagViewModel {
    fn from(tag: ui::PasteTagViewModel) -> Self {
        Self {
            id: tag.id,
            name: tag.name,
            color: tag.color,
            sort_order: tag.sort_order,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PasteDetailViewModel {
    pub id: i64,
    pub created_at_ms: i64,
    pub kind: PasteKind,
    pub title: Option<String>,
    pub source_app: Option<String>,
    pub source_icon_path: Option<String>,
    pub full_text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub url: Option<String>,
    pub url_title: Option<String>,
    pub color_argb: Option<i32>,
    pub image_path: Option<String>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub file_paths: Vec<String>,
    pub size_bytes: i64,
    pub favorite: bool,
    pub is_remote: bool,
    pub tag_ids: Vec<i64>,
}

impl From<ui::PasteDetailViewModel> for PasteDetailViewModel {
    fn from(detail: ui::PasteDetailViewModel) -> Self {
        Self {
            id: detail.id,
            created_at_ms: detail.created_at_ms,
            kind: detail.kind.into(),
            title: detail.title,
            source_app: detail.source_app,
            source_icon_path: detail.source_icon_path,
            full_text: detail.full_text,
            html: detail.html,
            rtf: detail.rtf,
            url: detail.url,
            url_title: detail.url_title,
            color_argb: detail.color_argb,
            image_path: detail.image_path,
            image_width: detail.image_width,
            image_height: detail.image_height,
            file_paths: detail.file_paths,
            size_bytes: detail.size_bytes,
            favorite: detail.favorite,
            is_remote: detail.is_remote,
            tag_ids: detail.tag_ids,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RelativeTimeUnit {
    Now,
    SecondsAgo,
    MinutesAgo,
    HoursAgo,
    DaysAgo,
    WeeksAgo,
    MonthsAgo,
    YearsAgo,
}

impl From<ui::RelativeTimeUnit> for RelativeTimeUnit {
    fn from(unit: ui::RelativeTimeUnit) -> Self {
        match unit {
            ui::RelativeTimeUnit::Now => Self::Now,
            ui::RelativeTimeUnit::SecondsAgo => Self::SecondsAgo,
            ui::RelativeTimeUnit::MinutesAgo => Self::MinutesAgo,
            ui::RelativeTimeUnit::HoursAgo => Self::HoursAgo,
            ui::RelativeTimeUnit::DaysAgo => Self::DaysAgo,
            ui::RelativeTimeUnit::WeeksAgo => Self::WeeksAgo,
            ui::RelativeTimeUnit::MonthsAgo => Self::MonthsAgo,
            ui::RelativeTimeUnit::YearsAgo => Self::YearsAgo,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RelativeTime {
    pub value: Option<u32>,
    pub unit: RelativeTimeUnit,
    pub label: String,
}

impl From<ui::RelativeTime> for RelativeTime {
    fn from(rt: ui::RelativeTime) -> Self {
        Self {
            value: rt.value,
            unit: rt.unit.into(),
            label: rt.label,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct HistoryCursor {
    pub created_at_ms: i64,
    pub id: i64,
}

impl From<ui::HistoryCursor> for HistoryCursor {
    fn from(cursor: ui::HistoryCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

impl From<HistoryCursor> for ui::HistoryCursor {
    fn from(cursor: HistoryCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryQuery {
    pub generation: u64,
    pub search_text: String,
    pub kind_filter: Vec<PasteKind>,
    pub local_only: Option<bool>,
    pub tag_id: Option<i64>,
    pub limit: u32,
    pub after: Option<HistoryCursor>,
}

impl From<HistoryQuery> for ui::HistoryQuery {
    fn from(query: HistoryQuery) -> Self {
        Self {
            generation: query.generation,
            search_text: query.search_text,
            kind_filter: query.kind_filter.into_iter().map(Into::into).collect(),
            local_only: query.local_only,
            tag_id: query.tag_id,
            limit: query.limit,
            after: query.after.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySnapshot {
    pub revision: u64,
    pub query_generation: u64,
    pub items: Vec<PasteCardViewModel>,
    pub next_cursor: Option<HistoryCursor>,
    pub has_more: bool,
}

impl From<ui::HistorySnapshot> for HistorySnapshot {
    fn from(snapshot: ui::HistorySnapshot) -> Self {
        Self {
            revision: snapshot.revision,
            query_generation: snapshot.query_generation,
            items: snapshot.items.into_iter().map(Into::into).collect(),
            next_cursor: snapshot.next_cursor.map(Into::into),
            has_more: snapshot.has_more,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PasteWriteMode {
    Default,
    PrimaryOnly,
}

impl From<PasteWriteMode> for ui::PasteWriteMode {
    fn from(mode: PasteWriteMode) -> Self {
        match mode {
            PasteWriteMode::Default => Self::Default,
            PasteWriteMode::PrimaryOnly => Self::PrimaryOnly,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PasteWriteOutcome {
    pub paste_id: i64,
    pub written_to_clipboard: bool,
    pub ready_to_paste: bool,
}

impl From<ui::PasteWriteOutcome> for PasteWriteOutcome {
    fn from(outcome: ui::PasteWriteOutcome) -> Self {
        Self {
            paste_id: outcome.paste_id,
            written_to_clipboard: outcome.written_to_clipboard,
            ready_to_paste: outcome.ready_to_paste,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait HistoryListener: Send + Sync {
    fn on_snapshot(&self, snapshot: HistorySnapshot);
}

struct ListenerBridge {
    foreign: Arc<dyn HistoryListener>,
}

impl ui::HistoryListener for ListenerBridge {
    fn on_snapshot(&self, snapshot: ui::HistorySnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct SubscriptionHandle {
    inner: ui::SubscriptionHandle,
}

#[uniffi::export]
impl SubscriptionHandle {
    pub fn set_query(&self, query: HistoryQuery) {
        self.inner.set_query(query.into());
    }

    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LayoutDirection {
    LeftToRight,
    RightToLeft,
}

impl From<ui::LayoutDirection> for LayoutDirection {
    fn from(direction: ui::LayoutDirection) -> Self {
        match direction {
            ui::LayoutDirection::LeftToRight => Self::LeftToRight,
            ui::LayoutDirection::RightToLeft => Self::RightToLeft,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LocaleInfo {
    pub code: String,
    pub legacy_code: String,
    pub display_name: String,
    pub layout_direction: LayoutDirection,
}

impl From<ui::LocaleInfo> for LocaleInfo {
    fn from(info: ui::LocaleInfo) -> Self {
        Self {
            code: info.code,
            legacy_code: info.legacy_code,
            display_name: info.display_name,
            layout_direction: info.layout_direction.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LocaleSnapshot {
    pub locale: String,
    pub legacy_code: String,
    pub display_name: String,
    pub layout_direction: LayoutDirection,
    pub revision: u64,
}

impl From<ui::LocaleSnapshot> for LocaleSnapshot {
    fn from(snapshot: ui::LocaleSnapshot) -> Self {
        Self {
            locale: snapshot.locale,
            legacy_code: snapshot.legacy_code,
            display_name: snapshot.display_name,
            layout_direction: snapshot.layout_direction.into(),
            revision: snapshot.revision,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TextArg {
    pub name: String,
    pub value: String,
}

impl From<TextArg> for ui::TextArg {
    fn from(arg: TextArg) -> Self {
        Self {
            name: arg.name,
            value: arg.value,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait LocaleListener: Send + Sync {
    fn on_locale_changed(&self, snapshot: LocaleSnapshot);
}

struct LocaleListenerBridge {
    foreign: Arc<dyn LocaleListener>,
}

impl ui::LocaleListener for LocaleListenerBridge {
    fn on_locale_changed(&self, snapshot: ui::LocaleSnapshot) {
        self.foreign.on_locale_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct LocaleSubscriptionHandle {
    inner: ui::LocaleSubscriptionHandle,
}

#[uniffi::export]
impl LocaleSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

#[uniffi::export]
pub fn supported_locales() -> Vec<LocaleInfo> {
    ui::supported_locales()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn translate_for_locale(locale: String, key: String, args: Vec<TextArg>) -> String {
    let core_args: Vec<ui::TextArg> = args.into_iter().map(Into::into).collect();
    ui::translate_for_locale(&locale, &key, &core_args)
}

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

struct SettingsListenerBridge {
    foreign: Arc<dyn SettingsListener>,
}

impl ui::SettingsListener for SettingsListenerBridge {
    fn on_snapshot(&self, snapshot: ui::SettingsSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct SettingsSubscriptionHandle {
    inner: ui::SettingsSubscriptionHandle,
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

struct NetworkInterfacesListenerBridge {
    foreign: Arc<dyn NetworkInterfacesListener>,
}

impl ui::NetworkInterfacesListener for NetworkInterfacesListenerBridge {
    fn on_snapshot(&self, snapshot: ui::NetworkInterfacesSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct NetworkInterfacesSubscriptionHandle {
    inner: ui::NetworkInterfacesSubscriptionHandle,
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

struct NetworkProfileListenerBridge {
    foreign: Arc<dyn NetworkProfileListener>,
}

impl ui::NetworkProfileListener for NetworkProfileListenerBridge {
    fn on_snapshot(&self, snapshot: ui::NetworkProfileSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct NetworkProfileSubscriptionHandle {
    inner: ui::NetworkProfileSubscriptionHandle,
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

struct SyncProgressListenerBridge {
    foreign: Arc<dyn SyncProgressListener>,
}

impl ui::SyncProgressListener for SyncProgressListenerBridge {
    fn on_snapshot(&self, snapshot: ui::SyncProgressSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct SyncProgressSubscriptionHandle {
    inner: ui::SyncProgressSubscriptionHandle,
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

// MARK: - Notifications FFI

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NotificationMessageType {
    Info,
    Success,
    Warning,
    Error,
}

impl From<ui::NotificationMessageType> for NotificationMessageType {
    fn from(kind: ui::NotificationMessageType) -> Self {
        match kind {
            ui::NotificationMessageType::Info => Self::Info,
            ui::NotificationMessageType::Success => Self::Success,
            ui::NotificationMessageType::Warning => Self::Warning,
            ui::NotificationMessageType::Error => Self::Error,
        }
    }
}

impl From<NotificationMessageType> for ui::NotificationMessageType {
    fn from(kind: NotificationMessageType) -> Self {
        match kind {
            NotificationMessageType::Info => Self::Info,
            NotificationMessageType::Success => Self::Success,
            NotificationMessageType::Warning => Self::Warning,
            NotificationMessageType::Error => Self::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiNotification {
    pub id: u64,
    pub title: String,
    pub message: Option<String>,
    pub message_type: NotificationMessageType,
    pub duration_ms: Option<u64>,
}

impl From<ui::UiNotification> for UiNotification {
    fn from(n: ui::UiNotification) -> Self {
        Self {
            id: n.id,
            title: n.title,
            message: n.message,
            message_type: n.message_type.into(),
            duration_ms: n.duration_ms,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait NotificationListener: Send + Sync {
    fn on_notification(&self, notification: UiNotification);
}

struct NotificationListenerBridge {
    foreign: Arc<dyn NotificationListener>,
}

impl ui::NotificationListener for NotificationListenerBridge {
    fn on_notification(&self, notification: ui::UiNotification) {
        self.foreign.on_notification(notification.into());
    }
}

#[derive(uniffi::Object)]
pub struct NotificationSubscriptionHandle {
    inner: ui::NotificationSubscriptionHandle,
}

#[uniffi::export]
impl NotificationSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

// MARK: - Devices & Pairing v3 FFI

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DevicePlatformKind {
    Windows,
    Macos,
    Linux,
    Iphone,
    IphoneDuo,
    Ipad,
    Android,
    Harmony,
    ChromeExtension,
    Unknown,
}

impl From<ui::DevicePlatformKind> for DevicePlatformKind {
    fn from(kind: ui::DevicePlatformKind) -> Self {
        match kind {
            ui::DevicePlatformKind::Windows => Self::Windows,
            ui::DevicePlatformKind::Macos => Self::Macos,
            ui::DevicePlatformKind::Linux => Self::Linux,
            ui::DevicePlatformKind::Iphone => Self::Iphone,
            ui::DevicePlatformKind::IphoneDuo => Self::IphoneDuo,
            ui::DevicePlatformKind::Ipad => Self::Ipad,
            ui::DevicePlatformKind::Android => Self::Android,
            ui::DevicePlatformKind::Harmony => Self::Harmony,
            ui::DevicePlatformKind::ChromeExtension => Self::ChromeExtension,
            ui::DevicePlatformKind::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceConnectState {
    Connecting,
    Connected,
    Disconnected,
    Unmatched,
    Unverified,
    Incompatible,
}

impl From<ui::DeviceConnectState> for DeviceConnectState {
    fn from(state: ui::DeviceConnectState) -> Self {
        match state {
            ui::DeviceConnectState::Connecting => Self::Connecting,
            ui::DeviceConnectState::Connected => Self::Connected,
            ui::DeviceConnectState::Disconnected => Self::Disconnected,
            ui::DeviceConnectState::Unmatched => Self::Unmatched,
            ui::DeviceConnectState::Unverified => Self::Unverified,
            ui::DeviceConnectState::Incompatible => Self::Incompatible,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceVersionRelation {
    EqualTo,
    LowerThan,
    HigherThan,
}

impl From<ui::DeviceVersionRelation> for DeviceVersionRelation {
    fn from(rel: ui::DeviceVersionRelation) -> Self {
        match rel {
            ui::DeviceVersionRelation::EqualTo => Self::EqualTo,
            ui::DeviceVersionRelation::LowerThan => Self::LowerThan,
            ui::DeviceVersionRelation::HigherThan => Self::HigherThan,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PairingRole {
    Initiator,
    Acceptor,
}

impl From<ui::PairingRole> for PairingRole {
    fn from(role: ui::PairingRole) -> Self {
        match role {
            ui::PairingRole::Initiator => Self::Initiator,
            ui::PairingRole::Acceptor => Self::Acceptor,
        }
    }
}

impl From<PairingRole> for ui::PairingRole {
    fn from(role: PairingRole) -> Self {
        match role {
            PairingRole::Initiator => Self::Initiator,
            PairingRole::Acceptor => Self::Acceptor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PairingSessionState {
    IntentReceived,
    PinAvailable,
    PakeNegotiating,
    PeerConfirmed,
    Committing,
    Trusted,
    Rejected,
    Cancelled,
    Expired,
    Failed,
}

impl From<ui::PairingSessionState> for PairingSessionState {
    fn from(state: ui::PairingSessionState) -> Self {
        match state {
            ui::PairingSessionState::IntentReceived => Self::IntentReceived,
            ui::PairingSessionState::PinAvailable => Self::PinAvailable,
            ui::PairingSessionState::PakeNegotiating => Self::PakeNegotiating,
            ui::PairingSessionState::PeerConfirmed => Self::PeerConfirmed,
            ui::PairingSessionState::Committing => Self::Committing,
            ui::PairingSessionState::Trusted => Self::Trusted,
            ui::PairingSessionState::Rejected => Self::Rejected,
            ui::PairingSessionState::Cancelled => Self::Cancelled,
            ui::PairingSessionState::Expired => Self::Expired,
            ui::PairingSessionState::Failed => Self::Failed,
        }
    }
}

impl From<PairingSessionState> for ui::PairingSessionState {
    fn from(state: PairingSessionState) -> Self {
        match state {
            PairingSessionState::IntentReceived => Self::IntentReceived,
            PairingSessionState::PinAvailable => Self::PinAvailable,
            PairingSessionState::PakeNegotiating => Self::PakeNegotiating,
            PairingSessionState::PeerConfirmed => Self::PeerConfirmed,
            PairingSessionState::Committing => Self::Committing,
            PairingSessionState::Trusted => Self::Trusted,
            PairingSessionState::Rejected => Self::Rejected,
            PairingSessionState::Cancelled => Self::Cancelled,
            PairingSessionState::Expired => Self::Expired,
            PairingSessionState::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LocalDeviceViewModel {
    pub app_instance_id: String,
    pub device_name: String,
    pub user_name: String,
    pub app_version: String,
    pub device_id: String,
    pub platform_kind: DevicePlatformKind,
    pub platform_display_name: String,
    pub platform_version: String,
    pub arch: String,
    pub port: u16,
}

impl From<ui::LocalDeviceViewModel> for LocalDeviceViewModel {
    fn from(d: ui::LocalDeviceViewModel) -> Self {
        Self {
            app_instance_id: d.app_instance_id,
            device_name: d.device_name,
            user_name: d.user_name,
            app_version: d.app_version,
            device_id: d.device_id,
            platform_kind: d.platform_kind.into(),
            platform_display_name: d.platform_display_name,
            platform_version: d.platform_version,
            arch: d.arch,
            port: d.port,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairedDeviceViewModel {
    pub app_instance_id: String,
    pub device_id: String,
    pub device_name: String,
    pub note_name: Option<String>,
    pub display_name: String,
    pub user_name: String,
    pub app_version: String,
    pub platform_kind: DevicePlatformKind,
    pub platform_display_name: String,
    pub platform_version: String,
    pub arch: String,
    pub connect_host_address: Option<String>,
    pub port: u16,
    pub connect_state: DeviceConnectState,
    pub allow_send: bool,
    pub allow_receive: bool,
    pub version_relation: DeviceVersionRelation,
    pub is_legacy_transport: bool,
}

impl From<ui::PairedDeviceViewModel> for PairedDeviceViewModel {
    fn from(d: ui::PairedDeviceViewModel) -> Self {
        Self {
            app_instance_id: d.app_instance_id,
            device_id: d.device_id,
            device_name: d.device_name,
            note_name: d.note_name,
            display_name: d.display_name,
            user_name: d.user_name,
            app_version: d.app_version,
            platform_kind: d.platform_kind.into(),
            platform_display_name: d.platform_display_name,
            platform_version: d.platform_version,
            arch: d.arch,
            connect_host_address: d.connect_host_address,
            port: d.port,
            connect_state: d.connect_state.into(),
            allow_send: d.allow_send,
            allow_receive: d.allow_receive,
            version_relation: d.version_relation.into(),
            is_legacy_transport: d.is_legacy_transport,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NearbyDeviceViewModel {
    pub app_instance_id: String,
    pub device_id: String,
    pub device_name: String,
    pub user_name: String,
    pub app_version: String,
    pub platform_kind: DevicePlatformKind,
    pub platform_display_name: String,
    pub platform_version: String,
    pub arch: String,
    pub host_addresses: Vec<String>,
    pub port: u16,
}

impl From<ui::NearbyDeviceViewModel> for NearbyDeviceViewModel {
    fn from(d: ui::NearbyDeviceViewModel) -> Self {
        Self {
            app_instance_id: d.app_instance_id,
            device_id: d.device_id,
            device_name: d.device_name,
            user_name: d.user_name,
            app_version: d.app_version,
            platform_kind: d.platform_kind.into(),
            platform_display_name: d.platform_display_name,
            platform_version: d.platform_version,
            arch: d.arch,
            host_addresses: d.host_addresses,
            port: d.port,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingSessionViewModel {
    pub session_id: String,
    pub role: PairingRole,
    pub peer_display_name: String,
    pub peer_app_instance_id: String,
    pub peer_key_fingerprint_display: String,
    pub pin: Option<String>,
    pub pin_expires_at: i64,
    pub token_generation: i64,
    pub state: PairingSessionState,
    pub created_at: i64,
}

impl From<ui::PairingSessionViewModel> for PairingSessionViewModel {
    fn from(s: ui::PairingSessionViewModel) -> Self {
        Self {
            session_id: s.session_id,
            role: s.role.into(),
            peer_display_name: s.peer_display_name,
            peer_app_instance_id: s.peer_app_instance_id,
            peer_key_fingerprint_display: s.peer_key_fingerprint_display,
            pin: s.pin,
            pin_expires_at: s.pin_expires_at,
            token_generation: s.token_generation,
            state: s.state.into(),
            created_at: s.created_at,
        }
    }
}

impl From<PairingSessionViewModel> for ui::PairingSessionViewModel {
    fn from(s: PairingSessionViewModel) -> Self {
        Self {
            session_id: s.session_id,
            role: s.role.into(),
            peer_display_name: s.peer_display_name,
            peer_app_instance_id: s.peer_app_instance_id,
            peer_key_fingerprint_display: s.peer_key_fingerprint_display,
            pin: s.pin,
            pin_expires_at: s.pin_expires_at,
            token_generation: s.token_generation,
            state: s.state.into(),
            created_at: s.created_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DevicesSnapshot {
    pub revision: u64,
    pub local_device: LocalDeviceViewModel,
    pub online_devices: Vec<PairedDeviceViewModel>,
    pub offline_devices: Vec<PairedDeviceViewModel>,
    pub nearby_devices: Vec<NearbyDeviceViewModel>,
    pub blocked_devices: Vec<NearbyDeviceViewModel>,
    pub searching_nearby: bool,
    pub unverified_device: Option<PairedDeviceViewModel>,
    pub pairing_sessions: Vec<PairingSessionViewModel>,
    pub acceptance_open_until: i64,
    pub acceptance_locked: bool,
    pub show_pairing_code_seq: u64,
    pub qr_code_payload: Option<String>,
    pub qr_code_expires_at: i64,
}

impl From<ui::DevicesSnapshot> for DevicesSnapshot {
    fn from(s: ui::DevicesSnapshot) -> Self {
        Self {
            revision: s.revision,
            local_device: s.local_device.into(),
            online_devices: s.online_devices.into_iter().map(Into::into).collect(),
            offline_devices: s.offline_devices.into_iter().map(Into::into).collect(),
            nearby_devices: s.nearby_devices.into_iter().map(Into::into).collect(),
            blocked_devices: s.blocked_devices.into_iter().map(Into::into).collect(),
            searching_nearby: s.searching_nearby,
            unverified_device: s.unverified_device.map(Into::into),
            pairing_sessions: s.pairing_sessions.into_iter().map(Into::into).collect(),
            acceptance_open_until: s.acceptance_open_until,
            acceptance_locked: s.acceptance_locked,
            show_pairing_code_seq: s.show_pairing_code_seq,
            qr_code_payload: s.qr_code_payload,
            qr_code_expires_at: s.qr_code_expires_at,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AddDeviceOutcome {
    Added,
    NotDiscoverable,
    Unreachable,
}

impl From<ui::AddDeviceOutcome> for AddDeviceOutcome {
    fn from(outcome: ui::AddDeviceOutcome) -> Self {
        match outcome {
            ui::AddDeviceOutcome::Added => Self::Added,
            ui::AddDeviceOutcome::NotDiscoverable => Self::NotDiscoverable,
            ui::AddDeviceOutcome::Unreachable => Self::Unreachable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PairingV3UiError {
    PinExpired,
    IncorrectPin,
    NetworkFailure,
    NotAccepting,
    Rejected,
    Cancelled,
    SessionExpired,
    RateLimited,
    CapacityExceeded,
    Unsupported,
    IdentityInvalid,
    Failed,
}

impl From<ui::PairingV3UiError> for PairingV3UiError {
    fn from(err: ui::PairingV3UiError) -> Self {
        match err {
            ui::PairingV3UiError::PinExpired => Self::PinExpired,
            ui::PairingV3UiError::IncorrectPin => Self::IncorrectPin,
            ui::PairingV3UiError::NetworkFailure => Self::NetworkFailure,
            ui::PairingV3UiError::NotAccepting => Self::NotAccepting,
            ui::PairingV3UiError::Rejected => Self::Rejected,
            ui::PairingV3UiError::Cancelled => Self::Cancelled,
            ui::PairingV3UiError::SessionExpired => Self::SessionExpired,
            ui::PairingV3UiError::RateLimited => Self::RateLimited,
            ui::PairingV3UiError::CapacityExceeded => Self::CapacityExceeded,
            ui::PairingV3UiError::Unsupported => Self::Unsupported,
            ui::PairingV3UiError::IdentityInvalid => Self::IdentityInvalid,
            ui::PairingV3UiError::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PairingV3Recovery {
    None,
    RetryStart,
    RefreshOffer,
    RetryCommit,
    Restart,
}

impl From<ui::PairingV3Recovery> for PairingV3Recovery {
    fn from(r: ui::PairingV3Recovery) -> Self {
        match r {
            ui::PairingV3Recovery::None => Self::None,
            ui::PairingV3Recovery::RetryStart => Self::RetryStart,
            ui::PairingV3Recovery::RefreshOffer => Self::RefreshOffer,
            ui::PairingV3Recovery::RetryCommit => Self::RetryCommit,
            ui::PairingV3Recovery::Restart => Self::Restart,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PairingV3UiResult {
    SessionReady {
        session_id: String,
        token_generation: i64,
        pin_expires_at: i64,
        peer_key_fingerprint_display: String,
    },
    Paired,
    Error {
        reason: PairingV3UiError,
        recovery: PairingV3Recovery,
    },
}

impl From<ui::PairingV3UiResult> for PairingV3UiResult {
    fn from(r: ui::PairingV3UiResult) -> Self {
        match r {
            ui::PairingV3UiResult::SessionReady {
                session_id,
                token_generation,
                pin_expires_at,
                peer_key_fingerprint_display,
            } => Self::SessionReady {
                session_id,
                token_generation,
                pin_expires_at,
                peer_key_fingerprint_display,
            },
            ui::PairingV3UiResult::Paired => Self::Paired,
            ui::PairingV3UiResult::Error { reason, recovery } => Self::Error {
                reason: reason.into(),
                recovery: recovery.into(),
            },
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait DevicesListener: Send + Sync {
    fn on_devices_changed(&self, snapshot: DevicesSnapshot);
}

struct DevicesListenerBridge {
    foreign: Arc<dyn DevicesListener>,
}

impl ui::DevicesListener for DevicesListenerBridge {
    fn on_devices_changed(&self, snapshot: ui::DevicesSnapshot) {
        self.foreign.on_devices_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct DevicesSubscriptionHandle {
    inner: ui::DevicesSubscriptionHandle,
}

#[uniffi::export]
impl DevicesSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

#[derive(uniffi::Object)]
pub struct AppHost {
    inner: ui::AppHost,
}

#[uniffi::export]
impl AppHost {
    #[uniffi::constructor]
    pub fn start() -> Result<Arc<Self>, CrossPasteError> {
        let inner = ui::AppHost::start()?;
        Ok(Arc::new(Self { inner }))
    }

    pub fn sync_status(&self) -> SyncStatus {
        self.inner.sync_status().into()
    }

    pub fn app_instance_id(&self) -> String {
        self.inner.app_instance_id().to_owned()
    }

    pub fn app_version(&self) -> String {
        self.inner.app_version().to_owned()
    }

    pub fn is_first_launch(&self) -> bool {
        self.inner.is_first_launch()
    }

    pub fn current_settings(&self) -> Result<SettingsSnapshot, CrossPasteError> {
        Ok(self.inner.current_settings()?.into())
    }

    pub fn update_settings(
        &self,
        patch: SettingsPatch,
    ) -> Result<SettingsSnapshot, CrossPasteError> {
        Ok(self.inner.update_settings(patch.into())?.into())
    }

    pub fn subscribe_settings(
        &self,
        listener: Arc<dyn SettingsListener>,
    ) -> Result<Arc<SettingsSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(SettingsListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_settings(bridge)?;
        Ok(Arc::new(SettingsSubscriptionHandle { inner: handle }))
    }

    pub fn current_network_interfaces(&self) -> Result<NetworkInterfacesSnapshot, CrossPasteError> {
        Ok(self.inner.current_network_interfaces()?.into())
    }

    pub fn subscribe_network_interfaces(
        &self,
        listener: Arc<dyn NetworkInterfacesListener>,
    ) -> Result<Arc<NetworkInterfacesSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(NetworkInterfacesListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_network_interfaces(bridge)?;
        Ok(Arc::new(NetworkInterfacesSubscriptionHandle {
            inner: handle,
        }))
    }

    pub fn current_sync_progress(&self) -> Result<SyncProgressSnapshot, CrossPasteError> {
        Ok(self.inner.current_sync_progress()?.into())
    }

    pub fn subscribe_sync_progress(
        &self,
        listener: Arc<dyn SyncProgressListener>,
    ) -> Result<Arc<SyncProgressSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(SyncProgressListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_sync_progress(bridge)?;
        Ok(Arc::new(SyncProgressSubscriptionHandle { inner: handle }))
    }

    pub fn notify_network_changed(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.notify_network_changed()?)
    }

    pub fn notify_system_wake(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.notify_system_wake()?)
    }

    pub fn current_network_profile(&self) -> Result<NetworkProfileSnapshot, CrossPasteError> {
        Ok(self.inner.current_network_profile()?.into())
    }

    pub fn subscribe_network_profile(
        &self,
        listener: Arc<dyn NetworkProfileListener>,
    ) -> Result<Arc<NetworkProfileSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(NetworkProfileListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_network_profile(bridge)?;
        Ok(Arc::new(NetworkProfileSubscriptionHandle { inner: handle }))
    }

    pub fn refresh_network_profile(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.refresh_network_profile()?)
    }

    pub fn set_main_window_visible(&self, visible: bool) -> Result<(), CrossPasteError> {
        Ok(self.inner.set_main_window_visible(visible)?)
    }

    pub fn show_network_warning(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.show_network_warning()?)
    }

    pub fn dismiss_network_warning(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.dismiss_network_warning()?)
    }

    pub fn open_network_settings(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.open_network_settings()?)
    }

    pub fn subscribe_notifications(
        &self,
        listener: Arc<dyn NotificationListener>,
    ) -> Result<Arc<NotificationSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(NotificationListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_notifications(bridge)?;
        Ok(Arc::new(NotificationSubscriptionHandle { inner: handle }))
    }

    pub fn send_notification(
        &self,
        title: String,
        message: Option<String>,
        message_type: NotificationMessageType,
        duration_ms: Option<u64>,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .send_notification(title, message, message_type.into(), duration_ms)?)
    }

    pub fn current_devices(&self) -> Result<DevicesSnapshot, CrossPasteError> {
        Ok(self.inner.current_devices()?.into())
    }

    pub fn subscribe_devices(
        &self,
        listener: Arc<dyn DevicesListener>,
    ) -> Result<Arc<DevicesSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(DevicesListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_devices(bridge)?;
        Ok(Arc::new(DevicesSubscriptionHandle { inner: handle }))
    }

    pub fn refresh_all_devices(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.refresh_all_devices()?)
    }

    pub fn refresh_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.refresh_device(&app_instance_id)?)
    }

    pub fn refresh_nearby_devices(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.refresh_nearby_devices()?)
    }

    pub fn pair_nearby_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.pair_nearby_device(&app_instance_id)?)
    }

    pub fn block_nearby_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.block_nearby_device(&app_instance_id)?)
    }

    pub fn unblock_device(&self, app_instance_id: String) -> Result<bool, CrossPasteError> {
        Ok(self.inner.unblock_device(&app_instance_id)?)
    }

    pub fn add_device_manually(
        &self,
        ip: String,
        port: u16,
    ) -> Result<AddDeviceOutcome, CrossPasteError> {
        Ok(self.inner.add_device_manually(&ip, port)?.into())
    }

    pub fn update_device_note_name(
        &self,
        app_instance_id: String,
        note_name: String,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .update_device_note_name(&app_instance_id, &note_name)?)
    }

    pub fn update_device_allow_send(
        &self,
        app_instance_id: String,
        allow_send: bool,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .update_device_allow_send(&app_instance_id, allow_send)?)
    }

    pub fn update_device_allow_receive(
        &self,
        app_instance_id: String,
        allow_receive: bool,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .update_device_allow_receive(&app_instance_id, allow_receive)?)
    }

    pub fn remove_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.remove_device(&app_instance_id)?)
    }

    pub fn to_verify_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.to_verify_device(&app_instance_id)?)
    }

    pub fn ignore_verify_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.ignore_verify_device(&app_instance_id)?)
    }

    pub fn pairing_v3_start(
        &self,
        peer_app_instance_id: String,
    ) -> Result<PairingV3UiResult, CrossPasteError> {
        Ok(self.inner.pairing_v3_start(&peer_app_instance_id)?.into())
    }

    pub fn pairing_v3_submit_pin(
        &self,
        session_id: String,
        pin: String,
    ) -> Result<PairingV3UiResult, CrossPasteError> {
        Ok(self.inner.pairing_v3_submit_pin(&session_id, &pin)?.into())
    }

    pub fn pairing_v3_recover(
        &self,
        session_id: String,
    ) -> Result<PairingV3UiResult, CrossPasteError> {
        Ok(self.inner.pairing_v3_recover(&session_id)?.into())
    }

    pub fn pairing_v3_restart(
        &self,
        session_id: String,
        peer_app_instance_id: String,
    ) -> Result<PairingV3UiResult, CrossPasteError> {
        Ok(self
            .inner
            .pairing_v3_restart(&session_id, &peer_app_instance_id)?
            .into())
    }

    pub fn pairing_v3_cancel(&self, session_id: String) -> Result<bool, CrossPasteError> {
        Ok(self.inner.pairing_v3_cancel(&session_id)?)
    }

    pub fn pairing_v3_reject(&self, session_id: String) -> Result<bool, CrossPasteError> {
        Ok(self.inner.pairing_v3_reject(&session_id)?)
    }

    pub fn pairing_v3_dismiss(&self, session_id: String) -> Result<bool, CrossPasteError> {
        Ok(self.inner.pairing_v3_dismiss(&session_id)?)
    }

    pub fn pairing_v3_open_acceptance_window(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_v3_open_acceptance_window()?)
    }

    pub fn pairing_v3_renew_acceptance_window(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_v3_renew_acceptance_window()?)
    }

    pub fn pairing_v3_close_acceptance_window(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_v3_close_acceptance_window()?)
    }

    pub fn pairing_qr_start(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_qr_start()?)
    }

    pub fn pairing_qr_stop(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_qr_stop()?)
    }

    pub fn is_running(&self) -> bool {
        self.inner.is_running()
    }

    pub fn search_window_height(&self) -> u32 {
        self.inner.search_window_height()
    }

    pub fn query_history_page(
        &self,
        query: HistoryQuery,
    ) -> Result<HistorySnapshot, CrossPasteError> {
        Ok(self.inner.query_history_page(query.into())?.into())
    }

    pub fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<Arc<SubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(ListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_history(initial_query.into(), bridge)?;
        Ok(Arc::new(SubscriptionHandle { inner: handle }))
    }

    pub fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, CrossPasteError> {
        Ok(self
            .inner
            .copy_paste(paste_id, mode.into(), update_create_time)?
            .into())
    }

    pub fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, CrossPasteError> {
        Ok(self.inner.paste_selected(paste_id, mode.into())?.into())
    }

    pub fn get_paste_detail(&self, paste_id: i64) -> Result<PasteDetailViewModel, CrossPasteError> {
        Ok(self.inner.get_paste_detail(paste_id)?.into())
    }

    pub fn delete_paste(&self, paste_id: i64) -> Result<(), CrossPasteError> {
        Ok(self.inner.delete_paste(paste_id)?)
    }

    pub fn update_paste_title(&self, paste_id: i64, title: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.update_paste_title(paste_id, title)?)
    }

    pub fn cut_paste(
        &self,
        paste_id: i64,
        undo_delay_ms: i64,
    ) -> Result<PasteWriteOutcome, CrossPasteError> {
        Ok(self.inner.cut_paste(paste_id, undo_delay_ms)?.into())
    }

    pub fn cancel_cut(&self, paste_id: i64) -> Result<(), CrossPasteError> {
        Ok(self.inner.cancel_cut(paste_id)?)
    }

    pub fn load_paste_for_edit(&self, paste_id: i64) -> Result<PasteEditSession, CrossPasteError> {
        Ok(self.inner.load_paste_for_edit(paste_id)?.into())
    }

    pub fn update_paste_text_content(
        &self,
        paste_id: i64,
        text: String,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, CrossPasteError> {
        Ok(self
            .inner
            .update_paste_text_content(paste_id, text, original_content_hash)?
            .into())
    }

    pub fn update_paste_rich_text_content(
        &self,
        paste_id: i64,
        document: RichTextDocument,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, CrossPasteError> {
        Ok(self
            .inner
            .update_paste_rich_text_content(paste_id, document.into(), original_content_hash)?
            .into())
    }

    pub fn update_paste_color(
        &self,
        paste_id: i64,
        new_color_argb: i32,
        original_color_argb: i32,
    ) -> Result<PasteEditOutcome, CrossPasteError> {
        Ok(self
            .inner
            .update_paste_color(paste_id, new_color_argb, original_color_argb)?
            .into())
    }

    pub fn prepare_rtf_temp_file(&self, paste_id: i64) -> Result<String, CrossPasteError> {
        Ok(self.inner.prepare_rtf_temp_file(paste_id)?)
    }

    pub fn record_extracted_text(
        &self,
        text: String,
    ) -> Result<Option<PasteWriteOutcome>, CrossPasteError> {
        Ok(self.inner.record_extracted_text(text)?.map(Into::into))
    }

    pub fn list_connected_devices(&self) -> Result<Vec<ConnectedDeviceViewModel>, CrossPasteError> {
        Ok(self
            .inner
            .list_connected_devices()?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn sync_paste_to_device(
        &self,
        paste_id: i64,
        target_app_instance_id: String,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .sync_paste_to_device(paste_id, target_app_instance_id)?)
    }

    pub fn list_tags(&self) -> Result<Vec<PasteTagViewModel>, CrossPasteError> {
        Ok(self
            .inner
            .list_tags()?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn create_tag(
        &self,
        name: String,
        color: i64,
    ) -> Result<PasteTagViewModel, CrossPasteError> {
        Ok(self.inner.create_tag(name, color)?.into())
    }

    pub fn rename_tag(&self, tag_id: i64, name: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.rename_tag(tag_id, name)?)
    }

    pub fn update_tag_color(&self, tag_id: i64, color: i64) -> Result<(), CrossPasteError> {
        Ok(self.inner.update_tag_color(tag_id, color)?)
    }

    pub fn delete_tag(&self, tag_id: i64) -> Result<(), CrossPasteError> {
        Ok(self.inner.delete_tag(tag_id)?)
    }

    pub fn reorder_tags(&self, ordered_ids: Vec<i64>) -> Result<(), CrossPasteError> {
        Ok(self.inner.reorder_tags(ordered_ids)?)
    }

    pub fn get_paste_tags(&self, paste_id: i64) -> Result<Vec<i64>, CrossPasteError> {
        Ok(self.inner.get_paste_tags(paste_id)?)
    }

    pub fn toggle_paste_tag(
        &self,
        paste_id: i64,
        tag_id: i64,
    ) -> Result<Vec<i64>, CrossPasteError> {
        Ok(self.inner.toggle_paste_tag(paste_id, tag_id)?)
    }

    pub fn current_locale(&self) -> LocaleSnapshot {
        self.inner.current_locale().into()
    }

    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        self.inner
            .supported_locales()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn set_locale(&self, locale: String) -> Result<LocaleSnapshot, CrossPasteError> {
        Ok(self.inner.set_locale(&locale)?.into())
    }

    pub fn subscribe_locale(
        &self,
        listener: Arc<dyn LocaleListener>,
    ) -> Result<Arc<LocaleSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(LocaleListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_locale(bridge)?;
        Ok(Arc::new(LocaleSubscriptionHandle { inner: handle }))
    }

    pub fn translate(&self, key: String, args: Vec<TextArg>) -> String {
        let core_args: Vec<ui::TextArg> = args.into_iter().map(Into::into).collect();
        self.inner.translate(&key, &core_args)
    }

    pub fn format_relative_times(&self, timestamps_ms: Vec<i64>) -> Vec<RelativeTime> {
        self.inner
            .format_relative_times(&timestamps_ms)
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn distinct_paste_sources(&self) -> Result<Vec<String>, CrossPasteError> {
        Ok(self.inner.distinct_paste_sources()?)
    }

    pub fn resolve_source_icon_path(
        &self,
        source: String,
    ) -> Result<Option<String>, CrossPasteError> {
        Ok(self.inner.resolve_source_icon_path(&source)?)
    }

    pub fn shortcut_key_catalog(&self) -> Vec<ShortcutKeyViewModel> {
        self.inner
            .shortcut_key_catalog()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn current_shortcuts(&self) -> Result<ShortcutsSnapshot, CrossPasteError> {
        Ok(self.inner.current_shortcuts()?.into())
    }

    pub fn update_shortcut(
        &self,
        action: ShortcutAction,
        key_codes: Vec<i32>,
    ) -> Result<ShortcutUpdateResult, CrossPasteError> {
        Ok(self.inner.update_shortcut(action.into(), key_codes)?.into())
    }

    pub fn subscribe_shortcuts(
        &self,
        listener: Arc<dyn ShortcutsListener>,
    ) -> Result<Arc<ShortcutsSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(ShortcutsListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_shortcuts(bridge)?;
        Ok(Arc::new(ShortcutsSubscriptionHandle { inner: handle }))
    }

    pub fn prepare_shortcut_paste(
        &self,
        kind: ShortcutPasteKind,
    ) -> Result<Option<PasteWriteOutcome>, CrossPasteError> {
        Ok(self
            .inner
            .prepare_shortcut_paste(kind.into())?
            .map(Into::into))
    }

    pub fn get_storage_statistics(
        &self,
        tagged_only: bool,
    ) -> Result<StorageStatisticsViewModel, CrossPasteError> {
        Ok(self.inner.get_storage_statistics(tagged_only)?.into())
    }

    pub fn clear_untagged_pastes(&self) -> Result<u64, CrossPasteError> {
        Ok(self.inner.clear_untagged_pastes()?)
    }

    pub fn validate_large_file_destination(
        &self,
        path: String,
    ) -> Result<Option<String>, CrossPasteError> {
        Ok(self.inner.validate_large_file_destination(path)?)
    }

    pub fn check_storage_migration_path(
        &self,
        path: String,
    ) -> Result<Option<String>, CrossPasteError> {
        Ok(self.inner.check_storage_migration_path(path)?)
    }

    pub fn migrate_storage_and_shutdown(&self, target_path: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.migrate_storage_and_shutdown(target_path)?)
    }

    pub fn export_pastes(
        &self,
        request: ExportRequest,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ExportResult, CrossPasteError> {
        let bridge = listener.map(|foreign| {
            Arc::new(TransferProgressListenerBridge { foreign })
                as Arc<dyn ui::TransferProgressListener>
        });
        Ok(self.inner.export_pastes(request.into(), bridge)?.into())
    }

    pub fn import_pastes(
        &self,
        archive_path: String,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ImportResult, CrossPasteError> {
        let bridge = listener.map(|foreign| {
            Arc::new(TransferProgressListenerBridge { foreign })
                as Arc<dyn ui::TransferProgressListener>
        });
        Ok(self.inner.import_pastes(archive_path, bridge)?.into())
    }

    pub fn load_saved_notifications(&self) -> Result<NotificationCenterSnapshot, CrossPasteError> {
        Ok(self.inner.load_saved_notifications()?.into())
    }

    pub fn current_saved_notifications(&self) -> NotificationCenterSnapshot {
        self.inner.current_saved_notifications().into()
    }

    pub fn save_notification(
        &self,
        title_key: String,
        message_key: Option<String>,
        message_type: NotificationMessageType,
        once_key: Option<String>,
        message_args: Vec<String>,
    ) -> Result<bool, CrossPasteError> {
        Ok(self.inner.save_notification(
            title_key,
            message_key,
            message_type.into(),
            once_key,
            message_args,
        )?)
    }

    pub fn clear_saved_notifications(&self) -> Result<NotificationCenterSnapshot, CrossPasteError> {
        Ok(self.inner.clear_saved_notifications()?.into())
    }

    pub fn subscribe_saved_notifications(
        &self,
        listener: Arc<dyn NotificationCenterListener>,
    ) -> Result<Arc<NotificationCenterSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(NotificationCenterListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_saved_notifications(bridge)?;
        Ok(Arc::new(NotificationCenterSubscriptionHandle {
            inner: handle,
        }))
    }

    pub fn seed_changelog_version_if_needed(&self) -> Result<SettingsSnapshot, CrossPasteError> {
        Ok(self.inner.seed_changelog_version_if_needed()?.into())
    }

    pub fn load_changelog_entries(&self) -> Vec<ChangelogEntry> {
        self.inner
            .load_changelog_entries()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn plugins_directory(&self) -> Result<String, CrossPasteError> {
        Ok(self.inner.plugins_directory()?)
    }

    pub fn current_plugins(&self) -> Result<PluginListSnapshot, CrossPasteError> {
        Ok(self.inner.current_plugins()?.into())
    }

    pub fn reload_plugins(&self) -> Result<PluginListSnapshot, CrossPasteError> {
        Ok(self.inner.reload_plugins()?.into())
    }

    pub fn set_plugin_enabled(
        &self,
        directory_path: String,
        enabled: bool,
        approval: Option<PluginEnableApproval>,
    ) -> Result<PluginListSnapshot, CrossPasteError> {
        Ok(self
            .inner
            .set_plugin_enabled(directory_path, enabled, approval.map(Into::into))?
            .into())
    }

    pub fn subscribe_plugins(
        &self,
        listener: Arc<dyn PluginsListener>,
    ) -> Result<Arc<PluginsSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(PluginsListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_plugins(bridge)?;
        Ok(Arc::new(PluginsSubscriptionHandle { inner: handle }))
    }

    pub fn run_plugin_on_paste(
        &self,
        directory_path: String,
        paste_id: i64,
        action_id: Option<String>,
    ) -> Result<PluginRunResult, CrossPasteError> {
        Ok(self
            .inner
            .run_plugin_on_paste(directory_path, paste_id, action_id)?
            .into())
    }

    pub fn consume_dropped_content(
        &self,
        payload: DroppedPastePayload,
    ) -> Result<Option<i64>, CrossPasteError> {
        Ok(self.inner.consume_dropped_content(payload.into())?)
    }

    pub fn release_idle_memory(&self) {
        self.inner.release_idle_memory();
    }

    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginEnableApproval {
    pub id: String,
    pub version: String,
    pub paste_types: Vec<String>,
    pub hosts: Vec<String>,
}

impl From<PluginEnableApproval> for ui::PluginEnableApproval {
    fn from(a: PluginEnableApproval) -> Self {
        Self {
            id: a.id,
            version: a.version,
            paste_types: a.paste_types,
            hosts: a.hosts,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginActionViewModel {
    pub id: String,
    pub label: String,
}

impl From<ui::PluginActionViewModel> for PluginActionViewModel {
    fn from(a: ui::PluginActionViewModel) -> Self {
        Self {
            id: a.id,
            label: a.label,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginItemViewModel {
    pub directory_path: String,
    pub directory_name: String,
    pub id: Option<String>,
    pub version: Option<String>,
    pub display_name: String,
    pub status_text: String,
    pub has_error_status: bool,
    pub paste_types: Vec<String>,
    pub supported_kinds: Vec<PasteKind>,
    pub hosts: Vec<String>,
    pub actions: Vec<PluginActionViewModel>,
    pub enabled: bool,
    pub toggleable: bool,
    pub runnable: bool,
}

impl From<ui::PluginItemViewModel> for PluginItemViewModel {
    fn from(p: ui::PluginItemViewModel) -> Self {
        Self {
            directory_path: p.directory_path,
            directory_name: p.directory_name,
            id: p.id,
            version: p.version,
            display_name: p.display_name,
            status_text: p.status_text,
            has_error_status: p.has_error_status,
            paste_types: p.paste_types,
            supported_kinds: p.supported_kinds.into_iter().map(Into::into).collect(),
            hosts: p.hosts,
            actions: p.actions.into_iter().map(Into::into).collect(),
            enabled: p.enabled,
            toggleable: p.toggleable,
            runnable: p.runnable,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginListSnapshot {
    pub revision: u64,
    pub plugins_directory: String,
    pub plugins: Vec<PluginItemViewModel>,
}

impl From<ui::PluginListSnapshot> for PluginListSnapshot {
    fn from(s: ui::PluginListSnapshot) -> Self {
        Self {
            revision: s.revision,
            plugins_directory: s.plugins_directory,
            plugins: s.plugins.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginRunResult {
    pub opened_url: Option<String>,
}

impl From<ui::PluginRunResult> for PluginRunResult {
    fn from(r: ui::PluginRunResult) -> Self {
        Self {
            opened_url: r.opened_url,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait PluginsListener: Send + Sync {
    fn on_plugins_changed(&self, snapshot: PluginListSnapshot);
}

struct PluginsListenerBridge {
    foreign: Arc<dyn PluginsListener>,
}

impl ui::PluginsListener for PluginsListenerBridge {
    fn on_plugins_changed(&self, snapshot: ui::PluginListSnapshot) {
        self.foreign.on_plugins_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct PluginsSubscriptionHandle {
    inner: ui::PluginsSubscriptionHandle,
}

#[uniffi::export]
impl PluginsSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DroppedPastePayload {
    pub source: Option<String>,
    pub file_paths: Vec<String>,
    pub text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub url: Option<String>,
    pub image_bytes: Option<Vec<u8>>,
}

impl From<DroppedPastePayload> for ui::DroppedPastePayload {
    fn from(payload: DroppedPastePayload) -> Self {
        Self {
            source: payload.source,
            file_paths: payload
                .file_paths
                .into_iter()
                .map(std::path::PathBuf::from)
                .collect(),
            text: payload.text,
            html: payload.html,
            rtf: payload.rtf,
            url: payload.url,
            image_bytes: payload.image_bytes,
        }
    }
}

// MARK: - Notification Center, Changelog, Updates & CLI Tool FFI

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SavedNotificationViewModel {
    pub id: String,
    pub title_key: String,
    pub title: String,
    pub message: Option<String>,
    pub message_type: NotificationMessageType,
    pub created_at_ms: i64,
    pub relative_time: String,
}

impl From<ui::SavedNotificationViewModel> for SavedNotificationViewModel {
    fn from(n: ui::SavedNotificationViewModel) -> Self {
        Self {
            id: n.id,
            title_key: n.title_key,
            title: n.title,
            message: n.message,
            message_type: n.message_type.into(),
            created_at_ms: n.created_at_ms,
            relative_time: n.relative_time,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotificationCenterSnapshot {
    pub revision: u64,
    pub loaded: bool,
    pub entries: Vec<SavedNotificationViewModel>,
    pub has_saved_notifications: bool,
}

impl From<ui::NotificationCenterSnapshot> for NotificationCenterSnapshot {
    fn from(s: ui::NotificationCenterSnapshot) -> Self {
        Self {
            revision: s.revision,
            loaded: s.loaded,
            entries: s.entries.into_iter().map(Into::into).collect(),
            has_saved_notifications: s.has_saved_notifications,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait NotificationCenterListener: Send + Sync {
    fn on_snapshot(&self, snapshot: NotificationCenterSnapshot);
}

struct NotificationCenterListenerBridge {
    foreign: Arc<dyn NotificationCenterListener>,
}

impl ui::NotificationCenterListener for NotificationCenterListenerBridge {
    fn on_snapshot(&self, snapshot: ui::NotificationCenterSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct NotificationCenterSubscriptionHandle {
    inner: ui::NotificationCenterSubscriptionHandle,
}

#[uniffi::export]
impl NotificationCenterSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChangelogEntry {
    pub version: String,
    pub date: String,
    pub body: Vec<String>,
}

impl From<ui::ChangelogEntry> for ChangelogEntry {
    fn from(e: ui::ChangelogEntry) -> Self {
        Self {
            version: e.version,
            date: e.date,
            body: e.body,
        }
    }
}

impl From<ChangelogEntry> for ui::ChangelogEntry {
    fn from(e: ChangelogEntry) -> Self {
        Self {
            version: e.version,
            date: e.date,
            body: e.body,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UpdateEndpoints {
    pub metadata_properties_url: String,
    pub version_api_url: String,
    pub releases_url: String,
    pub macos_appcast_url: String,
    pub windows_appcast_url: String,
    pub microsoft_store_uri: String,
}

impl From<ui::UpdateEndpoints> for UpdateEndpoints {
    fn from(e: ui::UpdateEndpoints) -> Self {
        Self {
            metadata_properties_url: e.metadata_properties_url,
            version_api_url: e.version_api_url,
            releases_url: e.releases_url,
            macos_appcast_url: e.macos_appcast_url,
            windows_appcast_url: e.windows_appcast_url,
            microsoft_store_uri: e.microsoft_store_uri,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UpdateCheckEvaluation {
    pub has_update: bool,
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub release_url: String,
}

impl From<ui::UpdateCheckEvaluation> for UpdateCheckEvaluation {
    fn from(e: ui::UpdateCheckEvaluation) -> Self {
        Self {
            has_update: e.has_update,
            current_version: e.current_version,
            latest_version: e.latest_version,
            latest_tag: e.latest_tag,
            release_url: e.release_url,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CliSymlinkState {
    Probing,
    BinaryMissing,
    ExternallyManaged,
    Translocated,
    Installed,
    NotInstalled,
    NeedsRepair,
    Conflict,
}

impl From<ui::CliSymlinkState> for CliSymlinkState {
    fn from(s: ui::CliSymlinkState) -> Self {
        match s {
            ui::CliSymlinkState::Probing => Self::Probing,
            ui::CliSymlinkState::BinaryMissing => Self::BinaryMissing,
            ui::CliSymlinkState::ExternallyManaged => Self::ExternallyManaged,
            ui::CliSymlinkState::Translocated => Self::Translocated,
            ui::CliSymlinkState::Installed => Self::Installed,
            ui::CliSymlinkState::NotInstalled => Self::NotInstalled,
            ui::CliSymlinkState::NeedsRepair => Self::NeedsRepair,
            ui::CliSymlinkState::Conflict => Self::Conflict,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CliInstallResult {
    Success,
    Cancelled,
    Failure,
}

impl From<ui::CliInstallResult> for CliInstallResult {
    fn from(r: ui::CliInstallResult) -> Self {
        match r {
            ui::CliInstallResult::Success => Self::Success,
            ui::CliInstallResult::Cancelled => Self::Cancelled,
            ui::CliInstallResult::Failure => Self::Failure,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShellAvailability {
    pub shell: String,
    pub resolved_path: Option<String>,
    pub available: bool,
}

impl From<ui::ShellAvailability> for ShellAvailability {
    fn from(s: ui::ShellAvailability) -> Self {
        Self {
            shell: s.shell,
            resolved_path: s.resolved_path,
            available: s.available,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CliToolStatus {
    pub state: CliSymlinkState,
    pub command_name: String,
    pub binary_path: Option<String>,
    pub link_path: String,
    pub shells: Vec<ShellAvailability>,
}

impl From<ui::CliToolStatus> for CliToolStatus {
    fn from(s: ui::CliToolStatus) -> Self {
        Self {
            state: s.state.into(),
            command_name: s.command_name,
            binary_path: s.binary_path,
            link_path: s.link_path,
            shells: s.shells.into_iter().map(Into::into).collect(),
        }
    }
}

#[uniffi::export]
pub fn load_changelog_entries_for_locale(locale: String) -> Vec<ChangelogEntry> {
    ui::load_changelog_entries(&locale)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn update_endpoints() -> UpdateEndpoints {
    ui::UpdateEndpoints::default().into()
}

#[uniffi::export]
pub fn evaluate_update_metadata_properties(
    current_version: String,
    body: String,
) -> Option<UpdateCheckEvaluation> {
    ui::parse_metadata_properties(&body)
        .map(|meta| ui::evaluate_release_metadata(&current_version, &meta).into())
}

#[uniffi::export]
pub fn evaluate_update_version_json(
    current_version: String,
    body: String,
) -> Option<UpdateCheckEvaluation> {
    ui::parse_desktop_version_json(&body)
        .map(|meta| ui::evaluate_release_metadata(&current_version, &meta).into())
}

#[uniffi::export]
pub fn inspect_cli_tool(probe_shells: bool) -> CliToolStatus {
    ui::inspect_cli_tool(probe_shells).into()
}

#[uniffi::export]
pub fn install_cli_tool() -> CliInstallResult {
    ui::install_cli_tool().into()
}

// MARK: - Storage Management, Migration, Export & Import

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CleanTimeOptionViewModel {
    pub index: i32,
    pub days: i32,
    pub quantity: i32,
    pub unit_key: String,
}

impl From<ui::CleanTimeOptionViewModel> for CleanTimeOptionViewModel {
    fn from(o: ui::CleanTimeOptionViewModel) -> Self {
        Self {
            index: o.index,
            days: o.days,
            quantity: o.quantity,
            unit_key: o.unit_key,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct StorageStatisticsViewModel {
    pub paste_count: i64,
    pub paste_size_bytes: i64,
    pub paste_size_formatted: String,
    pub text_count: i64,
    pub text_size_bytes: i64,
    pub text_size_formatted: String,
    pub color_count: i64,
    pub color_size_bytes: i64,
    pub color_size_formatted: String,
    pub url_count: i64,
    pub url_size_bytes: i64,
    pub url_size_formatted: String,
    pub html_count: i64,
    pub html_size_bytes: i64,
    pub html_size_formatted: String,
    pub rtf_count: i64,
    pub rtf_size_bytes: i64,
    pub rtf_size_formatted: String,
    pub image_count: i64,
    pub image_size_bytes: i64,
    pub image_size_formatted: String,
    pub file_count: i64,
    pub file_size_bytes: i64,
    pub file_size_formatted: String,
}

impl From<ui::StorageStatisticsViewModel> for StorageStatisticsViewModel {
    fn from(s: ui::StorageStatisticsViewModel) -> Self {
        Self {
            paste_count: s.paste_count,
            paste_size_bytes: s.paste_size_bytes,
            paste_size_formatted: s.paste_size_formatted,
            text_count: s.text_count,
            text_size_bytes: s.text_size_bytes,
            text_size_formatted: s.text_size_formatted,
            color_count: s.color_count,
            color_size_bytes: s.color_size_bytes,
            color_size_formatted: s.color_size_formatted,
            url_count: s.url_count,
            url_size_bytes: s.url_size_bytes,
            url_size_formatted: s.url_size_formatted,
            html_count: s.html_count,
            html_size_bytes: s.html_size_bytes,
            html_size_formatted: s.html_size_formatted,
            rtf_count: s.rtf_count,
            rtf_size_bytes: s.rtf_size_bytes,
            rtf_size_formatted: s.rtf_size_formatted,
            image_count: s.image_count,
            image_size_bytes: s.image_size_bytes,
            image_size_formatted: s.image_size_formatted,
            file_count: s.file_count,
            file_size_bytes: s.file_size_bytes,
            file_size_formatted: s.file_size_formatted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ExportRequest {
    pub kinds: Vec<PasteKind>,
    pub only_tagged: bool,
    pub max_file_size_mib: Option<i64>,
    pub export_dir: String,
}

impl From<ExportRequest> for ui::ExportRequest {
    fn from(r: ExportRequest) -> Self {
        Self {
            kinds: r.kinds.into_iter().map(Into::into).collect(),
            only_tagged: r.only_tagged,
            max_file_size_mib: r.max_file_size_mib,
            export_dir: r.export_dir,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ExportResult {
    Success {
        file_name: String,
        exported_count: u64,
    },
    Partial {
        file_name: String,
        exported_count: u64,
    },
    Empty,
    Failed {
        message: String,
    },
}

impl From<ui::ExportResult> for ExportResult {
    fn from(r: ui::ExportResult) -> Self {
        match r {
            ui::ExportResult::Success {
                file_name,
                exported_count,
            } => Self::Success {
                file_name,
                exported_count,
            },
            ui::ExportResult::Partial {
                file_name,
                exported_count,
            } => Self::Partial {
                file_name,
                exported_count,
            },
            ui::ExportResult::Empty => Self::Empty,
            ui::ExportResult::Failed { message } => Self::Failed { message },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ImportResult {
    Completed {
        success_count: u64,
        total_count: u64,
    },
    Failed {
        message: String,
    },
}

impl From<ui::ImportResult> for ImportResult {
    fn from(r: ui::ImportResult) -> Self {
        match r {
            ui::ImportResult::Completed {
                success_count,
                total_count,
            } => Self::Completed {
                success_count,
                total_count,
            },
            ui::ImportResult::Failed { message } => Self::Failed { message },
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait TransferProgressListener: Send + Sync + 'static {
    fn on_progress(&self, progress: f32);
}

struct TransferProgressListenerBridge {
    foreign: Arc<dyn TransferProgressListener>,
}

impl ui::TransferProgressListener for TransferProgressListenerBridge {
    fn on_progress(&self, progress: f32) {
        self.foreign.on_progress(progress);
    }
}

#[uniffi::export]
pub fn clean_time_options() -> Vec<CleanTimeOptionViewModel> {
    ui::clean_time_options()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn format_storage_bytes(bytes: i64) -> String {
    ui::format_storage_bytes(bytes)
}

// MARK: - Global Shortcuts

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ShortcutAction {
    Paste,
    PastePlainText,
    PastePrimaryType,
    PasteLocalLast,
    PasteRemoteLast,
    ShowMain,
    ShowSearch,
    ShowPastePanel,
    HideWindow,
    TogglePasteboardMonitoring,
    ToggleEncrypt,
}

impl From<ui::ShortcutAction> for ShortcutAction {
    fn from(action: ui::ShortcutAction) -> Self {
        match action {
            ui::ShortcutAction::Paste => Self::Paste,
            ui::ShortcutAction::PastePlainText => Self::PastePlainText,
            ui::ShortcutAction::PastePrimaryType => Self::PastePrimaryType,
            ui::ShortcutAction::PasteLocalLast => Self::PasteLocalLast,
            ui::ShortcutAction::PasteRemoteLast => Self::PasteRemoteLast,
            ui::ShortcutAction::ShowMain => Self::ShowMain,
            ui::ShortcutAction::ShowSearch => Self::ShowSearch,
            ui::ShortcutAction::ShowPastePanel => Self::ShowPastePanel,
            ui::ShortcutAction::HideWindow => Self::HideWindow,
            ui::ShortcutAction::TogglePasteboardMonitoring => Self::TogglePasteboardMonitoring,
            ui::ShortcutAction::ToggleEncrypt => Self::ToggleEncrypt,
        }
    }
}

impl From<ShortcutAction> for ui::ShortcutAction {
    fn from(action: ShortcutAction) -> Self {
        match action {
            ShortcutAction::Paste => Self::Paste,
            ShortcutAction::PastePlainText => Self::PastePlainText,
            ShortcutAction::PastePrimaryType => Self::PastePrimaryType,
            ShortcutAction::PasteLocalLast => Self::PasteLocalLast,
            ShortcutAction::PasteRemoteLast => Self::PasteRemoteLast,
            ShortcutAction::ShowMain => Self::ShowMain,
            ShortcutAction::ShowSearch => Self::ShowSearch,
            ShortcutAction::ShowPastePanel => Self::ShowPastePanel,
            ShortcutAction::HideWindow => Self::HideWindow,
            ShortcutAction::TogglePasteboardMonitoring => Self::TogglePasteboardMonitoring,
            ShortcutAction::ToggleEncrypt => Self::ToggleEncrypt,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShortcutPasteKind {
    PlainText,
    PrimaryType,
    LocalLast,
    RemoteLast,
}

impl From<ShortcutPasteKind> for ui::ShortcutPasteKind {
    fn from(kind: ShortcutPasteKind) -> Self {
        match kind {
            ShortcutPasteKind::PlainText => Self::PlainText,
            ShortcutPasteKind::PrimaryType => Self::PrimaryType,
            ShortcutPasteKind::LocalLast => Self::LocalLast,
            ShortcutPasteKind::RemoteLast => Self::RemoteLast,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShortcutKeyViewModel {
    pub code: i32,
    pub raw_code: u32,
    pub label: String,
    pub is_modifier: bool,
}

impl From<ui::ShortcutKeyViewModel> for ShortcutKeyViewModel {
    fn from(key: ui::ShortcutKeyViewModel) -> Self {
        Self {
            code: key.code,
            raw_code: key.raw_code,
            label: key.label,
            is_modifier: key.is_modifier,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShortcutBindingViewModel {
    pub action: ShortcutAction,
    pub keys: Vec<ShortcutKeyViewModel>,
    pub has_reserved_paste_conflict: bool,
}

impl From<ui::ShortcutBindingViewModel> for ShortcutBindingViewModel {
    fn from(binding: ui::ShortcutBindingViewModel) -> Self {
        Self {
            action: binding.action.into(),
            keys: binding.keys.into_iter().map(Into::into).collect(),
            has_reserved_paste_conflict: binding.has_reserved_paste_conflict,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShortcutsSnapshot {
    pub revision: u64,
    pub bindings: Vec<ShortcutBindingViewModel>,
}

impl From<ui::ShortcutsSnapshot> for ShortcutsSnapshot {
    fn from(snapshot: ui::ShortcutsSnapshot) -> Self {
        Self {
            revision: snapshot.revision,
            bindings: snapshot.bindings.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShortcutUpdateResult {
    Updated { snapshot: ShortcutsSnapshot },
    ReservedForPaste,
    AlreadyAssigned { conflicting_action: ShortcutAction },
}

impl From<ui::ShortcutUpdateResult> for ShortcutUpdateResult {
    fn from(result: ui::ShortcutUpdateResult) -> Self {
        match result {
            ui::ShortcutUpdateResult::Updated { snapshot } => Self::Updated {
                snapshot: snapshot.into(),
            },
            ui::ShortcutUpdateResult::ReservedForPaste => Self::ReservedForPaste,
            ui::ShortcutUpdateResult::AlreadyAssigned { conflicting_action } => {
                Self::AlreadyAssigned {
                    conflicting_action: conflicting_action.into(),
                }
            }
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait ShortcutsListener: Send + Sync {
    fn on_snapshot(&self, snapshot: ShortcutsSnapshot);
}

struct ShortcutsListenerBridge {
    foreign: Arc<dyn ShortcutsListener>,
}

impl ui::ShortcutsListener for ShortcutsListenerBridge {
    fn on_snapshot(&self, snapshot: ui::ShortcutsSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct ShortcutsSubscriptionHandle {
    inner: ui::ShortcutsSubscriptionHandle,
}

#[uniffi::export]
impl ShortcutsSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

#[uniffi::export]
pub fn shortcut_key_catalog() -> Vec<ShortcutKeyViewModel> {
    ui::current_platform_key_catalog()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn default_shortcuts_snapshot() -> ShortcutsSnapshot {
    ui::default_shortcuts_snapshot().into()
}

// MARK: - Unified CrossPaste Theme Palette

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ThemeColorScheme {
    pub primary: u32,
    pub on_primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub secondary: u32,
    pub on_secondary: u32,
    pub secondary_container: u32,
    pub on_secondary_container: u32,
    pub tertiary: u32,
    pub on_tertiary: u32,
    pub tertiary_container: u32,
    pub on_tertiary_container: u32,
    pub error: u32,
    pub on_error: u32,
    pub error_container: u32,
    pub on_error_container: u32,
    pub background: u32,
    pub on_background: u32,
    pub surface: u32,
    pub on_surface: u32,
    pub surface_variant: u32,
    pub on_surface_variant: u32,
    pub outline: u32,
    pub outline_variant: u32,
    pub scrim: u32,
    pub inverse_surface: u32,
    pub inverse_on_surface: u32,
    pub inverse_primary: u32,
    pub surface_dim: u32,
    pub surface_bright: u32,
    pub surface_container_lowest: u32,
    pub surface_container_low: u32,
    pub surface_container: u32,
    pub surface_container_high: u32,
    pub surface_container_highest: u32,
}

impl From<ui::ThemeColorScheme> for ThemeColorScheme {
    fn from(s: ui::ThemeColorScheme) -> Self {
        Self {
            primary: s.primary,
            on_primary: s.on_primary,
            primary_container: s.primary_container,
            on_primary_container: s.on_primary_container,
            secondary: s.secondary,
            on_secondary: s.on_secondary,
            secondary_container: s.secondary_container,
            on_secondary_container: s.on_secondary_container,
            tertiary: s.tertiary,
            on_tertiary: s.on_tertiary,
            tertiary_container: s.tertiary_container,
            on_tertiary_container: s.on_tertiary_container,
            error: s.error,
            on_error: s.on_error,
            error_container: s.error_container,
            on_error_container: s.on_error_container,
            background: s.background,
            on_background: s.on_background,
            surface: s.surface,
            on_surface: s.on_surface,
            surface_variant: s.surface_variant,
            on_surface_variant: s.on_surface_variant,
            outline: s.outline,
            outline_variant: s.outline_variant,
            scrim: s.scrim,
            inverse_surface: s.inverse_surface,
            inverse_on_surface: s.inverse_on_surface,
            inverse_primary: s.inverse_primary,
            surface_dim: s.surface_dim,
            surface_bright: s.surface_bright,
            surface_container_lowest: s.surface_container_lowest,
            surface_container_low: s.surface_container_low,
            surface_container: s.surface_container,
            surface_container_high: s.surface_container_high,
            surface_container_highest: s.surface_container_highest,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct AppUiColors {
    pub app_background: u32,
    pub content_background: u32,
    pub section_card_background: u32,
    pub sidebar_background: u32,
    pub section_card_border: u32,
    pub section_title_color: u32,
    pub general_background: u32,
    pub light_border_color: u32,
    pub important_color: u32,
    pub menu_background: u32,
    pub paste_background: u32,
    pub paste_shimmer_color: u32,
    pub selected_menu_background: u32,
    pub top_background: u32,
}

impl From<ui::AppUiColors> for AppUiColors {
    fn from(c: ui::AppUiColors) -> Self {
        Self {
            app_background: c.app_background,
            content_background: c.content_background,
            section_card_background: c.section_card_background,
            sidebar_background: c.sidebar_background,
            section_card_border: c.section_card_border,
            section_title_color: c.section_title_color,
            general_background: c.general_background,
            light_border_color: c.light_border_color,
            important_color: c.important_color,
            menu_background: c.menu_background,
            paste_background: c.paste_background,
            paste_shimmer_color: c.paste_shimmer_color,
            selected_menu_background: c.selected_menu_background,
            top_background: c.top_background,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct SemanticColorGroup {
    pub color: u32,
    pub on_color: u32,
    pub container: u32,
    pub on_container: u32,
    pub surface: u32,
}

impl From<ui::SemanticColorGroup> for SemanticColorGroup {
    fn from(g: ui::SemanticColorGroup) -> Self {
        Self {
            color: g.color,
            on_color: g.on_color,
            container: g.container,
            on_container: g.on_container,
            surface: g.surface,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct IconColorPair {
    pub bg_color: u32,
    pub color: u32,
}

impl From<ui::IconColorPair> for IconColorPair {
    fn from(p: ui::IconColorPair) -> Self {
        Self {
            bg_color: p.bg_color,
            color: p.color,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct IconColorSet {
    pub amber: IconColorPair,
    pub blue: IconColorPair,
    pub cyan: IconColorPair,
    pub green: IconColorPair,
    pub indigo: IconColorPair,
    pub purple: IconColorPair,
    pub red: IconColorPair,
    pub rose: IconColorPair,
    pub violet: IconColorPair,
    pub yellow: IconColorPair,
}

impl From<ui::IconColorSet> for IconColorSet {
    fn from(s: ui::IconColorSet) -> Self {
        Self {
            amber: s.amber.into(),
            blue: s.blue.into(),
            cyan: s.cyan.into(),
            green: s.green.into(),
            indigo: s.indigo.into(),
            purple: s.purple.into(),
            red: s.red.into(),
            rose: s.rose.into(),
            violet: s.violet.into(),
            yellow: s.yellow.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PasteTypeIconColorSet {
    pub text: IconColorPair,
    pub image: IconColorPair,
    pub file: IconColorPair,
    pub url: IconColorPair,
    pub color: IconColorPair,
    pub html: IconColorPair,
    pub rtf: IconColorPair,
}

impl From<ui::PasteTypeIconColorSet> for PasteTypeIconColorSet {
    fn from(s: ui::PasteTypeIconColorSet) -> Self {
        Self {
            text: s.text.into(),
            image: s.image.into(),
            file: s.file.into(),
            url: s.url.into(),
            color: s.color.into(),
            html: s.html.into(),
            rtf: s.rtf.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PasteTypeColorSet {
    pub color: u32,
    pub file: u32,
    pub html: u32,
    pub image: u32,
    pub rtf: u32,
    pub text: u32,
    pub url: u32,
}

impl From<ui::PasteTypeColorSet> for PasteTypeColorSet {
    fn from(s: ui::PasteTypeColorSet) -> Self {
        Self {
            color: s.color,
            file: s.file,
            html: s.html,
            image: s.image,
            rtf: s.rtf,
            text: s.text,
            url: s.url,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct BrandGradient {
    pub top: u32,
    pub middle: u32,
    pub bottom: u32,
}

impl From<ui::BrandGradient> for BrandGradient {
    fn from(g: ui::BrandGradient) -> Self {
        Self {
            top: g.top,
            middle: g.middle,
            bottom: g.bottom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub scheme: ThemeColorScheme,
    pub ui: AppUiColors,
    pub success: SemanticColorGroup,
    pub info: SemanticColorGroup,
    pub neutral: SemanticColorGroup,
    pub warning: SemanticColorGroup,
    pub icon_colors: IconColorSet,
    pub paste_type_icons: PasteTypeIconColorSet,
    pub paste_type_side_bar: PasteTypeColorSet,
    pub paste_type_side_icon: PasteTypeColorSet,
    pub brand_gradient: BrandGradient,
    pub muted_text: u32,
}

impl From<ui::ThemePalette> for ThemePalette {
    fn from(p: ui::ThemePalette) -> Self {
        Self {
            is_dark: p.is_dark,
            scheme: p.scheme.into(),
            ui: p.ui.into(),
            success: p.success.into(),
            info: p.info.into(),
            neutral: p.neutral.into(),
            warning: p.warning.into(),
            icon_colors: p.icon_colors.into(),
            paste_type_icons: p.paste_type_icons.into(),
            paste_type_side_bar: p.paste_type_side_bar.into(),
            paste_type_side_icon: p.paste_type_side_icon.into(),
            brand_gradient: p.brand_gradient.into(),
            muted_text: p.muted_text,
        }
    }
}

#[uniffi::export]
pub fn resolve_is_dark(theme_mode: ThemeMode, is_system_dark: bool) -> bool {
    ui::resolve_is_dark(theme_mode.into(), is_system_dark)
}

#[uniffi::export]
pub fn theme_palette(is_dark: bool) -> ThemePalette {
    ui::theme_palette(is_dark).into()
}

#[uniffi::export]
pub fn resolve_theme_palette(theme_mode: ThemeMode, is_system_dark: bool) -> ThemePalette {
    ui::resolve_theme_palette(theme_mode.into(), is_system_dark).into()
}

// MARK: - Color Formatting, Accessibility, Icon Extraction & Source Icon Cropping

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ColorCheckerboardTextStyle {
    pub text_argb: u32,
    pub badge_background_argb: Option<u32>,
}

impl From<ui::ColorCheckerboardTextStyle> for ColorCheckerboardTextStyle {
    fn from(value: ui::ColorCheckerboardTextStyle) -> Self {
        Self {
            text_argb: value.text_argb,
            badge_background_argb: value.badge_background_argb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ResolvedRichTextColors {
    pub background_argb: u32,
    pub text_argb: u32,
}

impl From<ui::ResolvedRichTextColors> for ResolvedRichTextColors {
    fn from(value: ui::ResolvedRichTextColors) -> Self {
        Self {
            background_argb: value.background_argb,
            text_argb: value.text_argb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct IconCropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl From<ui::IconCropRect> for IconCropRect {
    fn from(value: ui::IconCropRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

impl From<IconCropRect> for ui::IconCropRect {
    fn from(value: IconCropRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct IconDisplaySize {
    pub width: f64,
    pub height: f64,
}

impl From<ui::IconDisplaySize> for IconDisplaySize {
    fn from(value: ui::IconDisplaySize) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[uniffi::export]
pub fn format_argb_hex(argb: i32) -> String {
    ui::format_argb_hex(argb)
}

#[uniffi::export]
pub fn format_rgba_hex(argb: i32) -> String {
    ui::format_rgba_hex(argb)
}

#[uniffi::export]
pub fn format_kotlin_rgba_hex(argb: i32) -> String {
    ui::format_kotlin_rgba_hex(argb)
}

#[uniffi::export]
pub fn parse_hex_color(raw: String) -> Option<i32> {
    ui::parse_hex_color(&raw)
}

#[uniffi::export]
pub fn composite_over_argb(foreground_argb: u32, background_argb: u32) -> u32 {
    ui::composite_over(foreground_argb, background_argb)
}

#[uniffi::export]
pub fn lerp_oklab_argb(start_argb: u32, stop_argb: u32, fraction: f64) -> u32 {
    ui::lerp_oklab(start_argb, stop_argb, fraction)
}

#[uniffi::export]
pub fn color_relative_luminance(argb: u32) -> f64 {
    ui::relative_luminance(argb)
}

#[uniffi::export]
pub fn color_is_dark(argb: u32) -> bool {
    ui::is_dark_color(argb)
}

#[uniffi::export]
pub fn color_contrast_ratio(argb1: u32, argb2: u32) -> f64 {
    ui::contrast_ratio(argb1, argb2)
}

#[uniffi::export]
pub fn color_best_text_argb(background_argb: u32) -> u32 {
    ui::best_text_color_argb(background_argb)
}

#[uniffi::export]
pub fn resolve_color_card_text_argb(color_argb: i32, backdrop_argb: u32) -> u32 {
    ui::resolve_color_card_text_argb(color_argb, backdrop_argb)
}

#[uniffi::export]
pub fn resolve_checkerboard_text_style(
    color_argb: i32,
    surface_argb: u32,
) -> ColorCheckerboardTextStyle {
    ui::resolve_checkerboard_text_style(color_argb, surface_argb).into()
}

#[uniffi::export]
pub fn resolve_rich_text_colors(
    rich_background_argb: Option<i32>,
    theme_background_argb: u32,
    theme_on_background_argb: u32,
    theme_is_dark: bool,
) -> ResolvedRichTextColors {
    ui::resolve_rich_text_colors(
        rich_background_argb,
        theme_background_argb,
        theme_on_background_argb,
        theme_is_dark,
    )
    .into()
}

#[uniffi::export]
pub fn resolve_bottom_gradient_text_argb(background_argb: u32) -> u32 {
    ui::resolve_bottom_gradient_text_argb(background_argb)
}

#[uniffi::export]
pub fn extract_dominant_icon_color_from_pixels(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    is_bgra: bool,
    is_premultiplied: bool,
) -> Option<u32> {
    ui::extract_dominant_icon_color_from_pixels(&pixels, width, height, is_bgra, is_premultiplied)
}

#[uniffi::export]
pub fn source_icon_side_card_request_size(size_px: u32) -> u32 {
    ui::source_icon_side_card_request_size(size_px)
}

#[uniffi::export]
pub fn source_icon_trim_request_size(size_px: u32) -> u32 {
    ui::source_icon_trim_request_size(size_px)
}

#[uniffi::export]
pub fn source_icon_side_card_display_size(
    image_width: f64,
    image_height: f64,
    title_height: f64,
    max_width: f64,
) -> IconDisplaySize {
    ui::source_icon_side_card_display_size(image_width, image_height, title_height, max_width)
        .into()
}

#[uniffi::export]
pub fn source_icon_detect_symmetric_trim(pixels: Vec<u8>, width: u32, height: u32) -> u32 {
    ui::source_icon_detect_symmetric_trim(&pixels, width, height)
}

#[uniffi::export]
pub fn source_icon_trim_crop_rect(width: u32, height: u32, trim: u32) -> Option<IconCropRect> {
    ui::source_icon_trim_crop_rect(width, height, trim).map(Into::into)
}

#[uniffi::export]
pub fn source_icon_side_card_crop_rect(width: u32, height: u32, trim: u32) -> Option<IconCropRect> {
    ui::source_icon_side_card_crop_rect(width, height, trim).map(Into::into)
}

#[uniffi::export]
pub fn source_icon_crop_pixels(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    crop_rect: IconCropRect,
) -> Vec<u8> {
    ui::source_icon_crop_pixels(&pixels, width, height, crop_rect.into())
}

// MARK: - Shared Layout Metrics, Window Placement, Tag Palette & Web URLs

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiLayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<ui::LayoutRect> for UiLayoutRect {
    fn from(value: ui::LayoutRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

impl From<UiLayoutRect> for ui::LayoutRect {
    fn from(value: UiLayoutRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiLogicalSize {
    pub width: f64,
    pub height: f64,
}

impl From<ui::LogicalSize> for UiLogicalSize {
    fn from(value: ui::LogicalSize) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct SearchWindowLayoutMetrics {
    pub window_height: f64,
    pub top_bar_height: f64,
    pub padding: f64,
    pub card_size: f64,
    pub card_title_height: f64,
    pub card_content_height: f64,
    pub card_title_scale: f64,
    pub card_title_font_size: f64,
    pub card_time_font_size: f64,
    pub card_title_spacing: f64,
    pub card_title_editor_height: f64,
}

impl From<ui::SearchWindowLayoutMetrics> for SearchWindowLayoutMetrics {
    fn from(value: ui::SearchWindowLayoutMetrics) -> Self {
        Self {
            window_height: value.window_height,
            top_bar_height: value.top_bar_height,
            padding: value.padding,
            card_size: value.card_size,
            card_title_height: value.card_title_height,
            card_content_height: value.card_content_height,
            card_title_scale: value.card_title_scale,
            card_title_font_size: value.card_title_font_size,
            card_time_font_size: value.card_time_font_size,
            card_title_spacing: value.card_title_spacing,
            card_title_editor_height: value.card_title_editor_height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct TopBarColumnWidths {
    pub side_width: f64,
    pub search_width: f64,
}

impl From<ui::TopBarColumnWidths> for TopBarColumnWidths {
    fn from(value: ui::TopBarColumnWidths) -> Self {
        Self {
            side_width: value.side_width,
            search_width: value.search_width,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct TagChipPaletteColors {
    pub accent_argb: u32,
    pub content_argb: u32,
    pub container_argb: u32,
    pub selected_container_argb: u32,
    pub rest_border_argb: u32,
    pub close_icon_argb: u32,
}

impl From<ui::TagChipPaletteColors> for TagChipPaletteColors {
    fn from(value: ui::TagChipPaletteColors) -> Self {
        Self {
            accent_argb: value.accent_argb,
            content_argb: value.content_argb,
            container_argb: value.container_argb,
            selected_container_argb: value.selected_container_argb,
            rest_border_argb: value.rest_border_argb,
            close_icon_argb: value.close_icon_argb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct BubblePlacementResult {
    pub rect: UiLayoutRect,
    pub tail_center_fraction: f64,
}

impl From<ui::BubblePlacementResult> for BubblePlacementResult {
    fn from(value: ui::BubblePlacementResult) -> Self {
        Self {
            rect: value.rect.into(),
            tail_center_fraction: value.tail_center_fraction,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ResolvedHtmlEditorColors {
    pub background_argb: u32,
    pub default_text_argb: u32,
}

impl From<ui::ResolvedHtmlEditorColors> for ResolvedHtmlEditorColors {
    fn from(value: ui::ResolvedHtmlEditorColors) -> Self {
        Self {
            background_argb: value.background_argb,
            default_text_argb: value.default_text_argb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct StackedWindowEntry {
    pub is_fullscreen: bool,
    pub is_ordinary: bool,
}

impl From<StackedWindowEntry> for ui::StackedWindowEntry {
    fn from(value: StackedWindowEntry) -> Self {
        Self {
            is_fullscreen: value.is_fullscreen,
            is_ordinary: value.is_ordinary,
        }
    }
}

#[uniffi::export]
pub fn clamp_search_window_height(height: f64) -> f64 {
    ui::clamp_search_window_height(height)
}

#[uniffi::export]
pub fn compute_search_window_metrics(search_window_height: f64) -> SearchWindowLayoutMetrics {
    ui::compute_search_window_metrics(search_window_height).into()
}

#[uniffi::export]
pub fn search_window_top_bar_column_widths(total_width: f64) -> TopBarColumnWidths {
    ui::search_window_top_bar_column_widths(total_width).into()
}

#[uniffi::export]
pub fn default_tag_color_for_next_sort_order(max_sort_order: i64) -> i64 {
    ui::default_tag_color_for_next_sort_order(max_sort_order)
}

#[uniffi::export]
pub fn resolve_tag_chip_palette(
    tag_color: i64,
    is_dark: bool,
    surface_argb: u32,
) -> TagChipPaletteColors {
    ui::resolve_tag_chip_palette(tag_color, is_dark, surface_argb).into()
}

#[uniffi::export]
pub fn default_paste_kind_title(kind: PasteKind) -> String {
    ui::default_paste_kind_title(kind.into()).to_owned()
}

#[uniffi::export]
pub fn main_window_clamped_logical_size(usable_height: f64) -> UiLogicalSize {
    ui::main_window_clamped_logical_size(usable_height).into()
}

#[uniffi::export]
pub fn main_window_centered_rect(usable: UiLayoutRect) -> UiLayoutRect {
    ui::main_window_centered_rect(usable.into()).into()
}

#[uniffi::export]
pub fn main_window_reclamped_rect(
    previous: UiLayoutRect,
    usable: UiLayoutRect,
    y_axis_up: bool,
) -> UiLayoutRect {
    ui::main_window_reclamped_rect(previous.into(), usable.into(), y_axis_up).into()
}

#[uniffi::export]
pub fn bubble_position_x(
    search_x: f64,
    search_width: f64,
    bubble_width: f64,
    item_center_x: Option<f64>,
) -> f64 {
    ui::bubble_position_x(search_x, search_width, bubble_width, item_center_x)
}

#[uniffi::export]
pub fn bubble_tail_center_fraction(
    search_x: f64,
    bubble_x: f64,
    bubble_width: f64,
    item_center_x: Option<f64>,
) -> f64 {
    ui::bubble_tail_center_fraction(search_x, bubble_x, bubble_width, item_center_x)
}

#[uniffi::export]
pub fn bubble_tail_clamped_center_x(
    width: f64,
    corner_radius: f64,
    tail_width: f64,
    tail_center_fraction: f64,
) -> f64 {
    ui::bubble_tail_clamped_center_x(width, corner_radius, tail_width, tail_center_fraction)
}

#[uniffi::export]
pub fn bubble_placement_y_up(
    search: UiLayoutRect,
    item_center_x: Option<f64>,
    visible_screen: Option<UiLayoutRect>,
) -> BubblePlacementResult {
    ui::bubble_placement_y_up(search.into(), item_center_x, visible_screen.map(Into::into)).into()
}

#[uniffi::export]
pub fn bubble_placement_y_down(
    search: UiLayoutRect,
    bubble_width: f64,
    bubble_height: f64,
    top_bar_height: f64,
    gap: f64,
    item_center_x: Option<f64>,
    work_area: Option<UiLayoutRect>,
) -> BubblePlacementResult {
    ui::bubble_placement_y_down(
        search.into(),
        bubble_width,
        bubble_height,
        top_bar_height,
        gap,
        item_center_x,
        work_area.map(Into::into),
    )
    .into()
}

#[uniffi::export]
pub fn is_dark_srgb_luma(argb: u32) -> bool {
    ui::is_dark_srgb_luma(argb)
}

#[uniffi::export]
pub fn resolve_html_editor_colors(
    html_background_argb: Option<i32>,
    fallback_background_argb: u32,
    scheme_background_argb: u32,
    scheme_on_background_argb: u32,
    is_theme_dark: bool,
    composite_translucent: bool,
    use_wcag_luminance: bool,
) -> ResolvedHtmlEditorColors {
    ui::resolve_html_editor_colors(
        html_background_argb,
        fallback_background_argb,
        scheme_background_argb,
        scheme_on_background_argb,
        is_theme_dark,
        composite_translucent,
        use_wcag_luminance,
    )
    .into()
}

#[uniffi::export]
pub fn paste_panel_button_size(setting: PastePanelButtonSize) -> f64 {
    ui::paste_panel_button_size(setting.into())
}

#[uniffi::export]
pub fn paste_panel_default_button_rect(
    usable: UiLayoutRect,
    button_size: f64,
    edge_inset: f64,
    clamp_to_usable: bool,
) -> UiLayoutRect {
    ui::paste_panel_default_button_rect(usable.into(), button_size, edge_inset, clamp_to_usable)
        .into()
}

#[uniffi::export]
pub fn paste_panel_resized_button_rect(
    current: UiLayoutRect,
    new_size: f64,
    y_axis_up: bool,
) -> UiLayoutRect {
    ui::paste_panel_resized_button_rect(current.into(), new_size, y_axis_up).into()
}

#[uniffi::export]
pub fn paste_panel_rect_beside(
    button: UiLayoutRect,
    usable: UiLayoutRect,
    panel_width: f64,
    panel_height: f64,
    gap: f64,
    y_axis_up: bool,
) -> UiLayoutRect {
    ui::paste_panel_rect_beside(
        button.into(),
        usable.into(),
        panel_width,
        panel_height,
        gap,
        y_axis_up,
    )
    .into()
}

#[uniffi::export]
pub fn is_rect_center_on_any_display(rect: UiLayoutRect, displays: Vec<UiLayoutRect>) -> bool {
    let core_displays: Vec<ui::LayoutRect> = displays.into_iter().map(Into::into).collect();
    ui::is_rect_center_on_any_display(rect.into(), &core_displays)
}

#[uniffi::export]
pub fn is_fullscreen_window_on_top(windows_front_to_back: Vec<StackedWindowEntry>) -> bool {
    let core_windows: Vec<ui::StackedWindowEntry> =
        windows_front_to_back.into_iter().map(Into::into).collect();
    ui::is_fullscreen_window_on_top(&core_windows)
}

#[uniffi::export]
pub fn collapse_whitespace(input: String) -> String {
    ui::collapse_whitespace(&input)
}

#[uniffi::export]
pub fn format_paste_panel_row_title(
    title: Option<String>,
    preview: String,
    is_loading: bool,
    localized_type_name: String,
) -> String {
    ui::format_paste_panel_row_title(title.as_deref(), &preview, is_loading, &localized_type_name)
}

#[uniffi::export]
pub fn crosspaste_web_url(locale_code: String, path: String) -> String {
    ui::crosspaste_web_url(&locale_code, &path)
}

#[uniffi::export]
pub fn crosspaste_faq_url(locale_code: String) -> String {
    ui::crosspaste_faq_url(&locale_code)
}

#[uniffi::export]
pub fn crosspaste_download_url(locale_code: String) -> String {
    ui::crosspaste_download_url(&locale_code)
}

#[uniffi::export]
pub fn crosspaste_tutorial_url(locale_code: String) -> String {
    ui::crosspaste_tutorial_url(&locale_code)
}

// MARK: - RichTextDocument & Paste Content Editing

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Record)]
pub struct RichTextStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub foreground_argb: Option<i32>,
    pub background_argb: Option<i32>,
}

impl From<ui::RichTextStyle> for RichTextStyle {
    fn from(s: ui::RichTextStyle) -> Self {
        Self {
            bold: s.bold,
            italic: s.italic,
            underline: s.underline,
            strikethrough: s.strikethrough,
            foreground_argb: s.foreground_argb,
            background_argb: s.background_argb,
        }
    }
}

impl From<RichTextStyle> for ui::RichTextStyle {
    fn from(s: RichTextStyle) -> Self {
        Self {
            bold: s.bold,
            italic: s.italic,
            underline: s.underline,
            strikethrough: s.strikethrough,
            foreground_argb: s.foreground_argb,
            background_argb: s.background_argb,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RichTextRun {
    pub text: String,
    pub style: RichTextStyle,
}

impl From<ui::RichTextRun> for RichTextRun {
    fn from(r: ui::RichTextRun) -> Self {
        Self {
            text: r.text,
            style: r.style.into(),
        }
    }
}

impl From<RichTextRun> for ui::RichTextRun {
    fn from(r: RichTextRun) -> Self {
        Self {
            text: r.text,
            style: r.style.into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct RichTextParagraph {
    pub runs: Vec<RichTextRun>,
}

impl From<ui::RichTextParagraph> for RichTextParagraph {
    fn from(p: ui::RichTextParagraph) -> Self {
        Self {
            runs: p.runs.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<RichTextParagraph> for ui::RichTextParagraph {
    fn from(p: RichTextParagraph) -> Self {
        Self {
            runs: p.runs.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct RichTextDocument {
    pub paragraphs: Vec<RichTextParagraph>,
}

impl From<ui::RichTextDocument> for RichTextDocument {
    fn from(d: ui::RichTextDocument) -> Self {
        Self {
            paragraphs: d.paragraphs.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<RichTextDocument> for ui::RichTextDocument {
    fn from(d: RichTextDocument) -> Self {
        Self {
            paragraphs: d.paragraphs.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PasteEditOutcome {
    Updated,
    Conflict,
    NotEditable,
    InvalidContent { reason: String },
}

impl From<ui::PasteEditOutcome> for PasteEditOutcome {
    fn from(o: ui::PasteEditOutcome) -> Self {
        match o {
            ui::PasteEditOutcome::Updated => Self::Updated,
            ui::PasteEditOutcome::Conflict => Self::Conflict,
            ui::PasteEditOutcome::NotEditable => Self::NotEditable,
            ui::PasteEditOutcome::InvalidContent { reason } => Self::InvalidContent { reason },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PasteEditSession {
    pub paste_id: i64,
    pub kind: PasteKind,
    pub original_content_hash: String,
    pub text: Option<String>,
    pub rich_document: Option<RichTextDocument>,
    pub html_background_argb: Option<i32>,
}

impl From<ui::PasteEditSession> for PasteEditSession {
    fn from(s: ui::PasteEditSession) -> Self {
        Self {
            paste_id: s.paste_id,
            kind: s.kind.into(),
            original_content_hash: s.original_content_hash,
            text: s.text,
            rich_document: s.rich_document.map(Into::into),
            html_background_argb: s.html_background_argb,
        }
    }
}

#[uniffi::export]
pub fn parse_html_to_rich_text(html: String) -> RichTextDocument {
    ui::parse_html_to_rich_text(&html).into()
}

#[uniffi::export]
pub fn rich_text_to_html(document: RichTextDocument) -> String {
    let core_doc: ui::RichTextDocument = document.into();
    ui::rich_text_to_html(&core_doc)
}

#[uniffi::export]
pub fn rich_text_to_plain_text(document: RichTextDocument) -> String {
    let core_doc: ui::RichTextDocument = document.into();
    ui::rich_text_to_plain_text(&core_doc)
}

#[uniffi::export]
pub fn normalize_rich_text_document(document: RichTextDocument) -> RichTextDocument {
    let core_doc: ui::RichTextDocument = document.into();
    core_doc.normalized().into()
}

// MARK: - Shared Card Display, Media Strategy, Formatting & Preview Helpers

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UiSmartImageContentScale {
    FillWidth,
    Crop,
    Fit,
}

impl From<ui::SmartImageContentScale> for UiSmartImageContentScale {
    fn from(value: ui::SmartImageContentScale) -> Self {
        match value {
            ui::SmartImageContentScale::FillWidth => Self::FillWidth,
            ui::SmartImageContentScale::Crop => Self::Crop,
            ui::SmartImageContentScale::Fit => Self::Fit,
        }
    }
}

impl From<UiSmartImageContentScale> for ui::SmartImageContentScale {
    fn from(value: UiSmartImageContentScale) -> Self {
        match value {
            UiSmartImageContentScale::FillWidth => Self::FillWidth,
            UiSmartImageContentScale::Crop => Self::Crop,
            UiSmartImageContentScale::Fit => Self::Fit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UiSmartImageAlignment {
    TopCenter,
    Center,
}

impl From<ui::SmartImageAlignment> for UiSmartImageAlignment {
    fn from(value: ui::SmartImageAlignment) -> Self {
        match value {
            ui::SmartImageAlignment::TopCenter => Self::TopCenter,
            ui::SmartImageAlignment::Center => Self::Center,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiSmartImageDisplayResult {
    pub content_scale: UiSmartImageContentScale,
    pub alignment: UiSmartImageAlignment,
}

impl From<ui::SmartImageDisplayResult> for UiSmartImageDisplayResult {
    fn from(value: ui::SmartImageDisplayResult) -> Self {
        Self {
            content_scale: value.content_scale.into(),
            alignment: value.alignment.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiSmartImageStrategyConfig {
    pub long_screenshot_threshold: f64,
    pub long_screenshot_min_height: f64,
    pub aspect_ratio_difference_threshold: f64,
}

impl From<UiSmartImageStrategyConfig> for ui::SmartImageDisplayStrategy {
    fn from(value: UiSmartImageStrategyConfig) -> Self {
        Self {
            long_screenshot_threshold: value.long_screenshot_threshold,
            long_screenshot_min_height: value.long_screenshot_min_height,
            aspect_ratio_difference_threshold: value.aspect_ratio_difference_threshold,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiSvgDimensions {
    pub width: i32,
    pub height: i32,
}

impl From<ui::SvgDimensions> for UiSvgDimensions {
    fn from(value: ui::SvgDimensions) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiAnimatedFrameSamplingPlan {
    pub kept_frame_indices: Vec<i32>,
    pub merged_frame_delays_ms: Vec<i32>,
}

impl From<ui::AnimatedFrameSamplingPlan> for UiAnimatedFrameSamplingPlan {
    fn from(value: ui::AnimatedFrameSamplingPlan) -> Self {
        Self {
            kept_frame_indices: value.kept_frame_indices,
            merged_frame_delays_ms: value.merged_frame_delays_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiLongScreenshotTopSlicePlan {
    pub scaled_width: u32,
    pub scaled_height: u32,
    pub needs_scaling: bool,
    pub bounds_x: u32,
    pub bounds_y: u32,
    pub slice_width: u32,
    pub slice_height: u32,
}

impl From<ui::LongScreenshotTopSlicePlan> for UiLongScreenshotTopSlicePlan {
    fn from(value: ui::LongScreenshotTopSlicePlan) -> Self {
        Self {
            scaled_width: value.scaled_width,
            scaled_height: value.scaled_height,
            needs_scaling: value.needs_scaling,
            bounds_x: value.bounds_x,
            bounds_y: value.bounds_y,
            slice_width: value.slice_width,
            slice_height: value.slice_height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiDecodedTransformSizes {
    pub transform_scaled_width: u32,
    pub transform_scaled_height: u32,
    pub output_oriented_width: i32,
    pub output_oriented_height: i32,
    pub needs_scaling: bool,
}

impl From<ui::DecodedTransformSizes> for UiDecodedTransformSizes {
    fn from(value: ui::DecodedTransformSizes) -> Self {
        Self {
            transform_scaled_width: value.transform_scaled_width,
            transform_scaled_height: value.transform_scaled_height,
            output_oriented_width: value.output_oriented_width,
            output_oriented_height: value.output_oriented_height,
            needs_scaling: value.needs_scaling,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiFileCardDisplayInfo {
    pub title: Option<String>,
    pub subtitle: String,
}

impl From<ui::FileCardDisplayInfo> for UiFileCardDisplayInfo {
    fn from(value: ui::FileCardDisplayInfo) -> Self {
        Self {
            title: value.title,
            subtitle: value.subtitle,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UiTitleEditDecision {
    Revert,
    Unchanged { title: String },
    Commit { title: String },
}

impl From<ui::TitleEditDecision> for UiTitleEditDecision {
    fn from(value: ui::TitleEditDecision) -> Self {
        match value {
            ui::TitleEditDecision::Revert => Self::Revert,
            ui::TitleEditDecision::Unchanged { title } => Self::Unchanged { title },
            ui::TitleEditDecision::Commit { title } => Self::Commit { title },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiPasteDetailLayoutMetrics {
    pub width: f64,
    pub max_height: f64,
    pub image_preview_max_width: f64,
    pub image_preview_max_height: f64,
    pub color_swatch_height: f64,
}

impl From<ui::PasteDetailLayoutMetrics> for UiPasteDetailLayoutMetrics {
    fn from(value: ui::PasteDetailLayoutMetrics) -> Self {
        Self {
            width: value.width,
            max_height: value.max_height,
            image_preview_max_width: value.image_preview_max_width,
            image_preview_max_height: value.image_preview_max_height,
            color_swatch_height: value.color_swatch_height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiCardDragPreviewSize {
    pub width: i32,
    pub height: i32,
}

impl From<ui::CardDragPreviewSize> for UiCardDragPreviewSize {
    fn from(value: ui::CardDragPreviewSize) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiCardDragAnchorPoint {
    pub x: f64,
    pub y: f64,
}

impl From<ui::CardDragAnchorPoint> for UiCardDragAnchorPoint {
    fn from(value: ui::CardDragAnchorPoint) -> Self {
        Self {
            x: value.x,
            y: value.y,
        }
    }
}

#[uniffi::export]
pub fn smart_image_card_decode_max_cap() -> u32 {
    ui::SMART_IMAGE_CARD_DECODE_MAX_CAP
}

#[uniffi::export]
pub fn smart_image_min_top_slice_target_px() -> u32 {
    ui::SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX
}

#[uniffi::export]
pub fn smart_image_is_long_screenshot(
    strategy: UiSmartImageStrategyConfig,
    src_width: f64,
    src_height: f64,
) -> bool {
    ui::SmartImageDisplayStrategy::from(strategy).is_long_screenshot(src_width, src_height)
}

#[uniffi::export]
pub fn smart_image_compute(
    strategy: UiSmartImageStrategyConfig,
    src_width: f64,
    src_height: f64,
    dst_width: f64,
    dst_height: f64,
) -> UiSmartImageDisplayResult {
    ui::SmartImageDisplayStrategy::from(strategy)
        .compute(src_width, src_height, dst_width, dst_height)
        .into()
}

#[uniffi::export]
pub fn smart_image_compute_request_size(
    strategy: UiSmartImageStrategyConfig,
    src_width: f64,
    src_height: f64,
    dst_width: f64,
    dst_height: f64,
) -> UiLogicalSize {
    ui::SmartImageDisplayStrategy::from(strategy)
        .compute_request_size(src_width, src_height, dst_width, dst_height)
        .into()
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn smart_image_compute_long_screenshot_top_slice_plan(
    strategy: UiSmartImageStrategyConfig,
    raw_width: u32,
    raw_height: u32,
    oriented_width: u32,
    oriented_height: u32,
    is_normal_exif_orientation: bool,
    target_width_px: u32,
    target_height_px: u32,
    max_dim_cap_px: u32,
    max_scaled_height: u32,
) -> Option<UiLongScreenshotTopSlicePlan> {
    ui::SmartImageDisplayStrategy::from(strategy)
        .compute_long_screenshot_top_slice_plan(
            raw_width,
            raw_height,
            oriented_width,
            oriented_height,
            is_normal_exif_orientation,
            target_width_px,
            target_height_px,
            max_dim_cap_px,
            max_scaled_height,
        )
        .map(Into::into)
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn smart_image_compute_decode_max_pixel_size(
    strategy: UiSmartImageStrategyConfig,
    src_width: Option<f64>,
    src_height: Option<f64>,
    target_width_px: f64,
    target_height_px: f64,
    max_cap: u32,
    unknown_source_scale: f64,
    unknown_source_min_px: f64,
) -> u32 {
    ui::SmartImageDisplayStrategy::from(strategy).compute_decode_max_pixel_size(
        src_width,
        src_height,
        target_width_px,
        target_height_px,
        max_cap,
        unknown_source_scale,
        unknown_source_min_px,
    )
}

#[uniffi::export]
pub fn smart_image_compute_rendered_size(
    bitmap_width: f64,
    bitmap_height: f64,
    dst_width: f64,
    dst_height: f64,
    scale_mode: UiSmartImageContentScale,
) -> UiLogicalSize {
    ui::SmartImageDisplayStrategy::compute_rendered_size(
        bitmap_width,
        bitmap_height,
        dst_width,
        dst_height,
        scale_mode.into(),
    )
    .into()
}

#[uniffi::export]
pub fn format_card_bytes(bytes: i64) -> String {
    ui::format_card_bytes(bytes)
}

#[uniffi::export]
pub fn is_video_file_path(path: String) -> bool {
    ui::is_video_file_path(&path)
}

#[uniffi::export]
pub fn is_svg_file_path(path: String) -> bool {
    ui::is_svg_file_path(&path)
}

#[uniffi::export]
pub fn image_format_label(raw_extension: Option<String>) -> Option<String> {
    ui::image_format_label(raw_extension.as_deref())
}

#[uniffi::export]
pub fn image_resolution_label(width: Option<i32>, height: Option<i32>) -> Option<String> {
    ui::image_resolution_label(width, height)
}

#[uniffi::export]
pub fn image_file_size_label(bytes: i64) -> Option<String> {
    ui::image_file_size_label(bytes)
}

#[uniffi::export]
pub fn build_image_metadata_chips(
    file_format: Option<String>,
    pixel_width: Option<i32>,
    pixel_height: Option<i32>,
    file_size_bytes: i64,
) -> Vec<String> {
    ui::build_image_metadata_chips(
        file_format.as_deref(),
        pixel_width,
        pixel_height,
        file_size_bytes,
    )
}

#[uniffi::export]
pub fn build_image_info_labels(
    external_folder_label: Option<String>,
    file_format: Option<String>,
    pixel_width: Option<i32>,
    pixel_height: Option<i32>,
    file_size_bytes: i64,
) -> Vec<String> {
    ui::build_image_info_labels(
        external_folder_label.as_deref(),
        file_format.as_deref(),
        pixel_width,
        pixel_height,
        file_size_bytes,
    )
}

#[uniffi::export]
pub fn count_badge_label(count: u32) -> String {
    ui::count_badge_label(count)
}

#[uniffi::export]
pub fn resolve_text_card_font_size(card_content_height: f64) -> f64 {
    ui::resolve_text_card_font_size(card_content_height)
}

#[uniffi::export]
pub fn parse_svg_dimensions(header_text: String) -> Option<UiSvgDimensions> {
    ui::parse_svg_dimensions(&header_text).map(Into::into)
}

#[uniffi::export]
pub fn clamp_animation_frame_delay_ms(raw_delay_ms: i32) -> i32 {
    ui::clamp_animation_frame_delay_ms(raw_delay_ms)
}

#[uniffi::export]
pub fn clamp_min_animation_frame_delay_ms(raw_delay_ms: Option<i32>) -> i32 {
    ui::clamp_min_animation_frame_delay_ms(raw_delay_ms)
}

#[uniffi::export]
pub fn build_animated_frame_sampling_plan(
    frame_delays_ms: Vec<i32>,
    max_kept_frames: u32,
) -> UiAnimatedFrameSamplingPlan {
    ui::build_animated_frame_sampling_plan(&frame_delays_ms, max_kept_frames).into()
}

#[uniffi::export]
pub fn compute_exif_transform_sizes(
    raw_width: i32,
    raw_height: i32,
    oriented_width: i32,
    oriented_height: i32,
    max_pixel_size: i32,
) -> UiDecodedTransformSizes {
    ui::compute_exif_transform_sizes(
        raw_width,
        raw_height,
        oriented_width,
        oriented_height,
        max_pixel_size,
    )
    .into()
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn resolve_file_card_display_info(
    file_count: u32,
    primary_file_name: Option<String>,
    primary_file_path: Option<String>,
    preview: String,
    in_folder_label: Option<String>,
    fallback_size_bytes: i64,
    is_directory: Option<bool>,
    metadata_file_size_bytes: Option<i64>,
    folder_label: String,
) -> UiFileCardDisplayInfo {
    ui::resolve_file_card_display_info(
        file_count,
        primary_file_name.as_deref(),
        primary_file_path.as_deref(),
        &preview,
        in_folder_label.as_deref(),
        fallback_size_bytes,
        is_directory,
        metadata_file_size_bytes,
        &folder_label,
    )
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiTextPreviewLimits {
    pub card_rich_text_max_lines: u32,
    pub card_rich_text_max_chars: u32,
    pub detail_text_preview_max_chars: u32,
    pub display_label_max_chars: u32,
    pub detail_url_label_max_chars: u32,
    pub url_ellipsis_max_input_chars: u32,
}

impl From<ui::UiTextPreviewLimits> for UiTextPreviewLimits {
    fn from(value: ui::UiTextPreviewLimits) -> Self {
        Self {
            card_rich_text_max_lines: value.card_rich_text_max_lines,
            card_rich_text_max_chars: value.card_rich_text_max_chars,
            detail_text_preview_max_chars: value.detail_text_preview_max_chars,
            display_label_max_chars: value.display_label_max_chars,
            detail_url_label_max_chars: value.detail_url_label_max_chars,
            url_ellipsis_max_input_chars: value.url_ellipsis_max_input_chars,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiBoundedDisplayText {
    pub text: String,
    pub was_truncated: bool,
}

impl From<ui::BoundedDisplayText> for UiBoundedDisplayText {
    fn from(value: ui::BoundedDisplayText) -> Self {
        Self {
            text: value.text,
            was_truncated: value.was_truncated,
        }
    }
}

#[uniffi::export]
pub fn ui_text_preview_limits() -> UiTextPreviewLimits {
    ui::ui_text_preview_limits().into()
}

#[uniffi::export]
pub fn sanitize_bounded_display_text(input: String, max_chars: u32) -> UiBoundedDisplayText {
    ui::sanitize_bounded_display_text(&input, max_chars as usize).into()
}

#[uniffi::export]
pub fn clamp_url_input_for_ellipsis(url: String, max_chars: u32) -> String {
    ui::clamp_url_input_for_ellipsis(&url, max_chars as usize)
}

#[uniffi::export]
pub fn remove_url_scheme(url: String) -> String {
    ui::remove_url_scheme(&url)
}

#[uniffi::export]
pub fn decide_title_edit(original_title: String, edited_text: String) -> UiTitleEditDecision {
    ui::decide_title_edit(&original_title, &edited_text).into()
}

#[uniffi::export]
pub fn compute_paste_detail_layout_metrics(
    host_width: f64,
    host_height: f64,
) -> UiPasteDetailLayoutMetrics {
    ui::compute_paste_detail_layout_metrics(host_width, host_height).into()
}

#[uniffi::export]
pub fn compute_card_drag_preview_size(
    card_width: f64,
    card_height: f64,
) -> Option<UiCardDragPreviewSize> {
    ui::compute_card_drag_preview_size(card_width, card_height).map(Into::into)
}

#[uniffi::export]
pub fn compute_card_drag_anchor_point(
    grab_x: f64,
    grab_y: f64,
    card_width: f64,
    card_height: f64,
    bitmap_width: i32,
    bitmap_height: i32,
) -> UiCardDragAnchorPoint {
    ui::compute_card_drag_anchor_point(
        grab_x,
        grab_y,
        card_width,
        card_height,
        bitmap_width,
        bitmap_height,
    )
    .into()
}

#[uniffi::export]
pub fn compute_rich_text_preview_digest(html: Option<String>, rtf: Option<String>) -> String {
    ui::compute_rich_text_preview_digest(html.as_deref(), rtf.as_deref())
}

#[uniffi::export]
pub fn compute_rich_text_preview_cache_key(
    card_id: i64,
    size_bytes: i64,
    html: Option<String>,
    rtf: Option<String>,
) -> String {
    ui::compute_rich_text_preview_cache_key(card_id, size_bytes, html.as_deref(), rtf.as_deref())
}

#[uniffi::export]
pub fn truncate_rich_text_for_preview(
    document: RichTextDocument,
    max_lines: u32,
    max_chars: u32,
) -> RichTextDocument {
    let core_doc: ui::RichTextDocument = document.into();
    ui::truncate_rich_text_for_preview(&core_doc, max_lines as usize, max_chars as usize).into()
}

#[uniffi::export]
pub fn parse_html_preview(
    html: String,
    max_lines: u32,
    max_chars: u32,
) -> Option<RichTextDocument> {
    ui::parse_html_preview(&html, max_lines as usize, max_chars as usize).map(Into::into)
}

#[uniffi::export]
pub fn parse_rtf_to_rich_text(rtf: String) -> Option<RichTextDocument> {
    ui::parse_rtf_to_rich_text(&rtf).map(Into::into)
}

#[uniffi::export]
pub fn rtf_has_explicit_font_table(rtf: String) -> bool {
    ui::rtf_has_explicit_font_table(&rtf)
}

#[uniffi::export]
pub fn inject_rtf_default_font_size(rtf: String, font_size: f64) -> String {
    ui::inject_rtf_default_font_size(&rtf, font_size)
}

#[uniffi::export]
pub fn truncate_rtf_for_preview(
    rtf: String,
    max_lines: u32,
    max_chars: u32,
    max_bytes: u32,
) -> Option<String> {
    ui::truncate_rtf_for_preview(
        &rtf,
        max_lines as usize,
        max_chars as usize,
        max_bytes as usize,
    )
}

// MARK: - Search Navigation & Tag Drag Reorder

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum UiSearchFocusZone {
    SearchInput,
    TypeFilter,
    TagBar,
    Settings,
    PasteList,
}

impl From<UiSearchFocusZone> for ui::SearchFocusZone {
    fn from(zone: UiSearchFocusZone) -> Self {
        match zone {
            UiSearchFocusZone::SearchInput => Self::SearchInput,
            UiSearchFocusZone::TypeFilter => Self::TypeFilter,
            UiSearchFocusZone::TagBar => Self::TagBar,
            UiSearchFocusZone::Settings => Self::Settings,
            UiSearchFocusZone::PasteList => Self::PasteList,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum UiSearchKeyPhase {
    Preview,
    Bubble,
}

impl From<UiSearchKeyPhase> for ui::SearchKeyPhase {
    fn from(phase: UiSearchKeyPhase) -> Self {
        match phase {
            UiSearchKeyPhase::Preview => Self::Preview,
            UiSearchKeyPhase::Bubble => Self::Bubble,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum UiSearchKeyCode {
    Tab,
    Enter,
    Space,
    Left,
    Right,
    Up,
    Down,
    LetterN,
    LetterP,
    Escape,
    Other,
}

impl From<UiSearchKeyCode> for ui::SearchKeyCode {
    fn from(key: UiSearchKeyCode) -> Self {
        match key {
            UiSearchKeyCode::Tab => Self::Tab,
            UiSearchKeyCode::Enter => Self::Enter,
            UiSearchKeyCode::Space => Self::Space,
            UiSearchKeyCode::Left => Self::Left,
            UiSearchKeyCode::Right => Self::Right,
            UiSearchKeyCode::Up => Self::Up,
            UiSearchKeyCode::Down => Self::Down,
            UiSearchKeyCode::LetterN => Self::LetterN,
            UiSearchKeyCode::LetterP => Self::LetterP,
            UiSearchKeyCode::Escape => Self::Escape,
            UiSearchKeyCode::Other => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiSearchKeyStroke {
    pub key: UiSearchKeyCode,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl From<UiSearchKeyStroke> for ui::SearchKeyStroke {
    fn from(stroke: UiSearchKeyStroke) -> Self {
        Self {
            key: stroke.key.into(),
            ctrl: stroke.ctrl,
            shift: stroke.shift,
            alt: stroke.alt,
            meta: stroke.meta,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiSearchKeyState {
    pub zone: UiSearchFocusZone,
    pub is_search_caret_at_end: bool,
    pub is_search_empty: bool,
    pub is_type_menu_open: bool,
    pub is_right_to_left: bool,
    pub is_composing: bool,
}

impl From<UiSearchKeyState> for ui::SearchKeyState {
    fn from(state: UiSearchKeyState) -> Self {
        Self {
            zone: state.zone.into(),
            is_search_caret_at_end: state.is_search_caret_at_end,
            is_search_empty: state.is_search_empty,
            is_type_menu_open: state.is_type_menu_open,
            is_right_to_left: state.is_right_to_left,
            is_composing: state.is_composing,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum UiSearchWindowKeyAction {
    Paste,
    SelectPrev,
    SelectNext,
    OpenTypeMenu,
    HighlightPrevType,
    HighlightNextType,
    ConfirmType,
    HighlightPrevTag,
    HighlightNextTag,
    ActivateTag,
    OpenSettings,
    FocusSearchInput,
    FocusTypeFilter,
    FocusTagBar,
    FocusTagBarEnd,
    FocusSettings,
    FocusPasteList,
    Consume,
}

impl From<ui::SearchWindowKeyAction> for UiSearchWindowKeyAction {
    fn from(action: ui::SearchWindowKeyAction) -> Self {
        match action {
            ui::SearchWindowKeyAction::Paste => Self::Paste,
            ui::SearchWindowKeyAction::SelectPrev => Self::SelectPrev,
            ui::SearchWindowKeyAction::SelectNext => Self::SelectNext,
            ui::SearchWindowKeyAction::OpenTypeMenu => Self::OpenTypeMenu,
            ui::SearchWindowKeyAction::HighlightPrevType => Self::HighlightPrevType,
            ui::SearchWindowKeyAction::HighlightNextType => Self::HighlightNextType,
            ui::SearchWindowKeyAction::ConfirmType => Self::ConfirmType,
            ui::SearchWindowKeyAction::HighlightPrevTag => Self::HighlightPrevTag,
            ui::SearchWindowKeyAction::HighlightNextTag => Self::HighlightNextTag,
            ui::SearchWindowKeyAction::ActivateTag => Self::ActivateTag,
            ui::SearchWindowKeyAction::OpenSettings => Self::OpenSettings,
            ui::SearchWindowKeyAction::FocusSearchInput => Self::FocusSearchInput,
            ui::SearchWindowKeyAction::FocusTypeFilter => Self::FocusTypeFilter,
            ui::SearchWindowKeyAction::FocusTagBar => Self::FocusTagBar,
            ui::SearchWindowKeyAction::FocusTagBarEnd => Self::FocusTagBarEnd,
            ui::SearchWindowKeyAction::FocusSettings => Self::FocusSettings,
            ui::SearchWindowKeyAction::FocusPasteList => Self::FocusPasteList,
            ui::SearchWindowKeyAction::Consume => Self::Consume,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiTagDragSlot {
    pub tag_id: i64,
    pub min_x: f64,
    pub width: f64,
}

impl From<UiTagDragSlot> for ui::TagDragSlot {
    fn from(slot: UiTagDragSlot) -> Self {
        Self {
            tag_id: slot.tag_id,
            min_x: slot.min_x,
            width: slot.width,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiTagDragMoveStep {
    pub swapped: bool,
    pub from_index: i32,
    pub to_index: i32,
    pub next_offset_x: f64,
}

impl From<ui::TagDragMoveStep> for UiTagDragMoveStep {
    fn from(step: ui::TagDragMoveStep) -> Self {
        Self {
            swapped: step.swapped,
            from_index: step.from_index,
            to_index: step.to_index,
            next_offset_x: step.next_offset_x,
        }
    }
}

#[uniffi::export]
pub fn resolve_search_window_key(
    phase: UiSearchKeyPhase,
    state: UiSearchKeyState,
    stroke: UiSearchKeyStroke,
) -> Option<UiSearchWindowKeyAction> {
    ui::resolve_search_window_key(phase.into(), state.into(), stroke.into()).map(Into::into)
}

#[uniffi::export]
pub fn compute_tag_drag_move(
    display_ids: Vec<i64>,
    dragging_tag_id: i64,
    current_offset_x: f64,
    delta_x: f64,
    slots: Vec<UiTagDragSlot>,
) -> UiTagDragMoveStep {
    let core_slots: Vec<ui::TagDragSlot> = slots.into_iter().map(Into::into).collect();
    ui::compute_tag_drag_move(
        &display_ids,
        dragging_tag_id,
        current_offset_x,
        delta_x,
        &core_slots,
    )
    .into()
}

// MARK: - Pairing Token Card Logic, QR Metrics & Device Input Validation

#[uniffi::export]
pub fn is_pairing_session_self_dismissing(state: PairingSessionState) -> bool {
    ui::is_pairing_session_self_dismissing(state.into())
}

#[uniffi::export]
pub fn acceptor_pairing_sessions(
    sessions: Vec<PairingSessionViewModel>,
) -> Vec<PairingSessionViewModel> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::acceptor_pairing_sessions(&core_sessions)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn visible_token_card_sessions(
    sessions: Vec<PairingSessionViewModel>,
) -> Vec<PairingSessionViewModel> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::visible_token_card_sessions(&core_sessions)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn self_dismissing_session_ids(sessions: Vec<PairingSessionViewModel>) -> Vec<String> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::self_dismissing_session_ids(&core_sessions)
}

#[uniffi::export]
pub fn latest_initiator_session(
    sessions: Vec<PairingSessionViewModel>,
    peer_app_instance_id: String,
) -> Option<PairingSessionViewModel> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::latest_initiator_session(&core_sessions, &peer_app_instance_id).map(Into::into)
}

#[uniffi::export]
pub fn latest_active_initiator_session(
    sessions: Vec<PairingSessionViewModel>,
    peer_app_instance_id: String,
) -> Option<PairingSessionViewModel> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::latest_active_initiator_session(&core_sessions, &peer_app_instance_id).map(Into::into)
}

#[uniffi::export]
pub fn pairing_seconds_until(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
    ui::pairing_seconds_until(expires_at_ms, now_epoch_ms)
}

#[uniffi::export]
pub fn pairing_pin_progress(seconds_remaining: i64, lifetime_seconds: f64) -> f64 {
    ui::pairing_pin_progress(seconds_remaining, lifetime_seconds)
}

#[uniffi::export]
pub fn pairing_qr_display_size(available_width: f64) -> f64 {
    ui::pairing_qr_display_size(available_width)
}

#[uniffi::export]
pub fn pairing_qr_seconds_remaining(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
    ui::pairing_qr_seconds_remaining(expires_at_ms, now_epoch_ms)
}

#[uniffi::export]
pub fn format_ip_input(raw: String) -> String {
    ui::format_ip_input(&raw)
}

#[uniffi::export]
pub fn sanitize_host_input(raw: String) -> String {
    ui::sanitize_host_input(&raw)
}

#[uniffi::export]
pub fn sanitize_port_input(raw: String) -> String {
    ui::sanitize_port_input(&raw)
}

#[uniffi::export]
pub fn sanitize_pin_input(raw: String) -> String {
    ui::sanitize_pin_input(&raw)
}

#[uniffi::export]
pub fn parse_valid_port(raw: String) -> Option<u16> {
    ui::parse_valid_port(&raw)
}

#[uniffi::export]
pub fn is_valid_ipv4(raw: String) -> bool {
    ui::is_valid_ipv4(&raw)
}

#[uniffi::export]
pub fn is_valid_hostname(raw: String) -> bool {
    ui::is_valid_hostname(&raw)
}

#[uniffi::export]
pub fn is_valid_host(raw: String) -> bool {
    ui::is_valid_host(&raw)
}

#[uniffi::export]
pub fn normalize_host(raw: String) -> String {
    ui::normalize_host(&raw)
}

#[uniffi::export]
pub fn is_valid_port(raw: String) -> bool {
    ui::is_valid_port(&raw)
}

#[uniffi::export]
pub fn is_valid_add_device_input(ip: String, port: String) -> bool {
    ui::is_valid_add_device_input(&ip, &port)
}

// MARK: - Changelog Inline & Structural Parsing

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UiChangelogInlineSegment {
    Text { value: String },
    Bold { value: String },
    Link { url: String, display: String },
}

impl From<ui::ChangelogInlineSegment> for UiChangelogInlineSegment {
    fn from(segment: ui::ChangelogInlineSegment) -> Self {
        match segment {
            ui::ChangelogInlineSegment::Text { value } => Self::Text { value },
            ui::ChangelogInlineSegment::Bold { value } => Self::Bold { value },
            ui::ChangelogInlineSegment::Link { url, display } => Self::Link { url, display },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UiChangelogLineKind {
    Blank,
    Heading { text: String },
    Bullet { text: String },
    Body { text: String },
}

impl From<ui::ChangelogLineKind> for UiChangelogLineKind {
    fn from(kind: ui::ChangelogLineKind) -> Self {
        match kind {
            ui::ChangelogLineKind::Blank => Self::Blank,
            ui::ChangelogLineKind::Heading { text } => Self::Heading { text },
            ui::ChangelogLineKind::Bullet { text } => Self::Bullet { text },
            ui::ChangelogLineKind::Body { text } => Self::Body { text },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiChangelogEntrySelection {
    pub primary: Option<ChangelogEntry>,
    pub remaining: Vec<ChangelogEntry>,
}

impl From<ui::ChangelogEntrySelection> for UiChangelogEntrySelection {
    fn from(selection: ui::ChangelogEntrySelection) -> Self {
        Self {
            primary: selection.primary.map(Into::into),
            remaining: selection.remaining.into_iter().map(Into::into).collect(),
        }
    }
}

#[uniffi::export]
pub fn parse_changelog_inline(text: String) -> Vec<UiChangelogInlineSegment> {
    ui::parse_changelog_inline(&text)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn parse_changelog_line(line: String) -> UiChangelogLineKind {
    ui::parse_changelog_line(&line).into()
}

#[uniffi::export]
pub fn select_changelog_entries(
    entries: Vec<ChangelogEntry>,
    current_version: String,
) -> UiChangelogEntrySelection {
    let core_entries: Vec<ui::ChangelogEntry> = entries.into_iter().map(Into::into).collect();
    ui::select_changelog_entries(&core_entries, &current_version).into()
}

// ---------------------------------------------------------------------------
// History Window Pagination, Snapshot Merge & Selection Reducer (Phase 4)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct HistoryItemKey {
    pub id: i64,
    pub created_at_ms: i64,
}

impl From<HistoryItemKey> for ui::HistoryItemKey {
    fn from(value: HistoryItemKey) -> Self {
        Self {
            id: value.id,
            created_at_ms: value.created_at_ms,
        }
    }
}

impl From<ui::HistoryItemKey> for HistoryItemKey {
    fn from(value: ui::HistoryItemKey) -> Self {
        Self {
            id: value.id,
            created_at_ms: value.created_at_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySelectionChange {
    pub selected_ids: Vec<i64>,
    pub changed: bool,
    pub should_scroll_into_view: bool,
}

impl From<ui::HistorySelectionChange> for HistorySelectionChange {
    fn from(value: ui::HistorySelectionChange) -> Self {
        Self {
            selected_ids: value.selected_ids,
            changed: value.changed,
            should_scroll_into_view: value.should_scroll_into_view,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryTailRefreshSpec {
    pub initial_cursor: HistoryCursor,
    pub target_extra_count: u32,
    pub generation: u64,
    pub revision: u64,
}

impl From<HistoryTailRefreshSpec> for ui::HistoryTailRefreshSpec {
    fn from(value: HistoryTailRefreshSpec) -> Self {
        Self {
            initial_cursor: value.initial_cursor.into(),
            target_extra_count: value.target_extra_count,
            generation: value.generation,
            revision: value.revision,
        }
    }
}

impl From<ui::HistoryTailRefreshSpec> for HistoryTailRefreshSpec {
    fn from(value: ui::HistoryTailRefreshSpec) -> Self {
        Self {
            initial_cursor: value.initial_cursor.into(),
            target_extra_count: value.target_extra_count,
            generation: value.generation,
            revision: value.revision,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryWindowStateSnapshot {
    pub current_generation: u64,
    pub displayed_generation: u64,
    pub last_applied_revision: u64,
    pub is_snapshot_current: bool,
    pub next_cursor: Option<HistoryCursor>,
    pub has_more: bool,
    pub is_loading_more: bool,
    pub is_refreshing_tail: bool,
    pub is_auto_load_more_paused: bool,
    pub extra_pages_count: u32,
    pub selected_ids: Vec<i64>,
    pub selected_id: Option<i64>,
    pub primary_scroll_target_id: Option<i64>,
}

impl From<ui::HistoryWindowStateSnapshot> for HistoryWindowStateSnapshot {
    fn from(value: ui::HistoryWindowStateSnapshot) -> Self {
        Self {
            current_generation: value.current_generation,
            displayed_generation: value.displayed_generation,
            last_applied_revision: value.last_applied_revision,
            is_snapshot_current: value.is_snapshot_current,
            next_cursor: value.next_cursor.map(Into::into),
            has_more: value.has_more,
            is_loading_more: value.is_loading_more,
            is_refreshing_tail: value.is_refreshing_tail,
            is_auto_load_more_paused: value.is_auto_load_more_paused,
            extra_pages_count: value.extra_pages_count,
            selected_ids: value.selected_ids,
            selected_id: value.selected_id,
            primary_scroll_target_id: value.primary_scroll_target_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySnapshotApplyEffect {
    pub applied: bool,
    pub generation_changed: bool,
    pub cancel_load_more: bool,
    pub cancel_tail_refresh: bool,
    pub surviving_existing_tail_indices: Vec<u32>,
    pub start_tail_refresh: Option<HistoryTailRefreshSpec>,
    pub is_in_place_removal: bool,
    pub should_scroll_to_top: bool,
    pub should_trigger_load_more: bool,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistorySnapshotApplyEffect> for HistorySnapshotApplyEffect {
    fn from(value: ui::HistorySnapshotApplyEffect) -> Self {
        Self {
            applied: value.applied,
            generation_changed: value.generation_changed,
            cancel_load_more: value.cancel_load_more,
            cancel_tail_refresh: value.cancel_tail_refresh,
            surviving_existing_tail_indices: value.surviving_existing_tail_indices,
            start_tail_refresh: value.start_tail_refresh.map(Into::into),
            is_in_place_removal: value.is_in_place_removal,
            should_scroll_to_top: value.should_scroll_to_top,
            should_trigger_load_more: value.should_trigger_load_more,
            state: value.state.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum HistoryLoadMoreDecision {
    Noop,
    DeferredUntilTailRefresh,
    RetryTailRefresh {
        spec: HistoryTailRefreshSpec,
    },
    FetchPage {
        generation: u64,
        revision: u64,
        cursor: HistoryCursor,
    },
}

impl From<ui::HistoryLoadMoreDecision> for HistoryLoadMoreDecision {
    fn from(value: ui::HistoryLoadMoreDecision) -> Self {
        match value {
            ui::HistoryLoadMoreDecision::Noop => Self::Noop,
            ui::HistoryLoadMoreDecision::DeferredUntilTailRefresh => Self::DeferredUntilTailRefresh,
            ui::HistoryLoadMoreDecision::RetryTailRefresh { spec } => {
                Self::RetryTailRefresh { spec: spec.into() }
            }
            ui::HistoryLoadMoreDecision::FetchPage {
                generation,
                revision,
                cursor,
            } => Self::FetchPage {
                generation,
                revision,
                cursor: cursor.into(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryLoadMoreResult {
    pub decision: HistoryLoadMoreDecision,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistoryLoadMoreResult> for HistoryLoadMoreResult {
    fn from(value: ui::HistoryLoadMoreResult) -> Self {
        Self {
            decision: value.decision.into(),
            state: value.state.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryNextPageApplyEffect {
    pub applied: bool,
    pub appended_page_indices: Vec<u32>,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistoryNextPageApplyEffect> for HistoryNextPageApplyEffect {
    fn from(value: ui::HistoryNextPageApplyEffect) -> Self {
        Self {
            applied: value.applied,
            appended_page_indices: value.appended_page_indices,
            state: value.state.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryTailRefreshApplyEffect {
    pub applied: bool,
    pub succeeded: bool,
    pub deduped_collected_indices: Vec<u32>,
    pub is_in_place_removal: bool,
    pub should_trigger_load_more: bool,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistoryTailRefreshApplyEffect> for HistoryTailRefreshApplyEffect {
    fn from(value: ui::HistoryTailRefreshApplyEffect) -> Self {
        Self {
            applied: value.applied,
            succeeded: value.succeeded,
            deduped_collected_indices: value.deduped_collected_indices,
            is_in_place_removal: value.is_in_place_removal,
            should_trigger_load_more: value.should_trigger_load_more,
            state: value.state.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySelectionApplyEffect {
    pub changed: bool,
    pub should_scroll_into_view: bool,
    pub state: HistoryWindowStateSnapshot,
}

impl From<ui::HistorySelectionApplyEffect> for HistorySelectionApplyEffect {
    fn from(value: ui::HistorySelectionApplyEffect) -> Self {
        Self {
            changed: value.changed,
            should_scroll_into_view: value.should_scroll_into_view,
            state: value.state.into(),
        }
    }
}

#[derive(uniffi::Object)]
pub struct HistoryWindowReducer {
    inner: Mutex<ui::HistoryWindowReducer>,
}

#[uniffi::export]
impl HistoryWindowReducer {
    #[uniffi::constructor]
    pub fn new(page_size: u32) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ui::HistoryWindowReducer::new(page_size)),
        })
    }

    pub fn page_size(&self) -> u32 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
    }

    pub fn state(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state()
            .into()
    }

    pub fn begin_subscription(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_subscription()
            .into()
    }

    pub fn deactivate(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .deactivate()
            .into()
    }

    pub fn begin_new_query(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_new_query()
            .into()
    }

    pub fn clear_failed_load_more_cursor(&self) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_failed_load_more_cursor()
            .into()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_snapshot(
        &self,
        query_generation: u64,
        revision: u64,
        head_items: Vec<HistoryItemKey>,
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
        has_host: bool,
        reset_selection_on_generation_change: bool,
    ) -> HistorySnapshotApplyEffect {
        let core_keys: Vec<ui::HistoryItemKey> = head_items.into_iter().map(Into::into).collect();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_snapshot(
                query_generation,
                revision,
                &core_keys,
                next_cursor.map(Into::into),
                has_more,
                has_host,
                reset_selection_on_generation_change,
            )
            .into()
    }

    pub fn begin_load_more(
        &self,
        is_subscribed: bool,
        allow_retry_failed_cursor: bool,
    ) -> HistoryLoadMoreResult {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_load_more(is_subscribed, allow_retry_failed_cursor)
            .into()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_next_page(
        &self,
        page_generation: u64,
        expected_generation: u64,
        expected_revision: Option<u64>,
        expected_cursor: Option<HistoryCursor>,
        page_items: Vec<HistoryItemKey>,
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
    ) -> HistoryNextPageApplyEffect {
        let core_keys: Vec<ui::HistoryItemKey> = page_items.into_iter().map(Into::into).collect();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_next_page(
                page_generation,
                expected_generation,
                expected_revision,
                expected_cursor.map(Into::into),
                &core_keys,
                next_cursor.map(Into::into),
                has_more,
            )
            .into()
    }

    pub fn apply_load_more_error(
        &self,
        expected_generation: u64,
        expected_revision: Option<u64>,
        failed_cursor: Option<HistoryCursor>,
    ) -> HistoryWindowStateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_load_more_error(
                expected_generation,
                expected_revision,
                failed_cursor.map(Into::into),
            )
            .into()
    }

    pub fn apply_tail_refresh_result(
        &self,
        request: HistoryTailRefreshSpec,
        succeeded: bool,
        first_page_items: Vec<HistoryItemKey>,
        collected_items: Vec<HistoryItemKey>,
        next_cursor: Option<HistoryCursor>,
        has_more: bool,
    ) -> HistoryTailRefreshApplyEffect {
        let core_first: Vec<ui::HistoryItemKey> =
            first_page_items.into_iter().map(Into::into).collect();
        let core_collected: Vec<ui::HistoryItemKey> =
            collected_items.into_iter().map(Into::into).collect();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_tail_refresh_result(
                request.into(),
                succeeded,
                &core_first,
                &core_collected,
                next_cursor.map(Into::into),
                has_more,
            )
            .into()
    }

    pub fn set_selected_ids(&self, ids: Vec<i64>) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_selected_ids(&ids)
            .into()
    }

    pub fn select_by_id(&self, paste_id: Option<i64>) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .select_by_id(paste_id)
            .into()
    }

    pub fn reset_selection_to_first(&self) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_selection_to_first()
            .into()
    }

    pub fn click_select(
        &self,
        paste_id: i64,
        is_shift_pressed: bool,
    ) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .click_select(paste_id, is_shift_pressed)
            .into()
    }

    pub fn move_selection(&self, delta: i32) -> HistorySelectionApplyEffect {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .move_selection(delta)
            .into()
    }
}

#[uniffi::export]
pub fn is_history_item_strictly_older(lhs: HistoryItemKey, rhs: HistoryItemKey) -> bool {
    ui::is_history_item_strictly_older(lhs.into(), rhs.into())
}

#[uniffi::export]
pub fn is_history_in_place_removal(previous_ids: Vec<i64>, next_ids: Vec<i64>) -> bool {
    ui::is_history_in_place_removal(&previous_ids, &next_ids)
}

#[uniffi::export]
pub fn filter_contiguous_tail_indices(
    head_items: Vec<HistoryItemKey>,
    existing_items: Vec<HistoryItemKey>,
) -> Vec<u32> {
    let core_head: Vec<ui::HistoryItemKey> = head_items.into_iter().map(Into::into).collect();
    let core_existing: Vec<ui::HistoryItemKey> =
        existing_items.into_iter().map(Into::into).collect();
    ui::filter_contiguous_tail_indices(&core_head, &core_existing)
}

#[uniffi::export]
pub fn dedupe_tail_indices(head_ids: Vec<i64>, tail_ids: Vec<i64>) -> Vec<u32> {
    ui::dedupe_tail_indices(&head_ids, &tail_ids)
}

#[uniffi::export]
pub fn effective_selected_history_ids(
    item_ids: Vec<i64>,
    current_selected_ids: Vec<i64>,
) -> Vec<i64> {
    ui::effective_selected_history_ids(&item_ids, &current_selected_ids)
}

#[uniffi::export]
pub fn click_select_history_item(
    item_ids: Vec<i64>,
    current_selected_ids: Vec<i64>,
    clicked_id: i64,
    is_shift_pressed: bool,
) -> HistorySelectionChange {
    ui::click_select_history_item(
        &item_ids,
        &current_selected_ids,
        clicked_id,
        is_shift_pressed,
    )
    .into()
}

#[uniffi::export]
pub fn move_history_selection(
    item_ids: Vec<i64>,
    current_selected_ids: Vec<i64>,
    delta: i32,
) -> HistorySelectionChange {
    ui::move_history_selection(&item_ids, &current_selected_ids, delta).into()
}

#[uniffi::export]
pub fn reconcile_history_selection(
    item_ids: Vec<i64>,
    current_selected_ids: Vec<i64>,
    reset_to_first: bool,
    previous_primary_index: Option<u32>,
) -> Vec<i64> {
    ui::reconcile_history_selection(
        &item_ids,
        &current_selected_ids,
        reset_to_first,
        previous_primary_index,
    )
}

// MARK: - Horizontal Virtualized Card Strip Geometry

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiVirtualStripMetrics {
    pub item_count: u32,
    pub card_size: f64,
    pub spacing: f64,
    pub leading_padding: f64,
    pub trailing_padding: f64,
    pub extra_trailing_width: f64,
    pub is_rtl: bool,
}

impl From<UiVirtualStripMetrics> for ui::VirtualStripMetrics {
    fn from(value: UiVirtualStripMetrics) -> Self {
        Self {
            item_count: value.item_count,
            card_size: value.card_size,
            spacing: value.spacing,
            leading_padding: value.leading_padding,
            trailing_padding: value.trailing_padding,
            extra_trailing_width: value.extra_trailing_width,
            is_rtl: value.is_rtl,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiVirtualStripWindow {
    pub visible_start: u32,
    pub visible_end: u32,
    pub mounted_start: u32,
    pub mounted_end: u32,
    pub content_width: f64,
    pub leading_spacer_width: f64,
    pub trailing_spacer_width: f64,
}

impl From<ui::VirtualStripWindow> for UiVirtualStripWindow {
    fn from(value: ui::VirtualStripWindow) -> Self {
        Self {
            visible_start: value.visible_start,
            visible_end: value.visible_end,
            mounted_start: value.mounted_start,
            mounted_end: value.mounted_end,
            content_width: value.content_width,
            leading_spacer_width: value.leading_spacer_width,
            trailing_spacer_width: value.trailing_spacer_width,
        }
    }
}

#[uniffi::export]
pub fn virtual_strip_default_overscan_cards() -> u32 {
    ui::VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS
}

#[uniffi::export]
pub fn virtual_strip_unmeasured_fallback_cards() -> u32 {
    ui::VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS
}

#[uniffi::export]
pub fn compute_virtual_strip_content_width(metrics: UiVirtualStripMetrics) -> f64 {
    ui::compute_virtual_strip_content_width(metrics.into())
}

#[uniffi::export]
pub fn compute_virtual_strip_window(
    metrics: UiVirtualStripMetrics,
    scroll_offset_x: f64,
    viewport_width: f64,
    overscan_cards: u32,
    use_unmeasured_fallback: bool,
) -> UiVirtualStripWindow {
    ui::compute_virtual_strip_window(
        metrics.into(),
        scroll_offset_x,
        viewport_width,
        overscan_cards,
        use_unmeasured_fallback,
    )
    .into()
}

#[uniffi::export]
pub fn compute_virtual_card_origin_x(
    metrics: UiVirtualStripMetrics,
    index: u32,
    viewport_width: f64,
) -> f64 {
    ui::compute_virtual_card_origin_x(metrics.into(), index, viewport_width)
}

#[uniffi::export]
pub fn should_trigger_virtual_pagination(
    scroll_offset_x: f64,
    viewport_width: f64,
    content_width: f64,
    has_more: bool,
    is_rtl: bool,
) -> bool {
    ui::should_trigger_virtual_pagination(
        scroll_offset_x,
        viewport_width,
        content_width,
        has_more,
        is_rtl,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_query_and_snapshot_conversions_preserve_fields() {
        let ffi_query = HistoryQuery {
            generation: 7,
            search_text: "hello world".into(),
            kind_filter: vec![PasteKind::Text, PasteKind::Image],
            local_only: Some(true),
            tag_id: Some(9),
            limit: 40,
            after: Some(HistoryCursor {
                created_at_ms: 1_700_000_000_000,
                id: 42,
            }),
        };
        let core_query: ui::HistoryQuery = ffi_query.into();
        assert_eq!(core_query.generation, 7);
        assert_eq!(core_query.search_text, "hello world");
        assert_eq!(
            core_query.kind_filter,
            vec![ui::PasteKind::Text, ui::PasteKind::Image]
        );
        assert_eq!(core_query.local_only, Some(true));
        assert_eq!(core_query.tag_id, Some(9));
        assert_eq!(core_query.limit, 40);
        assert_eq!(
            core_query.after,
            Some(ui::HistoryCursor {
                created_at_ms: 1_700_000_000_000,
                id: 42,
            })
        );

        let core_snapshot = ui::HistorySnapshot {
            revision: 3,
            query_generation: 7,
            items: vec![ui::PasteCardViewModel {
                id: 42,
                created_at_ms: 1_700_000_000_000,
                kind: ui::PasteKind::Color,
                preview: "#FF8000FF".into(),
                title: Some("Accent".into()),
                source_app: Some("Xcode".into()),
                source_icon_path: Some("/tmp/xcode.png".into()),
                thumbnail_path: None,
                color_argb: Some(0xFFFF_8000_u32 as i32),
                file_count: None,
                char_count: None,
                url_title: None,
                url_raw: None,
                primary_file_name: None,
                primary_file_path: None,
                external_folder_name: None,
                is_ref_files: false,
                image_width: None,
                image_height: None,
                rich_background_argb: None,
                rich_preview_html: None,
                rich_preview_rtf: None,
                size_bytes: 8,
                favorite: true,
                is_remote: false,
                is_loading: false,
            }],
            next_cursor: Some(ui::HistoryCursor {
                created_at_ms: 1_700_000_000_000,
                id: 42,
            }),
            has_more: true,
        };
        let ffi_snapshot: HistorySnapshot = core_snapshot.into();
        assert_eq!(ffi_snapshot.revision, 3);
        assert_eq!(ffi_snapshot.query_generation, 7);
        assert!(ffi_snapshot.has_more);
        assert_eq!(ffi_snapshot.items.len(), 1);
        assert_eq!(ffi_snapshot.items[0].kind, PasteKind::Color);
        assert_eq!(ffi_snapshot.items[0].title.as_deref(), Some("Accent"));
        assert_eq!(
            ffi_snapshot.items[0].color_argb,
            Some(0xFFFF_8000_u32 as i32)
        );
    }

    #[test]
    fn error_and_sync_status_conversions_match() {
        let err: CrossPasteError = ui::UiError::AlreadyRunning {
            running_pid: Some("1234".into()),
        }
        .into();
        assert_eq!(
            err,
            CrossPasteError::AlreadyRunning {
                running_pid: Some("1234".into())
            }
        );

        let status: SyncStatus = ui::SyncStatus::Unavailable {
            reason: "port in use".into(),
        }
        .into();
        assert_eq!(
            status,
            SyncStatus::Unavailable {
                reason: "port in use".into()
            }
        );
    }

    #[test]
    fn localization_ffi_helpers_work_for_all_locales() {
        let locales = supported_locales();
        assert_eq!(locales.len(), 10);
        assert!(
            locales
                .iter()
                .any(|l| l.code == "zh-Hant" && l.legacy_code == "zh_hant")
        );
        assert!(
            locales
                .iter()
                .any(|l| l.code == "fa" && l.layout_direction == LayoutDirection::RightToLeft)
        );
        assert_eq!(
            translate_for_locale("zh".into(), "all_types".into(), vec![]),
            "全部类型"
        );
        assert_eq!(
            translate_for_locale(
                "en".into(),
                "character_count".into(),
                vec![TextArg {
                    name: "count".into(),
                    value: "12".into(),
                }],
            ),
            "12 characters"
        );
    }

    #[test]
    fn theme_palette_ffi_helpers_match_ui_core() {
        assert!(!resolve_is_dark(ThemeMode::Light, true));
        assert!(resolve_is_dark(ThemeMode::Dark, false));
        assert!(resolve_is_dark(ThemeMode::System, true));

        let light = theme_palette(false);
        assert!(!light.is_dark);
        assert_eq!(light.ui.content_background, 0xFFF6_F7F8);
        assert_eq!(light.ui.section_card_background, 0xFFFF_FFFF);
        assert_eq!(light.ui.section_card_border, 0xFFE5_E7EB);

        let dark = resolve_theme_palette(ThemeMode::Dark, false);
        assert!(dark.is_dark);
        assert_eq!(dark.ui.content_background, 0xFF0A_0A0A);
        assert_eq!(dark.ui.section_card_background, 0xFF1F_1F1F);
    }

    #[test]
    fn rich_text_ffi_helpers_round_trip() {
        let html = "<p><b>Hello</b> &lt;世界&gt; 🎉</p><p><br></p><p><i>Line 2</i></p>".to_owned();
        let doc = parse_html_to_rich_text(html.clone());
        assert_eq!(doc.paragraphs.len(), 3);
        assert_eq!(
            rich_text_to_plain_text(doc.clone()),
            "Hello <世界> 🎉\n\nLine 2"
        );
        assert_eq!(rich_text_to_html(normalize_rich_text_document(doc)), html);
    }

    #[test]
    fn shortcuts_ffi_helpers_and_conversions_match_ui_core() {
        let catalog = shortcut_key_catalog();
        assert_eq!(catalog.len(), 81);
        assert!(catalog.iter().any(|k| k.is_modifier));

        let defaults = default_shortcuts_snapshot();
        assert_eq!(defaults.revision, 0);
        assert_eq!(defaults.bindings.len(), 11);
        assert!(
            defaults
                .bindings
                .iter()
                .any(|b| b.action == ShortcutAction::ShowSearch && !b.keys.is_empty())
        );

        let converted: ShortcutUpdateResult = ui::ShortcutUpdateResult::AlreadyAssigned {
            conflicting_action: ui::ShortcutAction::ShowMain,
        }
        .into();
        assert_eq!(
            converted,
            ShortcutUpdateResult::AlreadyAssigned {
                conflicting_action: ShortcutAction::ShowMain,
            }
        );
    }

    #[test]
    fn color_and_source_icon_ffi_helpers_match_ui_core() {
        let orange = 0xFFFF_8000u32 as i32;
        assert_eq!(format_argb_hex(orange), "#FF8000");
        assert_eq!(format_rgba_hex(orange), "#FF8000");
        assert_eq!(format_kotlin_rgba_hex(orange), "#FF8000FF");
        assert_eq!(parse_hex_color("#FF8000".into()), Some(orange));
        assert_eq!(parse_hex_color("#1234".into()), None);

        assert_eq!(color_best_text_argb(0xFFFF_FFFF), 0xFF00_0000);
        assert_eq!(color_best_text_argb(0xFF00_0000), 0xFFFF_FFFF);
        assert_eq!(source_icon_side_card_request_size(60), 93);
        assert_eq!(source_icon_trim_request_size(28), 66);

        let rect = source_icon_side_card_crop_rect(100, 100, 7).expect("side rect");
        assert_eq!(
            rect,
            IconCropRect {
                x: 7,
                y: 17,
                width: 76,
                height: 66
            }
        );
    }

    #[test]
    fn layout_metrics_ffi_helpers_match_ui_core() {
        let m = compute_search_window_metrics(332.0);
        assert_eq!(m.window_height, 332.0);
        assert_eq!(m.card_size, 252.0);
        assert!((m.card_title_font_size - 15.0).abs() < 1e-9);
        assert_eq!(m.card_title_editor_height, 21.0);

        let cols = search_window_top_bar_column_widths(1440.0);
        assert_eq!(cols.search_width, 600.0);
        assert_eq!(cols.side_width, 420.0);

        assert_eq!(default_tag_color_for_next_sort_order(-1), 0xFFFF_3B30);
        assert_eq!(default_paste_kind_title(PasteKind::File), "Files");

        let palette = resolve_tag_chip_palette(0xFFFF_9500, false, 0xFFFF_FFFF);
        assert_eq!(palette.content_argb, 0xFF63_3700);

        let main_size = main_window_clamped_logical_size(700.0);
        assert_eq!(
            main_size,
            UiLogicalSize {
                width: 600.0,
                height: 668.0
            }
        );

        let bubble = bubble_placement_y_up(
            UiLayoutRect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 332.0,
            },
            Some(960.0),
            None,
        );
        assert_eq!(bubble.rect.x, 720.0);
        assert_eq!(bubble.rect.y, 272.0);
        assert!((bubble.tail_center_fraction - 0.5).abs() < 1e-9);

        assert_eq!(
            format_paste_panel_row_title(None, "  hello\nworld ".into(), false, "Text".into()),
            "hello world"
        );
        assert_eq!(
            crosspaste_tutorial_url("zh".into()),
            "https://crosspaste.com/tutorial/pasteboard"
        );

        assert!(!is_dark_srgb_luma(0xFFA0_A0A0));
        let light = theme_palette(false);
        let mid_gray = resolve_html_editor_colors(
            Some(0xFFA0_A0A0u32 as i32),
            light.ui.section_card_background,
            light.scheme.background,
            light.scheme.on_background,
            false,
            false,
            false,
        );
        assert_eq!(mid_gray.default_text_argb, light.scheme.on_background);
    }

    #[test]
    fn card_display_ffi_helpers_match_ui_core() {
        let cfg = UiSmartImageStrategyConfig {
            long_screenshot_threshold: 3.0,
            long_screenshot_min_height: 2000.0,
            aspect_ratio_difference_threshold: 0.3,
        };
        let long = smart_image_compute(cfg, 1080.0, 4000.0, 252.0, 192.0);
        assert_eq!(long.content_scale, UiSmartImageContentScale::FillWidth);
        assert_eq!(long.alignment, UiSmartImageAlignment::TopCenter);
        assert_eq!(smart_image_card_decode_max_cap(), 2048);
        assert_eq!(smart_image_min_top_slice_target_px(), 64);
        let req_long = smart_image_compute_request_size(cfg, 1080.0, 4000.0, 504.0, 384.0);
        assert!((req_long.width - 504.0).abs() < 0.5);
        assert!((req_long.height - 1866.67).abs() < 0.5);
        assert_eq!(
            smart_image_compute_long_screenshot_top_slice_plan(
                cfg,
                1000,
                12000,
                1000,
                12000,
                true,
                504,
                400,
                smart_image_card_decode_max_cap(),
                65535,
            ),
            Some(UiLongScreenshotTopSlicePlan {
                scaled_width: 504,
                scaled_height: 6048,
                needs_scaling: true,
                bounds_x: 0,
                bounds_y: 0,
                slice_width: 504,
                slice_height: 504,
            })
        );
        assert_eq!(
            smart_image_compute_decode_max_pixel_size(
                cfg,
                Some(1920.0),
                Some(1080.0),
                504.0,
                384.0,
                smart_image_card_decode_max_cap(),
                1.0,
                1.0,
            ),
            683
        );
        assert_eq!(format_card_bytes(1536), "1.5 KB");
        assert_eq!(format_card_bytes(0), "");
        assert!(is_video_file_path("clip.mp4".into()));
        assert!(!is_video_file_path("index.ts".into()));
        assert_eq!(
            parse_svg_dimensions(r#"<svg viewBox="0 0 640 480"></svg>"#.into()),
            Some(UiSvgDimensions {
                width: 640,
                height: 480
            })
        );
        let file_info = resolve_file_card_display_info(
            1,
            Some("report.pdf".into()),
            Some("/tmp/report.pdf".into()),
            "report.pdf".into(),
            Some("In Downloads".into()),
            0,
            Some(false),
            Some(1536),
            "Folder".into(),
        );
        assert_eq!(file_info.title.as_deref(), Some("report.pdf"));
        assert_eq!(file_info.subtitle, "In Downloads · 1.5 KB");
        assert_eq!(
            remove_url_scheme("https://crosspaste.com/docs".into()),
            "crosspaste.com/docs"
        );
        assert_eq!(
            decide_title_edit("Text".into(), "  New  ".into()),
            UiTitleEditDecision::Commit {
                title: "New".into()
            }
        );
        assert_eq!(
            compute_paste_detail_layout_metrics(1920.0, 1080.0).width,
            560.0
        );
        assert_eq!(
            compute_card_drag_preview_size(260.0, 260.0),
            Some(UiCardDragPreviewSize {
                width: 221,
                height: 221
            })
        );
        assert_ne!(
            compute_rich_text_preview_digest(Some("<b>A</b>".into()), None),
            compute_rich_text_preview_digest(Some("<i>A</i>".into()), None)
        );
        let limits = ui_text_preview_limits();
        assert_eq!(limits.card_rich_text_max_lines, 12);
        assert_eq!(limits.card_rich_text_max_chars, 600);
        assert_eq!(limits.detail_text_preview_max_chars, 200_000);
        assert_eq!(limits.display_label_max_chars, 512);
        assert_eq!(limits.detail_url_label_max_chars, 2_048);
        assert_eq!(limits.url_ellipsis_max_input_chars, 2_048);
        let bounded = sanitize_bounded_display_text("a\0bcde".into(), 3);
        assert_eq!(bounded.text, "a\u{FFFD}b…");
        assert!(bounded.was_truncated);
        let clamped_url =
            clamp_url_input_for_ellipsis(format!("example.com/{}/tail", "a".repeat(5_000)), 64);
        assert_eq!(clamped_url.chars().count(), 64);
        assert!(clamped_url.ends_with("/tail"));
        let parsed = parse_html_preview(
            "<p><b>Hello</b></p>".into(),
            limits.card_rich_text_max_lines,
            limits.card_rich_text_max_chars,
        )
        .expect("html");
        assert_eq!(rich_text_to_plain_text(parsed), "Hello");
        let truncated_rtf = truncate_rtf_for_preview(
            r#"{\rtf1\ansi \bin4 ABCDHello}"#.into(),
            limits.card_rich_text_max_lines,
            limits.card_rich_text_max_chars,
            49152,
        )
        .expect("rtf");
        assert!(truncated_rtf.contains("Hello"));
    }

    #[test]
    fn search_navigation_pairing_and_changelog_ffi_helpers_match_ui_core() {
        let action = resolve_search_window_key(
            UiSearchKeyPhase::Preview,
            UiSearchKeyState {
                zone: UiSearchFocusZone::Settings,
                is_search_caret_at_end: true,
                is_search_empty: true,
                is_type_menu_open: false,
                is_right_to_left: false,
                is_composing: false,
            },
            UiSearchKeyStroke {
                key: UiSearchKeyCode::Tab,
                ctrl: false,
                shift: true,
                alt: false,
                meta: false,
            },
        );
        assert_eq!(action, Some(UiSearchWindowKeyAction::FocusTagBarEnd));

        let drag_step = compute_tag_drag_move(
            vec![1, 2, 3],
            1,
            70.0,
            10.0,
            vec![
                UiTagDragSlot {
                    tag_id: 1,
                    min_x: 0.0,
                    width: 40.0,
                },
                UiTagDragSlot {
                    tag_id: 2,
                    min_x: 48.0,
                    width: 100.0,
                },
            ],
        );
        assert!(drag_step.swapped);
        assert_eq!(drag_step.from_index, 0);
        assert_eq!(drag_step.to_index, 1);
        assert!((drag_step.next_offset_x - (-28.0)).abs() < 1e-6);

        let sessions = vec![
            PairingSessionViewModel {
                session_id: "s1".into(),
                role: PairingRole::Acceptor,
                peer_display_name: "Mac".into(),
                peer_app_instance_id: "m1".into(),
                peer_key_fingerprint_display: "AA".into(),
                pin: Some("123456".into()),
                pin_expires_at: 35_000,
                token_generation: 1,
                state: PairingSessionState::PinAvailable,
                created_at: 10,
            },
            PairingSessionViewModel {
                session_id: "s2".into(),
                role: PairingRole::Acceptor,
                peer_display_name: "Linux".into(),
                peer_app_instance_id: "m2".into(),
                peer_key_fingerprint_display: "BB".into(),
                pin: None,
                pin_expires_at: 0,
                token_generation: 1,
                state: PairingSessionState::Trusted,
                created_at: 20,
            },
        ];
        assert!(is_pairing_session_self_dismissing(
            PairingSessionState::Trusted
        ));
        assert_eq!(visible_token_card_sessions(sessions.clone()).len(), 1);
        assert_eq!(self_dismissing_session_ids(sessions), vec!["s2"]);
        assert_eq!(pairing_seconds_until(10_001, 10_000), 1);
        assert!((pairing_pin_progress(15, 30.0) - 0.5).abs() < 1e-6);
        assert_eq!(pairing_qr_display_size(400.0), 260.0);
        assert_eq!(pairing_qr_seconds_remaining(0, 10_000), 30);
        assert_eq!(format_ip_input("192.168.0.10abc".into()), "192.168.0.10");
        assert_eq!(sanitize_host_input("myhost.local\n".into()), "myhost.local");
        assert!(is_valid_host("myhost.local".into()));
        assert!(is_valid_hostname("myhost.local".into()));
        assert_eq!(normalize_host("192.168.001.010".into()), "192.168.1.10");
        assert_eq!(sanitize_port_input("13a1299".into()), "13129");
        assert_eq!(sanitize_pin_input("12-34 5678".into()), "123456");
        assert_eq!(parse_valid_port("13129".into()), Some(13129));
        assert!(is_valid_add_device_input(
            "192.168.0.10".into(),
            "13129".into()
        ));

        let inline = parse_changelog_inline("Added **MCP** at https://crosspaste.com/docs.".into());
        assert_eq!(
            inline,
            vec![
                UiChangelogInlineSegment::Text {
                    value: "Added ".into(),
                },
                UiChangelogInlineSegment::Bold {
                    value: "MCP".into(),
                },
                UiChangelogInlineSegment::Text {
                    value: " at ".into(),
                },
                UiChangelogInlineSegment::Link {
                    url: "https://crosspaste.com/docs".into(),
                    display: "https://crosspaste.com/docs".into(),
                },
                UiChangelogInlineSegment::Text { value: ".".into() },
            ]
        );
        assert_eq!(
            parse_changelog_line("## Search".into()),
            UiChangelogLineKind::Heading {
                text: "Search".into(),
            }
        );
        let selection = select_changelog_entries(
            vec![
                ChangelogEntry {
                    version: "3.0.0".into(),
                    date: "2026-12-01".into(),
                    body: vec![],
                },
                ChangelogEntry {
                    version: "2.3.1".into(),
                    date: "2026-10-01".into(),
                    body: vec![],
                },
            ],
            "2.3.1".into(),
        );
        assert_eq!(
            selection.primary.as_ref().map(|e| e.version.as_str()),
            Some("2.3.1")
        );
        assert_eq!(selection.remaining.len(), 1);
    }

    #[test]
    fn history_window_reducer_ffi_bridge_round_trips() {
        assert!(is_history_in_place_removal(vec![30, 20, 10], vec![30, 10]));
        assert!(!is_history_in_place_removal(vec![30, 20], vec![40, 30]));
        assert_eq!(dedupe_tail_indices(vec![30, 20], vec![20, 10]), vec![1]);

        let reducer = HistoryWindowReducer::new(2);
        let s = reducer.begin_subscription();
        assert_eq!(s.current_generation, 1);

        let snap = reducer.apply_snapshot(
            1,
            1,
            vec![
                HistoryItemKey {
                    id: 30,
                    created_at_ms: 300,
                },
                HistoryItemKey {
                    id: 20,
                    created_at_ms: 200,
                },
            ],
            Some(HistoryCursor {
                created_at_ms: 200,
                id: 20,
            }),
            true,
            true,
            true,
        );
        assert!(snap.applied);
        assert_eq!(snap.state.selected_id, Some(30));

        let moved = reducer.move_selection(1);
        assert!(moved.changed);
        assert_eq!(moved.state.selected_id, Some(20));

        let lm = reducer.begin_load_more(true, true);
        assert_eq!(
            lm.decision,
            HistoryLoadMoreDecision::FetchPage {
                generation: 1,
                revision: 1,
                cursor: HistoryCursor {
                    created_at_ms: 200,
                    id: 20,
                },
            }
        );

        let next_page = reducer.apply_next_page(
            1,
            1,
            Some(1),
            Some(HistoryCursor {
                created_at_ms: 200,
                id: 20,
            }),
            vec![
                HistoryItemKey {
                    id: 20,
                    created_at_ms: 200,
                },
                HistoryItemKey {
                    id: 10,
                    created_at_ms: 100,
                },
            ],
            None,
            false,
        );
        assert!(next_page.applied);
        assert_eq!(next_page.appended_page_indices, vec![1]);
        assert!(!next_page.state.has_more);
    }

    #[test]
    fn virtual_strip_ffi_helpers_match_ui_core() {
        assert_eq!(virtual_strip_default_overscan_cards(), 2);
        assert_eq!(virtual_strip_unmeasured_fallback_cards(), 10);

        let ltr = UiVirtualStripMetrics {
            item_count: 100,
            card_size: 260.0,
            spacing: 12.0,
            leading_padding: 12.0,
            trailing_padding: 12.0,
            extra_trailing_width: 272.0,
            is_rtl: false,
        };
        let expected_width = 12.0 + 101.0 * 272.0;
        assert_eq!(compute_virtual_strip_content_width(ltr), expected_width);
        assert_eq!(compute_virtual_card_origin_x(ltr, 0, 1200.0), 12.0);
        assert_eq!(
            compute_virtual_card_origin_x(ltr, 100, 1200.0),
            12.0 + 100.0 * 272.0
        );

        let win = compute_virtual_strip_window(
            ltr,
            13_600.0,
            1200.0,
            virtual_strip_default_overscan_cards(),
            false,
        );
        assert_eq!((win.visible_start, win.visible_end), (49, 55));
        assert_eq!((win.mounted_start, win.mounted_end), (47, 57));
        assert_eq!(win.content_width, expected_width);
        assert_eq!(win.leading_spacer_width, 47.0 * 272.0);
        assert_eq!(win.trailing_spacer_width, 43.0 * 272.0);

        let max_scroll = expected_width - 1200.0;
        assert!(!should_trigger_virtual_pagination(
            0.0,
            1200.0,
            expected_width,
            true,
            false,
        ));
        assert!(should_trigger_virtual_pagination(
            max_scroll - 1200.0,
            1200.0,
            expected_width,
            true,
            false,
        ));
        assert!(!should_trigger_virtual_pagination(
            max_scroll,
            1200.0,
            expected_width,
            true,
            true,
        ));
        assert!(should_trigger_virtual_pagination(
            1200.0,
            1200.0,
            expected_width,
            true,
            true,
        ));
    }
}
