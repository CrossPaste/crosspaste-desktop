//! Wire DTOs and constants for the local `/plugin/v1/*` control-plane HTTP API.

use std::fmt;

use serde::{Deserialize, Serialize};

pub const PLUGIN_API_VERSION: i32 = 1;
pub const PLUGIN_AUTH_TOKEN_HEADER: &str = "X-CrossPaste-Plugin-Token";
pub const MAX_PSK_CONTEXT_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSelfDto {
    pub api_version: i32,
    pub plugin_id: String,
    pub app_version: String,
    pub app_instance_id: String,
    pub device_name: String,
    pub platform: String,
    pub sync_port: i32,
    pub local_addresses: Vec<String>,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDeviceDto {
    pub app_instance_id: String,
    pub device_name: String,
    pub note_name: Option<String>,
    pub platform: String,
    pub app_version: String,
    pub connect_state: i32,
    pub is_online: bool,
    pub connect_host_address: Option<String>,
    pub port: i32,
    pub allow_send: bool,
    pub allow_receive: bool,
    pub tls_pinned: bool,
    pub min_transport_version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PluginDeviceWatchEvent {
    Snapshot { devices: Vec<PluginDeviceDto> },
    Upsert { device: PluginDeviceDto },
    Removed { app_instance_id: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDerivePskRequest {
    #[serde(default)]
    pub context: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDerivePskResponse {
    pub plugin_id: String,
    pub local_app_instance_id: String,
    pub peer_app_instance_id: String,
    pub context: String,
    pub key_id: String,
    pub psk_base64: String,
    pub transport_security: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginClipboardSyncHintRequest {
    pub peer_app_instance_id: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginClipboardSyncHintResponse {
    pub accepted: bool,
    pub peer_online: bool,
}

/// Response payload from `GET /plugin/v1/account` (`MONETIZATION.md` §4.2).
///
/// Never carries CrossPaste's primary session `accessToken`; only forwards a short-lived,
/// plugin-scoped `accountAssertion` JWT minted by `crosspaste-cloud`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginAccountDto {
    pub signed_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_assertion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

impl PluginAccountDto {
    pub fn signed_out() -> Self {
        Self {
            signed_in: false,
            email: None,
            account_assertion: None,
            expires_at: None,
        }
    }

    pub fn signed_in(email: String, account_assertion: String, expires_at: u64) -> Self {
        Self {
            signed_in: true,
            email: Some(email),
            account_assertion: Some(account_assertion),
            expires_at: Some(expires_at),
        }
    }
}

impl fmt::Debug for PluginAccountDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginAccountDto")
            .field("signed_in", &self.signed_in)
            .field("email", &self.email)
            .field(
                "account_assertion",
                &self.account_assertion.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_at", &self.expires_at)
            .finish()
    }
}
