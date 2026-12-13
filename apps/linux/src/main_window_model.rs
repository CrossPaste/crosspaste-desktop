//! Pure-Rust Main Window metrics, router, URL builders, changelog parser, share platforms,
//! shortcut key capture helpers, and QR bitmap rendering matching Kotlin Desktop 1:1.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crosspaste_ui_core::layout_metrics as core_metrics;
use crosspaste_ui_core::{
    ChangelogEntry, CliSymlinkState, ExportRequest, ImportResult, NotificationCenterSnapshot,
    NotificationMessageType, PairedDeviceViewModel, PairingRole, PairingSessionState,
    PairingSessionViewModel, PasteKind, PluginItemViewModel, SettingsSnapshot, ShortcutAction,
    ShortcutKeyViewModel, format_storage_bytes, is_valid_ipv4, is_valid_port,
};
use qrcodegen::{QrCode, QrCodeEcc};

use crate::icons::CrossPasteIcon;
use crate::layout_metrics::MonitorGeometry;

/// Exact 1:1 Main Window geometry constants matching Kotlin `DesktopAppSize.kt`,
/// `CrossPasteMainWindowContent.kt`, and `MainWindow.kt`.
pub struct MainWindowMetrics;

impl MainWindowMetrics {
    pub const DEFAULT_WIDTH: i32 = core_metrics::MAIN_WINDOW_DEFAULT_WIDTH as i32;
    pub const DEFAULT_HEIGHT: i32 = core_metrics::MAIN_WINDOW_DEFAULT_HEIGHT as i32;
    pub const SIDEBAR_WIDTH: i32 = core_metrics::MAIN_WINDOW_SIDEBAR_WIDTH as i32;
    pub const DIVIDER_WIDTH: i32 = core_metrics::MAIN_WINDOW_DIVIDER_WIDTH as i32;
    pub const CONTENT_WIDTH: i32 = core_metrics::MAIN_WINDOW_CONTENT_WIDTH as i32;
    pub const WINDOW_DECORATION_HEIGHT: i32 = core_metrics::MAIN_WINDOW_DECORATION_HEIGHT as i32;
    pub const CLAMP_MARGIN: i32 = core_metrics::MAIN_WINDOW_CLAMP_MARGIN as i32;
    pub const MIN_USABLE_HEIGHT_FOR_CLAMP: i32 =
        core_metrics::MAIN_WINDOW_MIN_USABLE_HEIGHT_FOR_CLAMP as i32;

    /// Clamps window height to `min(700, usable_height - 32)` when `usable_height >= 200`.
    /// Width stays fixed at `600` (the two-column layout does not reflow).
    pub fn clamped_logical_size(usable_height: i32) -> (i32, i32) {
        let size = core_metrics::main_window_clamped_logical_size(f64::from(usable_height));
        (size.width.round() as i32, size.height.round() as i32)
    }
}

/// Distinguishes local user opens from remote/system wakeups (such as `/sync/showPairingCode`
/// or incoming Pairing v3 acceptor sessions) so only local user gestures arm the Pairing v3
/// acceptance window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainWindowTrigger {
    User,
    System,
}

/// Routes rendered inside the `440 px` Main Window content pane, mirroring Kotlin `DesktopRoute.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MainWindowRoute {
    // Primary sidebar group
    Devices,
    PairingCode,
    Settings,
    Extension,

    // Secondary sidebar group
    ImportData,
    ExportData,
    ShortcutKeys,
    Share,
    About,
    ChangeLog,

    // Devices sub-pages
    DeviceDetail,
    NearbyDeviceDetail,

    // Settings sub-pages
    AppearanceSettings,
    PasteboardSettings,
    SourceControl,
    NetworkSettings,
    StorageSettings,

    // Extension sub-pages
    McpSettings,
    OcrSettings,
    CliTool,
    Plugins,

    // Top bar utility route
    NotificationCenter,
}

impl MainWindowRoute {
    /// Fluent i18n key for the route title shown in `WindowDecoration`.
    pub const fn title_key(self) -> &'static str {
        match self {
            Self::Devices => "devices",
            Self::PairingCode => "pairing_code",
            Self::Settings => "settings",
            Self::Extension => "extension",
            Self::ImportData => "import",
            Self::ExportData => "export",
            Self::ShortcutKeys => "shortcut_keys",
            Self::Share => "share",
            Self::About => "about",
            Self::ChangeLog => "change_log",
            Self::DeviceDetail => "device_detail",
            Self::NearbyDeviceDetail => "nearby_device_detail",
            Self::AppearanceSettings => "appearance_settings",
            Self::PasteboardSettings => "pasteboard_settings",
            Self::SourceControl => "source_control_settings",
            Self::NetworkSettings => "network_settings",
            Self::StorageSettings => "storage_settings",
            Self::McpSettings => "mcp_settings",
            Self::OcrSettings => "ocr_settings",
            Self::CliTool => "command_line",
            Self::Plugins => "plugins",
            Self::NotificationCenter => "notification_center",
        }
    }

    /// Root sidebar destination highlighted for this route (mirrors Kotlin `getRootRouteName`).
    pub const fn sidebar_root(self) -> Self {
        match self {
            Self::DeviceDetail | Self::NearbyDeviceDetail => Self::Devices,
            Self::AppearanceSettings
            | Self::PasteboardSettings
            | Self::SourceControl
            | Self::NetworkSettings
            | Self::StorageSettings => Self::Settings,
            Self::McpSettings | Self::OcrSettings | Self::CliTool | Self::Plugins => {
                Self::Extension
            }
            other => other,
        }
    }
}

/// One entry in the Main Window navigation back-stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainWindowRouteEntry {
    pub route: MainWindowRoute,
    pub parameter: Option<String>,
}

/// Navigation stack state for the Main Window content pane (mirrors Kotlin `NavigationManager`).
#[derive(Debug, Clone)]
pub struct MainWindowRouter {
    stack: Vec<MainWindowRouteEntry>,
}

impl Default for MainWindowRouter {
    fn default() -> Self {
        Self::new(MainWindowRoute::Devices)
    }
}

impl MainWindowRouter {
    pub fn new(initial: MainWindowRoute) -> Self {
        Self {
            stack: vec![MainWindowRouteEntry {
                route: initial,
                parameter: None,
            }],
        }
    }

    pub fn current(&self) -> &MainWindowRouteEntry {
        self.stack
            .last()
            .expect("MainWindowRouter stack is never empty")
    }

    pub fn current_route(&self) -> MainWindowRoute {
        self.current().route
    }

    pub fn current_parameter(&self) -> Option<&str> {
        self.current().parameter.as_deref()
    }

    pub fn can_navigate_back(&self) -> bool {
        self.stack.len() > 1
    }

    /// Sidebar destination highlighted for the active stack. Matches Kotlin `MainMenuView.kt`:
    /// when `NotificationCenter` is on top of the stack, keep highlighting the previous route's
    /// sidebar root.
    pub fn highlighted_sidebar_root(&self) -> MainWindowRoute {
        if self.current_route() == MainWindowRoute::NotificationCenter && self.stack.len() >= 2 {
            self.stack[self.stack.len() - 2].route.sidebar_root()
        } else {
            self.current_route().sidebar_root()
        }
    }

    /// Pushes a sub-route onto the back stack if it differs from the current top entry.
    /// Returns `true` when the active entry changed.
    pub fn navigate(&mut self, route: MainWindowRoute, parameter: Option<String>) -> bool {
        let next = MainWindowRouteEntry { route, parameter };
        if self.current() == &next {
            return false;
        }
        self.stack.push(next);
        true
    }

    /// Replaces the entire back stack with a single root entry.
    /// Returns `true` when the active entry changed.
    pub fn navigate_and_clear_stack(
        &mut self,
        route: MainWindowRoute,
        parameter: Option<String>,
    ) -> bool {
        let next = MainWindowRouteEntry { route, parameter };
        if self.stack.len() == 1 && self.stack[0] == next {
            return false;
        }
        self.stack.clear();
        self.stack.push(next);
        true
    }

    /// Pops the top route if possible. Returns `true` if navigation moved back.
    pub fn navigate_back(&mut self) -> bool {
        if self.stack.len() <= 1 {
            return false;
        }
        self.stack.pop();
        true
    }
}

/// Locale-aware CrossPaste website URL builder matching Kotlin `CrossPasteWebService.kt`.
pub struct CrossPasteWebUrl;

impl CrossPasteWebUrl {
    pub const HOME_URL: &'static str = core_metrics::CROSSPASTE_HOME_URL;
    pub const GITHUB_URL: &'static str = "https://github.com/CrossPaste";
    pub const TWITTER_URL: &'static str = "https://x.com/CrossPaste";
    pub const ISSUE_TRACKER_URL: &'static str =
        "https://github.com/CrossPaste/crosspaste-desktop/issues";
    pub const SUPPORT_EMAIL: &'static str = "support@crosspaste.com";

    /// Maps `zh` -> `/`, `ja` -> `/ja/`, `es` -> `/es/`, and all other locales to `/en/`.
    pub fn web_url(locale_code: &str, path: &str) -> String {
        core_metrics::crosspaste_web_url(locale_code, path)
    }

    pub fn tutorial_url(locale_code: &str) -> String {
        core_metrics::crosspaste_tutorial_url(locale_code)
    }

    pub fn faq_url(locale_code: &str) -> String {
        core_metrics::crosspaste_faq_url(locale_code)
    }

    pub fn download_url(locale_code: &str) -> String {
        core_metrics::crosspaste_download_url(locale_code)
    }

    pub fn support_mailto_url() -> String {
        format!("mailto:{}", Self::SUPPORT_EMAIL)
    }
}

/// Inline markdown segment parsed from a bundled changelog line (matching Kotlin `ChangeLogContentView.kt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangelogInlineSegment {
    Text(String),
    Bold(String),
    Link { url: String, display: String },
}

const TRAILING_URL_PUNCTUATION: &[char] = &['.', ',', ';', ':', ')', ']', '。', '，', '）'];

/// Parses `**bold**` spans and bare `http(s)://...` URLs from a changelog line.
pub fn parse_changelog_inline(text: &str) -> Vec<ChangelogInlineSegment> {
    if text.is_empty() {
        return Vec::new();
    }

    let mut result = Vec::new();
    let mut cursor = 0;

    while cursor < text.len() {
        let Some(rel_start) = text[cursor..].find("**") else {
            append_linkified(&text[cursor..], &mut result);
            break;
        };
        let start = cursor + rel_start;
        if start > cursor {
            append_linkified(&text[cursor..start], &mut result);
        }

        let after_start = start + 2;
        let Some(rel_end) = text[after_start..].find("**") else {
            append_linkified(&text[start..], &mut result);
            break;
        };
        let end = after_start + rel_end;
        let bold_text = &text[after_start..end];
        if !bold_text.is_empty() {
            result.push(ChangelogInlineSegment::Bold(bold_text.to_owned()));
        }
        cursor = end + 2;
    }

    result
}

fn append_text(value: &str, out: &mut Vec<ChangelogInlineSegment>) {
    if value.is_empty() {
        return;
    }
    if let Some(ChangelogInlineSegment::Text(prev)) = out.last_mut() {
        prev.push_str(value);
    } else {
        out.push(ChangelogInlineSegment::Text(value.to_owned()));
    }
}

fn append_linkified(text: &str, out: &mut Vec<ChangelogInlineSegment>) {
    let mut cursor = 0;
    while cursor < text.len() {
        let rest = &text[cursor..];
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let rel_idx = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => {
                append_text(rest, out);
                return;
            }
        };

        let start = cursor + rel_idx;
        if start > cursor {
            append_text(&text[cursor..start], out);
        }

        let url_tail = &text[start..];
        let end_rel = url_tail.find(char::is_whitespace).unwrap_or(url_tail.len());
        let raw_match = &url_tail[..end_rel];
        let trimmed = raw_match.trim_end_matches(TRAILING_URL_PUNCTUATION);
        let suffix = &raw_match[trimmed.len()..];

        if !trimmed.is_empty() {
            out.push(ChangelogInlineSegment::Link {
                url: trimmed.to_owned(),
                display: trimmed.to_owned(),
            });
        }
        if !suffix.is_empty() {
            append_text(suffix, out);
        }

        cursor = start + end_rel;
    }
}

/// Structural line classification for changelog markdown bodies matching Kotlin
/// `ChangeLogContentView.kt`, macOS `ChangeLogView.swift`, and Windows `ChangeLogPageView.cs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangelogLineKind {
    Blank,
    Heading(String),
    Bullet(String),
    Body(String),
}

pub fn parse_changelog_line(line: &str) -> ChangelogLineKind {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        ChangelogLineKind::Blank
    } else if let Some(rest) = trimmed.strip_prefix("## ") {
        ChangelogLineKind::Heading(rest.trim().to_owned())
    } else if let Some(rest) = trimmed.strip_prefix("- ") {
        ChangelogLineKind::Bullet(rest.trim().to_owned())
    } else {
        ChangelogLineKind::Body(trimmed.to_owned())
    }
}

