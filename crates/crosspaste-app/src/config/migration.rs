//! One-way idempotent migration from Kotlin legacy flat `appConfig.json` (v1) into structured
//! `config.json` (v2) + `state.json` (v1).
//!
//! The legacy `appConfig.json` is never modified or deleted so users can roll back safely to
//! CrossPaste 2.x without losing their legacy configuration.

use std::io;
use std::path::Path;

use serde_json::{Map, Value};

use crate::paste::source_exclusion::DesktopSourceExclusionService;
use crate::persist::{OneFilePersist, ReadError};
use crate::state::{
    AppState, JsonStateStore, StateStore, decode_app_state_value, encode_app_state_value,
};

use super::schema::{
    AppConfig, BlacklistEntry, DEFAULT_PORT, LEGACY_CONFIG_FILE_NAME, PastePanelButtonSize,
    ProxyType, ThemeMode, decode_app_config_value, encode_app_config_value,
};
use super::{ConfigStore, JsonConfigStore};

/// Top-level keys owned by the v2 `config.json` schema. Unknown legacy `appConfig.json` entries
/// colliding with any of these names are stored in a dedicated namespace inside `AppConfig.extra`
/// rather than at root level so they can never overwrite typed v2 fields (such as `schemaVersion`).
const V2_RESERVED_ROOT_KEYS: &[&str] = &[
    "schemaVersion",
    "general",
    "appearance",
    "pasteboard",
    "sync",
    "storage",
    "proxy",
    "mcp",
    "desktop",
    "platform",
];

/// All legacy flat keys recognized during v1 -> (v2 config, v1 state) migration.
/// Any key outside this set is preserved in `AppConfig.extra` (except `appInstanceId`, which
/// belongs exclusively in `.metadata`).
const KNOWN_LEGACY_KEYS: &[&str] = &[
    "appInstanceId",
    "language",
    "font",
    "enableAutoStartUp",
    "autoDownloadUpdate",
    "enableDebugMode",
    "isFollowSystemTheme",
    "isDarkTheme",
    "showDockIcon",
    "showPastePanelButton",
    "pastePanelButtonSize",
    "enableSoundEffect",
    "enableUrlPreview",
    "enableExpirationCleanup",
    "imageCleanTimeIndex",
    "fileCleanTimeIndex",
    "enableThresholdCleanup",
    "maxStorage",
    "cleanupPercentage",
    "showTutorial",
    "lastSeenChangelogVersion",
    "networkBlockingDismissedFingerprint",
    "useDefaultStoragePath",
    "storagePath",
    "port",
    "enableDiscovery",
    "useNetworkInterfaces",
    "blacklist",
    "enableAutoPastePull",
    "enableAutoPullWriteClipboard",
    "enableEncryptSync",
    "enableClipboardRelay",
    "maxNonFilePasteSize",
    "maxBackupFileSize",
    "largeFileDestinationPath",
    "enableRemoteShowPairingCode",
    "enablePasteboardListening",
    "pastePrimaryTypeOnly",
    "enableSkipPreLaunchPasteboardContent",
    "legacySoftwareCompatibility",
    "lastPasteboardChangeCount",
    "sourceExclusions",
    "sourceExclusionPatterns",
    "searchWindowHeight",
    "enableSearchWindowAnimation",
    "searchWindowCoverTaskbar",
    "ocrLanguage",
    "useManualProxy",
    "proxyType",
    "proxyHost",
    "proxyPort",
    "showGrantAccessibility",
    "showInstallCliPrompt",
    "enableMcpServer",
    "mcpServerPort",
    "linuxRemoteDesktopRestoreToken",
    "enableSyncText",
    "enableSyncUrl",
    "enableSyncHtml",
    "enableSyncRtf",
    "enableSyncImage",
    "enableSyncFile",
    "enableSyncColor",
    "enabledSyncFileSizeLimit",
    "maxSyncFileSize",
    "enableAutoPullPasteboard",
    "showUsageTipsEntry",
    "showShareSyncTip",
];

