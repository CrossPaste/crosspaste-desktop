//! Shared desktop presentation layer for CrossPaste native shells.
//!
//! Currently exposes the minimal vertical-slice contract:
//! - [`AppHost`]: in-process GUI service host lifecycle handle (start / status / shutdown).
//! - [`HistoryQuery`], [`HistoryCursor`], [`HistorySnapshot`], [`PasteCardViewModel`]:
//!   bounded lightweight history & search snapshots with `(created_at_ms, id)` pagination.
//! - [`HistoryListener`] and [`SubscriptionHandle`]: `watch`-based latest-value coalesced
//!   subscriptions with generation-guarded out-of-order slow-query discarding.
//! - [`AppHost::copy_paste`] and [`AppHost::paste_selected`]: clipboard write / paste commands.

pub mod account;
pub mod card_display;
pub mod changelog;
pub mod cli_tool;
pub mod color;
pub mod crossmouse_promo;
pub mod devices;
pub mod editor;
mod error;
pub mod extensions;
pub mod glyph;
pub mod guide;
mod history;
pub mod history_window;
mod host;
pub mod i18n;
mod image_size;
pub mod layout_metrics;
pub mod logging;
mod model;
pub mod network_interfaces;
pub mod network_profile;
pub mod notification_center;
pub mod notifications;
pub mod official_plugins;
pub mod plugins;
mod relative_time;
pub mod rich_text;
pub mod search_navigation;
pub mod settings;
pub mod share;
pub mod shortcuts;
pub mod storage;
mod subscription;
pub mod sync_progress;
pub mod theme;
pub mod updates;
pub mod virtual_strip;

