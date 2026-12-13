//! Shared desktop presentation layer for CrossPaste native shells.
//!
//! Currently exposes the minimal vertical-slice contract:
//! - [`AppHost`]: in-process GUI service host lifecycle handle (start / status / shutdown).
//! - [`HistoryQuery`], [`HistoryCursor`], [`HistorySnapshot`], [`PasteCardViewModel`]:
//!   bounded lightweight history & search snapshots with `(created_at_ms, id)` pagination.
//! - [`HistoryListener`] and [`SubscriptionHandle`]: `watch`-based latest-value coalesced
//!   subscriptions with generation-guarded out-of-order slow-query discarding.
//! - [`AppHost::copy_paste`] and [`AppHost::paste_selected`]: clipboard write / paste commands.

pub mod changelog;
pub mod cli_tool;
pub mod color;
pub mod devices;
pub mod editor;
mod error;
pub mod guide;
mod history;
mod host;
pub mod i18n;
mod image_size;
mod model;
pub mod network_interfaces;
pub mod network_profile;
pub mod notification_center;
pub mod notifications;
pub mod plugins;
mod relative_time;
pub mod rich_text;
pub mod settings;
pub mod shortcuts;
pub mod storage;
pub mod sync_progress;
pub mod theme;
pub mod updates;

pub use changelog::{
    ChangelogEntry, is_newer_version, load_changelog_entries, parse_changelog,
    should_show_changelog_badge,
};
pub use cli_tool::{
    CliInstallResult, CliSymlinkState, CliToolStatus, DEFAULT_MACOS_LINK_PATH, ShellAvailability,
    inspect_cli_tool, install_cli_tool, probe_shell_availability,
};
pub use color::{
    BLACK_ARGB, BOTTOM_GRADIENT_DEFAULT_TEXT_ARGB, ColorCheckerboardTextStyle,
    ENHANCED_DARK_TEXT_ARGB, ENHANCED_LIGHT_TEXT_ARGB, IconCropRect, IconDisplaySize,
    ResolvedRichTextColors, SOURCE_ICON_ALPHA_THRESHOLD_BYTE, SOURCE_ICON_CROP_BOTTOM,
    SOURCE_ICON_CROP_LEFT, SOURCE_ICON_CROP_RIGHT, SOURCE_ICON_CROP_TOP, SOURCE_ICON_MARGIN_RATIO,
    SOURCE_ICON_MIN_TRIM_RATIO, SOURCE_ICON_TRIM_OVERSAMPLE_FACTOR,
    SOURCE_ICON_TYPICAL_PADDING_RATIO, WHITE_ARGB, best_text_color_argb, composite_over,
    contrast_ratio, extract_dominant_icon_color_from_pixels, format_argb_hex,
    format_kotlin_rgba_hex, format_rgba_hex, hsv_to_rgb, is_dark_color, lerp_oklab,
    parse_hex_color, parse_hex_color_flexible, relative_luminance,
    resolve_bottom_gradient_text_argb, resolve_checkerboard_text_style,
    resolve_checkerboard_text_style_for_tiles, resolve_color_card_text_argb,
    resolve_rich_text_colors, rgb_to_hsv, source_icon_crop_pixels,
    source_icon_detect_symmetric_trim, source_icon_side_card_crop_rect,
    source_icon_side_card_display_size, source_icon_side_card_request_size,
    source_icon_trim_crop_rect, source_icon_trim_request_size,
};
pub use crosspaste_app::paste::DroppedPastePayload;
pub use crosspaste_app::plugin::PluginEnableApproval;
pub use crosspaste_app::{ServiceHostOptions, SingleInstanceBootstrap};
pub use crosspaste_platform::pasteboard::FullscreenState;
pub use devices::{
    AddDeviceOutcome, DeviceConnectState, DevicePlatformKind, DeviceVersionRelation,
    DevicesListener, DevicesService, DevicesSnapshot, DevicesSubscriptionHandle,
    LocalDeviceViewModel, NearbyDeviceViewModel, PairedDeviceViewModel, PairingRole,
    PairingSessionState, PairingSessionViewModel, PairingV3Recovery, PairingV3UiError,
    PairingV3UiResult, StickyDeviceGroups, filter_nearby_devices, is_valid_ipv4, is_valid_port,
    parse_blacklist,
};
pub use editor::{PasteEditOutcome, PasteEditSession};
pub use error::UiError;
pub use guide::{
    CROSSPASTE_GUIDE, DESKTOP_GUIDE_KEY_PREFIX, DesktopGuidePasteDataService, GUIDE_GITHUB_URL,
};
pub use history::{HistoryListener, SubscriptionHandle};
pub use host::{AppHost, parse_linux_desktop_source_name};
pub use i18n::{
    DEFAULT_LOCALE, I18nCatalog, LayoutDirection, LocaleInfo, LocaleListener, LocaleSnapshot,
    LocaleSubscriptionHandle, LocalizationService, TextArg, resolve_supported_locale,
    supported_locales, translate_for_locale,
};
pub use model::{
    ConnectedDeviceViewModel, DEFAULT_HISTORY_LIMIT, DEFAULT_SEARCH_WINDOW_HEIGHT, HistoryCursor,
    HistoryQuery, HistorySnapshot, MAX_HISTORY_LIMIT, MAX_PREVIEW_CHARS, MAX_RICH_PREVIEW_BYTES,
    MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT, PasteCardViewModel, PasteDetailViewModel,
    PasteKind, PasteTagViewModel, PasteWriteMode, PasteWriteOutcome, SyncStatus,
};
pub use network_interfaces::{
    NetworkInterfaceViewModel, NetworkInterfacesListener, NetworkInterfacesService,
    NetworkInterfacesSnapshot, NetworkInterfacesSubscriptionHandle,
};
pub use network_profile::{
    NetworkDiagnosis, NetworkProfile, NetworkProfileListener, NetworkProfileService,
    NetworkProfileSnapshot, NetworkProfileSubscriptionHandle, OPEN_NETWORK_SETTINGS_COMMAND,
};
pub use notification_center::{
    NOTIFICATION_CENTER_FILE_NAME, NotificationCenterListener, NotificationCenterService,
    NotificationCenterSnapshot, NotificationCenterSubscriptionHandle, SavedNotificationRecord,
    SavedNotificationType, SavedNotificationViewModel,
};
pub use notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationListener, NotificationMessageType,
    NotificationService, NotificationSubscriptionHandle, UiNotification,
};
pub use plugins::{
    PluginActionViewModel, PluginItemViewModel, PluginListSnapshot, PluginRunResult,
    PluginsListener, PluginsService, PluginsSubscriptionHandle, normalize_open_url,
};
pub use relative_time::{
    RelativeTime, RelativeTimeUnit, format_relative_time, format_relative_times_now,
};
pub use rich_text::{
    RichTextDocument, RichTextParagraph, RichTextRun, RichTextStyle, parse_html_to_rich_text,
    rich_text_to_html, rich_text_to_plain_text,
};
pub use settings::{
    PastePanelButtonSize, SettingsListener, SettingsPatch, SettingsService, SettingsSnapshot,
    SettingsSubscriptionHandle, ThemeMode,
};
pub use shortcuts::{
    ShortcutAction, ShortcutBindingViewModel, ShortcutKeyViewModel, ShortcutPasteKind,
    ShortcutUpdateResult, ShortcutsListener, ShortcutsService, ShortcutsSnapshot,
    ShortcutsSubscriptionHandle, current_platform_key_catalog, default_shortcuts_snapshot,
};
pub use storage::{
    CleanTimeOptionViewModel, ExportRequest, ExportResult, ImportResult,
    StorageStatisticsViewModel, TransferProgressListener, clean_time_options, format_storage_bytes,
};
pub use sync_progress::{
    PasteSyncProgressItem, SyncProgressListener, SyncProgressService, SyncProgressSnapshot,
    SyncProgressSubscriptionHandle,
};
pub use theme::{
    AppUiColors, ArgbColor, BrandGradient, IconColorPair, IconColorSet, PasteTypeColorSet,
    PasteTypeIconColorSet, SemanticColorGroup, ThemeColorScheme, ThemePalette, resolve_is_dark,
    resolve_theme_palette, theme_palette, with_alpha,
};
pub use updates::{
    RELEASES_PAGE_URL, ReleaseMetadata, UPDATE_METADATA_PROPERTIES_URL, UPDATE_VERSION_API_URL,
    UpdateCheckEvaluation, UpdateEndpoints, evaluate_release_metadata, is_valid_proxy_port,
    normalize_proxy_type, parse_desktop_version_json, parse_metadata_properties,
};