/// Converts a parsed legacy flat `appConfig.json` JSON object into `(AppConfig, AppState)`.
///
/// Rejects non-object roots. Individual malformed legacy nested-JSON strings or out-of-range
/// ports degrade safely to defaults rather than aborting migration of the rest of the user's
/// settings.
pub fn migrate_legacy_value(legacy: &Value) -> io::Result<(AppConfig, AppState)> {
    let Some(map) = legacy.as_object() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "legacy appConfig.json root must be a JSON object",
        ));
    };

    let mut cfg = AppConfig::default();
    let mut state = AppState::default();

    // General
    if let Some(lang) = get_string(map, "language") {
        let trimmed = lang.trim();
        cfg.general.language = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = get_bool(map, "enableAutoStartUp") {
        cfg.general.enable_auto_start_up = v;
    }
    if let Some(v) = get_bool(map, "autoDownloadUpdate") {
        cfg.general.auto_download_update = v;
    }
    if let Some(v) = get_bool(map, "enableDebugMode") {
        cfg.general.enable_debug_mode = v;
    }
    if let Some(v) = get_bool(map, "enableSoundEffect") {
        cfg.general.enable_sound_effect = v;
    }
    if let Some(v) = get_bool(map, "enableUrlPreview") {
        cfg.general.enable_url_preview = v;
    }
    if let Some(v) = get_bool(map, "showTutorial") {
        cfg.general.show_tutorial = v;
    }
    if let Some(v) = get_string(map, "ocrLanguage") {
        cfg.general.ocr_language = v.to_owned();
    }

    // Appearance
    let follow_system = get_bool(map, "isFollowSystemTheme").unwrap_or(true);
    let is_dark = get_bool(map, "isDarkTheme").unwrap_or(false);
    cfg.appearance.theme_mode = ThemeMode::from_legacy_flags(follow_system, is_dark);
    if let Some(v) = get_string(map, "font") {
        cfg.appearance.font = v.to_owned();
    }

    // Pasteboard
    if let Some(v) = get_bool(map, "enablePasteboardListening") {
        cfg.pasteboard.listening = v;
    }
    if let Some(v) = get_bool(map, "pastePrimaryTypeOnly") {
        cfg.pasteboard.primary_type_only = v;
    }
    if let Some(v) = get_bool(map, "enableSkipPreLaunchPasteboardContent") {
        cfg.pasteboard.skip_pre_launch_content = v;
    }
    if let Some(v) = get_string_list(map, "sourceExclusions") {
        cfg.pasteboard.source_exclusions = DesktopSourceExclusionService::normalize_exclusions(v);
    }
    if let Some(v) = get_string_list(map, "sourceExclusionPatterns") {
        cfg.pasteboard.source_exclusion_patterns =
            DesktopSourceExclusionService::normalize_patterns(v);
    }

    // Sync
    if let Some(raw_port) = get_i64(map, "port") {
        cfg.sync.port = u16::try_from(raw_port).unwrap_or(DEFAULT_PORT);
    }
    if let Some(v) = get_bool(map, "enableDiscovery") {
        cfg.sync.enable_discovery = v;
    }
    if let Some(v) = get_string_list(map, "useNetworkInterfaces") {
        cfg.sync.network_interfaces = v;
    }
    if let Some(v) = get_blacklist(map, "blacklist") {
        cfg.sync.blacklist = v;
    }
    if let Some(v) = get_bool(map, "enableEncryptSync") {
        cfg.sync.enable_encrypt_sync = v;
    }
    if let Some(v) = get_bool(map, "enableClipboardRelay") {
        cfg.sync.enable_clipboard_relay = v;
    }
    if let Some(v) = get_bool(map, "enableAutoPastePull") {
        cfg.sync.enable_auto_paste_pull = v;
    }
    if let Some(v) = get_bool(map, "enableAutoPullWriteClipboard") {
        cfg.sync.enable_auto_pull_write_clipboard = v;
    }
    if let Some(v) = get_bool(map, "enableRemoteShowPairingCode") {
        cfg.sync.enable_remote_show_pairing_code = v;
    }
    if let Some(v) = get_bool(map, "enableSyncText") {
        cfg.sync.content_types.text = v;
    }
    if let Some(v) = get_bool(map, "enableSyncUrl") {
        cfg.sync.content_types.url = v;
    }
    if let Some(v) = get_bool(map, "enableSyncHtml") {
        cfg.sync.content_types.html = v;
    }
    if let Some(v) = get_bool(map, "enableSyncRtf") {
        cfg.sync.content_types.rtf = v;
    }
    if let Some(v) = get_bool(map, "enableSyncImage") {
        cfg.sync.content_types.image = v;
    }
    if let Some(v) = get_bool(map, "enableSyncFile") {
        cfg.sync.content_types.file = v;
    }
    if let Some(v) = get_bool(map, "enableSyncColor") {
        cfg.sync.content_types.color = v;
    }
    if let Some(v) = get_bool(map, "enabledSyncFileSizeLimit") {
        cfg.sync.file_size_limit.enabled = v;
    }
    if let Some(v) = get_i64(map, "maxSyncFileSize") {
        cfg.sync.file_size_limit.max_size_mib = v;
    }
    if let Some(v) = get_i64(map, "maxNonFilePasteSize") {
        cfg.sync.max_non_file_paste_size_mib = v;
    }
    if let Some(v) = get_i64(map, "maxBackupFileSize") {
        cfg.sync.max_backup_file_size_mib = v;
    }
    if let Some(v) = get_string(map, "largeFileDestinationPath") {
        cfg.sync.large_file_destination_path = v.to_owned();
    }

    // Storage
    if let Some(v) = get_bool(map, "useDefaultStoragePath") {
        cfg.storage.use_default_path = v;
    }
    if let Some(v) = get_string(map, "storagePath") {
        cfg.storage.custom_path = v.to_owned();
    }
    if let Some(v) = get_bool(map, "enableExpirationCleanup") {
        cfg.storage.expiration_cleanup.enabled = v;
    }
    if let Some(v) = get_i32(map, "imageCleanTimeIndex") {
        cfg.storage.expiration_cleanup.image_clean_time_index = v;
    }
    if let Some(v) = get_i32(map, "fileCleanTimeIndex") {
        cfg.storage.expiration_cleanup.file_clean_time_index = v;
    }
    if let Some(v) = get_bool(map, "enableThresholdCleanup") {
        cfg.storage.threshold_cleanup.enabled = v;
    }
    if let Some(v) = get_i64(map, "maxStorage") {
        cfg.storage.threshold_cleanup.max_storage_mib = v;
    }
    if let Some(v) = get_i32(map, "cleanupPercentage") {
        cfg.storage.threshold_cleanup.cleanup_percentage = v;
    }

    // Proxy
    if let Some(v) = get_bool(map, "useManualProxy") {
        cfg.proxy.use_manual = v;
    }
    if let Some(v) = get_string(map, "proxyType") {
        cfg.proxy.proxy_type = ProxyType::from_str_lenient(v);
    }
    if let Some(v) = get_string(map, "proxyHost") {
        cfg.proxy.host = v.to_owned();
    }
    if let Some(v) = get_string(map, "proxyPort") {
        cfg.proxy.port = v.to_owned();
    }

    // MCP
    if let Some(v) = get_bool(map, "enableMcpServer") {
        cfg.mcp.enabled = v;
    }
    if let Some(raw_port) = get_i64(map, "mcpServerPort") {
        cfg.mcp.port = u16::try_from(raw_port).unwrap_or(0);
    }

    // Desktop UI
    if let Some(v) = get_i32(map, "searchWindowHeight") {
        cfg.desktop.search_window_height = v;
    }
    if let Some(v) = get_bool(map, "enableSearchWindowAnimation") {
        cfg.desktop.enable_search_window_animation = v;
    }
    if let Some(v) = get_bool(map, "showPastePanelButton") {
        cfg.desktop.show_paste_panel_button = v;
    }
    if let Some(v) = get_string(map, "pastePanelButtonSize") {
        cfg.desktop.paste_panel_button_size = PastePanelButtonSize::from_str_lenient(v);
    }

    // Platform config
    if let Some(v) = get_bool(map, "showDockIcon") {
        cfg.platform.macos.show_dock_icon = v;
    }
    if let Some(v) = get_bool(map, "legacySoftwareCompatibility") {
        cfg.platform.windows.legacy_software_compatibility = v;
    }
    if let Some(v) = get_bool(map, "searchWindowCoverTaskbar") {
        cfg.platform.windows.search_window_cover_taskbar = v;
    }
    if let Some(v) = get_bool(map, "enableAutoPullPasteboard") {
        cfg.platform.ios.enable_auto_pull_pasteboard = v;
    }
    if let Some(v) = get_bool(map, "showUsageTipsEntry") {
        cfg.platform.ios.show_usage_tips_entry = v;
    }

    // Runtime state split
    if let Some(v) = get_i64(map, "lastPasteboardChangeCount") {
        state.last_pasteboard_change_count = v;
    }
    if let Some(v) = get_string(map, "lastSeenChangelogVersion") {
        state.last_seen_changelog_version = v.to_owned();
    }
    if let Some(v) = get_bool(map, "showGrantAccessibility") {
        state.platform.macos.show_grant_accessibility = v;
    }
    if let Some(v) = get_bool(map, "showInstallCliPrompt") {
        state.platform.macos.show_install_cli_prompt = v;
    }
    if let Some(v) = get_string(map, "networkBlockingDismissedFingerprint") {
        state
            .platform
            .windows
            .network_blocking_dismissed_fingerprint = v.to_owned();
    }
    if let Some(v) = get_string(map, "linuxRemoteDesktopRestoreToken") {
        state.platform.linux.remote_desktop_restore_token = v.to_owned();
    }
    if let Some(v) = get_bool(map, "showShareSyncTip") {
        state.platform.ios.show_share_sync_tip = v;
    }

    // Preserve unknown legacy keys at root level (excluding appInstanceId, which lives in
    // .metadata). Any unknown key colliding with a v2 reserved root key (e.g. `schemaVersion`,
    // `general`) is isolated in a non-colliding namespace so serialization can never overwrite
    // typed v2 fields.
    let mut conflicting_legacy = Map::new();
    for (k, v) in map {
        if KNOWN_LEGACY_KEYS.contains(&k.as_str()) {
            continue;
        }
        if V2_RESERVED_ROOT_KEYS.contains(&k.as_str()) {
            conflicting_legacy.insert(k.clone(), v.clone());
        } else {
            cfg.extra.insert(k.clone(), v.clone());
        }
    }
    if !conflicting_legacy.is_empty() {
        let target_key = if !cfg.extra.contains_key("legacyConflictingKeys") {
            "legacyConflictingKeys".to_owned()
        } else {
            let mut suffix = 1u32;
            loop {
                let candidate = format!("legacyConflictingKeys_{suffix}");
                if !cfg.extra.contains_key(&candidate) {
                    break candidate;
                }
                suffix += 1;
            }
        };
        cfg.extra
            .insert(target_key, Value::Object(conflicting_legacy));
    }

    // Confirm the migrated config and state round-trip cleanly through the v2/v1 decoders before
    // returning so migration can never emit an unreadable payload.
    let encoded_cfg = encode_app_config_value(&cfg)?;
    decode_app_config_value(encoded_cfg)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let encoded_state = encode_app_state_value(&state)?;
    decode_app_state_value(encoded_state)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    Ok((cfg, state))
}

