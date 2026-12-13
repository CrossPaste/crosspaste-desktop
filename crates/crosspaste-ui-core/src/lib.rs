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
pub mod layout_metrics;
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
pub use layout_metrics::{
    BUBBLE_ATTENTION_FLASH_MS, BUBBLE_ATTENTION_FLASH_STROKE_WIDTH, BUBBLE_BODY_CONTENT_PADDING,
    BUBBLE_BODY_HEIGHT, BUBBLE_BODY_WIDTH, BUBBLE_CORNER_RADIUS, BUBBLE_EDITOR_BOTTOM_PADDING,
    BUBBLE_EDITOR_CORNER_RADIUS, BUBBLE_EDITOR_HORIZONTAL_PADDING, BUBBLE_EDITOR_TOP_PADDING,
    BUBBLE_GAP_ABOVE_CARDS, BUBBLE_MAX_EDIT_HISTORY_SIZE, BUBBLE_MAX_TAIL_FRACTION,
    BUBBLE_MIN_TAIL_FRACTION, BUBBLE_TAIL_HEIGHT, BUBBLE_TAIL_WIDTH, BUBBLE_WINDOW_HEIGHT,
    BUBBLE_WINDOW_TITLE, BubblePlacementResult, CROSSPASTE_HOME_URL, CROSSPASTE_RELEASES_URL,
    DEFAULT_TAG_COLORS, LayoutRect, LogicalSize, MAIN_WINDOW_CLAMP_MARGIN,
    MAIN_WINDOW_CONTENT_WIDTH, MAIN_WINDOW_DECORATION_HEIGHT, MAIN_WINDOW_DEFAULT_HEIGHT,
    MAIN_WINDOW_DEFAULT_WIDTH, MAIN_WINDOW_DIVIDER_WIDTH, MAIN_WINDOW_MIN_USABLE_HEIGHT_FOR_CLAMP,
    MAIN_WINDOW_SIDEBAR_WIDTH, PASTE_PANEL_BUTTON_DRAG_THRESHOLD,
    PASTE_PANEL_BUTTON_GLYPH_FRACTION, PASTE_PANEL_BUTTON_IDLE_ALPHA,
    PASTE_PANEL_BUTTON_WINDOW_TITLE, PASTE_PANEL_CORNER_RADIUS, PASTE_PANEL_EDGE_INSET,
    PASTE_PANEL_FULLSCREEN_POLL_INTERVAL_MS, PASTE_PANEL_GAP, PASTE_PANEL_HEIGHT,
    PASTE_PANEL_LOAD_MORE_THRESHOLD, PASTE_PANEL_NORMAL_BUTTON_SIZE, PASTE_PANEL_PAGE_SIZE,
    PASTE_PANEL_REPEAT_PRESS_GUARD_MS, PASTE_PANEL_ROW_HEIGHT, PASTE_PANEL_SCROLLBAR_LINGER_MS,
    PASTE_PANEL_SMALL_BUTTON_SIZE, PASTE_PANEL_WIDTH, PASTE_PANEL_WINDOW_TITLE,
    ResolvedHtmlEditorColors, SEARCH_WINDOW_BOTTOM_BAR_HEIGHT, SEARCH_WINDOW_CARD_CORNER_RADIUS,
    SEARCH_WINDOW_DEFAULT_CARD_SIZE, SEARCH_WINDOW_DEFAULT_CARD_TIME_FONT_SIZE,
    SEARCH_WINDOW_DEFAULT_CARD_TITLE_FONT_SIZE, SEARCH_WINDOW_DEFAULT_CARD_TITLE_HEIGHT,
    SEARCH_WINDOW_DEFAULT_CARD_TITLE_SPACING, SEARCH_WINDOW_DEFAULT_SIDE_ICON_CORNER_RADIUS,
    SEARCH_WINDOW_DEFAULT_SIDE_ICON_HORIZONTAL_PADDING, SEARCH_WINDOW_DEFAULT_SIDE_ICON_SIZE,
    SEARCH_WINDOW_MAX_SIDE_ICON_WIDTH_RATIO, SEARCH_WINDOW_PADDING,
    SEARCH_WINDOW_SELECTION_BORDER_WIDTH, SEARCH_WINDOW_SIDE_TITLE_HEIGHT_RATIO,
    SEARCH_WINDOW_TOP_BAR_HEIGHT, SearchWindowLayoutMetrics, StackedWindowEntry,
    TAG_ADD_CHIP_MIN_WIDTH, TAG_CHIP_HEIGHT, TYPE_FILTER_CHOICES, TagChipPaletteColors,
    TopBarColumnWidths, bubble_placement_y_down, bubble_placement_y_up, bubble_position_x,
    bubble_tail_center_fraction, bubble_tail_clamped_center_x, clamp_search_window_height,
    collapse_whitespace, compute_search_window_metrics, crosspaste_download_url,
    crosspaste_faq_url, crosspaste_tutorial_url, crosspaste_web_url, default_paste_kind_title,
    default_tag_color_for_next_sort_order, format_paste_panel_row_title, is_dark_srgb_luma,
    is_fullscreen_window_on_top, is_rect_center_on_any_display, main_window_centered_rect,
    main_window_clamped_logical_size, main_window_reclamped_rect, paste_kind_i18n_key,
    paste_panel_button_size, paste_panel_default_button_rect, paste_panel_rect_beside,
    paste_panel_resized_button_rect, resolve_html_editor_colors, resolve_tag_chip_palette,
    search_window_top_bar_column_widths,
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
