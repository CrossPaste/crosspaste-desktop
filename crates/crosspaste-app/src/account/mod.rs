//! CrossPaste Cloud account authentication and session management.
//!
//! Talks to `crosspaste-cloud` (`https://api.crosspastecloud.com`) using the same wire contract
//! and session lifecycle semantics as `crosspaste-mobile`:
//! - 6-digit email verification code login (`/v1/auth/code/start`, `/v1/auth/code/verify`)
//! - Device identity proof signed with this device's P-256 signing key (`/v1/auth/device-token`)
//! - In-memory JWT caching with proactive 120s single-flight refresh, clock-skew correction, and
//!   single HTTP 401 retry
//! - Account info, active device list, device removal, sign-out, and account deletion

pub mod client;
pub mod content_key;
pub mod device_key;
pub mod rules;
pub mod session;
pub mod types;

pub use client::{
    CLOUD_API_BASE_URL, CLOUD_API_BASE_URL_ENV, CloudAccountClient, HttpCloudAccountClient,
};
pub use content_key::{
    CloudContentKey, CloudContentKeyStore, FileCloudContentKeyStore, InMemoryCloudContentKeyStore,
};
pub use device_key::CloudDeviceKey;
pub use rules::{
    EMAIL_CODE_LENGTH, is_valid_email, is_valid_email_code, normalize_email, sanitize_email_code,
};
pub use session::{
    CHECK_INTERVAL_MS, CloudSession, CloudSessionSnapshot, CloudSessionState, CloudSessionStore,
    MAX_DEVICES, PLUGIN_ASSERTION_REFRESH_LEAD_SECONDS, StateCloudSessionStore,
    TOKEN_REFRESH_LEAD_SECONDS,
};
pub use types::{
    AccessToken, AuthSessionResponse, CloudAccount, CloudDevice, CloudDeviceList, CloudEntitlement,
    CloudFailure, CloudIdentity, CloudPlan, CloudQuota, CloudResult, ContentKeyResponse,
    DeviceRegistration, DeviceTokenRequest, EmailCodeStartRequest, EmailCodeStartResponse,
    EmailCodeVerifyRequest, PluginAssertionRequest, PluginAssertionResponse, SignInProvider,
    StoredCloudSession, normalize_entitlements,
};
