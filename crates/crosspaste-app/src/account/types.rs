//! Wire DTOs and domain models for `crosspaste-cloud` (`docs/openapi.yaml`).

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Sign-in identity provider matching `crosspaste-cloud` (`email`, `google`, `apple`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignInProvider {
    Email,
    Google,
    Apple,
}

impl SignInProvider {
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Google => "google",
            Self::Apple => "apple",
        }
    }

    pub fn from_wire_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "email" => Some(Self::Email),
            "google" => Some(Self::Google),
            "apple" => Some(Self::Apple),
            _ => None,
        }
    }
}

impl fmt::Display for SignInProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.wire_name())
    }
}

impl Serialize for SignInProvider {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.wire_name())
    }
}

impl<'de> Deserialize<'de> for SignInProvider {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_wire_name(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown sign-in provider: {raw}")))
    }
}

/// Effective CrossPaste Cloud entitlement plan (`openapi.yaml` -> `components.schemas.Plan`).
///
/// Unknown wire values degrade safely to [`Self::None`] instead of failing deserialization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CloudPlan {
    #[default]
    None,
    CloudMonthly,
    CloudYearly,
    CloudLifetime,
}

impl CloudPlan {
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::CloudMonthly => "cloud_monthly",
            Self::CloudYearly => "cloud_yearly",
            Self::CloudLifetime => "cloud_lifetime",
        }
    }

    pub fn from_wire_name(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cloud_monthly" => Self::CloudMonthly,
            "cloud_yearly" => Self::CloudYearly,
            "cloud_lifetime" => Self::CloudLifetime,
            _ => Self::None,
        }
    }

    pub fn has_cloud_entitlement(self) -> bool {
        self != Self::None
    }
}

impl Serialize for CloudPlan {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.wire_name())
    }
}

impl<'de> Deserialize<'de> for CloudPlan {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<String>::deserialize(deserializer)?;
        Ok(raw.as_deref().map(Self::from_wire_name).unwrap_or_default())
    }
}

/// Per-account cloud storage and retention limits (`openapi.yaml` -> `components.schemas.Quota`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CloudQuota {
    pub storage_bytes: i64,
    pub max_item_bytes: i64,
    pub retention_days: i32,
}

/// Snapshot of the signed-in account's server-side CrossPaste Cloud entitlement and usage.
///
/// `entitlement_ends_at` is in Unix epoch seconds (`None` for [`CloudPlan::None`],
/// [`CloudPlan::CloudLifetime`], or before `/v1/account` has been fetched).
/// `entitlements` holds informational active plugin/product entitlement IDs reported by
/// `GET /v1/account` (e.g. `["com.crosspaste.mouse.v1"]`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudEntitlement {
    pub plan: CloudPlan,
    pub entitlement_ends_at: Option<i64>,
    pub entitlements: Vec<String>,
    /// True once `GET /v1/account` has confirmed the account's `entitlements` list (or a
    /// non-empty list was hydrated from local storage). False for newly signed-in sessions before
    /// `/v1/account` finishes and for legacy persisted sessions from older builds.
    pub entitlements_known: bool,
    /// True once the server has confirmed `plan` / `quota` for the current session (via
    /// sign-in, `POST /v1/auth/device-token`, or `GET /v1/account`). False on cold start after
    /// restoring `StoredCloudSession` from `state.json` until the first server check finishes.
    pub entitlement_resolved: bool,
    pub quota: CloudQuota,
    pub used_bytes: i64,
}

impl CloudEntitlement {
    pub fn has_cloud(&self) -> bool {
        self.plan.has_cloud_entitlement()
    }

    pub fn has_entitlement(&self, entitlement: &str) -> bool {
        self.entitlements.iter().any(|item| item == entitlement)
    }
}

/// Normalizes informational entitlement IDs by trimming whitespace, dropping blanks, and
/// deduplicating while preserving wire order.
pub fn normalize_entitlements(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let trimmed = entry.trim();
        if trimmed.is_empty() || out.iter().any(|existing: &String| existing == trimmed) {
            continue;
        }
        out.push(trimmed.to_owned());
    }
    out
}

