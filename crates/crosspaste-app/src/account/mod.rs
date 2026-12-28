//! CrossPaste Cloud account authentication and session management.
//!
//! Talks to `crosspaste-cloud` (`https://api.crosspastecloud.com`) using the same wire contract
//! and session lifecycle semantics as `crosspaste-mobile`:
//! - 6-digit email verification code login (`/v1/auth/code/start`, `/v1/auth/code/verify`)
//! - Device identity proof signed with this device's P-256 signing key (`/v1/auth/device-token`)
//! - In-memory JWT caching with proactive 120s single-flight refresh, clock-skew correction, and
//!   single HTTP 401 retry
//! - Account info, active device list, device removal, sign-out, and account deletion

pub mod blob_transfer;
pub mod client;
pub mod cloud_link;
pub mod content_key;
pub mod content_key_manager;
pub mod device_key;
pub mod device_registry;
pub mod provisional_delete;
pub mod rules;
pub mod session;
pub mod sync_api;
pub mod sync_models;
pub mod types;

pub use blob_transfer::{
    BlobCheckpointCallback, BlobProgressCallback, CloudBlobDownloadRequest,
    CloudBlobTransferClient, CloudBlobUploadRequest, ERROR_CRYPTO_FAILED, ERROR_INTEGRITY_MISMATCH,
    ERROR_PRESIGNED_EXPIRED, ERROR_RANGE_RESET_REQUIRED, ERROR_SOURCE_MODIFIED,
    ERROR_STREAM_TRUNCATED, HttpCloudBlobTransferClient,
};
pub use client::{
    CLOUD_API_BASE_URL, CLOUD_API_BASE_URL_ENV, CloudAccountClient, HttpCloudAccountClient,
};
pub use cloud_link::{
    CloudDeviceEventKind, CloudLink, CloudLinkConfig, CloudLinkEvent, CloudLinkState,
};
pub use content_key::{
    CloudContentKey, CloudContentKeyStore, FileCloudContentKeyStore, InMemoryCloudContentKeyStore,
};
pub use content_key_manager::{CloudContentKeyManager, ContentKeyResolution};
pub use device_key::CloudDeviceKey;
pub use device_registry::{AccountDeviceRegistry, CloudAccountDevice, CloudDevicesSnapshot};
pub use provisional_delete::{
    FileProvisionalCloudDeleteStore, InMemoryProvisionalCloudDeleteStore,
    ProvisionalCloudDeleteStore,
};
pub use rules::{
    EMAIL_CODE_LENGTH, is_valid_email, is_valid_email_code, normalize_email, sanitize_email_code,
};
pub use session::{
    CHECK_INTERVAL_MS, CloudSession, CloudSessionSnapshot, CloudSessionState, CloudSessionStore,
    MAX_DEVICES, StateCloudSessionStore, TOKEN_REFRESH_LEAD_SECONDS,
};
pub use sync_api::{
    CloudSyncApi, DEFAULT_LIST_LIMIT, DEFAULT_MANIFEST_MERGE_MAX_ATTEMPTS, HttpCloudSyncApi,
    MAX_BLOBS_PER_ITEM, MAX_ITEM_ID_LENGTH, MAX_LIST_LIMIT, build_sync_websocket_url,
    expand_item_target_scope,
};
pub use sync_models::{
    CloudBlobDeclaration, CloudDownloadTarget, CloudItem, CloudItemCompleteResponse,
    CloudItemDownloadsResponse, CloudItemKind, CloudItemPage, CloudItemUpsertRequest,
    CloudItemUpsertResponse, CloudManifestMergeResult, CloudManifestPatchRequest,
    CloudManifestPatchResponse, CloudUploadTarget, CloudWebSocketCloseInfo, CloudWebSocketOpener,
    CloudWebSocketSession,
};
pub use types::{
    AccessToken, AuthSessionResponse, CloudAccount, CloudDevice, CloudDeviceList, CloudEntitlement,
    CloudFailure, CloudIdentity, CloudPlan, CloudQuota, CloudResult, ContentKeyResponse,
    DeviceRegistration, DeviceTokenRequest, EmailCodeStartRequest, EmailCodeStartResponse,
    EmailCodeVerifyRequest, SignInProvider, StoredCloudSession,
};