/// Selects the primary (current-version) changelog entry and remaining historical entries,
/// matching Kotlin `ChangeLogContentView.kt`.
pub fn select_changelog_entries(
    entries: &[ChangelogEntry],
    current_version: &str,
) -> (Option<ChangelogEntry>, Vec<ChangelogEntry>) {
    if entries.is_empty() {
        return (None, Vec::new());
    }
    let primary_idx = entries
        .iter()
        .position(|e| e.version == current_version)
        .unwrap_or(0);
    let primary = entries[primary_idx].clone();
    let remaining = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            if i != primary_idx {
                Some(e.clone())
            } else {
                None
            }
        })
        .collect();
    (Some(primary), remaining)
}

/// Built-in MCP Server endpoint & port validation helpers matching Kotlin `McpContentView.kt`.
pub struct McpExtensionConfig;

impl McpExtensionConfig {
    pub const DEFAULT_PORT: u16 = 13130;
    pub const MIN_PORT: u16 = 1024;
    pub const MAX_PORT: u16 = 65535;
    pub const HTTP_PATH: &'static str = "/mcp";

    pub fn resolve_port(raw_port: u16) -> u16 {
        if raw_port >= Self::MIN_PORT {
            raw_port
        } else {
            Self::DEFAULT_PORT
        }
    }

    pub fn endpoint_url(port: u16) -> String {
        format!(
            "http://127.0.0.1:{}{}",
            Self::resolve_port(port),
            Self::HTTP_PATH
        )
    }

    pub fn claude_command(port: u16) -> String {
        format!(
            "claude mcp add --transport http crosspaste {}",
            Self::endpoint_url(port)
        )
    }

    pub fn parse_valid_port(raw: &str) -> Option<u16> {
        let parsed: u16 = raw.trim().parse().ok()?;
        (parsed >= Self::MIN_PORT).then_some(parsed)
    }
}

/// Validation helpers for the Extensions Proxy section matching Kotlin `ProxySection.kt`.
pub struct ProxySettingsHelper;

impl ProxySettingsHelper {
    pub fn validate_manual_proxy(raw_host: &str, raw_port: &str) -> Option<(String, String)> {
        let host = raw_host.trim();
        let port = raw_port.trim();
        if host.is_empty()
            || host.contains(char::is_whitespace)
            || host.contains('/')
            || host.contains('@')
            || host.contains(':')
        {
            return None;
        }
        if !crosspaste_ui_core::is_valid_proxy_port(port) {
            return None;
        }
        Some((host.to_owned(), port.to_owned()))
    }
}

/// CLI tool status presentation helpers matching macOS `CliToolView` & Windows `CliToolPresentation`.
pub struct CliToolPresentation;

impl CliToolPresentation {
    pub fn title_key(state: CliSymlinkState) -> &'static str {
        match state {
            CliSymlinkState::Probing
            | CliSymlinkState::BinaryMissing
            | CliSymlinkState::ExternallyManaged => "command_line",
            CliSymlinkState::Installed
            | CliSymlinkState::NotInstalled
            | CliSymlinkState::NeedsRepair
            | CliSymlinkState::Translocated
            | CliSymlinkState::Conflict => "install_cli_tool",
        }
    }

    pub fn subtitle_key(state: CliSymlinkState, is_debug: bool) -> &'static str {
        match state {
            CliSymlinkState::Translocated => "cli_tool_translocated_desc",
            CliSymlinkState::Conflict => "cli_tool_conflict_desc",
            CliSymlinkState::ExternallyManaged => "cli_tool_external_desc",
            CliSymlinkState::BinaryMissing => {
                if is_debug {
                    "cli_binary_missing_dev_desc"
                } else {
                    "cli_binary_missing_desc"
                }
            }
            CliSymlinkState::NotInstalled
            | CliSymlinkState::NeedsRepair
            | CliSymlinkState::Installed
            | CliSymlinkState::Probing => "install_cli_tool_desc",
        }
    }

    pub fn is_actionable(state: CliSymlinkState) -> bool {
        matches!(
            state,
            CliSymlinkState::NotInstalled | CliSymlinkState::NeedsRepair
        )
    }

    pub fn action_key(state: CliSymlinkState) -> &'static str {
        if state == CliSymlinkState::NeedsRepair {
            "repair"
        } else {
            "install"
        }
    }
}

/// Formats the plugin identity metadata line shown in the enable-consent dialog, matching
/// Kotlin `PluginsContentView.kt`, macOS `PluginsExtensionView`, and Windows `PluginsModalOverlay`.
pub fn format_plugin_metadata_line(plugin: &PluginItemViewModel) -> String {
    let id_part = plugin.id.as_deref().unwrap_or(&plugin.directory_name);
    let version_part = plugin
        .version
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(|v| format!(" {v}"))
        .unwrap_or_default();
    let types_part = plugin.paste_types.join(", ");
    format!("{id_part}{version_part} · {types_part}")
}

/// Verifies whether a pending enable-consent plugin still matches the latest scanned manifest
/// (manifest drift guard matching macOS `PluginsExtensionView` & Windows `PluginsModalOverlay`).
pub fn plugin_consent_still_valid(
    pending: &PluginItemViewModel,
    updated_plugins: &[PluginItemViewModel],
) -> bool {
    updated_plugins.iter().any(|latest| {
        latest.directory_path == pending.directory_path
            && latest.id == pending.id
            && latest.version == pending.version
            && latest.paste_types == pending.paste_types
            && latest.hosts == pending.hosts
            && latest.toggleable
    })
}

/// Adds `code` to an ordered OCR language list if absent.
pub fn add_ocr_language(langs: &[String], code: &str) -> Vec<String> {
    let trimmed = code.trim();
    let mut next = langs.to_vec();
    if !trimmed.is_empty() && !next.iter().any(|existing| existing == trimmed) {
        next.push(trimmed.to_owned());
    }
    next
}

/// Removes `code` from an ordered OCR language list.
pub fn remove_ocr_language(langs: &[String], code: &str) -> Vec<String> {
    langs
        .iter()
        .filter(|l| l.as_str() != code)
        .cloned()
        .collect()
}

/// Moves an OCR language entry from `from` to `to`, clamping out-of-bounds operations safely.
pub fn move_ocr_language(langs: &[String], from: usize, to: usize) -> Vec<String> {
    if from >= langs.len() || to >= langs.len() || from == to {
        return langs.to_vec();
    }
    let mut next = langs.to_vec();
    let item = next.remove(from);
    next.insert(to, item);
    next
}

/// Relative-time refresh interval for the Notification Center matching macOS & Windows:
/// 1s when the newest notification is less than 60s old, otherwise 30s.
pub fn notification_relative_time_interval_ms(newest_created_at_ms: i64, now_ms: i64) -> u64 {
    if now_ms.saturating_sub(newest_created_at_ms) < 60_000 {
        1_000
    } else {
        30_000
    }
}

/// Returns `true` when `incoming` should replace `current` without regressing to an older
/// settings snapshot revision.
///
/// Strictly older revisions are rejected so out-of-order async save results never overwrite newer
/// subscribed settings snapshots.
pub fn should_apply_settings_snapshot(
    current: Option<&SettingsSnapshot>,
    incoming: &SettingsSnapshot,
) -> bool {
    match current {
        None => true,
        Some(cur) => incoming.revision >= cur.revision,
    }
}

/// Returns `true` when `incoming` should replace `current` without regressing to an older
/// Notification Center snapshot revision.
///
/// Same-revision snapshots are accepted when they transition `loaded` from `false` to `true` or
/// refresh localized relative times (`incoming.loaded || !current.loaded`), while strictly older
/// revisions are ignored.
pub fn should_apply_notification_snapshot(
    current: Option<&NotificationCenterSnapshot>,
    incoming: &NotificationCenterSnapshot,
) -> bool {
    let Some(cur) = current else {
        return true;
    };
    if incoming.revision > cur.revision {
        return true;
    }
    if incoming.revision == cur.revision {
        return incoming.loaded || !cur.loaded;
    }
    false
}

/// Serializes rapid OCR language list mutations (add / remove / reorder) onto a single latest
/// draft so consecutive clicks never overwrite each other across concurrent background saves.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OcrLanguageSaveQueue {
    /// Target value currently being persisted on a background thread.
    in_flight: Option<String>,
    /// Newer user-edited target queued while `in_flight` is still running.
    queued: Option<String>,
}

impl OcrLanguageSaveQueue {
    /// Returns the authoritative draft string if any save is in flight or queued, otherwise
    /// falls back to `persisted`.
    pub fn effective_language<'a>(&'a self, persisted: &'a str) -> &'a str {
        self.queued
            .as_deref()
            .or(self.in_flight.as_deref())
            .unwrap_or(persisted)
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some() || self.queued.is_some()
    }

    /// Records a new desired `ocr_language` value. Returns `Some(to_dispatch)` when a background
    /// save should be started immediately, or `None` if a save is already running (the new value
    /// will be dispatched automatically when the current save completes) or nothing changed.
    pub fn enqueue(&mut self, next: String, persisted: &str) -> Option<String> {
        if self.effective_language(persisted) == next {
            return None;
        }
        if self.in_flight.is_none() {
            self.in_flight = Some(next.clone());
            Some(next)
        } else {
            self.queued = Some(next);
            None
        }
    }

    /// Completes the current in-flight save. Returns `Some(next_to_dispatch)` if another edit was
    /// queued while saving, or `None` when idle. On error, clears any stale queue so UI reverts
    /// cleanly to the persisted snapshot.
    pub fn finish(&mut self, succeeded: bool) -> Option<String> {
        self.in_flight = None;
        if !succeeded {
            self.queued = None;
            return None;
        }
        if let Some(next) = self.queued.take() {
            self.in_flight = Some(next.clone());
            Some(next)
        } else {
            None
        }
    }
}

/// Delay between local-only clipboard copy and opening the external composer for share platforms
/// that require pasting the copied text (`Facebook`, `LinkedIn`, `Mail`), matching Kotlin/macOS/Windows.
pub const SHARE_COPY_BEFORE_OPEN_DELAY_MS: u64 = 2_000;

/// Share platform definition matching Kotlin `DesktopAppShareService.kt` (exact 8 platforms & colors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharePlatform {
    X,
    Weibo,
    Facebook,
    Reddit,
    LinkedIn,
    Telegram,
    Mail,
    Clipboard,
}

impl SharePlatform {
    pub const ALL: [Self; 8] = [
        Self::X,
        Self::Weibo,
        Self::Facebook,
        Self::Reddit,
        Self::LinkedIn,
        Self::Telegram,
        Self::Mail,
        Self::Clipboard,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::X => "X",
            Self::Weibo => "Weibo",
            Self::Facebook => "Facebook",
            Self::Reddit => "Reddit",
            Self::LinkedIn => "LinkedIn",
            Self::Telegram => "Telegram",
            Self::Mail => "Mail",
            Self::Clipboard => "Clipboard",
        }
    }

    pub const fn icon(self) -> CrossPasteIcon {
        match self {
            Self::X => CrossPasteIcon::BrandX,
            Self::Weibo => CrossPasteIcon::BrandWeibo,
            Self::Facebook => CrossPasteIcon::BrandFacebook,
            Self::Reddit => CrossPasteIcon::BrandReddit,
            Self::LinkedIn => CrossPasteIcon::BrandLinkedin,
            Self::Telegram => CrossPasteIcon::BrandTelegram,
            Self::Mail => CrossPasteIcon::CustomMail,
            Self::Clipboard => CrossPasteIcon::ContentPaste,
        }
    }

    /// Rounded tile background ARGB matching Kotlin `AppSharePlatform.ButtonPlatform()`,
    /// macOS `SharePlatform.badgeBackgroundARGB`, and Windows `SharePlatform`.
    pub const fn badge_background_argb(self) -> u32 {
        match self {
            Self::X => 0xFFF2_F2F2,
            Self::Weibo => 0xFFFD_ECEE,
            Self::Facebook => 0xFFE7_F3FF,
            Self::Reddit => 0xFFFF_E9E0,
            Self::LinkedIn => 0xFFF5_F5F5,
            Self::Telegram => 0xFFE9_F6FB,
            Self::Mail => 0xFFE8_F0FE,
            Self::Clipboard => 0xFFF1_F3F4,
        }
    }

    /// Explicit tint ARGB for monochrome symbolic icons (`None` preserves original colors for
    /// multicolor brand SVGs), matching macOS `SharePlatform.iconTintARGB`.
    pub const fn icon_tint_argb(self) -> Option<u32> {
        match self {
            Self::X => Some(0xFF00_0000),
            Self::Weibo | Self::Facebook | Self::Reddit | Self::LinkedIn | Self::Telegram => None,
            Self::Mail => Some(0xFF42_85F4),
            Self::Clipboard => Some(0xFF5F_6368),
        }
    }

    /// Platforms that copy `shareText` to the clipboard (`local_only = true`) and emit a
    /// `copy_successful` toast before opening the target app or web composer.
    pub const fn copies_before_opening(self) -> bool {
        matches!(
            self,
            Self::Facebook | Self::LinkedIn | Self::Mail | Self::Clipboard
        )
    }

    /// Localized error toast key and optional message body when opening the external share target
    /// fails, matching Kotlin `DesktopUISupport`, macOS `ShareService`, and Windows `ShareService`.
    pub fn open_failure_notification(self, target_url: &str) -> (&'static str, Option<String>) {
        if self == Self::Mail {
            ("failed_to_open_email_client", None)
        } else {
            ("failed_to_open_link", Some(target_url.to_owned()))
        }
    }

    /// Builds the external share URL for browser/email platforms (`None` for Clipboard),
    /// matching Kotlin `DesktopAppShareService.kt` and macOS `ShareService.shareURL`.
    pub fn build_url(self, title: &str, content: &str, download_url: &str) -> Option<String> {
        let share_text = format!("{content}\n{download_url}");
        let enc_text = percent_encode_query(&share_text);
        let enc_content = percent_encode_query(content);
        let enc_title = percent_encode_query(title);
        let enc_url = percent_encode_query(download_url);
        match self {
            Self::X => Some(format!("https://x.com/intent/post?text={enc_text}")),
            Self::Weibo => Some(format!(
                "https://service.weibo.com/share/share.php?title={enc_text}"
            )),
            Self::Facebook => Some(format!(
                "https://www.facebook.com/sharer/sharer.php?u={enc_url}"
            )),
            Self::Reddit => Some(format!(
                "https://www.reddit.com/submit?title={enc_title}&url={enc_url}"
            )),
            Self::LinkedIn => Some(format!(
                "https://www.linkedin.com/sharing/share-offsite/?mini=true&url={enc_url}"
            )),
            Self::Telegram => Some(format!(
                "https://t.me/share/url?url={enc_url}&text={enc_content}"
            )),
            Self::Mail => Some("mailto:".to_owned()),
            Self::Clipboard => None,
        }
    }
}

