//! Wire DTOs and constants for the local `/cli` HTTP API (1:1 port of Kotlin `CliApi.kt`).
//!
//! Struct field order matches Kotlin's declaration order for wire parity.

use serde::{Deserialize, Serialize};

/// Version of the local `/cli` HTTP API.
///
/// - 2: `GET /cli/paste/{id}/image` raw-RGBA transcode endpoint (sixel support).
/// - 3: `GET /cli/pair/token` acceptor-side pairing code endpoint.
/// - 4: `POST /cli/devices/add` manual `host[:port]` add and address-based `POST /cli/pair/initiate`.
/// - 5: `/cli/plugins` management endpoints (`list`, `enable`, `disable`, `restart`).
pub const CLI_API_VERSION: i32 = 5;

/// Runtime identifier for long-lived service plugins (matches `crosspaste-plugin::RUNTIME_SERVICE`).
pub const PLUGIN_RUNTIME_SERVICE: &str = "service";

/// Supported capability identifiers for `runtime: "service"` plugins (mirrors `crosspaste-plugin`).
pub mod plugin_capability {
    pub const DEVICES_READ: &str = "devices.read";
    pub const PEER_PSK: &str = "peer.psk";
    pub const CLIPBOARD_SYNC: &str = "clipboard.sync";
    pub const ACCOUNT_READ: &str = "account.read";
}

/// Response headers carrying the exact dimensions of a transcoded image.
pub const CLI_IMAGE_WIDTH_HEADER: &str = "X-Image-Width";
pub const CLI_IMAGE_HEIGHT_HEADER: &str = "X-Image-Height";

/// Request header carrying the per-instance secret token on loopback TCP transports (Windows).
pub const CLI_AUTH_TOKEN_HEADER: &str = "X-CrossPaste-Cli-Token";

pub const CLI_ENDPOINT_FILE_NAME: &str = "cli-endpoint.json";

/// Secondary discovery pointer written by a debug/development app into the installed app's
/// default user-data directory so a PATH-installed CLI can discover the running dev instance.
pub const CLI_DEV_ENDPOINT_FILE_NAME: &str = "cli-endpoint.dev.json";

pub mod pair_credential {
    pub const V2_SAS: &str = "v2-sas";
    pub const V3_PIN: &str = "v3-pin";
}

/// How `GET /cli/pair/token?arm=...` asks to arm the v3 acceptance window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliTokenArm {
    /// First fetch of a CLI invocation: opens the window and resets the guess budget.
    Start,
    /// Subsequent polls of the same invocation: extends an open window without resetting budgets.
    Renew,
}

impl CliTokenArm {
    pub fn from_query(value: Option<&str>) -> Option<Self> {
        match value {
            Some("start") => Some(Self::Start),
            Some("renew") => Some(Self::Renew),
            _ => None,
        }
    }

    pub fn as_query(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Renew => "renew",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliStatusDto {
    pub app_version: String,
    pub app_instance_id: String,
    #[serde(default)]
    pub api_version: i32,
    pub port: i32,
    pub pasteboard_listening: bool,
    pub device_count: usize,
    pub paste_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPasteSummaryDto {
    pub id: i64,
    pub type_name: String,
    pub source: Option<String>,
    pub size: i64,
    pub tagged: bool,
    pub create_time: i64,
    pub preview: String,
    pub remote: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPasteListDto {
    pub items: Vec<CliPasteSummaryDto>,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPasteDetailDto {
    pub id: i64,
    pub type_name: String,
    pub source: Option<String>,
    pub size: i64,
    pub tagged: bool,
    pub create_time: i64,
    pub remote: bool,
    pub hash: String,
    pub content: Option<String>,
    #[serde(default)]
    pub raw_content: Option<String>,
    #[serde(default)]
    pub file_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliDeviceDto {
    pub app_instance_id: String,
    pub device_name: String,
    pub note_name: Option<String>,
    pub platform: String,
    pub app_version: String,
    pub connect_state: i32,
    pub connect_host_address: Option<String>,
    pub port: i32,
    pub allow_send: bool,
    pub allow_receive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliDeviceAddRequest {
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliDeviceAddResultDto {
    pub app_instance_id: String,
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
    pub host: String,
    pub port: i32,
    pub connect_state: i32,
    pub already_paired: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliTagDto {
    pub id: i64,
    pub name: String,
    pub color: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliTagCreateRequest {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliCopyRequest {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliCopyResponse {
    pub id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPasteUpdateRequest {
    pub content: String,
    pub expected_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliConfigSetRequest {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliMessageDto {
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliNearbyDeviceDto {
    pub app_instance_id: String,
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
    pub pairing_version: Option<i32>,
    #[serde(default)]
    pub credential_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPairInitiateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPairSessionDto {
    pub session_id: String,
    pub app_instance_id: String,
    pub device_name: String,
    pub credential_type: String,
    #[serde(default)]
    pub peer_fingerprint: Option<String>,
    #[serde(default)]
    pub pin_expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPairSubmitRequest {
    pub session_id: String,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPairSubmitResultDto {
    pub paired: bool,
    pub retryable: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPairCancelRequest {
    pub session_id: String,
}

fn default_v2_sas() -> String {
    pair_credential::V2_SAS.to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPairRequestDto {
    pub app_instance_id: String,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub token: String,
    #[serde(default = "default_v2_sas")]
    pub credential_type: String,
    #[serde(default)]
    pub pin_expires_at: Option<i64>,
    #[serde(default)]
    pub token_generation: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPairTokenDto {
    #[serde(default)]
    pub requests: Vec<CliPairRequestDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPluginProblemDto {
    pub code: String,
    pub detail: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliServicePluginStateDto {
    pub state: String,
    #[serde(default)]
    pub status_message: Option<String>,
    #[serde(default)]
    pub permission_hint: Option<String>,
    #[serde(default)]
    pub has_settings_ui: bool,
    #[serde(default)]
    pub restart_count: u32,
    #[serde(default)]
    pub can_restart: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_stderr: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPluginDto {
    pub directory_name: String,
    pub directory_path: String,
    pub id: Option<String>,
    pub version: Option<String>,
    pub name: String,
    pub runtime: String,
    pub enabled: bool,
    pub runnable: bool,
    pub toggleable: bool,
    #[serde(default)]
    pub headless: bool,
    #[serde(default)]
    pub paste_types: Vec<String>,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub missing_requirements: Vec<String>,
    #[serde(default)]
    pub problem: Option<CliPluginProblemDto>,
    #[serde(default)]
    pub service: Option<CliServicePluginStateDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPluginListDto {
    pub plugins_directory: String,
    pub plugins: Vec<CliPluginDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPluginEnableRequest {
    pub id: String,
    pub version: String,
    pub runtime: String,
    #[serde(default)]
    pub paste_types: Vec<String>,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPluginActionResultDto {
    pub plugin: CliPluginDto,
    pub message: String,
}