/// Loads `config.json` and `state.json` for the single-instance owner, migrating once from
/// legacy `appConfig.json` when `config.json` (and its `.bak`) do not yet exist.
///
/// Legacy `appConfig.json` is left untouched on disk (read-only) for rollback safety. Transient
/// I/O errors reading `config.json`, `state.json`, or `appConfig.json` propagate to the caller so
/// services never start with default settings and permanently skip migration.
pub fn load_or_migrate_owner(user_dir: &Path) -> io::Result<(AppConfig, AppState)> {
    let config_store = JsonConfigStore::for_user_dir(user_dir);
    let state_store = JsonStateStore::for_user_dir(user_dir);

    if config_store.exists() {
        let cfg = config_store.load()?;
        let state = state_store.load()?;
        return Ok((cfg, state));
    }

    let legacy_persist = OneFilePersist::new(user_dir.join(LEGACY_CONFIG_FILE_NAME));
    match legacy_persist.read::<Value>() {
        Ok(Some(legacy_val)) => match migrate_legacy_value(&legacy_val) {
            Ok((migrated_cfg, migrated_state)) => {
                // Persist state.json before config.json so config.json acts as the atomic
                // migration commit marker: if the process crashes between the two writes,
                // the next launch sees config.json missing, preserves the already-written
                // state.json, and completes writing config.json.
                let final_state = if state_store.exists() {
                    state_store.load()?
                } else {
                    state_store.save(&migrated_state)?;
                    migrated_state
                };
                config_store.save(&migrated_cfg)?;
                tracing::info!(
                    "Migrated legacy {} to {} and {} (kept legacy file read-only)",
                    legacy_persist.path().display(),
                    config_store.path().display(),
                    state_store.path().display()
                );
                Ok((migrated_cfg, final_state))
            }
            Err(err) => {
                tracing::error!(
                    "legacy app config {} could not be migrated ({err}); keeping legacy file untouched and initializing defaults",
                    legacy_persist.path().display()
                );
                let defaults = AppConfig::default();
                config_store.save(&defaults)?;
                let state = state_store.load()?;
                Ok((defaults, state))
            }
        },
        Ok(None) => {
            let state = state_store.load()?;
            Ok((AppConfig::default(), state))
        }
        Err(ReadError::Io(e)) => {
            tracing::error!(
                "failed to read legacy app config {} ({e}); aborting owner startup so migration is not skipped",
                legacy_persist.path().display()
            );
            Err(e)
        }
        Err(ReadError::Corrupt(e)) => {
            tracing::error!(
                "legacy app config {} is corrupt ({e}); keeping legacy file untouched and initializing clean {}",
                legacy_persist.path().display(),
                config_store.path().display()
            );
            let defaults = AppConfig::default();
            config_store.save(&defaults)?;
            let state = state_store.load()?;
            Ok((defaults, state))
        }
    }
}