/// RFC 3986 percent-encoding for URL query values.
pub fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{byte:02X}");
            }
        }
    }
    out
}

/// Validates whether a captured shortcut key list is a legal binding matching Kotlin
/// `SetShortcutKeysDialog.kt`: either empty (clear), contains at least one modifier + one
/// non-modifier key, or is a single function key (`F1..F20`).
pub fn is_valid_shortcut_combination(keys: &[ShortcutKeyViewModel]) -> bool {
    if keys.is_empty() {
        return true;
    }
    let modifier_count = keys.iter().filter(|k| k.is_modifier).count();
    let regular_count = keys.len() - modifier_count;
    if regular_count == 0 {
        return false;
    }
    if modifier_count > 0 {
        return true;
    }
    regular_count == 1 && is_function_key_label(&keys[0].label)
}

fn is_function_key_label(label: &str) -> bool {
    let Some(rest) = label.strip_prefix('F') else {
        return false;
    };
    rest.parse::<u8>().is_ok_and(|n| (1..=20).contains(&n))
}

/// Maps a GTK `gdk::Key` name/symbol into its corresponding catalog label in `linux_key_catalog`.
pub fn gdk_key_to_catalog_label(key: gtk4::gdk::Key) -> Option<&'static str> {
    use gtk4::gdk::Key;
    match key {
        Key::Return | Key::KP_Enter => Some("Enter"),
        Key::Escape => Some("Esc"),
        Key::Delete | Key::KP_Delete => Some("Delete"),
        Key::BackSpace => Some("⌫"),
        Key::Tab | Key::ISO_Left_Tab => Some("Tab"),
        Key::space | Key::KP_Space => Some("Space"),
        Key::grave | Key::asciitilde => Some("`"),
        Key::Up | Key::KP_Up => Some("↑"),
        Key::Down | Key::KP_Down => Some("↓"),
        Key::Left | Key::KP_Left => Some("←"),
        Key::Right | Key::KP_Right => Some("→"),
        Key::Control_L | Key::Control_R => Some("Ctrl"),
        Key::Alt_L | Key::Alt_R => Some("Alt"),
        Key::Shift_L | Key::Shift_R => Some("Shift"),
        Key::Super_L | Key::Super_R | Key::Meta_L | Key::Meta_R => Some("Super"),
        Key::comma | Key::less => Some(","),
        Key::period | Key::greater => Some("."),
        Key::slash | Key::question => Some("/"),
        Key::semicolon | Key::colon => Some(";"),
        Key::apostrophe | Key::quotedbl => Some("'"),
        Key::bracketleft | Key::braceleft => Some("["),
        Key::bracketright | Key::braceright => Some("]"),
        Key::backslash | Key::bar => Some("\\"),
        Key::equal | Key::plus => Some("="),
        Key::minus | Key::underscore => Some("-"),
        Key::F1 => Some("F1"),
        Key::F2 => Some("F2"),
        Key::F3 => Some("F3"),
        Key::F4 => Some("F4"),
        Key::F5 => Some("F5"),
        Key::F6 => Some("F6"),
        Key::F7 => Some("F7"),
        Key::F8 => Some("F8"),
        Key::F9 => Some("F9"),
        Key::F10 => Some("F10"),
        Key::F11 => Some("F11"),
        Key::F12 => Some("F12"),
        Key::F13 => Some("F13"),
        Key::F14 => Some("F14"),
        Key::F15 => Some("F15"),
        Key::F16 => Some("F16"),
        Key::F17 => Some("F17"),
        Key::F18 => Some("F18"),
        Key::F19 => Some("F19"),
        Key::F20 => Some("F20"),
        Key::a | Key::A => Some("A"),
        Key::b | Key::B => Some("B"),
        Key::c | Key::C => Some("C"),
        Key::d | Key::D => Some("D"),
        Key::e | Key::E => Some("E"),
        Key::f | Key::F => Some("F"),
        Key::g | Key::G => Some("G"),
        Key::h | Key::H => Some("H"),
        Key::i | Key::I => Some("I"),
        Key::j | Key::J => Some("J"),
        Key::k | Key::K => Some("K"),
        Key::l | Key::L => Some("L"),
        Key::m | Key::M => Some("M"),
        Key::n | Key::N => Some("N"),
        Key::o | Key::O => Some("O"),
        Key::p | Key::P => Some("P"),
        Key::q | Key::Q => Some("Q"),
        Key::r | Key::R => Some("R"),
        Key::s | Key::S => Some("S"),
        Key::t | Key::T => Some("T"),
        Key::u | Key::U => Some("U"),
        Key::v | Key::V => Some("V"),
        Key::w | Key::W => Some("W"),
        Key::x | Key::X => Some("X"),
        Key::y | Key::Y => Some("Y"),
        Key::z | Key::Z => Some("Z"),
        Key::_0 | Key::parenright => Some("0"),
        Key::_1 | Key::exclam => Some("1"),
        Key::_2 | Key::at => Some("2"),
        Key::_3 | Key::numbersign => Some("3"),
        Key::_4 | Key::dollar => Some("4"),
        Key::_5 | Key::percent => Some("5"),
        Key::_6 | Key::asciicircum => Some("6"),
        Key::_7 | Key::ampersand => Some("7"),
        Key::_8 | Key::asterisk => Some("8"),
        Key::_9 | Key::parenleft => Some("9"),
        _ => None,
    }
}

/// Captures a normalized list of `ShortcutKeyViewModel` from a GTK key press + modifier mask.
pub fn capture_shortcut_keys(
    key: gtk4::gdk::Key,
    modifiers: gtk4::gdk::ModifierType,
    catalog: &[ShortcutKeyViewModel],
) -> Vec<ShortcutKeyViewModel> {
    let find_label = |label: &str| catalog.iter().find(|k| k.label == label).cloned();
    let mut keys = Vec::new();
    let mut push_unique = |spec: ShortcutKeyViewModel| {
        if !keys
            .iter()
            .any(|k: &ShortcutKeyViewModel| k.code == spec.code)
        {
            keys.push(spec);
        }
    };

    if modifiers.contains(gtk4::gdk::ModifierType::CONTROL_MASK)
        && let Some(k) = find_label("Ctrl")
    {
        push_unique(k);
    }
    if modifiers.contains(gtk4::gdk::ModifierType::ALT_MASK)
        && let Some(k) = find_label("Alt")
    {
        push_unique(k);
    }
    if modifiers.contains(gtk4::gdk::ModifierType::SHIFT_MASK)
        && let Some(k) = find_label("Shift")
    {
        push_unique(k);
    }
    if (modifiers.contains(gtk4::gdk::ModifierType::SUPER_MASK)
        || modifiers.contains(gtk4::gdk::ModifierType::META_MASK))
        && let Some(k) = find_label("Super")
    {
        push_unique(k);
    }

    if let Some(label) = gdk_key_to_catalog_label(key)
        && let Some(k) = find_label(label)
    {
        push_unique(k);
    }

    keys
}

/// Canonical groups for `ShortcutKeysContentView.kt`.
pub const SHORTCUT_PASTE_ACTIONS: [ShortcutAction; 4] = [
    ShortcutAction::PastePlainText,
    ShortcutAction::PastePrimaryType,
    ShortcutAction::PasteLocalLast,
    ShortcutAction::PasteRemoteLast,
];

pub const SHORTCUT_WINDOW_ACTIONS: [ShortcutAction; 4] = [
    ShortcutAction::ShowMain,
    ShortcutAction::ShowSearch,
    ShortcutAction::ShowPastePanel,
    ShortcutAction::HideWindow,
];

pub const SHORTCUT_QUICK_ACTIONS: [ShortcutAction; 2] = [
    ShortcutAction::TogglePasteboardMonitoring,
    ShortcutAction::ToggleEncrypt,
];

/// Crisp, integer-scaled RGBA8 QR code bitmap matching Kotlin `DesktopQRCodeImage.kt`
/// (pure white background, 4-module quiet zone, zero antialiasing).
#[derive(Debug, Clone)]
pub struct QrCodeRgba {
    pub width: i32,
    pub height: i32,
    pub module_count: i32,
    pub rgba: Vec<u8>,
}

/// Encodes `payload` into a pixel-aligned RGBA8 QR bitmap of `pixel_size × pixel_size`.
pub fn render_qr_code_rgba(payload: &str, pixel_size: i32, quiet_zone: i32) -> Option<QrCodeRgba> {
    if payload.is_empty() || pixel_size <= 0 || quiet_zone < 0 {
        return None;
    }
    let qr = QrCode::encode_text(payload, QrCodeEcc::Low).ok()?;
    let modules = qr.size();
    if modules <= 0 {
        return None;
    }

    let total_modules = modules + quiet_zone * 2;
    let scale = (pixel_size / total_modules).max(1);
    let draw_size = modules * scale;
    let pad = (pixel_size - draw_size) / 2;

    let size_usize = usize::try_from(pixel_size).ok()?;
    let byte_len = size_usize.checked_mul(size_usize)?.checked_mul(4)?;
    let mut rgba = vec![0xFFu8; byte_len];

    for my in 0..modules {
        for mx in 0..modules {
            if !qr.get_module(mx, my) {
                continue;
            }
            let x0 = (pad + mx * scale).max(0);
            let y0 = (pad + my * scale).max(0);
            let x1 = (pad + (mx + 1) * scale).min(pixel_size);
            let y1 = (pad + (my + 1) * scale).min(pixel_size);
            for py in y0..y1 {
                let row = (py as usize) * size_usize * 4;
                for px in x0..x1 {
                    let off = row + (px as usize) * 4;
                    rgba[off] = 0x00;
                    rgba[off + 1] = 0x00;
                    rgba[off + 2] = 0x00;
                    rgba[off + 3] = 0xFF;
                }
            }
        }
    }

    Some(QrCodeRgba {
        width: pixel_size,
        height: pixel_size,
        module_count: modules,
        rgba,
    })
}

/// Decides whether a new `show_pairing_code_seq` should wake up the Main Window.
///
/// The initial snapshot (`prev == None`) only records the baseline without spuriously opening the
/// window; any subsequent increase (including the very first `0 -> 1` remote request) wakes up.
pub fn should_wake_on_pairing_code_seq(prev: Option<u64>, next: u64) -> bool {
    prev.is_some_and(|p| next > p)
}

/// Classified action for files dropped onto the Main Window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MainWindowDropAction {
    ImportSingle(PathBuf),
    RejectImport,
    SyncFiles(Vec<PathBuf>),
}