/// Device profile submitted when registering or refreshing this machine during sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRegistration {
    pub app_instance_id: String,
    pub name: String,
    pub platform: String,
    pub sign_public_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailCodeStartRequest {
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailCodeStartResponse {
    pub challenge_id: String,
    pub retry_after_seconds: u32,
    pub expires_in_seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailCodeVerifyRequest {
    pub challenge_id: String,
    pub code: String,
    pub device: DeviceRegistration,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceTokenRequest {
    pub device_id: String,
    pub timestamp: i64,
    pub nonce: String,
    pub signature: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessToken {
    pub access_token: String,
    pub expires_in: i64,
    #[serde(default)]
    pub plan: CloudPlan,
    #[serde(default)]
    pub quota: CloudQuota,
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessToken")
            .field("access_token", &"[REDACTED]")
            .field("expires_in", &self.expires_in)
            .field("plan", &self.plan)
            .field("quota", &self.quota)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSessionResponse {
    pub account_id: String,
    pub device_id: String,
    pub is_new_account: bool,
    pub token: AccessToken,
}

/// One identity attached to an account; `subject` is the email when known, otherwise the provider id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudIdentity {
    pub provider: String,
    pub subject: String,
}

/// Per-account symmetric content key response returned by `GET /v1/account/content-key`
/// (`openapi.yaml` -> `components.schemas.ContentKey`).
///
/// Redacts `key` in [`fmt::Debug`] so key material never leaks into logs or crash dumps.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentKeyResponse {
    pub key_id: String,
    pub algorithm: String,
    pub key: String,
    pub created_at: i64,
}

impl fmt::Debug for ContentKeyResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContentKeyResponse")
            .field("key_id", &self.key_id)
            .field("algorithm", &self.algorithm)
            .field("key", &"[REDACTED]")
            .field("created_at", &self.created_at)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginAssertionRequest {
    pub plugin_id: String,
}

/// Short-lived plugin-scoped account assertion returned by `POST /v1/account/plugin-assertion`.
///
/// Kept strictly in memory (never persisted to disk) and redacted in `Debug` output.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginAssertionResponse {
    pub plugin_id: String,
    pub email: String,
    pub account_assertion: String,
    pub expires_in: i64,
    pub expires_at: i64,
    pub scope: String,
}

impl fmt::Debug for PluginAssertionResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginAssertionResponse")
            .field("plugin_id", &self.plugin_id)
            .field("email", &self.email)
            .field("account_assertion", &"[REDACTED]")
            .field("expires_in", &self.expires_in)
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudAccount {
    pub account_id: String,
    #[serde(default)]
    pub identities: Vec<CloudIdentity>,
    #[serde(default)]
    pub plan: CloudPlan,
    #[serde(default)]
    pub entitlement_ends_at: Option<i64>,
    #[serde(default)]
    pub entitlements: Vec<String>,
    #[serde(default)]
    pub quota: CloudQuota,
    #[serde(default)]
    pub used_bytes: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default = "default_true")]
    pub can_delete_account: bool,
}

impl CloudAccount {
    /// Returns the display email for a session signed in with `provider`, preferring an identity
    /// matching `provider.wire_name()` and falling back to the first identity carrying an email.
    pub fn display_email(&self, provider: SignInProvider) -> Option<String> {
        let preferred = self
            .identities
            .iter()
            .find(|id| id.provider == provider.wire_name() && id.subject.contains('@'))
            .map(|id| id.subject.clone());
        preferred.or_else(|| {
            self.identities
                .iter()
                .find(|id| id.subject.contains('@'))
                .map(|id| id.subject.clone())
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDevice {
    pub device_id: String,
    #[serde(default)]
    pub app_instance_id: String,
    pub name: String,
    pub platform: String,
    #[serde(default)]
    pub client_version: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_seen_at: Option<i64>,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub is_current: bool,
    #[serde(default)]
    pub is_owner: bool,
    #[serde(default)]
    pub can_remove: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDeviceList {
    #[serde(default)]
    pub devices: Vec<CloudDevice>,
    #[serde(default = "default_max_devices")]
    pub max_devices: u32,
    #[serde(default = "default_true")]
    pub can_manage_devices: bool,
}

/// Signed-in session metadata persisted in `state.json`.
///
/// Contains no bearer token or secret key material: the device signing key stays in platform
/// secure storage (`encrypt/secure.data`), and access tokens stay in memory only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredCloudSession {
    pub account_id: String,
    pub device_id: String,
    pub key_fingerprint: String,
    pub provider: SignInProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entitlements: Vec<String>,
    /// True once `GET /v1/account` has hydrated `entitlements` for this session.
    #[serde(default, skip_serializing_if = "is_false")]
    pub entitlements_known: bool,
    pub last_checked_at: i64,
}

/// Outcome of one `crosspaste-cloud` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudResult<T> {
    Ok(T),
    /// Only produced by `POST /v1/auth/device-token` on `device_revoked` or `device_unknown`,
    /// or locally (`no_session`) when no session is persisted.
    SignedOut {
        code: String,
    },
    /// Only produced by `POST /v1/auth/device-token` on `clock_skew` with `serverTime`.
    ClockSkew {
        server_time: i64,
    },
    Failed(CloudFailure),
}

impl<T> CloudResult<T> {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }
}

/// Non-terminal request failure.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudFailure {
    /// `None` when no HTTP response arrived (network/TLS/timeout error).
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: Option<String>,
    pub retry_after_seconds: Option<u32>,
    /// Populated by `POST /v1/items/{itemId}/complete` on 409 when blobs are missing/mismatched.
    pub missing_blob_indices: Vec<i32>,
}

impl CloudFailure {
    pub const INVALID_REQUEST: &'static str = "invalid_request";
    pub const UNAUTHORIZED: &'static str = "unauthorized";
    pub const NOT_FOUND: &'static str = "not_found";
    pub const CONFLICT: &'static str = "conflict";
    pub const ITEM_DELETED: &'static str = "item_deleted";
    pub const SEQ_CONFLICT: &'static str = "seq_conflict";
    pub const SUBSCRIPTION_REQUIRED: &'static str = "subscription_required";
    pub const QUOTA_EXCEEDED: &'static str = "quota_exceeded";
    pub const ITEM_TOO_LARGE: &'static str = "item_too_large";
    pub const RATE_LIMITED: &'static str = "rate_limited";
    pub const DEVICE_MANAGE_FORBIDDEN: &'static str = "device_manage_forbidden";
    pub const ACCOUNT_DELETE_FORBIDDEN: &'static str = "account_delete_forbidden";
    pub const STALE_SIGN_IN: &'static str = "stale_sign_in";
    pub const SESSION_PERSIST_FAILED: &'static str = "session_persist_failed";
    pub const CONTENT_KEY_ID_MISMATCH: &'static str = "content_key_id_mismatch";