/// Reads `(AppConfig, AppState)` without modifying disk or quarantining corrupt files.
///
/// Falls back to in-memory legacy `appConfig.json` migration when `config.json` has not been
/// created yet (for example, a short-lived CLI invocation prior to first v3 GUI launch).
pub fn load_readonly(user_dir: &Path) -> (AppConfig, AppState) {
    let config_store = JsonConfigStore::for_user_dir(user_dir);
    let state_store = JsonStateStore::for_user_dir(user_dir);

    if config_store.exists() {
        return (config_store.load_readonly(), state_store.load_readonly());
    }

    let legacy_persist = OneFilePersist::new(user_dir.join(LEGACY_CONFIG_FILE_NAME));
    if legacy_persist.exists() {
        match legacy_persist.read::<Value>() {
            Ok(Some(legacy_val)) => match migrate_legacy_value(&legacy_val) {
                Ok((cfg, legacy_state)) => {
                    let state = if state_store.exists() {
                        state_store.load_readonly()
                    } else {
                        legacy_state
                    };
                    return (cfg, state);
                }
                Err(err) => {
                    tracing::error!(
                        "failed to decode legacy app config {} ({err}); using defaults without modifying disk",
                        legacy_persist.path().display()
                    );
                }
            },
            Ok(None) => {}
            Err(e) => {
                tracing::error!(
                    "failed to read legacy app config {} ({e:?}); using defaults without modifying disk",
                    legacy_persist.path().display()
                );
            }
        }
    }

    (AppConfig::default(), state_store.load_readonly())
}