/// Classifies dropped file paths:
/// - On the Import page, only a single `.data` archive is accepted; multi-file or non-`.data`
///   drops are rejected rather than synced to clipboard history.
/// - On other pages, a single `.data` archive routes to import, while all other drops sync all
///   dropped file paths.
pub fn classify_dropped_paths(
    paths: Vec<PathBuf>,
    on_import_route: bool,
) -> Option<MainWindowDropAction> {
    if paths.is_empty() {
        return None;
    }
    let is_single_data = paths.len() == 1
        && paths[0]
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("data"));

    if on_import_route {
        if is_single_data {
            return Some(MainWindowDropAction::ImportSingle(
                paths.into_iter().next().unwrap(),
            ));
        }
        return Some(MainWindowDropAction::RejectImport);
    }

    if is_single_data {
        return Some(MainWindowDropAction::ImportSingle(
            paths.into_iter().next().unwrap(),
        ));
    }

    Some(MainWindowDropAction::SyncFiles(paths))
}

/// Computes the usable logical height of `monitor`, intersecting with the X11 `_NET_WORKAREA`
/// rectangle (in X11 device pixels) when available so non-resizable windows never exceed the
/// monitor's workarea behind panels/taskbars.
pub fn effective_usable_logical_height(
    monitor: MonitorGeometry,
    x11_workarea_device: Option<(i32, i32, i32, i32)>,
) -> i32 {
    let scale = monitor.scale_factor.max(1);
    if let Some((wx, wy, ww, wh)) = x11_workarea_device
        && ww > 0
        && wh > 0
    {
        let (mx, my, mw, mh) = monitor.device_rect();
        let left = mx.max(wx);
        let top = my.max(wy);
        let right = mx.saturating_add(mw).min(wx.saturating_add(ww));
        let bottom = my.saturating_add(mh).min(wy.saturating_add(wh));
        if right > left && bottom > top {
            return (bottom - top) / scale;
        }
    }
    monitor.height
}

/// Resolves a persisted `font` configuration value (either a Kotlin-compatible `system:<encoded>`
/// URI or a plain font family name) into a clean font family name, or `None` for default/system
/// or unsupported URI schemes (`file:`, `resource:`, etc.).
pub fn resolve_font_family_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let candidate = if let Some((scheme, encoded)) = trimmed.split_once(':') {
        if !scheme.eq_ignore_ascii_case("system") {
            return None;
        }
        percent_decode_utf8(encoded).trim().to_owned()
    } else {
        trimmed.to_owned()
    };

    if candidate.is_empty()
        || candidate.eq_ignore_ascii_case("system")
        || candidate.eq_ignore_ascii_case("default")
        || candidate.chars().any(|c| c.is_control())
    {
        return None;
    }

    Some(candidate)
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Validates and formats a configured UI font family for GTK CSS (`"Font Name", sans-serif`).
/// Supports both Kotlin `system:` URIs (e.g. `system:DejaVu%20Sans%20Mono`) and plain font names.
pub fn format_css_font_family(font: &str) -> Option<String> {
    let family = resolve_font_family_name(font)?;
    let escaped = family.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{escaped}\", sans-serif"))
}

/// Encodes a system font family name into Kotlin's persisted `system:<encoded>` URI format.
/// Empty or `"System"` / `"Default"` values normalize to an empty string (system default).
pub fn encode_system_font_uri(family: &str) -> String {
    let trimmed = family.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("system")
        || trimmed.eq_ignore_ascii_case("default")
    {
        return String::new();
    }
    format!("system:{}", percent_encode_query(trimmed))
}

/// Formats a persisted `font` configuration value for display in the Appearance Font row.
pub fn font_display_name(raw: &str, system_label: &str) -> String {
    resolve_font_family_name(raw).unwrap_or_else(|| system_label.to_owned())
}

/// Formats the sync listener port matching Kotlin `NetworkSettingsContentView.kt`:
/// `port == 0` displays `unknown_label`, otherwise the decimal port number.
pub fn format_sync_port(port: u16, unknown_label: &str) -> String {
    if port == 0 {
        unknown_label.to_owned()
    } else {
        port.to_string()
    }
}

/// Pure numeric stepping & draft parsing rules matching Kotlin `Counter.kt` and macOS
/// `CounterControlLogic`.
pub fn counter_stepped_value(current: i64, delta: i64, min: i64, max: Option<i64>) -> Option<i64> {
    let next = current.checked_add(delta)?;
    if next < min {
        return None;
    }
    if let Some(upper) = max
        && next > upper
    {
        return None;
    }
    Some(next)
}

/// Parses an ASCII-digit integer string within `[min, max]` for `Counter` inputs.
pub fn counter_parse_value(raw: &str, min: i64, max: Option<i64>) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: i64 = trimmed.parse().ok()?;
    if parsed < min {
        return None;
    }
    if let Some(upper) = max
        && parsed > upper
    {
        return None;
    }
    Some(parsed)
}

/// Token identifying one asynchronous storage-statistics query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageStatsRequestToken {
    pub filter_generation: u64,
    pub request_id: u64,
    pub tagged_only: bool,
}

/// Tracks in-flight storage-statistics requests across `All` / `Tagged` filter switches and
/// periodic 5-second refreshes:
/// - Rejects stale responses from an earlier filter generation or mismatched filter.
/// - Prevents out-of-order responses within the same generation from overwriting newer results.
/// - Skips overlapping periodic refreshes while a query for the active filter is still running
///   so queries taking longer than 5 seconds still complete and update the UI.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StorageStatsRequestTracker {
    filter_generation: u64,
    next_request_id: u64,
    last_applied_request_id: u64,
    in_flight_for_current_filter: usize,
}

impl StorageStatsRequestTracker {
    /// Advances the filter generation so any in-flight responses from prior filters or earlier
    /// page visits are discarded on arrival.
    pub fn reset_generation(&mut self) {
        self.filter_generation = self.filter_generation.wrapping_add(1);
        self.last_applied_request_id = 0;
        self.in_flight_for_current_filter = 0;
    }

    /// Starts a new request if allowed. Periodic refreshes return `None` when a query for the
    /// current filter generation is already in flight.
    pub fn begin_request(
        &mut self,
        tagged_only: bool,
        is_periodic: bool,
    ) -> Option<StorageStatsRequestToken> {
        if is_periodic && self.in_flight_for_current_filter > 0 {
            return None;
        }
        self.next_request_id = self.next_request_id.wrapping_add(1);
        if self.next_request_id == 0 {
            self.next_request_id = 1;
        }
        self.in_flight_for_current_filter = self.in_flight_for_current_filter.saturating_add(1);
        Some(StorageStatsRequestToken {
            filter_generation: self.filter_generation,
            request_id: self.next_request_id,
            tagged_only,
        })
    }

    /// Records completion of a request and returns `true` only when its result should be applied.
    pub fn complete_request(
        &mut self,
        token: StorageStatsRequestToken,
        current_tagged_only: bool,
        succeeded: bool,
    ) -> bool {
        if token.filter_generation == self.filter_generation {
            self.in_flight_for_current_filter = self.in_flight_for_current_filter.saturating_sub(1);
        }
        if !succeeded
            || token.filter_generation != self.filter_generation
            || token.tagged_only != current_tagged_only
            || token.request_id <= self.last_applied_request_id
        {
            return false;
        }
        self.last_applied_request_id = token.request_id;
        true
    }

    pub const fn in_flight_count(&self) -> usize {
        self.in_flight_for_current_filter
    }
}

/// Computes the updated `(use_network_interfaces, enable_discovery)` pair when toggling one
/// network interface checkbox (1:1 with Kotlin `NetworkSettingsContentView.kt`).
pub fn compute_network_interface_toggle(
    current_interfaces: &[String],
    interface_name: &str,
    checked: bool,
) -> (Vec<String>, bool) {
    let mut next = current_interfaces.to_vec();
    if checked {
        if !next.iter().any(|n| n == interface_name) {
            next.push(interface_name.to_owned());
        }
    } else {
        next.retain(|n| n != interface_name);
    }
    let enable_discovery = !next.is_empty();
    (next, enable_discovery)
}

/// Computes the updated `(use_network_interfaces, enable_discovery)` pair when toggling the
/// discovery switch itself (1:1 with Kotlin `NetworkSettingsContentView.kt`).
pub fn compute_discovery_toggle(
    available_interfaces: &[String],
    enabled: bool,
) -> (Vec<String>, bool) {
    if enabled {
        let next = available_interfaces.first().cloned().into_iter().collect();
        (next, true)
    } else {
        (Vec::new(), false)
    }
}

/// Exact metrics matching Kotlin `TokenView.kt`, `TokenInputRow.kt`, and `DesktopAppSize.kt`.
pub struct TokenViewMetrics;

impl TokenViewMetrics {
    pub const CARD_WIDTH: i32 = 320;
    pub const CARD_CORNER_RADIUS: i32 = 16;
    pub const DIGIT_BOX_WIDTH: i32 = 36;
    pub const DIGIT_BOX_HEIGHT: i32 = 48;
    pub const DIGIT_BOX_CORNER_RADIUS: i32 = 12;
    pub const DIGIT_BOX_SPACING: i32 = 14;
    pub const PROGRESS_BAR_WIDTH_RATIO: f64 = 0.9;
    pub const PROGRESS_BAR_HEIGHT: i32 = 6;
    pub const TOP_OFFSET: i32 = 36;
}

/// Exact sizing and countdown helpers matching Kotlin `PairingCodeContentView.kt` and
/// `DesktopQRCodeImage.kt`.
pub struct PairingCodeMetrics;

impl PairingCodeMetrics {
    pub const QR_BITMAP_SIZE: i32 = 512;
    pub const QR_QUIET_ZONE_MODULES: i32 = 4;
    pub const QR_WIDTH_RATIO: f64 = 0.65;
    pub const QR_MIN_DISPLAY_SIZE: i32 = 120;
    pub const QR_MAX_DISPLAY_SIZE: i32 = 320;
    pub const QR_LIFETIME_SECONDS: i64 = 30;

    pub fn qr_display_size(available_width: i32) -> i32 {
        let scaled = ((available_width as f64) * Self::QR_WIDTH_RATIO).round() as i32;
        scaled.clamp(Self::QR_MIN_DISPLAY_SIZE, Self::QR_MAX_DISPLAY_SIZE)
    }

    /// Whole seconds remaining before the current QR payload expires, clamped to `0..=30`.
    /// Returns `30` while loading (`expires_at <= 0`) so the countdown never flashes `0`.
    pub fn qr_seconds_remaining(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
        if expires_at_ms <= 0 {
            return Self::QR_LIFETIME_SECONDS;
        }
        PairingTokenCardLogic::seconds_until(expires_at_ms, now_epoch_ms)
            .min(Self::QR_LIFETIME_SECONDS)
    }
}

/// Pure 1:1 helper logic ported from Kotlin `PairingV3TokenCards.kt`.
pub struct PairingTokenCardLogic;

impl PairingTokenCardLogic {
    pub const DEFAULT_PIN_LIFETIME_SECONDS: f64 = 30.0;
    pub const ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS: u64 = 150;

    pub fn is_self_dismissing(state: PairingSessionState) -> bool {
        matches!(
            state,
            PairingSessionState::Trusted | PairingSessionState::Cancelled
        )
    }

    /// Sessions that need a visible floating token card on the acceptor side.
    /// `TRUSTED` and `CANCELLED` auto-dismiss; `REJECTED` stays hidden without dismissing
    /// so the initiator's next request still receives `PAIRING_REJECTED`.
    pub fn visible_token_card_sessions(
        sessions: &[PairingSessionViewModel],
    ) -> Vec<PairingSessionViewModel> {
        sessions
            .iter()
            .filter(|s| {
                s.role == PairingRole::Acceptor
                    && !Self::is_self_dismissing(s.state)
                    && s.state != PairingSessionState::Rejected
            })
            .cloned()
            .collect()
    }

    pub fn self_dismissing_session_ids(sessions: &[PairingSessionViewModel]) -> Vec<String> {
        sessions
            .iter()
            .filter(|s| s.role == PairingRole::Acceptor && Self::is_self_dismissing(s.state))
            .map(|s| s.session_id.clone())
            .collect()
    }

    pub fn latest_initiator_session(
        sessions: &[PairingSessionViewModel],
        peer_app_instance_id: &str,
    ) -> Option<PairingSessionViewModel> {
        sessions
            .iter()
            .filter(|s| {
                s.role == PairingRole::Initiator && s.peer_app_instance_id == peer_app_instance_id
            })
            .max_by_key(|s| s.created_at)
            .cloned()
    }

    pub fn latest_active_initiator_session(
        sessions: &[PairingSessionViewModel],
        peer_app_instance_id: &str,
    ) -> Option<PairingSessionViewModel> {
        sessions
            .iter()
            .filter(|s| {
                s.role == PairingRole::Initiator
                    && s.peer_app_instance_id == peer_app_instance_id
                    && !s.state.is_terminal()
            })
            .max_by_key(|s| s.created_at)
            .cloned()
    }

    /// Rounded-up whole seconds remaining before `expires_at_ms`, clamped at `0`.
    pub fn seconds_until(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
        let diff = expires_at_ms - now_epoch_ms;
        if diff <= 0 { 0 } else { (diff + 999) / 1000 }
    }

