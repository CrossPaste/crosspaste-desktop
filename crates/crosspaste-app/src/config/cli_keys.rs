//! Canonical dotted config key paths, legacy flat camelCase aliases, validation, and human-
//! readable flattening for `crosspaste config` CLI commands (`GET /cli/config`, `PUT /cli/config`).

pub use crosspaste_cli_protocol::config_keys::flatten_config_json;

use crate::clean::{CLEAN_TIME_OPTIONS, MAX_TEXT_RETENTION_MINUTES, MIN_TEXT_RETENTION_MINUTES};
use crate::paste::source_exclusion::DesktopSourceExclusionService;

use super::schema::{
    AppConfig, BlacklistEntry, MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
    MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB, PastePanelButtonSize, ProxyType, ThemeMode,
};

pub const MIN_STORAGE_MIB: i64 = 256;
pub const MIN_CLEANUP_PERCENTAGE: i32 = 10;
pub const MAX_CLEANUP_PERCENTAGE: i32 = 50;
/// Bounds matching `crosspaste-ui-core` / `cli/routing.rs` search window height limits.
pub const CLI_MIN_SEARCH_WINDOW_HEIGHT: i32 = 250;
pub const CLI_MAX_SEARCH_WINDOW_HEIGHT: i32 = 420;

/// Config keys that require multi-step workflows (migration, restart, service lifecycle) and
/// therefore cannot be mutated through generic `PUT /cli/config`.
const CLI_BLOCKED_CANONICAL_KEYS: &[(&str, &str)] = &[
    (
        "storage.customPath",
        "use the storage settings in the app instead.",
    ),
    (
        "storage.useDefaultPath",
        "use the storage settings in the app instead.",
    ),
    (
        "sync.port",
        "the sync port is managed automatically by the app.",
    ),
    (
        "pasteboard.listening",
        "use the pasteboard controls in the app instead.",
    ),
    (
        "pasteboard.skipPreLaunchContent",
        "desktop always ignores pre-launch and pre-resume clipboard content to protect source exclusions.",
    ),
    (
        "mcp.enabled",
        "use the MCP server settings in the app instead.",
    ),
    (
        "mcp.port",
        "use the MCP server settings in the app instead.",
    ),
];