pub use account::{
    ACCOUNT_EMAIL_CODE_LENGTH, ACCOUNT_MAX_DEVICES, AccountActionOutcome, AccountCloudPlan,
    AccountDeviceViewModel, AccountIdentityViewModel, AccountListener, AccountService,
    AccountSnapshot, AccountSubscriptionHandle, EmailCodeStartOutcome, account_avatar_initial,
    account_format_date_utc, account_format_storage_usage, account_is_valid_email,
    account_is_valid_email_code, account_normalize_email, account_plan_i18n_key,
    account_platform_display_name, account_platform_icon_kind, account_sanitize_email_code,
};
pub use card_display::{
    AnimatedFrameSamplingPlan, BoundedDisplayText, CARD_DRAG_PREVIEW_OPACITY,
    CARD_DRAG_PREVIEW_SCALE, CARD_DRAG_SOURCE_DIM_OPACITY, CARD_DRAG_SOURCE_SCALE,
    CARD_RICH_TEXT_PREVIEW_MAX_CHARS, CARD_RICH_TEXT_PREVIEW_MAX_LINES, CardDragAnchorPoint,
    CardDragHotspot, CardDragPreviewSize, CardOpenDecision, DEFAULT_ANIMATION_FRAME_DELAY_MS,
    DETAIL_TEXT_PREVIEW_MAX_CHARS, DETAIL_URL_LABEL_MAX_CHARS, DISPLAY_LABEL_MAX_CHARS,
    DecodedTransformSizes, FileCardDisplayInfo, IMAGE_INFO_LABEL_BACKGROUND_ARGB,
    IMAGE_INFO_LABEL_BOTTOM_MARGIN, IMAGE_INFO_LABEL_CHARACTER_SPACING,
    IMAGE_INFO_LABEL_CHIP_SPACING, IMAGE_INFO_LABEL_CORNER_RADIUS, IMAGE_INFO_LABEL_FONT_SIZE,
    IMAGE_INFO_LABEL_HORIZONTAL_PADDING, IMAGE_INFO_LABEL_TEXT_ALPHA,
    IMAGE_INFO_LABEL_VERTICAL_PADDING, LocalFileProbe, LongScreenshotTopSlicePlan,
    MIN_ANIMATION_FRAME_DELAY_MS, PASTE_DETAIL_DEFAULT_COLOR_SWATCH_HEIGHT,
    PASTE_DETAIL_DEFAULT_IMAGE_PREVIEW_MAX_HEIGHT, PASTE_DETAIL_DEFAULT_MAX_HEIGHT,
    PASTE_DETAIL_DEFAULT_WIDTH, PASTE_DETAIL_HORIZONTAL_MARGIN,
    PASTE_DETAIL_MIN_COLOR_SWATCH_HEIGHT, PASTE_DETAIL_MIN_HEIGHT,
    PASTE_DETAIL_MIN_IMAGE_PREVIEW_MAX_HEIGHT, PASTE_DETAIL_MIN_WIDTH,
    PASTE_DETAIL_VERTICAL_MARGIN, PREVIEWABLE_IMAGE_EXTENSIONS, PasteDetailLayoutMetrics,
    RICH_TEXT_MAX_RTF_INPUT_BYTES, RICH_TEXT_PREVIEW_MAX_CHARS, RICH_TEXT_PREVIEW_MAX_LINES,
    RTF_PREVIEW_MAX_HEADER_BYTES, RTF_PREVIEW_MAX_OUTPUT_BYTES, SMART_IMAGE_CARD_DECODE_MAX_CAP,
    SMART_IMAGE_DEFAULT_ASPECT_RATIO_DIFF_THRESHOLD, SMART_IMAGE_DEFAULT_DECODE_MAX_CAP,
    SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_MIN_HEIGHT, SMART_IMAGE_DEFAULT_LONG_SCREENSHOT_THRESHOLD,
    SMART_IMAGE_MIN_TOP_SLICE_TARGET_PX, SmartImageAlignment, SmartImageContentScale,
    SmartImageDisplayResult, SmartImageDisplayStrategy, SmartImageDrawRect, SvgDimensions,
    TRANSPARENT_CHECKER_GRAY_ARGB, TRANSPARENT_CHECKER_LIGHT_ARGB, TRANSPARENT_CHECKER_SQUARE_SIZE,
    TitleEditDecision, URL_ELLIPSIS_MAX_INPUT_CHARS, UiTextPreviewLimits, VIDEO_EXTENSIONS,
    build_animated_frame_sampling_plan, build_image_info_labels, build_image_metadata_chips,
    clamp_animation_frame_delay_ms, clamp_min_animation_frame_delay_ms,
    clamp_url_input_for_ellipsis, compose_file_subtitle, compute_card_drag_anchor_point,
    compute_card_drag_hotspot, compute_card_drag_preview_size, compute_exif_transform_sizes,
    compute_paste_detail_layout_metrics, compute_rich_text_preview_cache_key,
    compute_rich_text_preview_digest, count_badge_label, decide_title_edit, format_card_bytes,
    format_count_badge, format_url_middle_ellipsis_for_width, image_file_size_label,
    image_format_label, image_format_label_from_path, image_resolution_label,
    inject_rtf_default_font_size, is_animated_image_path, is_previewable_image_path,
    is_previewable_media_path, is_svg_file_path, is_video_file_path, merge_rich_text_styles,
    middle_ellipsis_url, parse_html_preview, parse_rtf_to_rich_text, parse_svg_dimensions,
    remove_url_scheme, resolve_card_open_decision, resolve_file_card_display_info,
    resolve_text_card_font_size, rich_text_from_styled_segments, rtf_has_explicit_font_table,
    sanitize_bounded_display_text, sanitize_bounded_display_text_cow,
    should_open_file_card_directly, should_open_image_card_directly,
    truncate_rich_text_for_preview, truncate_rtf_for_preview, ui_text_preview_limits,
    url_char_budget, url_middle_ellipsis_allocation,
};
pub use changelog::{
    ChangelogEntry, ChangelogEntrySelection, ChangelogInlineSegment, ChangelogLineKind,
    is_newer_version, load_changelog_entries, parse_changelog, parse_changelog_inline,
    parse_changelog_line, select_changelog_entries, should_show_changelog_badge,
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
pub use crossmouse_promo::{
    CROSSMOUSE_ENTITLEMENT_V1, CROSSMOUSE_PLUGIN_ID, CROSSMOUSE_PROMO_MIN_ONLINE_DESKTOPS,
    CrossMousePromoDecision, CrossMousePromoInput, CrossMousePromoKind, CrossMousePromoListener,
    CrossMousePromoService, CrossMousePromoSnapshot, CrossMousePromoSubscriptionHandle,
    crosspaste_crossmouse_url, evaluate_crossmouse_promo, has_crossmouse_entitlement,
    is_crossmouse_bundled_disabled, is_crossmouse_enabled, is_crossmouse_installed,
    is_desktop_platform_kind, online_desktop_device_count,
};
pub use crosspaste_app::cli::direct::{
    DIRECT_EXIT_ERROR, DIRECT_EXIT_OK, DIRECT_EXIT_USAGE, SEND_FILE_USAGE, run_headless,
    run_headless_exit_code, run_send_file, run_send_file_exit_code,
};
pub use crosspaste_app::paste::DroppedPastePayload;
pub use crosspaste_app::plugin::PluginEnableApproval;
pub use crosspaste_app::{ServiceHostOptions, SingleInstanceBootstrap};
pub use crosspaste_platform::pasteboard::FullscreenState;
pub use devices::{
    AddDeviceOutcome, CloudAccountDevice, CloudDeviceSource, CloudDevicesState, CloudLinkState,
    DEFAULT_SYNC_PORT, DeviceCloudInfo, DeviceConnectState, DeviceLanInfo, DevicePlatformKind,
    DeviceTransportChannel, DeviceUiModel, DeviceVersionRelation, DevicesListener, DevicesService,
    DevicesSnapshot, DevicesSubscriptionHandle, EmptyCloudDeviceSource, LocalDeviceViewModel,
    NearbyDeviceViewModel, PAIRING_ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS,
    PAIRING_DEFAULT_PIN_LIFETIME_SECONDS, PAIRING_PIN_LENGTH, PAIRING_QR_BITMAP_SIZE,
    PAIRING_QR_LIFETIME_SECONDS, PAIRING_QR_MAX_DISPLAY_SIZE, PAIRING_QR_MIN_DISPLAY_SIZE,
    PAIRING_QR_QUIET_ZONE_MODULES, PAIRING_QR_WIDTH_RATIO, PairingRole, PairingSessionState,
    PairingSessionViewModel, PairingV3Recovery, PairingV3UiError, PairingV3UiResult,
    StickyDeviceGroups, TokenAutoConfirmGate, acceptor_pairing_sessions, filter_nearby_devices,
    format_ip_input, is_pairing_session_self_dismissing, is_valid_add_device_input, is_valid_host,
    is_valid_hostname, is_valid_ipv4, is_valid_port, latest_active_initiator_session,
    latest_initiator_session, merge_device_ui_models, normalize_host, pairing_pin_progress,
    pairing_qr_display_size, pairing_qr_seconds_remaining, pairing_seconds_until, parse_blacklist,
    parse_valid_port, resolve_origin_device_display_name, runtime_info_to_device_ui_model,
    sanitize_host_input, sanitize_pin_input, sanitize_port_input, self_dismissing_session_ids,
    visible_token_card_sessions,
};
pub use editor::{
    DEFAULT_EDIT_HISTORY_MAX_MEMORY_BYTES, EditHistory, EditHistoryPushPlan, PasteEditOutcome,
    PasteEditSession, plan_edit_history_push, text_edit_has_changes,
};
pub use error::UiError;
pub use extensions::{
    MCP_DEFAULT_PORT, MCP_HTTP_PATH, MCP_MAX_PORT, MCP_MIN_PORT, MainWindowDropDecision,
    PROXY_PROTOCOL_HTTP, PROXY_PROTOCOL_SOCKS, SYSTEM_FONT_URI_PREFIX, ValidatedManualProxy,
    build_manual_proxy_url, decide_main_window_drop, encode_system_font_uri, font_display_name,
    is_supported_import_archive_path, is_valid_bare_domain_host, mcp_claude_command,
    mcp_endpoint_url, mcp_parse_valid_port, mcp_resolve_port, normalize_external_url,
    resolve_font_family_name, validate_manual_proxy,
};
pub use glyph::{
    CrossPasteGlyphGeometry, DebugTapOutcome, DebugTapTracker, GLYPH_DEBUG_TAP_REQUIRED_COUNT,
    GLYPH_DEBUG_TAP_WINDOW_MS, GLYPH_OFFSET_X, GLYPH_OFFSET_Y, GLYPH_OUTLINE_WIDTH,
    GLYPH_SHOULDER_FADE_LENGTH, GLYPH_TEXT_LINE_WIDTH, GLYPH_TRACE_DURATION_SECS, GLYPH_VIEWPORT,
    GlyphPoint, GlyphSegment, GlyphStrokeSpec, glyph_compute_shoulder_alpha, glyph_evaluate_easing,
    glyph_record_debug_tap, glyph_trim_stroke,
};
pub use guide::{
    CROSSPASTE_GUIDE, DESKTOP_GUIDE_KEY_PREFIX, DesktopGuidePasteDataService, GUIDE_GITHUB_URL,
};
pub use history::{HistoryListener, SubscriptionHandle};
pub use history_window::{
    DeduplicatedWindowIndices, HistoryItemKey, HistoryLoadMoreDecision, HistoryLoadMoreResult,
    HistoryNextPageApplyEffect, HistorySelectionApplyEffect, HistorySelectionChange,
    HistorySnapshotApplyEffect, HistoryTailRefreshApplyEffect, HistoryTailRefreshSpec,
    HistoryWindowReducer, HistoryWindowStateSnapshot, click_select_history_item,
    dedupe_head_and_tail_indices, dedupe_tail_indices, effective_selected_history_ids,
    filter_contiguous_tail_indices, is_history_in_place_removal, is_history_item_strictly_older,
    move_history_selection, reconcile_history_selection, resolve_primary_selected_index,
};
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
    DEFAULT_TAG_COLORS, DETAIL_FALLBACK_BADGE_BORDER_WIDTH, DETAIL_FALLBACK_BADGE_CORNER_RADIUS,
    DETAIL_FALLBACK_BADGE_GLYPH_SIZE, DETAIL_FALLBACK_BADGE_SIZE,
    DETAIL_SOURCE_HEADER_SUBTITLE_ALPHA, FALLBACK_HEADER_BLEED_CROP_FRACTION,
    FALLBACK_HEADER_DIVIDER_HEIGHT, FALLBACK_HEADER_GLYPH_HEIGHT_RATIO,
    FALLBACK_HEADER_GLYPH_OPTICAL_CENTER_RATIO, FALLBACK_HEADER_ICON_BORDER_WIDTH,
    FALLBACK_HEADER_SQUIRCLE_CORNER_RATIO, FALLBACK_HEADER_VISIBLE_HEIGHT_RATIO,
    FALLBACK_HEADER_VISIBLE_WIDTH_RATIO, FallbackCardHeaderIconMetrics,
    HORIZONTAL_SCROLLBAR_BOTTOM_INSET, HORIZONTAL_SCROLLBAR_CORNER_RADIUS,
    HORIZONTAL_SCROLLBAR_HIT_AREA_HEIGHT, HORIZONTAL_SCROLLBAR_HORIZONTAL_INSET,
    HORIZONTAL_SCROLLBAR_MIN_THUMB_WIDTH, HORIZONTAL_SCROLLBAR_THICKNESS, LayoutRect, LogicalSize,
    MAIN_WINDOW_CLAMP_MARGIN, MAIN_WINDOW_CONTENT_WIDTH, MAIN_WINDOW_DECORATION_HEIGHT,
    MAIN_WINDOW_DEFAULT_HEIGHT, MAIN_WINDOW_DEFAULT_WIDTH, MAIN_WINDOW_DIVIDER_WIDTH,
    MAIN_WINDOW_MIN_USABLE_HEIGHT_FOR_CLAMP, MAIN_WINDOW_SIDEBAR_WIDTH,
    PASTE_PANEL_BUTTON_DRAG_THRESHOLD, PASTE_PANEL_BUTTON_GLYPH_FRACTION,
    PASTE_PANEL_BUTTON_IDLE_ALPHA, PASTE_PANEL_BUTTON_WINDOW_TITLE, PASTE_PANEL_CORNER_RADIUS,
    PASTE_PANEL_EDGE_INSET, PASTE_PANEL_FULLSCREEN_POLL_INTERVAL_MS, PASTE_PANEL_GAP,
    PASTE_PANEL_HEIGHT, PASTE_PANEL_LOAD_MORE_THRESHOLD, PASTE_PANEL_NORMAL_BUTTON_SIZE,
    PASTE_PANEL_PAGE_SIZE, PASTE_PANEL_REPEAT_PRESS_GUARD_MS, PASTE_PANEL_ROW_HEIGHT,
    PASTE_PANEL_SCROLLBAR_LINGER_MS, PASTE_PANEL_SMALL_BUTTON_SIZE, PASTE_PANEL_WIDTH,
    PASTE_PANEL_WINDOW_TITLE, ResolvedHtmlEditorColors, SCROLLBAR_ACTIVE_THUMB_ALPHA,
    SCROLLBAR_AUTO_HIDE_DELAY_MS, SCROLLBAR_IDLE_THUMB_ALPHA, SEARCH_WINDOW_BOTTOM_BAR_HEIGHT,
    SEARCH_WINDOW_CARD_CORNER_RADIUS, SEARCH_WINDOW_DEFAULT_CARD_SIZE,
    SEARCH_WINDOW_DEFAULT_CARD_TIME_FONT_SIZE, SEARCH_WINDOW_DEFAULT_CARD_TITLE_FONT_SIZE,
    SEARCH_WINDOW_DEFAULT_CARD_TITLE_HEIGHT, SEARCH_WINDOW_DEFAULT_CARD_TITLE_SPACING,
    SEARCH_WINDOW_DEFAULT_SIDE_ICON_CORNER_RADIUS,
    SEARCH_WINDOW_DEFAULT_SIDE_ICON_HORIZONTAL_PADDING, SEARCH_WINDOW_DEFAULT_SIDE_ICON_SIZE,
    SEARCH_WINDOW_MAX_SIDE_ICON_WIDTH_RATIO, SEARCH_WINDOW_PADDING,
    SEARCH_WINDOW_SELECTION_BORDER_WIDTH, SEARCH_WINDOW_SIDE_TITLE_HEIGHT_RATIO,
    SEARCH_WINDOW_TOP_BAR_HEIGHT, SEGMENTED_CONTROL_HOVER_FILL_OPACITY,
    SEGMENTED_CONTROL_INDICATOR_CORNER_RADIUS, SEGMENTED_CONTROL_ITEM_HORIZONTAL_PADDING,
    SEGMENTED_CONTROL_ITEM_VERTICAL_PADDING, SEGMENTED_CONTROL_LABEL_FONT_SIZE,
    SEGMENTED_CONTROL_REDUCED_MOTION_DURATION_MS, SEGMENTED_CONTROL_SLIDE_DURATION_MS,
    SEGMENTED_CONTROL_TRACK_CORNER_RADIUS, SEGMENTED_CONTROL_TRACK_PADDING,
    SOURCE_HEADER_SUBTITLE_ALPHA, ScrollbarMetrics, SearchWindowLayoutMetrics,
    SegmentedIndicatorGeometry, StackedWindowEntry, TAG_ADD_CHIP_MIN_WIDTH, TAG_CHIP_HEIGHT,
    THEME_SLIDER_CELL_WIDTH, THEME_SLIDER_MODE_COUNT, THEME_SLIDER_SLIDE_DURATION_MS,
    THEME_SLIDER_THUMB_CORNER_RADIUS, THEME_SLIDER_THUMB_HEIGHT, THEME_SLIDER_TRACK_CORNER_RADIUS,
    THEME_SLIDER_TRACK_HEIGHT, THEME_SLIDER_TRACK_PADDING, THEME_SLIDER_TRACK_WIDTH,
    TYPE_FILTER_CHOICES, TagChipPaletteColors, TopBarColumnWidths,
    VERTICAL_SCROLLBAR_CORNER_RADIUS, VERTICAL_SCROLLBAR_DEFAULT_WHEEL_STEP_DIP,
    VERTICAL_SCROLLBAR_HIT_AREA_WIDTH, VERTICAL_SCROLLBAR_MIN_THUMB_HEIGHT,
    VERTICAL_SCROLLBAR_THICKNESS, VERTICAL_SCROLLBAR_TRAILING_INSET,
    VERTICAL_SCROLLBAR_VIEWPORT_WHEEL_FRACTION, bubble_placement_y_down, bubble_placement_y_up,
    bubble_position_x, bubble_tail_center_fraction, bubble_tail_clamped_center_x,
    clamp_search_window_height, clamp_segmented_index, collapse_whitespace,
    compute_fallback_header_icon_metrics, compute_scrollbar_metrics, compute_search_window_metrics,
    compute_segmented_indicator_geometry, crosspaste_download_url, crosspaste_faq_url,
    crosspaste_tutorial_url, crosspaste_web_url, default_paste_kind_title,
    default_tag_color_for_next_sort_order, format_paste_panel_row_title, is_dark_srgb_luma,
    is_fullscreen_window_on_top, is_rect_center_on_any_display, main_window_centered_rect,
    main_window_clamped_logical_size, main_window_reclamped_rect, paste_kind_i18n_key,
    paste_panel_button_size, paste_panel_default_button_rect, paste_panel_rect_beside,
    paste_panel_resized_button_rect, resolve_html_editor_colors, resolve_tag_chip_palette,
    scrollbar_content_offset_for_thumb, scrollbar_should_show_thumb,
    search_window_top_bar_column_widths, theme_mode_slider_index, theme_mode_slider_thumb_offset_x,
    vertical_scrollbar_wheel_step_dip,
};
pub use logging::{
    ShellLogLevel, current_log_file_path, init_early_stderr_logging, record_shell_crash_log,
    shell_log,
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
pub use official_plugins::{
    OfficialPluginAction, OfficialPluginInstallOutcome, OfficialPluginInstallPhase,
    OfficialPluginViewModel, OfficialPluginsListener, OfficialPluginsService,
    OfficialPluginsSnapshot, OfficialPluginsSubscriptionHandle,
};
pub use plugins::{
    PluginActionViewModel, PluginItemViewModel, PluginListSnapshot, PluginRunResult,
    PluginsListener, PluginsService, PluginsSubscriptionHandle, ServicePluginStatus,
    format_plugin_metadata_line, normalize_open_url, plugin_consent_still_valid,
    plugin_matches_approval,
};
pub use relative_time::{
    RelativeTime, RelativeTimeUnit, format_relative_time, format_relative_times_now,
};
pub use rich_text::{
    RichTextDocument, RichTextParagraph, RichTextRun, RichTextStyle, parse_html_to_rich_text,
    rich_text_to_html, rich_text_to_plain_text,
};
pub use search_navigation::{
    SearchFocusZone, SearchKeyCode, SearchKeyPhase, SearchKeyState, SearchKeyStroke,
    SearchWindowKeyAction, TAG_DRAG_LIFT_SCALE, TAG_DRAG_LONG_PRESS_TIMEOUT_MS, TagDragMoveStep,
    TagDragReorderState, TagDragSlot, compute_tag_drag_move, resolve_search_window_key,
};
pub use settings::{
    PastePanelButtonSize, SearchWindowStartupPrefs, SettingsListener, SettingsPatch,
    SettingsService, SettingsSnapshot, SettingsSubscriptionHandle, ThemeMode,
    load_search_window_startup_prefs, load_search_window_startup_prefs_from_dir,
};
pub use share::{
    SHARE_COPY_BEFORE_OPEN_DELAY_MS, SHARE_PLATFORM_COLUMNS, SharePayload, SharePlatform,
    SharePlatformSpec, all_share_platform_specs, build_share_payload, build_share_url,
    encode_rfc3986_query_value, share_platform_spec,
};
pub use shortcuts::{
    ShortcutAction, ShortcutBindingViewModel, ShortcutKeyViewModel, ShortcutPasteKind,
    ShortcutUpdateResult, ShortcutsListener, ShortcutsService, ShortcutsSnapshot,
    ShortcutsSubscriptionHandle, current_platform_key_catalog, default_shortcuts_snapshot,
};
pub use storage::{
    CleanTimeOptionViewModel, ExportRequest, ExportResult, ImportResult,
    StorageStatisticsViewModel, TextRetentionOptionViewModel, TransferProgressListener,
    clean_time_options, format_storage_bytes, text_retention_options,
    text_retention_options_for_selection,
};
pub use sync_progress::{
    PasteSyncProgressItem, SyncProgressListener, SyncProgressService, SyncProgressSnapshot,
    SyncProgressSubscriptionHandle,
};
pub use theme::{
    AppUiColors, ArgbColor, BrandGradient, FallbackCardHeaderStyle, IconColorPair, IconColorSet,
    PasteTypeColorSet, PasteTypeIconColorSet, SemanticColorGroup, SourceCardHeaderTextColors,
    ThemeColorScheme, ThemePalette, fallback_card_header_style, resolve_is_dark,
    resolve_theme_palette, source_card_header_text_colors, theme_palette, with_alpha,
};
pub use updates::{
    RELEASES_PAGE_URL, ReleaseMetadata, UPDATE_METADATA_PROPERTIES_URL, UPDATE_VERSION_API_URL,
    UpdateCheckEvaluation, UpdateEndpoints, evaluate_release_metadata, is_safe_release_tag,
    is_valid_http_url, is_valid_proxy_port, normalize_proxy_type, parse_desktop_version_json,
    parse_metadata_properties,
};
pub use virtual_strip::{
    VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS, VIRTUAL_STRIP_UNMEASURED_FALLBACK_CARDS,
    VirtualStripMetrics, VirtualStripWindow, compute_virtual_card_origin_x,
    compute_virtual_strip_content_width, compute_virtual_strip_window,
    should_trigger_virtual_pagination,
};

#[cfg(test)]
pub(crate) fn build_test_paste_service(
    app_instance_id: &str,
    db: std::sync::Arc<crosspaste_storage::Database>,
    paste_dao: std::sync::Arc<crosspaste_storage::paste::SqlPasteDao>,
    paths: std::sync::Arc<crosspaste_storage::path::UserDataPathProvider>,
) -> std::sync::Arc<crosspaste_app::paste::paste_service::PasteService> {
    let tag_dao = std::sync::Arc::new(crosspaste_storage::paste::SqlPasteTagDao::new(db.clone()));
    let task_dao = std::sync::Arc::new(crosspaste_storage::task::SqlTaskDao::new(db));
    let release = std::sync::Arc::new(
        crosspaste_app::paste::paste_release_service::PasteReleaseService::new(
            paste_dao.clone(),
            paths.clone(),
            crosspaste_app::paste::plugin::process_plugin::process_plugins(1 << 20, paths.clone()),
        ),
    );
    let delayed_delete = std::sync::Arc::new(crosspaste_app::clean::DelayedDeleteCoordinator::new(
        paste_dao.clone(),
        task_dao,
    ));
    std::sync::Arc::new(crosspaste_app::paste::paste_service::PasteService::new(
        app_instance_id,
        paste_dao,
        tag_dao,
        paths,
        release,
        None,
        delayed_delete,
        std::sync::Arc::new(tokio::sync::Notify::new()),
    ))
}