    /// Draining progress bar fraction in `[0.0, 1.0]`.
    pub fn pin_progress(seconds_remaining: i64) -> f64 {
        ((seconds_remaining as f64) / Self::DEFAULT_PIN_LIFETIME_SECONDS).clamp(0.0, 1.0)
    }
}

/// Pure input sanitizers and validators for Devices modal forms (1:1 Kotlin/macOS/Windows).
pub struct DevicesInputValidation;

impl DevicesInputValidation {
    pub const PIN_LENGTH: usize = 6;
    pub const DEFAULT_PORT: &'static str = "13129";

    pub fn format_ip_input(raw: &str) -> String {
        raw.chars()
            .filter(|c| c.is_ascii_digit() || *c == '.')
            .take(15)
            .collect()
    }

    pub fn format_port_input(raw: &str) -> String {
        raw.chars().filter(char::is_ascii_digit).take(5).collect()
    }

    pub fn sanitize_pin_input(raw: &str) -> String {
        raw.chars()
            .filter(char::is_ascii_digit)
            .take(Self::PIN_LENGTH)
            .collect()
    }

    pub fn parse_valid_port(raw: &str) -> Option<u16> {
        let trimmed = raw.trim();
        if !is_valid_port(trimmed) {
            return None;
        }
        trimmed.parse::<u16>().ok()
    }

    pub fn is_valid_add_device_input(ip: &str, port: &str) -> bool {
        is_valid_ipv4(ip) && Self::parse_valid_port(port).is_some()
    }
}

/// Modal dialogs presented over the Main Window for device actions (1:1 with Kotlin/macOS/Windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveDevicesDialog {
    CurrentDevice,
    AddDevice,
    EditNote(PairedDeviceViewModel),
    RemoveDevice(PairedDeviceViewModel),
}

// ============================================================================
// Import / Export State Models & Wrap-Flow Layout Math
// (1:1 Kotlin `PasteExportContentView.kt`, `PasteImportContentView.kt`,
// `PasteImportSelection.kt`, macOS `StorageStore.swift`, Windows `StorageStore.cs`)
// ============================================================================

/// Ordered exportable paste types matching Kotlin `PasteType.TYPES`, macOS
/// `StorageStore.exportableKinds`, and Windows `StorageStore.ExportableKinds`.
pub const EXPORTABLE_PASTE_KINDS: [PasteKind; 7] = [
    PasteKind::Text,
    PasteKind::Url,
    PasteKind::Html,
    PasteKind::Rtf,
    PasteKind::Image,
    PasteKind::File,
    PasteKind::Color,
];

/// Fluent localization key for an exportable `PasteKind` chip label.
pub const fn export_kind_label_key(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text | PasteKind::Unknown => "text",
        PasteKind::Url => "link",
        PasteKind::Html => "html",
        PasteKind::Rtf => "rtf",
        PasteKind::Image => "image",
        PasteKind::File => "file",
        PasteKind::Color => "color",
    }
}

/// Shared icon for a `PasteKind` matching Kotlin `PasteTypeExt.kt` and Windows `IconForKind`.
pub const fn export_kind_icon(kind: PasteKind) -> CrossPasteIcon {
    match kind {
        PasteKind::Text | PasteKind::Unknown => CrossPasteIcon::Title,
        PasteKind::Url => CrossPasteIcon::Link,
        PasteKind::Html => CrossPasteIcon::Code,
        PasteKind::Rtf => CrossPasteIcon::Article,
        PasteKind::Image => CrossPasteIcon::Image,
        PasteKind::File => CrossPasteIcon::Docs,
        PasteKind::Color => CrossPasteIcon::Palette,
    }
}

/// CSS modifier class naming the per-`PasteKind` palette for `ExportTypeChip` selected styling.
pub const fn export_kind_css_class(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text | PasteKind::Unknown => "cp-export-kind-text",
        PasteKind::Url => "cp-export-kind-url",
        PasteKind::Html => "cp-export-kind-html",
        PasteKind::Rtf => "cp-export-kind-rtf",
        PasteKind::Image => "cp-export-kind-image",
        PasteKind::File => "cp-export-kind-file",
        PasteKind::Color => "cp-export-kind-color",
    }
}

/// Clamps raw transfer progress values into `0.0..=1.0`, mapping NaN/negative to `0.0`.
#[inline]
pub fn clamp_transfer_progress(raw: f32) -> f32 {
    if raw.is_nan() || raw.is_infinite() {
        return 0.0;
    }
    raw.clamp(0.0, 1.0)
}

/// Converts normalized progress (`0.0..=1.0`) to truncated integer percentage (`0..=100`),
/// matching Kotlin `(progress * 100).toInt()`, macOS `Int(progress * 100)`, and Windows.
#[inline]
pub fn transfer_progress_percent(progress: f32) -> u8 {
    (clamp_transfer_progress(progress) * 100.0) as u8
}

/// Persistent Export page state owned by `MainWindowController` so filter selections and
/// in-flight export progress survive route navigation.
#[derive(Debug, Clone)]
pub struct ExportPageState {
    pub selected_kinds: HashSet<PasteKind>,
    pub tagged_only: bool,
    pub size_filter_enabled: bool,
    pub max_file_size_mib: i64,
    pub has_synced_default_limit: bool,
    pub is_exporting: bool,
    pub progress: f32,
}

impl Default for ExportPageState {
    fn default() -> Self {
        Self {
            selected_kinds: EXPORTABLE_PASTE_KINDS.into_iter().collect(),
            tagged_only: false,
            size_filter_enabled: false,
            max_file_size_mib: 512,
            has_synced_default_limit: false,
            is_exporting: false,
            progress: 0.0,
        }
    }
}

impl ExportPageState {
    /// Seeds `max_file_size_mib` once from `settings.max_sync_file_size_mib` before the user
    /// edits it manually (matching macOS `syncDefaultExportLimitIfUnset` and Windows).
    pub fn sync_default_limit_if_unset(&mut self, limit_mib: i64) -> bool {
        if self.has_synced_default_limit {
            return false;
        }
        let next = limit_mib.max(0);
        let changed = self.max_file_size_mib != next;
        self.max_file_size_mib = next;
        self.has_synced_default_limit = true;
        changed
    }

    pub fn toggle_kind(&mut self, kind: PasteKind) -> bool {
        if self.is_exporting {
            return false;
        }
        if !self.selected_kinds.remove(&kind) {
            self.selected_kinds.insert(kind);
        }
        true
    }

    pub fn set_tagged_only(&mut self, value: bool) -> bool {
        if self.is_exporting || self.tagged_only == value {
            return false;
        }
        self.tagged_only = value;
        true
    }

    pub fn set_size_filter_enabled(&mut self, value: bool) -> bool {
        if self.is_exporting || self.size_filter_enabled == value {
            return false;
        }
        self.size_filter_enabled = value;
        true
    }

    pub fn set_max_file_size_mib(&mut self, value: i64) -> bool {
        if self.is_exporting {
            return false;
        }
        let next = value.max(0);
        self.has_synced_default_limit = true;
        if self.max_file_size_mib == next {
            return false;
        }
        self.max_file_size_mib = next;
        true
    }

    pub fn can_export(&self) -> bool {
        !self.is_exporting && !self.selected_kinds.is_empty()
    }

    pub fn ordered_selected_kinds(&self) -> Vec<PasteKind> {
        EXPORTABLE_PASTE_KINDS
            .into_iter()
            .filter(|k| self.selected_kinds.contains(k))
            .collect()
    }

    pub fn build_request(&self, export_dir: String) -> Option<ExportRequest> {
        if !self.can_export() || export_dir.trim().is_empty() {
            return None;
        }
        Some(ExportRequest {
            kinds: self.ordered_selected_kinds(),
            only_tagged: self.tagged_only,
            max_file_size_mib: self
                .size_filter_enabled
                .then_some(self.max_file_size_mib.max(0)),
            export_dir,
        })
    }

    pub fn begin_export(&mut self) {
        self.is_exporting = true;
        self.progress = 0.0;
    }

    pub fn set_progress(&mut self, raw: f32) {
        if self.is_exporting {
            self.progress = clamp_transfer_progress(raw);
        }
    }

    pub fn finish_export(&mut self) {
        self.is_exporting = false;
        self.progress = 0.0;
    }
}

/// Persisted import outcome card payload surviving route switches (Kotlin `ImportOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOutcomeModel {
    pub file_name: String,
    pub result: ImportResult,
}

/// Localization + semantic classification for `ImportOutcomeCard` (1:1 Kotlin/macOS/Windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportOutcomePresentation {
    Failed,
    Empty,
    Partial { imported: u64, total: u64 },
    All { count: u64 },
}

impl ImportOutcomePresentation {
    pub fn classify(result: &ImportResult) -> Self {
        match result {
            ImportResult::Failed { .. } => Self::Failed,
            ImportResult::Completed {
                success_count,
                total_count,
            } => {
                if *total_count == 0 {
                    Self::Empty
                } else if *success_count == 0 {
                    Self::Failed
                } else if success_count < total_count {
                    Self::Partial {
                        imported: *success_count,
                        total: *total_count,
                    }
                } else {
                    Self::All {
                        count: *success_count,
                    }
                }
            }
        }
    }

    pub const fn message_type(&self) -> NotificationMessageType {
        match self {
            Self::Failed => NotificationMessageType::Error,
            Self::Empty | Self::Partial { .. } => NotificationMessageType::Warning,
            Self::All { .. } => NotificationMessageType::Success,
        }
    }
}

/// Persistent Import page state matching Kotlin `PasteImportSelection.kt`, macOS `StorageStore`,
/// and Windows `StorageStore`.
#[derive(Debug, Default, Clone)]
pub struct ImportPageState {
    pub selected_path: Option<PathBuf>,
    pub is_importing: bool,
    pub progress: f32,
    pub outcome: Option<ImportOutcomeModel>,
}

impl ImportPageState {
    pub fn select_file(&mut self, path: PathBuf) -> bool {
        if self.is_importing {
            return false;
        }
        self.selected_path = Some(path);
        self.outcome = None;
        true
    }

    pub fn clear_selected_file(&mut self) -> bool {
        if self.is_importing || self.selected_path.is_none() {
            return false;
        }
        self.selected_path = None;
        true
    }

    pub fn dismiss_outcome(&mut self) -> bool {
        if self.outcome.is_none() {
            return false;
        }
        self.outcome = None;
        true
    }

    pub fn can_import(&self) -> bool {
        self.selected_path.is_some() && !self.is_importing
    }

    /// Transitions into the importing state and returns `(archive_path, file_name)`.
    pub fn begin_import(&mut self) -> Option<(String, String)> {
        if self.is_importing {
            return None;
        }
        let path = self.selected_path.clone()?;
        let file_name = import_file_display_name(&path);
        let archive_path = path.to_string_lossy().into_owned();
        self.is_importing = true;
        self.progress = 0.0;
        self.outcome = None;
        Some((archive_path, file_name))
    }

    pub fn set_progress(&mut self, raw: f32) {
        if self.is_importing {
            self.progress = clamp_transfer_progress(raw);
        }
    }

    pub fn finish_import(&mut self, file_name: String, result: ImportResult) {
        self.is_importing = false;
        self.progress = 0.0;
        self.selected_path = None;
        self.outcome = Some(ImportOutcomeModel { file_name, result });
    }
}

/// Returns the display file name for a selected import archive path.
pub fn import_file_display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Formats `(file_name, "{size} · {parent_dir}")` for `SelectedFileRow`
/// (matching Kotlin `SelectedFileRow`, macOS `selectedFileRow`, and Windows `BuildSelectedFileRow`).
pub fn format_selected_import_file_details(path: &Path) -> (String, String) {
    let file_name = import_file_display_name(path);
    let size_bytes = std::fs::metadata(path)
        .map(|m| m.len().min(i64::MAX as u64) as i64)
        .unwrap_or(0);
    let size_text = format_storage_bytes(size_bytes);
    let parent_dir = path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let details = if parent_dir.is_empty() {
        size_text
    } else {
        format!("{size_text} · {parent_dir}")
    };
    (file_name, details)
}

