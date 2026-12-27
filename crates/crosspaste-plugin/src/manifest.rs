//! Port of Kotlin `com.crosspaste.plugin.PluginManifest`.

use std::collections::{HashMap, HashSet};

use crosspaste_core::paste::PasteType;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub const RUNTIME_PROCESS: &str = "process";
pub const RUNTIME_SERVICE: &str = "service";

pub const DEFAULT_STARTUP_TIMEOUT_MS: u64 = 10_000;
pub const MIN_STARTUP_TIMEOUT_MS: u64 = 100;
pub const MAX_STARTUP_TIMEOUT_MS: u64 = 60_000;

pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 5_000;
pub const MIN_SHUTDOWN_TIMEOUT_MS: u64 = 100;
pub const MAX_SHUTDOWN_TIMEOUT_MS: u64 = 30_000;

/// Supported capability identifiers for `runtime: "service"` plugins.
pub mod capability {
    pub const DEVICES_READ: &str = "devices.read";
    pub const PEER_PSK: &str = "peer.psk";
    pub const CLIPBOARD_SYNC: &str = "clipboard.sync";
    pub const ACCOUNT_READ: &str = "account.read";
    pub const ALL: &[&str] = &[DEVICES_READ, PEER_PSK, CLIPBOARD_SYNC, ACCOUNT_READ];
}

/// Restart behavior when a running service plugin exits unexpectedly.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceRestartPolicy {
    #[default]
    OnFailure,
    Never,
}

fn default_startup_timeout_ms() -> u64 {
    DEFAULT_STARTUP_TIMEOUT_MS
}

fn default_shutdown_timeout_ms() -> u64 {
    DEFAULT_SHUTDOWN_TIMEOUT_MS
}

/// Optional lifecycle tuning declared under `"service"` in `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginServiceConfig {
    #[serde(default = "default_startup_timeout_ms")]
    pub startup_timeout_ms: u64,
    #[serde(default = "default_shutdown_timeout_ms")]
    pub shutdown_timeout_ms: u64,
    #[serde(default)]
    pub restart_policy: ServiceRestartPolicy,
}

impl Default for PluginServiceConfig {
    fn default() -> Self {
        Self {
            startup_timeout_ms: DEFAULT_STARTUP_TIMEOUT_MS,
            shutdown_timeout_ms: DEFAULT_SHUTDOWN_TIMEOUT_MS,
            restart_policy: ServiceRestartPolicy::default(),
        }
    }
}

/// The `manifest.json` at the root of a plugin directory.
///
/// `runtime`, `output`, `capabilities`, and `paste_types` stay plain strings so a manifest written
/// for a newer app still parses and can be reported as incompatible instead of unreadable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub min_app_version: Option<String>,
    #[serde(default)]
    pub name: IndexMap<String, String>,
    #[serde(default)]
    pub paste_types: Vec<String>,
    pub runtime: String,
    #[serde(default)]
    pub headless: bool,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub service: Option<PluginServiceConfig>,
    #[serde(default)]
    pub platforms: HashMap<String, PluginPlatform>,
    #[serde(default)]
    pub output: String,
    /// When present, the menu entry becomes a submenu with one item per action.
    #[serde(default)]
    pub actions: Vec<PluginAction>,
}

impl PluginManifest {
    /// Localized plugin title with Kotlin's exact fallback chain, falling back to [`Self::id`].
    pub fn display_name<'a>(&'a self, language: &str) -> &'a str {
        localized_name(&self.name, language).unwrap_or(&self.id)
    }

    pub fn is_process(&self) -> bool {
        self.runtime == RUNTIME_PROCESS
    }

    pub fn is_service(&self) -> bool {
        self.runtime == RUNTIME_SERVICE
    }

    pub fn effective_service_config(&self) -> PluginServiceConfig {
        self.service.clone().unwrap_or_default()
    }

    /// Resolves public manifest paste type names onto internal [`PasteType`] values, ignoring
    /// unknown future types.
    pub fn supported_paste_types(&self) -> HashSet<PasteType> {
        self.paste_types
            .iter()
            .filter_map(|name| public_paste_type(name))
            .collect()
    }
}

/// A submenu item; the chosen [`Self::id`] reaches the process as `CROSSPASTE_ACTION`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginAction {
    pub id: String,
    #[serde(default)]
    pub name: IndexMap<String, String>,
}

impl PluginAction {
    pub fn display_name<'a>(&'a self, language: &str) -> &'a str {
        localized_name(&self.name, language).unwrap_or(&self.id)
    }
}

/// Platform-specific execution recipe inside `manifest.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPlatform {
    /// Normalized architectures (`arm64`, `x64`); `None` means every architecture.
    #[serde(default)]
    pub arch: Option<Vec<String>>,
    /// argv, never parsed by a shell; relative paths resolve against the plugin directory.
    #[serde(default)]
    pub command: Vec<String>,
    /// Executables that must be on PATH.
    #[serde(default)]
    pub requires: Vec<String>,
}

/// How stdout from a successful plugin run is applied by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginOutput {
    ReplaceClipboard,
    NewPaste,
    Notification,
    OpenUrl,
}

impl PluginOutput {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::ReplaceClipboard => "replaceClipboard",
            Self::NewPaste => "newPaste",
            Self::Notification => "notification",
            Self::OpenUrl => "openUrl",
        }
    }

    pub fn from_wire_name(wire_name: &str) -> Option<Self> {
        match wire_name {
            "replaceClipboard" => Some(Self::ReplaceClipboard),
            "newPaste" => Some(Self::NewPaste),
            "notification" => Some(Self::Notification),
            "openUrl" => Some(Self::OpenUrl),
            _ => None,
        }
    }
}

/// Public paste type identifiers published in the plugin manifest contract.
/// Never rename these, even where internal [`PasteType::name`] differs (`url` vs `link`, `files` vs `file`).
pub fn public_paste_type(name: &str) -> Option<PasteType> {
    match name {
        "text" => Some(PasteType::TEXT),
        "html" => Some(PasteType::HTML),
        "rtf" => Some(PasteType::RTF),
        "url" => Some(PasteType::URL),
        "color" => Some(PasteType::COLOR),
        "image" => Some(PasteType::IMAGE),
        "files" => Some(PasteType::FILE),
        _ => None,
    }
}

/// Label for `language` (such as `zh`, `zh_hant`, or `zh-Hant`): exact match, then underscore-
/// normalized, then hyphenated, then base language, then English, then any declared name.
fn localized_name<'a>(name: &'a IndexMap<String, String>, language: &str) -> Option<&'a str> {
    let base_lang = language
        .split('_')
        .next()
        .unwrap_or(language)
        .split('-')
        .next()
        .unwrap_or(language);
    let normalized = language.replace('-', "_");
    let hyphenated = language.replace('_', "-");
    name.get(language)
        .or_else(|| name.get(&normalized))
        .or_else(|| name.get(&hyphenated))
        .or_else(|| name.get(base_lang))
        .or_else(|| name.get("en"))
        .or_else(|| name.values().next())
        .map(String::as_str)
}