fn get_bool(map: &Map<String, Value>, key: &str) -> Option<bool> {
    map.get(key).and_then(Value::as_bool)
}

fn get_i64(map: &Map<String, Value>, key: &str) -> Option<i64> {
    map.get(key).and_then(Value::as_i64)
}

fn get_i32(map: &Map<String, Value>, key: &str) -> Option<i32> {
    get_i64(map, key).and_then(|v| i32::try_from(v).ok())
}

fn get_string<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}

fn get_string_list(map: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let val = map.get(key)?;
    match val {
        Value::String(raw) => serde_json::from_str::<Vec<String>>(raw)
            .ok()
            .or(Some(Vec::new())),
        Value::Array(_) => serde_json::from_value::<Vec<String>>(val.clone())
            .ok()
            .or(Some(Vec::new())),
        _ => Some(Vec::new()),
    }
}

fn get_blacklist(map: &Map<String, Value>, key: &str) -> Option<Vec<BlacklistEntry>> {
    let val = map.get(key)?;
    match val {
        Value::String(raw) => serde_json::from_str::<Vec<BlacklistEntry>>(raw)
            .ok()
            .or(Some(Vec::new())),
        Value::Array(_) => serde_json::from_value::<Vec<BlacklistEntry>>(val.clone())
            .ok()
            .or(Some(Vec::new())),
        _ => Some(Vec::new()),
    }
}