/// Placement rectangle produced by [`compute_wrap_flow_layout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrapFlowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Pure horizontal wrapping flow layout algorithm matching Compose `FlowRow`, macOS
/// `WrappingFlowLayout`, and Windows `FlowWrapPanel`.
///
/// Returns `(placements, total_height)` for children with natural `(width, height)` sizes
/// inside `max_width` with `h_spacing` / `v_spacing` gaps.
pub fn compute_wrap_flow_layout(
    sizes: &[(i32, i32)],
    max_width: i32,
    h_spacing: i32,
    v_spacing: i32,
) -> (Vec<WrapFlowPlacement>, i32) {
    if sizes.is_empty() {
        return (Vec::new(), 0);
    }

    let limit = max_width.max(1);
    let h_gap = h_spacing.max(0);
    let v_gap = v_spacing.max(0);

    let mut placements: Vec<WrapFlowPlacement> = Vec::with_capacity(sizes.len());
    let mut x = 0i32;
    let mut y = 0i32;
    let mut line_height = 0i32;
    let mut line_start_idx = 0usize;

    for &(raw_w, raw_h) in sizes {
        let w = raw_w.max(0).min(limit);
        let h = raw_h.max(0);
        if x > 0 && x.saturating_add(w) > limit {
            // Vertically center items on the finished line when heights differ.
            for item in &mut placements[line_start_idx..] {
                item.y += (line_height - item.height) / 2;
            }
            x = 0;
            y = y.saturating_add(line_height).saturating_add(v_gap);
            line_height = 0;
            line_start_idx = placements.len();
        }
        placements.push(WrapFlowPlacement {
            x,
            y,
            width: w,
            height: h,
        });
        line_height = line_height.max(h);
        x = x.saturating_add(w).saturating_add(h_gap);
    }

    for item in &mut placements[line_start_idx..] {
        item.y += (line_height - item.height) / 2;
    }

    (placements, y.saturating_add(line_height))
}

#[cfg(test)]
mod tests {
    use crosspaste_ui_core::current_platform_key_catalog;

    use super::*;

    #[test]
    fn main_window_metrics_clamp_height_while_keeping_600_width() {
        assert_eq!(MainWindowMetrics::clamped_logical_size(1080), (600, 700));
        assert_eq!(MainWindowMetrics::clamped_logical_size(700), (600, 668));
        assert_eq!(MainWindowMetrics::clamped_logical_size(500), (600, 468));
        assert_eq!(MainWindowMetrics::clamped_logical_size(210), (600, 200));
        assert_eq!(MainWindowMetrics::clamped_logical_size(150), (600, 700));
        assert_eq!(
            MainWindowMetrics::SIDEBAR_WIDTH
                + MainWindowMetrics::DIVIDER_WIDTH
                + MainWindowMetrics::CONTENT_WIDTH,
            600
        );
    }

    #[test]
    fn router_preserves_sidebar_root_for_subpages_and_notification_center() {
        let mut router = MainWindowRouter::new(MainWindowRoute::Devices);
        assert!(!router.can_navigate_back());
        assert_eq!(router.highlighted_sidebar_root(), MainWindowRoute::Devices);

        assert!(router.navigate(MainWindowRoute::DeviceDetail, Some("dev-1".into())));
        assert!(router.can_navigate_back());
        assert_eq!(router.highlighted_sidebar_root(), MainWindowRoute::Devices);

        assert!(router.navigate(MainWindowRoute::NotificationCenter, None));
        assert_eq!(router.highlighted_sidebar_root(), MainWindowRoute::Devices);

        assert!(router.navigate_back());
        assert_eq!(router.current_route(), MainWindowRoute::DeviceDetail);

        assert!(router.navigate_and_clear_stack(MainWindowRoute::Settings, None));
        assert!(!router.can_navigate_back());
        assert!(router.navigate(MainWindowRoute::SourceControl, None));
        assert_eq!(router.highlighted_sidebar_root(), MainWindowRoute::Settings);

        assert!(router.navigate_and_clear_stack(MainWindowRoute::Extension, None));
        assert!(router.navigate(MainWindowRoute::Plugins, None));
        assert_eq!(
            router.highlighted_sidebar_root(),
            MainWindowRoute::Extension
        );
    }

    #[test]
    fn locale_aware_crosspaste_urls_match_kotlin() {
        assert_eq!(
            CrossPasteWebUrl::tutorial_url("zh"),
            "https://crosspaste.com/tutorial/pasteboard"
        );
        assert_eq!(
            CrossPasteWebUrl::faq_url("ja"),
            "https://crosspaste.com/ja/FAQ"
        );
        assert_eq!(
            CrossPasteWebUrl::download_url("es"),
            "https://crosspaste.com/es/download"
        );
        assert_eq!(
            CrossPasteWebUrl::web_url("en", ""),
            "https://crosspaste.com/en/"
        );
        assert_eq!(
            CrossPasteWebUrl::web_url("fr", "FAQ"),
            "https://crosspaste.com/en/FAQ"
        );
    }

    #[test]
    fn changelog_inline_parser_handles_bold_and_links() {
        let segs =
            parse_changelog_inline("Added **MCP server** (see https://crosspaste.com/en/FAQ).");
        assert_eq!(
            segs,
            vec![
                ChangelogInlineSegment::Text("Added ".into()),
                ChangelogInlineSegment::Bold("MCP server".into()),
                ChangelogInlineSegment::Text(" (see ".into()),
                ChangelogInlineSegment::Link {
                    url: "https://crosspaste.com/en/FAQ".into(),
                    display: "https://crosspaste.com/en/FAQ".into(),
                },
                ChangelogInlineSegment::Text(").".into()),
            ]
        );
    }

    #[test]
    fn mcp_and_proxy_validators_match_kotlin_bounds() {
        assert_eq!(McpExtensionConfig::resolve_port(0), 13130);
        assert_eq!(McpExtensionConfig::resolve_port(14000), 14000);
        assert_eq!(McpExtensionConfig::parse_valid_port("1023"), None);
        assert_eq!(McpExtensionConfig::parse_valid_port("13130"), Some(13130));
        assert_eq!(
            McpExtensionConfig::claude_command(13130),
            "claude mcp add --transport http crosspaste http://127.0.0.1:13130/mcp"
        );

        assert_eq!(
            ProxySettingsHelper::validate_manual_proxy(" 127.0.0.1 ", " 7890 "),
            Some(("127.0.0.1".into(), "7890".into()))
        );
        assert_eq!(
            ProxySettingsHelper::validate_manual_proxy("http://127.0.0.1", "7890"),
            None
        );
        assert_eq!(
            ProxySettingsHelper::validate_manual_proxy("127.0.0.1", "99999"),
            None
        );
    }

    #[test]
    fn share_platforms_match_kotlin_eight_entries() {
        assert_eq!(SharePlatform::ALL.len(), 8);
        let url = SharePlatform::X
            .build_url(
                "Try CrossPaste",
                "Hello world",
                "https://crosspaste.com/en/download",
            )
            .unwrap();
        assert_eq!(
            url,
            "https://x.com/intent/post?text=Hello%20world%0Ahttps%3A%2F%2Fcrosspaste.com%2Fen%2Fdownload"
        );
        let tg = SharePlatform::Telegram
            .build_url(
                "Try CrossPaste",
                "Hello world",
                "https://crosspaste.com/en/download",
            )
            .unwrap();
        assert_eq!(
            tg,
            "https://t.me/share/url?url=https%3A%2F%2Fcrosspaste.com%2Fen%2Fdownload&text=Hello%20world"
        );
        assert_eq!(
            SharePlatform::Mail.build_url("t", "x", "u").as_deref(),
            Some("mailto:")
        );
        assert!(SharePlatform::Clipboard.build_url("t", "x", "u").is_none());

        assert!(SharePlatform::Facebook.copies_before_opening());
        assert!(SharePlatform::LinkedIn.copies_before_opening());
        assert!(SharePlatform::Mail.copies_before_opening());
        assert!(SharePlatform::Clipboard.copies_before_opening());
        assert!(!SharePlatform::X.copies_before_opening());
        assert!(!SharePlatform::Weibo.copies_before_opening());
        assert!(!SharePlatform::Reddit.copies_before_opening());
        assert!(!SharePlatform::Telegram.copies_before_opening());

        // Multicolor brand SVGs preserve original colors; symbolic icons receive explicit tints.
        assert!(SharePlatform::Weibo.icon_tint_argb().is_none());
        assert!(SharePlatform::Facebook.icon_tint_argb().is_none());
        assert!(SharePlatform::Reddit.icon_tint_argb().is_none());
        assert!(SharePlatform::LinkedIn.icon_tint_argb().is_none());
        assert!(SharePlatform::Telegram.icon_tint_argb().is_none());
        assert_eq!(SharePlatform::X.icon_tint_argb(), Some(0xFF00_0000));
        assert_eq!(SharePlatform::Mail.icon_tint_argb(), Some(0xFF42_85F4));
        assert_eq!(SharePlatform::Clipboard.icon_tint_argb(), Some(0xFF5F_6368));

        // Open-failure toast parity: Mail uses `failed_to_open_email_client` without URL body;
        // browser targets use `failed_to_open_link` with the target URL as body.
        assert_eq!(
            SharePlatform::Mail.open_failure_notification("mailto:"),
            ("failed_to_open_email_client", None)
        );
        assert_eq!(
            SharePlatform::X.open_failure_notification("https://x.com/intent/post?text=hi"),
            (
                "failed_to_open_link",
                Some("https://x.com/intent/post?text=hi".to_owned())
            )
        );
    }

    #[test]
    fn changelog_line_parser_classifies_headings_bullets_blanks_and_body() {
        assert_eq!(parse_changelog_line("   "), ChangelogLineKind::Blank);
        assert_eq!(
            parse_changelog_line("## New Features "),
            ChangelogLineKind::Heading("New Features".into())
        );
        assert_eq!(
            parse_changelog_line("  - Added **MCP** support"),
            ChangelogLineKind::Bullet("Added **MCP** support".into())
        );
        assert_eq!(
            parse_changelog_line("Additional details"),
            ChangelogLineKind::Body("Additional details".into())
        );
    }

    #[test]
    fn cli_tool_presentation_matches_macos_and_windows_keys() {
        assert_eq!(
            CliToolPresentation::title_key(CliSymlinkState::Installed),
            "install_cli_tool"
        );
        assert_eq!(
            CliToolPresentation::title_key(CliSymlinkState::ExternallyManaged),
            "command_line"
        );
        assert_eq!(
            CliToolPresentation::subtitle_key(CliSymlinkState::BinaryMissing, false),
            "cli_binary_missing_desc"
        );
        assert_eq!(
            CliToolPresentation::subtitle_key(CliSymlinkState::BinaryMissing, true),
            "cli_binary_missing_dev_desc"
        );
        assert!(CliToolPresentation::is_actionable(
            CliSymlinkState::NotInstalled
        ));
        assert!(CliToolPresentation::is_actionable(
            CliSymlinkState::NeedsRepair
        ));
        assert!(!CliToolPresentation::is_actionable(
            CliSymlinkState::Installed
        ));
        assert_eq!(
            CliToolPresentation::action_key(CliSymlinkState::NotInstalled),
            "install"
        );
        assert_eq!(
            CliToolPresentation::action_key(CliSymlinkState::NeedsRepair),
            "repair"
        );
    }

    #[test]
    fn ocr_language_order_and_notification_timer_helpers() {
        let langs = vec!["eng".to_owned(), "chi_sim".to_owned(), "jpn".to_owned()];
        assert_eq!(
            move_ocr_language(&langs, 2, 0),
            vec!["jpn", "eng", "chi_sim"]
        );
        assert_eq!(move_ocr_language(&langs, 1, 1), langs);
        assert_eq!(move_ocr_language(&langs, 9, 0), langs);
        assert_eq!(
            add_ocr_language(&langs, "kor"),
            vec!["eng", "chi_sim", "jpn", "kor"]
        );
        assert_eq!(add_ocr_language(&langs, "eng"), langs);
        assert_eq!(remove_ocr_language(&langs, "chi_sim"), vec!["eng", "jpn"]);

        assert_eq!(
            notification_relative_time_interval_ms(10_000, 40_000),
            1_000
        );
        assert_eq!(
            notification_relative_time_interval_ms(10_000, 75_000),
            30_000
        );
    }

    #[test]
    fn notification_snapshot_revision_guard_rejects_stale_revisions() {
        let rev1_unloaded = NotificationCenterSnapshot {
            revision: 1,
            loaded: false,
            entries: Vec::new(),
            has_saved_notifications: false,
        };
        let rev1_loaded = NotificationCenterSnapshot {
            revision: 1,
            loaded: true,
            entries: Vec::new(),
            has_saved_notifications: false,
        };
        let rev2_loaded = NotificationCenterSnapshot {
            revision: 2,
            loaded: true,
            entries: Vec::new(),
            has_saved_notifications: true,
        };

        assert!(should_apply_notification_snapshot(None, &rev1_unloaded));
        assert!(should_apply_notification_snapshot(
            Some(&rev1_unloaded),
            &rev1_loaded
        ));
        assert!(!should_apply_notification_snapshot(
            Some(&rev1_loaded),
            &rev1_unloaded
        ));
        assert!(should_apply_notification_snapshot(
            Some(&rev1_loaded),
            &rev2_loaded
        ));
        assert!(!should_apply_notification_snapshot(
            Some(&rev2_loaded),
            &rev1_loaded
        ));
    }