    pub fn network(message: impl Into<String>) -> Self {
        Self {
            status: None,
            code: None,
            message: Some(message.into()),
            retry_after_seconds: None,
            missing_blob_indices: Vec::new(),
        }
    }

    pub fn invalid_request(message: Option<String>) -> Self {
        Self {
            status: Some(400),
            code: Some(Self::INVALID_REQUEST.to_owned()),
            message,
            retry_after_seconds: None,
            missing_blob_indices: Vec::new(),
        }
    }

    pub fn stale_sign_in() -> Self {
        Self {
            status: None,
            code: Some(Self::STALE_SIGN_IN.to_owned()),
            message: None,
            retry_after_seconds: None,
            missing_blob_indices: Vec::new(),
        }
    }

    pub fn session_persist_failed(message: impl Into<String>) -> Self {
        Self {
            status: None,
            code: Some(Self::SESSION_PERSIST_FAILED.to_owned()),
            message: Some(message.into()),
            retry_after_seconds: None,
            missing_blob_indices: Vec::new(),
        }
    }

    pub fn content_key_id_mismatch(expected_key_id: &str, actual_key_id: &str) -> Self {
        Self {
            status: Some(200),
            code: Some(Self::CONTENT_KEY_ID_MISMATCH.to_owned()),
            message: Some(format!(
                "expected content key '{expected_key_id}', server returned '{actual_key_id}'"
            )),
            retry_after_seconds: None,
            missing_blob_indices: Vec::new(),
        }
    }

    pub fn is_network_error(&self) -> bool {
        self.status.is_none() && self.code.is_none()
    }

    pub fn is_session_persist_failed(&self) -> bool {
        self.code.as_deref() == Some(Self::SESSION_PERSIST_FAILED)
    }

    pub fn is_content_key_id_mismatch(&self) -> bool {
        self.code.as_deref() == Some(Self::CONTENT_KEY_ID_MISMATCH)
    }

    pub fn is_invalid_request(&self) -> bool {
        self.status == Some(400) || self.code.as_deref() == Some(Self::INVALID_REQUEST)
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == Some(401) || self.code.as_deref() == Some(Self::UNAUTHORIZED)
    }

    pub fn is_not_found(&self) -> bool {
        self.status == Some(404) || self.code.as_deref() == Some(Self::NOT_FOUND)
    }

    pub fn is_conflict(&self) -> bool {
        self.status == Some(409) || self.code.as_deref() == Some(Self::CONFLICT)
    }

    pub fn is_item_deleted(&self) -> bool {
        self.code.as_deref() == Some(Self::ITEM_DELETED)
    }