/// Mapping from legacy flat camelCase `appConfig.json` key names to canonical dotted v2 paths.
const LEGACY_KEY_ALIASES: &[(&str, &str)] = &[
    ("language", "general.language"),
    ("enableAutoStartUp", "general.enableAutoStartUp"),
    ("autoDownloadUpdate", "general.autoDownloadUpdate"),
    ("enableDebugMode", "general.enableDebugMode"),
    ("enableSoundEffect", "general.enableSoundEffect"),
    ("enableUrlPreview", "general.enableUrlPreview"),
    ("showTutorial", "general.showTutorial"),
    ("ocrLanguage", "general.ocrLanguage"),
    ("font", "appearance.font"),
    ("enablePasteboardListening", "pasteboard.listening"),
    ("pastePrimaryTypeOnly", "pasteboard.primaryTypeOnly"),
    (
        "enableSkipPreLaunchPasteboardContent",
        "pasteboard.skipPreLaunchContent",
    ),
    ("sourceExclusions", "pasteboard.sourceExclusions"),
    (
        "sourceExclusionPatterns",
        "pasteboard.sourceExclusionPatterns",
    ),
    ("port", "sync.port"),
    ("enableDiscovery", "sync.enableDiscovery"),
    ("useNetworkInterfaces", "sync.networkInterfaces"),
    ("blacklist", "sync.blacklist"),
    ("enableEncryptSync", "sync.enableEncryptSync"),
    ("enableClipboardRelay", "sync.enableClipboardRelay"),
    ("enableAutoPastePull", "sync.enableAutoPastePull"),
    (
        "enableAutoPullWriteClipboard",
        "sync.enableAutoPullWriteClipboard",
    ),
    (
        "enableRemoteShowPairingCode",
        "sync.enableRemoteShowPairingCode",
    ),
    ("enableSyncText", "sync.contentTypes.text"),
    ("enableSyncUrl", "sync.contentTypes.url"),
    ("enableSyncHtml", "sync.contentTypes.html"),
    ("enableSyncRtf", "sync.contentTypes.rtf"),
    ("enableSyncImage", "sync.contentTypes.image"),
    ("enableSyncFile", "sync.contentTypes.file"),
    ("enableSyncColor", "sync.contentTypes.color"),
    ("enabledSyncFileSizeLimit", "sync.fileSizeLimit.enabled"),
    ("maxSyncFileSize", "sync.fileSizeLimit.maxSizeMib"),
    ("maxNonFilePasteSize", "sync.maxNonFilePasteSizeMib"),
    ("maxBackupFileSize", "sync.maxBackupFileSizeMib"),
    ("largeFileDestinationPath", "sync.largeFileDestinationPath"),
    ("useDefaultStoragePath", "storage.useDefaultPath"),
    ("storagePath", "storage.customPath"),
    (
        "enableExpirationCleanup",
        "storage.expirationCleanup.enabled",
    ),
    (
        "imageCleanTimeIndex",
        "storage.expirationCleanup.imageCleanTimeIndex",
    ),
    (
        "fileCleanTimeIndex",
        "storage.expirationCleanup.fileCleanTimeIndex",
    ),
    ("enableThresholdCleanup", "storage.thresholdCleanup.enabled"),
    ("maxStorage", "storage.thresholdCleanup.maxStorageMib"),
    (
        "cleanupPercentage",
        "storage.thresholdCleanup.cleanupPercentage",
    ),
    ("useManualProxy", "proxy.useManual"),
    ("proxyType", "proxy.type"),
    ("proxyHost", "proxy.host"),
    ("proxyPort", "proxy.port"),
    ("enableMcpServer", "mcp.enabled"),
    ("mcpServerPort", "mcp.port"),
    ("searchWindowHeight", "desktop.searchWindowHeight"),
    (
        "enableSearchWindowAnimation",
        "desktop.enableSearchWindowAnimation",
    ),
    ("showPastePanelButton", "desktop.showPastePanelButton"),
    ("pastePanelButtonSize", "desktop.pastePanelButtonSize"),
    ("showDockIcon", "platform.macos.showDockIcon"),
    (
        "legacySoftwareCompatibility",
        "platform.windows.legacySoftwareCompatibility",
    ),
    (
        "searchWindowCoverTaskbar",
        "platform.windows.searchWindowCoverTaskbar",
    ),
    (
        "enableAutoPullPasteboard",
        "platform.ios.enableAutoPullPasteboard",
    ),
    ("showUsageTipsEntry", "platform.ios.showUsageTipsEntry"),
];

/// Resolution result for a user-supplied CLI config key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedCliKey<'a> {
    Canonical(&'a str),
    Alias { alias: &'a str, canonical: &'a str },
    LegacyThemeFollowSystem,
    LegacyThemeDark,
}

impl<'a> ResolvedCliKey<'a> {
    pub fn canonical_path(self) -> &'a str {
        match self {
            Self::Canonical(path)
            | Self::Alias {
                canonical: path, ..
            } => path,
            Self::LegacyThemeFollowSystem | Self::LegacyThemeDark => "appearance.themeMode",
        }
    }

    pub fn used_alias(self) -> Option<&'a str> {
        match self {
            Self::Canonical(_) => None,
            Self::Alias { alias, .. } => Some(alias),
            Self::LegacyThemeFollowSystem => Some("isFollowSystemTheme"),
            Self::LegacyThemeDark => Some("isDarkTheme"),
        }
    }
}

/// Resolves a CLI key (canonical dotted path or legacy camelCase alias).
pub fn resolve_cli_key(raw: &str) -> Option<ResolvedCliKey<'_>> {
    match raw {
        "isFollowSystemTheme" => return Some(ResolvedCliKey::LegacyThemeFollowSystem),
        "isDarkTheme" => return Some(ResolvedCliKey::LegacyThemeDark),
        _ => {}
    }
    if is_known_canonical_key(raw) {
        return Some(ResolvedCliKey::Canonical(raw));
    }
    for (alias, canonical) in LEGACY_KEY_ALIASES {
        if *alias == raw {
            return Some(ResolvedCliKey::Alias {
                alias: raw,
                canonical,
            });
        }
    }
    None
}