    #[test]
    fn ocr_language_save_queue_serializes_rapid_consecutive_edits() {
        let mut q = OcrLanguageSaveQueue::default();
        let persisted = "eng+chi_sim+jpn";
        assert_eq!(q.effective_language(persisted), "eng+chi_sim+jpn");

        let first = q.enqueue("eng+jpn+chi_sim".into(), persisted);
        assert_eq!(first.as_deref(), Some("eng+jpn+chi_sim"));
        assert!(q.is_busy());

        let second = q.enqueue("jpn+chi_sim".into(), persisted);
        assert_eq!(second, None);
        assert_eq!(q.effective_language(persisted), "jpn+chi_sim");

        let dispatched = q.finish(true);
        assert_eq!(dispatched.as_deref(), Some("jpn+chi_sim"));
        assert!(q.is_busy());

        assert_eq!(q.finish(true), None);
        assert!(!q.is_busy());

        assert_eq!(
            q.enqueue("eng".into(), "jpn+chi_sim").as_deref(),
            Some("eng")
        );
        assert_eq!(q.enqueue("kor".into(), "jpn+chi_sim"), None);
        assert_eq!(q.finish(false), None);
        assert!(!q.is_busy());
    }

    #[test]
    fn plugin_consent_drift_guard_and_metadata_line() {
        let base = PluginItemViewModel {
            id: Some("com.crosspaste.translate".into()),
            directory_name: "translate".into(),
            directory_path: "/tmp/plugins/translate".into(),
            display_name: "Translate".into(),
            version: Some("1.0.0".into()),
            paste_types: vec!["text".into(), "url".into()],
            supported_kinds: vec![PasteKind::Text, PasteKind::Url],
            hosts: vec!["api.example.com".into()],
            actions: Vec::new(),
            enabled: false,
            toggleable: true,
            runnable: false,
            status_text: "Ready".into(),
            has_error_status: false,
        };
        assert_eq!(
            format_plugin_metadata_line(&base),
            "com.crosspaste.translate 1.0.0 · text, url"
        );
        assert!(plugin_consent_still_valid(
            &base,
            std::slice::from_ref(&base)
        ));

        let mut drifted = base.clone();
        drifted.hosts.push("evil.example.com".into());
        assert!(!plugin_consent_still_valid(&base, &[drifted]));

        let mut disabled = base.clone();
        disabled.toggleable = false;
        assert!(!plugin_consent_still_valid(&base, &[disabled]));
    }

    #[test]
    fn shortcut_combination_validation_rules() {
        let catalog = current_platform_key_catalog();
        let ctrl = catalog.iter().find(|k| k.label == "Ctrl").cloned().unwrap();
        let v = catalog.iter().find(|k| k.label == "V").cloned().unwrap();
        let f5 = catalog.iter().find(|k| k.label == "F5").cloned().unwrap();

        assert!(is_valid_shortcut_combination(&[]));
        assert!(!is_valid_shortcut_combination(std::slice::from_ref(&ctrl)));
        assert!(!is_valid_shortcut_combination(std::slice::from_ref(&v)));
        assert!(is_valid_shortcut_combination(&[ctrl, v]));
        assert!(is_valid_shortcut_combination(&[f5]));
    }