    pub fn is_seq_conflict(&self) -> bool {
        self.code.as_deref() == Some(Self::SEQ_CONFLICT)
            || (self.status == Some(409) && !self.is_item_deleted())
    }

    pub fn is_subscription_required(&self) -> bool {
        self.status == Some(402) || self.code.as_deref() == Some(Self::SUBSCRIPTION_REQUIRED)
    }

    pub fn is_rate_limited(&self) -> bool {
        self.status == Some(429) || self.code.as_deref() == Some(Self::RATE_LIMITED)
    }

    pub fn is_retryable(&self) -> bool {
        match self.status {
            None => self.code.is_none() || self.code.as_deref() == Some("ws_disconnected"),
            Some(408 | 429 | 500..=599) => true,
            Some(_) => false,
        }
    }

    pub fn describe(&self) -> String {
        let mut out = match self.status {
            Some(status) => format!("http_{status}"),
            None => "network_error".to_owned(),
        };
        if let Some(code) = self.code.as_deref().filter(|c| !c.is_empty()) {
            out.push(':');
            out.push_str(code);
        }
        out
    }

    pub fn is_device_manage_forbidden(&self) -> bool {
        self.code.as_deref() == Some(Self::DEVICE_MANAGE_FORBIDDEN)
    }

    pub fn is_account_delete_forbidden(&self) -> bool {
        self.code.as_deref() == Some(Self::ACCOUNT_DELETE_FORBIDDEN)
    }

    pub fn is_owner_action_forbidden(&self) -> bool {
        self.is_device_manage_forbidden() || self.is_account_delete_forbidden()
    }

    pub fn is_stale_sign_in(&self) -> bool {
        self.code.as_deref() == Some(Self::STALE_SIGN_IN)
    }
}

fn default_true() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_max_devices() -> u32 {
    5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_plan_unknown_wire_value_degrades_to_none() {
        let parsed: CloudPlan = serde_json::from_str("\"cloud_future_tier\"").unwrap();
        assert_eq!(parsed, CloudPlan::None);
        assert!(!parsed.has_cloud_entitlement());

        let monthly: CloudPlan = serde_json::from_str("\"cloud_monthly\"").unwrap();
        assert_eq!(monthly, CloudPlan::CloudMonthly);
        assert!(monthly.has_cloud_entitlement());
    }

    #[test]
    fn display_email_prefers_matching_provider_then_falls_back() {
        let account = CloudAccount {
            account_id: "acc-1".into(),
            identities: vec![
                CloudIdentity {
                    provider: "google".into(),
                    subject: "google@example.com".into(),
                },
                CloudIdentity {
                    provider: "email".into(),
                    subject: "email@example.com".into(),
                },
            ],
            plan: CloudPlan::None,
            entitlement_ends_at: None,
            entitlements: Vec::new(),
            quota: CloudQuota::default(),
            used_bytes: 0,
            created_at: 0,
            can_delete_account: true,
        };
        assert_eq!(
            account.display_email(SignInProvider::Email).as_deref(),
            Some("email@example.com")
        );
        assert_eq!(
            account.display_email(SignInProvider::Apple).as_deref(),
            Some("google@example.com")
        );
    }

    #[test]
    fn plugin_assertion_response_redacts_jwt_in_debug_and_normalizes_entitlements() {
        let resp = PluginAssertionResponse {
            plugin_id: "com.crosspaste.mouse".into(),
            email: "alice@example.com".into(),
            account_assertion: "eyJhbGciOiJFUzI1NiJ9.secret-payload.sig".into(),
            expires_in: 300,
            expires_at: 1_800_000_000,
            scope: "license:read license:activate".into(),
        };
        let debug = format!("{resp:?}");
        assert!(!debug.contains("secret-payload"), "{debug}");
        assert!(debug.contains("[REDACTED]"), "{debug}");

        let content_key_resp = ContentKeyResponse {
            key_id: "ck_01".into(),
            algorithm: "AES-256-GCM".into(),
            key: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".into(),
            created_at: 1_760_000_000,
        };
        let ck_debug = format!("{content_key_resp:?}");
        assert!(!ck_debug.contains("AAECAwQFBgc"), "{ck_debug}");
        assert!(ck_debug.contains("[REDACTED]"), "{ck_debug}");

        assert_eq!(
            normalize_entitlements(&[
                " com.crosspaste.mouse.v1 ".into(),
                "".into(),
                "com.crosspaste.mouse.v1".into(),
                "com.crosspaste.other.v1".into(),
            ]),
            vec![
                "com.crosspaste.mouse.v1".to_owned(),
                "com.crosspaste.other.v1".to_owned(),
            ]
        );
    }
}