/// Returns a human-readable hint if the resolved key cannot be modified via `PUT /cli/config`.
pub fn blocked_key_hint(resolved: ResolvedCliKey<'_>) -> Option<&'static str> {
    let canonical = resolved.canonical_path();
    CLI_BLOCKED_CANONICAL_KEYS
        .iter()
        .find(|(k, _)| *k == canonical)
        .map(|(_, hint)| *hint)
}

/// Parses, validates, and applies a single CLI `set` mutation onto `cfg`.
pub fn apply_cli_config_set(
    cfg: &mut AppConfig,
    resolved: ResolvedCliKey<'_>,
    raw_value: &str,
) -> Result<(), String> {
    let bad = |key: &str| format!("Invalid value '{raw_value}' for config key '{key}'.");

    match resolved {
        ResolvedCliKey::LegacyThemeFollowSystem => {
            let v = parse_bool(raw_value).ok_or_else(|| bad("isFollowSystemTheme"))?;
            if v {
                cfg.appearance.theme_mode = ThemeMode::System;
            } else if cfg.appearance.theme_mode == ThemeMode::System {
                cfg.appearance.theme_mode = ThemeMode::Light;
            }
            return Ok(());
        }
        ResolvedCliKey::LegacyThemeDark => {
            let v = parse_bool(raw_value).ok_or_else(|| bad("isDarkTheme"))?;
            cfg.appearance.theme_mode = if v {
                ThemeMode::Dark
            } else if cfg.appearance.theme_mode == ThemeMode::Dark {
                ThemeMode::Light
            } else {
                cfg.appearance.theme_mode
            };
            return Ok(());
        }
        _ => {}
    }

    let key = resolved.canonical_path();
    match key {
        "general.language" => {
            let trimmed = raw_value.trim();
            cfg.general.language = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        "general.enableAutoStartUp" => {
            cfg.general.enable_auto_start_up = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "general.autoDownloadUpdate" => {
            cfg.general.auto_download_update = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "general.enableDebugMode" => {
            cfg.general.enable_debug_mode = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "general.enableSoundEffect" => {
            cfg.general.enable_sound_effect = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "general.enableUrlPreview" => {
            cfg.general.enable_url_preview = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "general.showTutorial" => {
            cfg.general.show_tutorial = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "general.ocrLanguage" => {
            cfg.general.ocr_language = raw_value.to_owned();
        }
        "appearance.themeMode" => {
            cfg.appearance.theme_mode = ThemeMode::parse_str(raw_value).ok_or_else(|| {
                "Config 'appearance.themeMode' must be 'system', 'light', or 'dark'.".to_owned()
            })?;
        }
        "appearance.font" => {
            cfg.appearance.font = raw_value.to_owned();
        }
        "pasteboard.listening" => {
            cfg.pasteboard.listening = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.primaryTypeOnly" => {
            cfg.pasteboard.primary_type_only = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.skipPreLaunchContent" => {
            cfg.pasteboard.skip_pre_launch_content =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.sourceExclusions" => {
            let items = parse_string_array(raw_value).ok_or_else(|| bad(key))?;
            cfg.pasteboard.source_exclusions =
                DesktopSourceExclusionService::normalize_exclusions(items);
        }
        "pasteboard.sourceExclusionPatterns" => {
            let items = parse_string_array(raw_value).ok_or_else(|| bad(key))?;
            cfg.pasteboard.source_exclusion_patterns =
                DesktopSourceExclusionService::normalize_patterns(items);
        }
        "pasteboard.contentTypes.text" => {
            cfg.pasteboard.content_types.text = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.contentTypes.url" => {
            cfg.pasteboard.content_types.url = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.contentTypes.html" => {
            cfg.pasteboard.content_types.html = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.contentTypes.rtf" => {
            cfg.pasteboard.content_types.rtf = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.contentTypes.image" => {
            cfg.pasteboard.content_types.image = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.contentTypes.file" => {
            cfg.pasteboard.content_types.file = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "pasteboard.contentTypes.color" => {
            cfg.pasteboard.content_types.color = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.port" => {
            cfg.sync.port = raw_value.parse::<u16>().map_err(|_| bad(key))?;
        }
        "sync.enableDiscovery" => {
            cfg.sync.enable_discovery = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.networkInterfaces" => {
            cfg.sync.network_interfaces = parse_string_array(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.blacklist" => {
            cfg.sync.blacklist =
                serde_json::from_str::<Vec<BlacklistEntry>>(raw_value).map_err(|_| bad(key))?;
        }
        "sync.enableEncryptSync" => {
            cfg.sync.enable_encrypt_sync = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.enableClipboardRelay" => {
            cfg.sync.enable_clipboard_relay = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.enableAutoPastePull" => {
            cfg.sync.enable_auto_paste_pull = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.enableAutoPullWriteClipboard" => {
            cfg.sync.enable_auto_pull_write_clipboard =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.enableRemoteShowPairingCode" => {
            cfg.sync.enable_remote_show_pairing_code =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.enableCloudSync" => {
            cfg.sync.enable_cloud_sync = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.cloudAllowSend" => {
            cfg.sync.cloud_allow_send = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.cloudAllowReceive" => {
            cfg.sync.cloud_allow_receive = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.enableCloudHistoryBackup" => {
            cfg.sync.enable_cloud_history_backup = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.autoDownloadCloudOriginalImage" => {
            cfg.sync.auto_download_cloud_original_image =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.cloudAutoUploadMaxSizeMib" => {
            let v = raw_value.parse::<i64>().map_err(|_| bad(key))?;
            if !(MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB..=MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB)
                .contains(&v)
            {
                return Err(format!(
                    "Config '{key}' must be between {MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB} and {MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB} MiB."
                ));
            }
            cfg.sync.cloud_auto_upload_max_size_mib = v;
        }
        "sync.contentTypes.text" => {
            cfg.sync.content_types.text = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.contentTypes.url" => {
            cfg.sync.content_types.url = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.contentTypes.html" => {
            cfg.sync.content_types.html = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.contentTypes.rtf" => {
            cfg.sync.content_types.rtf = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.contentTypes.image" => {
            cfg.sync.content_types.image = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.contentTypes.file" => {
            cfg.sync.content_types.file = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.contentTypes.color" => {
            cfg.sync.content_types.color = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.fileSizeLimit.enabled" => {
            cfg.sync.file_size_limit.enabled = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "sync.fileSizeLimit.maxSizeMib" => {
            let v = raw_value.parse::<i64>().map_err(|_| bad(key))?;
            if v < 1 {
                return Err(format!("Config '{key}' must be at least 1 MiB."));
            }
            cfg.sync.file_size_limit.max_size_mib = v;
        }
        "sync.maxNonFilePasteSizeMib" => {
            let v = raw_value.parse::<i64>().map_err(|_| bad(key))?;
            if v < 1 {
                return Err(format!("Config '{key}' must be at least 1 MiB."));
            }
            cfg.sync.max_non_file_paste_size_mib = v;
        }
        "sync.maxBackupFileSizeMib" => {
            let v = raw_value.parse::<i64>().map_err(|_| bad(key))?;
            if v < 0 {
                return Err(format!("Config '{key}' must be at least 0 MiB."));
            }
            cfg.sync.max_backup_file_size_mib = v;
        }
        "sync.largeFileDestinationPath" => {
            cfg.sync.large_file_destination_path = raw_value.to_owned();
        }
        "storage.useDefaultPath" => {
            cfg.storage.use_default_path = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "storage.customPath" => {
            cfg.storage.custom_path = raw_value.to_owned();
        }
        "storage.expirationCleanup.enabled" => {
            cfg.storage.expiration_cleanup.enabled =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "storage.expirationCleanup.imageCleanTimeIndex" => {
            let v = raw_value.parse::<i32>().map_err(|_| bad(key))?;
            if v < 0 || v >= CLEAN_TIME_OPTIONS.len() as i32 {
                return Err(format!(
                    "Config '{key}' must be between 0 and {}.",
                    CLEAN_TIME_OPTIONS.len() - 1
                ));
            }
            cfg.storage.expiration_cleanup.image_clean_time_index = v;
        }
        "storage.expirationCleanup.fileCleanTimeIndex" => {
            let v = raw_value.parse::<i32>().map_err(|_| bad(key))?;
            if v < 0 || v >= CLEAN_TIME_OPTIONS.len() as i32 {
                return Err(format!(
                    "Config '{key}' must be between 0 and {}.",
                    CLEAN_TIME_OPTIONS.len() - 1
                ));
            }
            cfg.storage.expiration_cleanup.file_clean_time_index = v;
        }
        "storage.expirationCleanup.textRetentionMinutes" => {
            let v = raw_value.parse::<i32>().map_err(|_| bad(key))?;
            if !(MIN_TEXT_RETENTION_MINUTES..=MAX_TEXT_RETENTION_MINUTES).contains(&v) {
                return Err(format!(
                    "Config '{key}' must be between {MIN_TEXT_RETENTION_MINUTES} and {MAX_TEXT_RETENTION_MINUTES}."
                ));
            }
            cfg.storage.expiration_cleanup.text_retention_minutes = v;
        }
        "storage.expirationCleanup.clearSystemClipboard" => {
            cfg.storage.expiration_cleanup.clear_system_clipboard =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "storage.thresholdCleanup.enabled" => {
            cfg.storage.threshold_cleanup.enabled =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "storage.thresholdCleanup.maxStorageMib" => {
            let v = raw_value.parse::<i64>().map_err(|_| bad(key))?;
            if v < MIN_STORAGE_MIB {
                return Err(format!(
                    "Config '{key}' must be at least {MIN_STORAGE_MIB} MiB (set 'storage.thresholdCleanup.enabled' to false to disable threshold cleanup)."
                ));
            }
            cfg.storage.threshold_cleanup.max_storage_mib = v;
        }
        "storage.thresholdCleanup.cleanupPercentage" => {
            let v = raw_value.parse::<i32>().map_err(|_| bad(key))?;
            if !(MIN_CLEANUP_PERCENTAGE..=MAX_CLEANUP_PERCENTAGE).contains(&v) {
                return Err(format!(
                    "Config '{key}' must be between {MIN_CLEANUP_PERCENTAGE} and {MAX_CLEANUP_PERCENTAGE}."
                ));
            }
            cfg.storage.threshold_cleanup.cleanup_percentage = v;
        }
        "proxy.useManual" => {
            cfg.proxy.use_manual = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "proxy.type" => {
            cfg.proxy.proxy_type = ProxyType::parse_str(raw_value)
                .ok_or_else(|| "Config 'proxy.type' must be 'HTTP' or 'SOCKS'.".to_owned())?;
        }
        "proxy.host" => {
            cfg.proxy.host = raw_value.trim().to_owned();
        }
        "proxy.port" => {
            let trimmed = raw_value.trim();
            if !trimmed.is_empty() {
                let port = trimmed
                    .parse::<u16>()
                    .ok()
                    .filter(|&p| p >= 1)
                    .ok_or_else(|| "Config 'proxy.port' must be between 1 and 65535.".to_owned())?;
                cfg.proxy.port = port.to_string();
            } else {
                cfg.proxy.port.clear();
            }
        }
        "mcp.enabled" => {
            cfg.mcp.enabled = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "mcp.port" => {
            cfg.mcp.port = raw_value.parse::<u16>().map_err(|_| bad(key))?;
        }
        "desktop.searchWindowHeight" => {
            let v = raw_value.parse::<i32>().map_err(|_| bad(key))?;
            if !(CLI_MIN_SEARCH_WINDOW_HEIGHT..=CLI_MAX_SEARCH_WINDOW_HEIGHT).contains(&v) {
                return Err(format!(
                    "Config '{key}' must be between {CLI_MIN_SEARCH_WINDOW_HEIGHT} and {CLI_MAX_SEARCH_WINDOW_HEIGHT}."
                ));
            }
            cfg.desktop.search_window_height = v;
        }
        "desktop.enableSearchWindowAnimation" => {
            cfg.desktop.enable_search_window_animation =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "desktop.showPastePanelButton" => {
            cfg.desktop.show_paste_panel_button = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "desktop.pastePanelButtonSize" => {
            cfg.desktop.paste_panel_button_size = PastePanelButtonSize::parse_str(raw_value)
                .ok_or_else(|| {
                    "Config 'desktop.pastePanelButtonSize' must be 'normal' or 'small'.".to_owned()
                })?;
        }
        "platform.macos.showDockIcon" => {
            cfg.platform.macos.show_dock_icon = parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "platform.windows.legacySoftwareCompatibility" => {
            cfg.platform.windows.legacy_software_compatibility =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "platform.windows.searchWindowCoverTaskbar" => {
            cfg.platform.windows.search_window_cover_taskbar =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "platform.ios.enableAutoPullPasteboard" => {
            cfg.platform.ios.enable_auto_pull_pasteboard =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        "platform.ios.showUsageTipsEntry" => {
            cfg.platform.ios.show_usage_tips_entry =
                parse_bool(raw_value).ok_or_else(|| bad(key))?;
        }
        _ => return Err(format!("Unknown config key: '{key}'.")),
    }
    Ok(())
}

/// Flattens a JSON config object into sorted dotted paths for human-readable `crosspaste config`
/// output, omitting `schemaVersion` and empty nested platform containers.
fn is_known_canonical_key(key: &str) -> bool {
    matches!(
        key,
        "general.language"
            | "general.enableAutoStartUp"
            | "general.autoDownloadUpdate"
            | "general.enableDebugMode"
            | "general.enableSoundEffect"
            | "general.enableUrlPreview"
            | "general.showTutorial"
            | "general.ocrLanguage"
            | "appearance.themeMode"
            | "appearance.font"
            | "pasteboard.listening"
            | "pasteboard.primaryTypeOnly"
            | "pasteboard.skipPreLaunchContent"
            | "pasteboard.sourceExclusions"
            | "pasteboard.sourceExclusionPatterns"
            | "pasteboard.contentTypes.text"
            | "pasteboard.contentTypes.url"
            | "pasteboard.contentTypes.html"
            | "pasteboard.contentTypes.rtf"
            | "pasteboard.contentTypes.image"
            | "pasteboard.contentTypes.file"
            | "pasteboard.contentTypes.color"
            | "sync.port"
            | "sync.enableDiscovery"
            | "sync.networkInterfaces"
            | "sync.blacklist"
            | "sync.enableEncryptSync"
            | "sync.enableClipboardRelay"
            | "sync.enableAutoPastePull"
            | "sync.enableAutoPullWriteClipboard"
            | "sync.enableRemoteShowPairingCode"
            | "sync.enableCloudSync"
            | "sync.cloudAllowSend"
            | "sync.cloudAllowReceive"
            | "sync.enableCloudHistoryBackup"
            | "sync.autoDownloadCloudOriginalImage"
            | "sync.cloudAutoUploadMaxSizeMib"
            | "sync.contentTypes.text"
            | "sync.contentTypes.url"
            | "sync.contentTypes.html"
            | "sync.contentTypes.rtf"
            | "sync.contentTypes.image"
            | "sync.contentTypes.file"
            | "sync.contentTypes.color"
            | "sync.fileSizeLimit.enabled"
            | "sync.fileSizeLimit.maxSizeMib"
            | "sync.maxNonFilePasteSizeMib"
            | "sync.maxBackupFileSizeMib"
            | "sync.largeFileDestinationPath"
            | "storage.useDefaultPath"
            | "storage.customPath"
            | "storage.expirationCleanup.enabled"
            | "storage.expirationCleanup.imageCleanTimeIndex"
            | "storage.expirationCleanup.fileCleanTimeIndex"
            | "storage.expirationCleanup.textRetentionMinutes"
            | "storage.expirationCleanup.clearSystemClipboard"
            | "storage.thresholdCleanup.enabled"
            | "storage.thresholdCleanup.maxStorageMib"
            | "storage.thresholdCleanup.cleanupPercentage"
            | "proxy.useManual"
            | "proxy.type"
            | "proxy.host"
            | "proxy.port"
            | "mcp.enabled"
            | "mcp.port"
            | "desktop.searchWindowHeight"
            | "desktop.enableSearchWindowAnimation"
            | "desktop.showPastePanelButton"
            | "desktop.pastePanelButtonSize"
            | "platform.macos.showDockIcon"
            | "platform.windows.legacySoftwareCompatibility"
            | "platform.windows.searchWindowCoverTaskbar"
            | "platform.ios.enableAutoPullPasteboard"
            | "platform.ios.showUsageTipsEntry"
    )
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn parse_string_array(raw: &str) -> Option<Vec<String>> {
    serde_json::from_str::<Vec<String>>(raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_set_normalizes_source_exclusions_and_patterns() {
        let mut cfg = AppConfig::default();

        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("pasteboard.sourceExclusions").unwrap(),
            r#"["Bitwarden", "", "Bitwarden", "1Password"]"#,
        )
        .unwrap();
        assert_eq!(
            cfg.pasteboard.source_exclusions,
            vec!["Bitwarden", "1Password"]
        );

        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("pasteboard.sourceExclusionPatterns").unwrap(),
            r#"["", "   ", "  bitw  ", "BITW", "vault"]"#,
        )
        .unwrap();
        assert_eq!(
            cfg.pasteboard.source_exclusion_patterns,
            vec!["bitw", "vault"]
        );

        // Legacy aliases apply the same normalization and empty/blank-only inputs become empty.
        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("sourceExclusionPatterns").unwrap(),
            r#"["", "   ", "\t"]"#,
        )
        .unwrap();
        assert!(cfg.pasteboard.source_exclusion_patterns.is_empty());

        let service = DesktopSourceExclusionService::from_lists(
            cfg.pasteboard.source_exclusions.clone(),
            cfg.pasteboard.source_exclusion_patterns.clone(),
        );
        assert!(!service.is_excluded(Some("Notes")));
        assert!(service.is_excluded(Some("Bitwarden")));
    }

    #[test]
    fn cli_set_validates_text_expiration_and_clear_clipboard_keys() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.storage.expiration_cleanup.text_retention_minutes, 0);
        assert!(!cfg.storage.expiration_cleanup.clear_system_clipboard);

        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("storage.expirationCleanup.textRetentionMinutes").unwrap(),
            "5",
        )
        .unwrap();
        assert_eq!(cfg.storage.expiration_cleanup.text_retention_minutes, 5);

        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("storage.expirationCleanup.textRetentionMinutes").unwrap(),
            &MAX_TEXT_RETENTION_MINUTES.to_string(),
        )
        .unwrap();
        assert_eq!(
            cfg.storage.expiration_cleanup.text_retention_minutes,
            MAX_TEXT_RETENTION_MINUTES
        );

        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("storage.expirationCleanup.textRetentionMinutes").unwrap(),
            "0",
        )
        .unwrap();
        assert_eq!(cfg.storage.expiration_cleanup.text_retention_minutes, 0);

        for invalid in ["-1", "525601", "abc"] {
            assert!(
                apply_cli_config_set(
                    &mut cfg,
                    resolve_cli_key("storage.expirationCleanup.textRetentionMinutes").unwrap(),
                    invalid,
                )
                .is_err(),
                "expected invalid textRetentionMinutes '{invalid}' to fail"
            );
        }

        apply_cli_config_set(
            &mut cfg,
            resolve_cli_key("storage.expirationCleanup.clearSystemClipboard").unwrap(),
            "true",
        )
        .unwrap();
        assert!(cfg.storage.expiration_cleanup.clear_system_clipboard);
        assert!(
            apply_cli_config_set(
                &mut cfg,
                resolve_cli_key("storage.expirationCleanup.clearSystemClipboard").unwrap(),
                "yes",
            )
            .is_err()
        );
    }
}