    #[test]
    fn qr_code_renderer_produces_crisp_rgba_buffer() {
        let qr =
            render_qr_code_rgba("crosspaste-test-payload-123456", 240, 4).expect("valid QR render");
        assert_eq!(qr.width, 240);
        assert_eq!(qr.height, 240);
        assert_eq!(qr.rgba.len(), 240 * 240 * 4);
        // Top-left quiet zone pixel is white.
        assert_eq!(&qr.rgba[0..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
        // Must contain dark modules.
        assert!(qr.rgba.as_chunks::<4>().0.contains(&[0, 0, 0, 0xFF]));
    }

    #[test]
    fn remote_pairing_code_seq_wakes_on_first_zero_to_one_increment() {
        assert!(!should_wake_on_pairing_code_seq(None, 0));
        assert!(!should_wake_on_pairing_code_seq(None, 2));
        assert!(!should_wake_on_pairing_code_seq(Some(0), 0));
        assert!(should_wake_on_pairing_code_seq(Some(0), 1));
        assert!(!should_wake_on_pairing_code_seq(Some(1), 1));
        assert!(should_wake_on_pairing_code_seq(Some(1), 2));
    }

    #[test]
    fn classify_dropped_paths_handles_import_rejection_and_multifile_sync() {
        assert_eq!(classify_dropped_paths(vec![], false), None);

        let single_data = vec![PathBuf::from("/tmp/backup.data")];
        assert_eq!(
            classify_dropped_paths(single_data.clone(), false),
            Some(MainWindowDropAction::ImportSingle(PathBuf::from(
                "/tmp/backup.data"
            )))
        );
        assert_eq!(
            classify_dropped_paths(single_data, true),
            Some(MainWindowDropAction::ImportSingle(PathBuf::from(
                "/tmp/backup.data"
            )))
        );

        let two_files = vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b.png")];
        assert_eq!(
            classify_dropped_paths(two_files.clone(), false),
            Some(MainWindowDropAction::SyncFiles(two_files.clone()))
        );
        // On ImportData page, dropping multiple files or non-.data files must reject rather than sync.
        assert_eq!(
            classify_dropped_paths(two_files, true),
            Some(MainWindowDropAction::RejectImport)
        );
        let two_archives = vec![PathBuf::from("/tmp/1.data"), PathBuf::from("/tmp/2.data")];
        assert_eq!(
            classify_dropped_paths(two_archives, true),
            Some(MainWindowDropAction::RejectImport)
        );
        let single_txt = vec![PathBuf::from("/tmp/notes.txt")];
        assert_eq!(
            classify_dropped_paths(single_txt, true),
            Some(MainWindowDropAction::RejectImport)
        );
    }

    #[test]
    fn effective_usable_logical_height_respects_x11_workarea_and_hidpi() {
        let mon = MonitorGeometry {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
            scale_factor: 1,
        };
        // Openbox 1280x640 workarea leaves 640 usable height -> clamped to 608 (<= 640).
        let usable = effective_usable_logical_height(mon, Some((0, 0, 1280, 640)));
        assert_eq!(usable, 640);
        assert_eq!(MainWindowMetrics::clamped_logical_size(usable), (600, 608));

        // HiDPI 2x monitor (2560x1600 device, 1280x800 logical) with 120px device panel -> 740 logical.
        let hidpi = MonitorGeometry {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
            scale_factor: 2,
        };
        assert_eq!(
            effective_usable_logical_height(hidpi, Some((0, 0, 2560, 1480))),
            740
        );
        assert_eq!(effective_usable_logical_height(mon, None), 720);
    }

    #[test]
    fn format_css_font_family_handles_legacy_system_uris_and_plain_names() {
        assert_eq!(format_css_font_family(""), None);
        assert_eq!(format_css_font_family("  System "), None);
        assert_eq!(format_css_font_family("default"), None);
        assert_eq!(format_css_font_family("Bad\nFont"), None);
        assert_eq!(format_css_font_family("file:///tmp/custom.ttf"), None);
        assert_eq!(format_css_font_family("resource:fonts/inter.ttf"), None);
        assert_eq!(
            resolve_font_family_name("system:DejaVu%20Sans%20Mono"),
            Some("DejaVu Sans Mono".into())
        );
        assert_eq!(
            format_css_font_family("system:DejaVu%20Sans%20Mono"),
            Some("\"DejaVu Sans Mono\", sans-serif".into())
        );
        assert_eq!(
            format_css_font_family("SYSTEM:Noto%20Sans%20CJK%20SC"),
            Some("\"Noto Sans CJK SC\", sans-serif".into())
        );
        assert_eq!(
            format_css_font_family("Noto Sans CJK SC"),
            Some("\"Noto Sans CJK SC\", sans-serif".into())
        );
        // Multi-byte UTF-8 font family names where byte offset 7 falls mid-character must not panic.
        assert_eq!(
            resolve_font_family_name("思源黑体"),
            Some("思源黑体".into())
        );
        assert_eq!(
            format_css_font_family("思源黑体"),
            Some("\"思源黑体\", sans-serif".into())
        );
        assert_eq!(
            resolve_font_family_name("system:%E6%80%9D%E6%BA%90%E9%BB%91%E4%BD%93"),
            Some("思源黑体".into())
        );
        assert_eq!(
            resolve_font_family_name("system:思源黑体"),
            Some("思源黑体".into())
        );
        assert_eq!(
            format_css_font_family(r#"My "Quoted" Font"#),
            Some(r#""My \"Quoted\" Font", sans-serif"#.into())
        );
    }

    #[test]
    fn network_interface_and_discovery_toggles_stay_in_sync() {
        let (ifaces, disc) = compute_network_interface_toggle(&["eth0".into()], "eth0", false);
        assert!(ifaces.is_empty());
        assert!(!disc);

        let (ifaces2, disc2) = compute_network_interface_toggle(&[], "eth0", true);
        assert_eq!(ifaces2, vec!["eth0"]);
        assert!(disc2);

        let (ifaces3, disc3) = compute_discovery_toggle(&["eth0".into(), "wlan0".into()], true);
        assert_eq!(ifaces3, vec!["eth0"]);
        assert!(disc3);

        let (ifaces4, disc4) = compute_discovery_toggle(&["eth0".into()], false);
        assert!(ifaces4.is_empty());
        assert!(!disc4);
    }

    #[test]
    fn system_font_uri_and_display_name_round_trip() {
        assert_eq!(encode_system_font_uri(""), "");
        assert_eq!(encode_system_font_uri("System"), "");
        assert_eq!(encode_system_font_uri("default"), "");
        assert_eq!(
            encode_system_font_uri("Noto Sans CJK SC"),
            "system:Noto%20Sans%20CJK%20SC"
        );
        assert_eq!(
            resolve_font_family_name(&encode_system_font_uri("Noto Sans CJK SC")),
            Some("Noto Sans CJK SC".into())
        );
        assert_eq!(font_display_name("", "System"), "System");
        assert_eq!(
            font_display_name("system:DejaVu%20Sans", "System"),
            "DejaVu Sans"
        );
    }

    #[test]
    fn sync_port_and_counter_bounds_match_kotlin() {
        assert_eq!(format_sync_port(0, "Unknown"), "Unknown");
        assert_eq!(format_sync_port(13135, "Unknown"), "13135");

        assert_eq!(counter_stepped_value(1, -1, 1, Some(64)), None);
        assert_eq!(counter_stepped_value(1, 1, 1, Some(64)), Some(2));
        assert_eq!(counter_stepped_value(64, 1, 1, Some(64)), None);
        assert_eq!(counter_stepped_value(0, -1, 0, None), None);
        assert_eq!(counter_stepped_value(0, 1, 0, None), Some(1));

        assert_eq!(counter_parse_value("", 1, Some(64)), None);
        assert_eq!(counter_parse_value("-5", 0, None), None);
        assert_eq!(counter_parse_value("0", 1, Some(64)), None);
        assert_eq!(counter_parse_value("65", 1, Some(64)), None);
        assert_eq!(counter_parse_value("32", 1, Some(64)), Some(32));
        assert_eq!(counter_parse_value("256", 256, None), Some(256));
    }

    #[test]
    fn storage_stats_request_tracker_handles_slow_queries_and_filter_switches() {
        let mut tracker = StorageStatsRequestTracker::default();

        // 1. Slow query (>5s): periodic poll skips overlapping launch and slow response still applies.
        let slow = tracker
            .begin_request(false, false)
            .expect("initial load starts");
        assert_eq!(tracker.in_flight_count(), 1);
        assert_eq!(
            tracker.begin_request(false, true),
            None,
            "periodic poll must not overlap an in-flight query for the active filter"
        );
        assert!(
            tracker.complete_request(slow, false, true),
            "slow query must still apply after skipped periodic tick"
        );
        assert_eq!(tracker.in_flight_count(), 0);

        // Next periodic tick now proceeds once the slow query finished.
        let next_poll = tracker
            .begin_request(false, true)
            .expect("periodic poll resumes after completion");
        assert!(tracker.complete_request(next_poll, false, true));

        // 2. Rapid All -> Tagged -> All switch discards earlier generations even for same filter.
        let old_all = tracker.begin_request(false, false).unwrap();
        tracker.reset_generation();
        let tagged = tracker.begin_request(true, false).unwrap();
        tracker.reset_generation();
        let new_all = tracker.begin_request(false, false).unwrap();

        assert!(!tracker.complete_request(old_all, false, true));
        assert!(!tracker.complete_request(tagged, false, true));
        assert_eq!(
            tracker.in_flight_count(),
            1,
            "stale completions must not decrement current generation in-flight count"
        );
        assert!(tracker.complete_request(new_all, false, true));
        assert_eq!(tracker.in_flight_count(), 0);

        // 3. Out-of-order responses within same generation never overwrite newer applied data,
        // and errors still release the in-flight slot so future periodic polls can run.
        let req_a = tracker.begin_request(false, false).unwrap();
        let req_b = tracker.begin_request(false, false).unwrap();
        assert!(tracker.complete_request(req_b, false, true));
        assert!(!tracker.complete_request(req_a, false, true));
        assert_eq!(tracker.in_flight_count(), 0);

        let failed = tracker.begin_request(false, true).unwrap();
        assert!(!tracker.complete_request(failed, false, false));
        assert_eq!(tracker.in_flight_count(), 0);
        assert!(tracker.begin_request(false, true).is_some());
    }

    #[test]
    fn pairing_code_metrics_and_token_card_logic_match_kotlin() {
        assert_eq!(PairingCodeMetrics::qr_display_size(100), 120);
        assert_eq!(PairingCodeMetrics::qr_display_size(408), 265);
        assert_eq!(PairingCodeMetrics::qr_display_size(800), 320);
        assert_eq!(PairingCodeMetrics::qr_seconds_remaining(0, 10_000), 30);
        assert_eq!(PairingCodeMetrics::qr_seconds_remaining(15_100, 10_000), 6);
        assert_eq!(PairingCodeMetrics::qr_seconds_remaining(90_000, 10_000), 30);
        assert_eq!(PairingCodeMetrics::qr_seconds_remaining(9_000, 10_000), 0);

        let make_session =
            |id: &str, role: PairingRole, state: PairingSessionState| PairingSessionViewModel {
                session_id: id.into(),
                role,
                peer_display_name: "Peer".into(),
                peer_app_instance_id: "peer-1".into(),
                peer_key_fingerprint_display: "AA:BB".into(),
                pin: Some("123456".into()),
                pin_expires_at: 30_000,
                token_generation: 1,
                state,
                created_at: 1,
            };
        let sessions = vec![
            make_session(
                "s1",
                PairingRole::Acceptor,
                PairingSessionState::PinAvailable,
            ),
            make_session("s2", PairingRole::Acceptor, PairingSessionState::Trusted),
            make_session("s3", PairingRole::Acceptor, PairingSessionState::Cancelled),
            make_session("s4", PairingRole::Acceptor, PairingSessionState::Rejected),
            make_session("s5", PairingRole::Acceptor, PairingSessionState::Failed),
            make_session(
                "s6",
                PairingRole::Initiator,
                PairingSessionState::PinAvailable,
            ),
        ];

        let visible: Vec<String> = PairingTokenCardLogic::visible_token_card_sessions(&sessions)
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert_eq!(visible, vec!["s1", "s5"]);

        let self_dismiss = PairingTokenCardLogic::self_dismissing_session_ids(&sessions);
        assert_eq!(self_dismiss, vec!["s2", "s3"]);

        assert!((PairingTokenCardLogic::pin_progress(15) - 0.5).abs() < 1e-6);
        assert_eq!(PairingTokenCardLogic::pin_progress(45), 1.0);
        assert_eq!(PairingTokenCardLogic::pin_progress(-5), 0.0);
    }

    #[test]
    fn devices_input_validation_matches_kotlin_rules() {
        assert_eq!(
            DevicesInputValidation::format_ip_input("192.168.0.10abc999999"),
            "192.168.0.10999"
        );
        assert_eq!(
            DevicesInputValidation::format_port_input("13a1299"),
            "13129"
        );
        assert_eq!(
            DevicesInputValidation::sanitize_pin_input("12-34 5678"),
            "123456"
        );
        assert!(DevicesInputValidation::is_valid_add_device_input(
            "192.168.1.10",
            "13129"
        ));
        assert!(!DevicesInputValidation::is_valid_add_device_input(
            "999.1.1.1",
            "13129"
        ));
        assert!(!DevicesInputValidation::is_valid_add_device_input(
            "192.168.1.10",
            "0"
        ));
    }

    #[test]
    fn export_page_state_tracks_kinds_filters_progress_and_requests() {
        let mut st = ExportPageState::default();
        assert_eq!(st.selected_kinds.len(), EXPORTABLE_PASTE_KINDS.len());
        assert!(st.can_export());
        assert_eq!(st.ordered_selected_kinds(), EXPORTABLE_PASTE_KINDS.to_vec());

        // Sync default limit once; subsequent snapshots do not overwrite manual edits.
        assert!(st.sync_default_limit_if_unset(256));
        assert_eq!(st.max_file_size_mib, 256);
        assert!(!st.sync_default_limit_if_unset(1024));
        assert_eq!(st.max_file_size_mib, 256);

        assert!(st.set_tagged_only(true));
        assert!(st.set_size_filter_enabled(true));
        assert!(st.set_max_file_size_mib(128));
        assert!(st.toggle_kind(PasteKind::Color));

        let req = st
            .build_request("/tmp/out".into())
            .expect("valid export request");
        assert_eq!(req.kinds.len(), 6);
        assert!(!req.kinds.contains(&PasteKind::Color));
        assert!(req.only_tagged);
        assert_eq!(req.max_file_size_mib, Some(128));
        assert_eq!(req.export_dir, "/tmp/out");

        // Exporting locks mutations and clamps progress safely.
        st.begin_export();
        assert!(!st.can_export());
        assert!(!st.toggle_kind(PasteKind::Text));
        assert!(!st.set_tagged_only(false));
        assert!(!st.set_size_filter_enabled(false));
        assert!(!st.set_max_file_size_mib(64));

        st.set_progress(f32::NAN);
        assert_eq!(st.progress, 0.0);
        st.set_progress(0.759);
        assert_eq!(transfer_progress_percent(st.progress), 75);
        st.set_progress(1.5);
        assert_eq!(st.progress, 1.0);
        assert_eq!(transfer_progress_percent(st.progress), 100);

        st.finish_export();
        assert!(!st.is_exporting);
        assert_eq!(st.progress, 0.0);
        assert!(st.can_export());

        // Deselecting all kinds disables export.
        for kind in EXPORTABLE_PASTE_KINDS {
            st.selected_kinds.remove(&kind);
        }
        assert!(!st.can_export());
        assert!(st.build_request("/tmp/out".into()).is_none());
    }

    #[test]
    fn import_page_state_and_outcome_classification_match_kotlin_parity() {
        let mut st = ImportPageState::default();
        assert!(!st.can_import());

        assert!(st.select_file(PathBuf::from("/tmp/backup.data")));
        assert!(st.can_import());

        let (archive_path, file_name) = st.begin_import().expect("begin import");
        assert_eq!(archive_path, "/tmp/backup.data");
        assert_eq!(file_name, "backup.data");
        assert!(!st.can_import());
        // Selection cannot be mutated while importing.
        assert!(!st.select_file(PathBuf::from("/tmp/other.data")));
        assert!(!st.clear_selected_file());

        st.set_progress(0.428);
        assert_eq!(transfer_progress_percent(st.progress), 42);

        st.finish_import(
            file_name,
            ImportResult::Completed {
                success_count: 3,
                total_count: 5,
            },
        );
        assert!(!st.is_importing);
        assert!(st.selected_path.is_none());
        assert_eq!(
            st.outcome,
            Some(ImportOutcomeModel {
                file_name: "backup.data".into(),
                result: ImportResult::Completed {
                    success_count: 3,
                    total_count: 5,
                },
            })
        );

        // Selecting a new file clears previous outcome card.
        assert!(st.select_file(PathBuf::from("/tmp/next.data")));
        assert!(st.outcome.is_none());
        assert!(st.clear_selected_file());
        assert!(st.selected_path.is_none());

        // Classification table matches Kotlin `ImportOutcomeCard`.
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Failed {
                message: "bad zip".into()
            }),
            ImportOutcomePresentation::Failed
        );
        assert_eq!(
            ImportOutcomePresentation::Failed.message_type(),
            NotificationMessageType::Error
        );
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Completed {
                success_count: 0,
                total_count: 0,
            }),
            ImportOutcomePresentation::Empty
        );
        assert_eq!(
            ImportOutcomePresentation::Empty.message_type(),
            NotificationMessageType::Warning
        );
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Completed {
                success_count: 0,
                total_count: 4,
            }),
            ImportOutcomePresentation::Failed
        );
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Completed {
                success_count: 2,
                total_count: 5,
            }),
            ImportOutcomePresentation::Partial {
                imported: 2,
                total: 5
            }
        );
        assert_eq!(
            ImportOutcomePresentation::Partial {
                imported: 2,
                total: 5
            }
            .message_type(),
            NotificationMessageType::Warning
        );
        assert_eq!(
            ImportOutcomePresentation::classify(&ImportResult::Completed {
                success_count: 5,
                total_count: 5,
            }),
            ImportOutcomePresentation::All { count: 5 }
        );
        assert_eq!(
            ImportOutcomePresentation::All { count: 5 }.message_type(),
            NotificationMessageType::Success
        );
    }

    #[test]
    fn wrap_flow_layout_wraps_variable_width_chips_cleanly() {
        // Row 1: 70 + 8 + 80 + 8 + 90 = 256 <= 280
        // Row 2: 110 + 8 + 95 = 213 <= 280
        let sizes = [(70, 32), (80, 32), (90, 32), (110, 32), (95, 32)];
        let (placements, total_h) = compute_wrap_flow_layout(&sizes, 280, 8, 8);
        assert_eq!(total_h, 72); // 32 + 8 + 32
        assert_eq!(
            placements,
            vec![
                WrapFlowPlacement {
                    x: 0,
                    y: 0,
                    width: 70,
                    height: 32
                },
                WrapFlowPlacement {
                    x: 78,
                    y: 0,
                    width: 80,
                    height: 32
                },
                WrapFlowPlacement {
                    x: 166,
                    y: 0,
                    width: 90,
                    height: 32
                },
                WrapFlowPlacement {
                    x: 0,
                    y: 40,
                    width: 110,
                    height: 32
                },
                WrapFlowPlacement {
                    x: 118,
                    y: 40,
                    width: 95,
                    height: 32
                },
            ]
        );
    }

    #[test]
    fn settings_snapshot_revision_guard_rejects_strictly_older_revisions() {
        let mut rev2 = SettingsSnapshot {
            revision: 2,
            app_version: "3.0.0".into(),
            language_code: Some("en".into()),
            font: String::new(),
            theme_mode: crosspaste_ui_core::ThemeMode::System,
            enable_auto_start_up: false,
            auto_download_update: false,
            enable_debug_mode: false,
            search_window_height: 320,
            search_window_cover_taskbar: false,
            show_dock_icon: true,
            show_paste_panel_button: true,
            paste_panel_button_size: crosspaste_ui_core::PastePanelButtonSize::Normal,
            enable_pasteboard_listening: true,
            paste_primary_type_only: false,
            legacy_software_compatibility: false,
            enable_url_preview: true,
            enable_sound_effect: true,
            source_exclusions: Vec::new(),
            source_exclusion_patterns: Vec::new(),
            max_non_file_paste_size_mib: 16,
            max_backup_file_size_mib: 64,
            large_file_destination_path: String::new(),
            resolved_large_file_destination_path: "/tmp".into(),
            port: 13135,
            enable_discovery: true,
            use_network_interfaces: Vec::new(),
            unresolved_legacy_network_interfaces: Vec::new(),
            enable_encrypt_sync: true,
            enable_clipboard_relay: false,
            enable_auto_paste_pull: true,
            enable_auto_pull_write_clipboard: false,
            enable_remote_show_pairing_code: true,
            enable_sync_text: true,
            enable_sync_url: true,
            enable_sync_html: true,
            enable_sync_rtf: true,
            enable_sync_image: true,
            enable_sync_file: true,
            enable_sync_color: true,
            enabled_sync_file_size_limit: true,
            max_sync_file_size_mib: 128,
            use_default_storage_path: true,
            storage_path: String::new(),
            effective_storage_path: "/tmp/crosspaste".into(),
            enable_expiration_cleanup: true,
            image_clean_time_index: 0,
            file_clean_time_index: 0,
            enable_threshold_cleanup: true,
            max_storage_mib: 1024,
            cleanup_percentage: 20,
            show_tutorial: false,
            last_seen_changelog_version: "3.0.0".into(),
            show_changelog_badge: false,
            ocr_language: "eng".into(),
            use_manual_proxy: false,
            proxy_type: String::new(),
            proxy_host: String::new(),
            proxy_port: String::new(),
            show_grant_accessibility: false,
            show_install_cli_prompt: false,
            enable_mcp_server: false,
            mcp_server_port: 13130,
            linux_remote_desktop_restore_token: String::new(),
        };
        assert!(should_apply_settings_snapshot(None, &rev2));
        let mut rev1 = rev2.clone();
        rev1.revision = 1;
        assert!(
            !should_apply_settings_snapshot(Some(&rev2), &rev1),
            "Strictly older settings snapshot must be rejected"
        );
        assert!(should_apply_settings_snapshot(Some(&rev2), &rev2));
        rev2.revision = 3;
        assert!(should_apply_settings_snapshot(Some(&rev1), &rev2));
    }
}
