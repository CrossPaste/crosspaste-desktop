//! Wire DTOs and WebSocket session traits for `crosspaste-cloud` clipboard sync routes
//! (`crosspaste-cloud/docs/openapi.yaml` + Stage A/B contracts).

use std::collections::HashMap;
use std::sync::Arc;

use crosspaste_core::paste::PasteType;
use crosspaste_crypto::cloud_envelope::CloudItemPayloadV1;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::account::client::BoxFuture;
use crate::account::types::{CloudFailure, CloudResult};

/// Clipboard item category on the `crosspaste-cloud` wire contract
/// (`openapi.yaml` -> `components.schemas.ItemKind`).
///
/// Unknown wire values degrade safely to [`Self::Unknown`] so future server additions never
/// break deserialization of an entire [`CloudItemPage`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CloudItemKind {
    Text,
    Url,
    Html,
    Rtf,
    Color,
    Image,
    File,
    #[default]
    Unknown,
}

impl CloudItemKind {
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Url => "url",
            Self::Html => "html",
            Self::Rtf => "rtf",
            Self::Color => "color",
            Self::Image => "image",
            Self::File => "file",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_wire_name(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" => Self::Text,
            "url" => Self::Url,
            "html" => Self::Html,
            "rtf" => Self::Rtf,
            "color" => Self::Color,
            "image" => Self::Image,
            "file" => Self::File,
            _ => Self::Unknown,
        }
    }

    pub fn to_paste_type(self) -> PasteType {
        match self {
            Self::Text => PasteType::TEXT,
            Self::Url => PasteType::URL,
            Self::Html => PasteType::HTML,
            Self::Rtf => PasteType::RTF,
            Self::Color => PasteType::COLOR,
            Self::Image => PasteType::IMAGE,
            Self::File => PasteType::FILE,
            Self::Unknown => PasteType::INVALID,
        }
    }

    pub fn from_paste_type(paste_type: PasteType) -> Option<Self> {
        match paste_type {
            PasteType::TEXT => Some(Self::Text),
            PasteType::URL => Some(Self::Url),
            PasteType::HTML => Some(Self::Html),
            PasteType::RTF => Some(Self::Rtf),
            PasteType::COLOR => Some(Self::Color),
            PasteType::IMAGE => Some(Self::Image),
            PasteType::FILE => Some(Self::File),
            _ => None,
        }
    }
}

impl Serialize for CloudItemKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.wire_name())
    }
}

impl<'de> Deserialize<'de> for CloudItemKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<String>::deserialize(deserializer)?;
        Ok(raw.as_deref().map(Self::from_wire_name).unwrap_or_default())
    }
}

/// R2 blob ciphertext declaration sent in `PUT /v1/items/{itemId}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudBlobDeclaration {
    pub idx: i32,
    pub cipher_size: i64,
}

/// Request body for `PUT /v1/items/{itemId}` (supports `inlineCipher` + `blobs` coexistence).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudItemUpsertRequest {
    pub kind: CloudItemKind,
    pub key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_cipher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blobs: Option<Vec<CloudBlobDeclaration>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
}

/// Presigned R2 PUT upload target returned by `PUT /v1/items/{itemId}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudUploadTarget {
    pub idx: i32,
    #[serde(default = "default_put_method")]
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub expires_at: i64,
}

/// Response body for `PUT /v1/items/{itemId}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudItemUpsertResponse {
    pub item_id: String,
    pub complete: bool,
    #[serde(default)]
    pub seq: Option<i64>,
    #[serde(default)]
    pub uploads: Vec<CloudUploadTarget>,
}

/// Cloud item metadata + optional inline ciphertext returned by `GET /v1/items` and
/// `GET /v1/items/{itemId}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudItem {
    pub item_id: String,
    pub seq: i64,
    #[serde(default)]
    pub kind: CloudItemKind,
    #[serde(default)]
    pub origin_device_id: String,
    #[serde(default)]
    pub origin_app_instance_id: Option<String>,
    #[serde(default)]
    pub key_id: String,
    #[serde(default)]
    pub cipher_size: i64,
    #[serde(default)]
    pub inline_cipher: Option<String>,
    #[serde(default)]
    pub blob_count: i32,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

/// Catch-up listing page returned by `GET /v1/items?after=&limit=`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudItemPage {
    #[serde(default)]
    pub items: Vec<CloudItem>,
    pub next_after: i64,
    #[serde(default)]
    pub has_more: bool,
}

/// Response body for `POST /v1/items/{itemId}/complete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudItemCompleteResponse {
    pub seq: i64,
}

/// Presigned R2 GET download target returned by `POST /v1/items/{itemId}/downloads`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDownloadTarget {
    pub idx: i32,
    pub url: String,
    pub cipher_size: i64,
    pub expires_at: i64,
}

/// Response body for `POST /v1/items/{itemId}/downloads`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudItemDownloadsResponse {
    #[serde(default)]
    pub blobs: Vec<CloudDownloadTarget>,
}

/// Request body for `PATCH /v1/items/{itemId}/manifest` (optimistic-lock `expectedSeq` update).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudManifestPatchRequest {
    pub expected_seq: i64,
    pub key_id: String,
    pub inline_cipher: String,
}

/// Response body for `PATCH /v1/items/{itemId}/manifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudManifestPatchResponse {
    #[serde(default)]
    pub item_id: String,
    pub seq: i64,
}

/// Outcome of an optimistic-lock read-merge-patch flow (`GET` -> decrypt -> merge/replace
/// `targetScope` -> re-encrypt -> `PATCH /manifest`).
#[derive(Debug, Clone, PartialEq)]
pub enum CloudManifestMergeResult {
    Updated {
        item_id: String,
        seq: i64,
        payload: Box<CloudItemPayloadV1>,
        attempts: usize,
    },
    /// Terminal tombstone outcome (`item.deleted == true` on GET or `409 item_deleted` on PATCH).
    /// Callers MUST stop retrying and persist a local tombstone to prevent resurrection.
    ItemDeleted { item_id: String },
    /// Item does not exist on the server (`404 not_found`); caller should upload via `PUT`.
    NotFound { item_id: String },
    /// Session is signed out (`device_revoked` / `device_unknown` / `no_session`).
    SignedOut { code: String },
    /// Non-tombstone failure (network error, exhausted 409 conflicts, 402/413/429/5xx, crypto error).
    Failed(CloudFailure),
}

/// Close frame metadata captured when a `/v1/sync/ws` WebSocket terminates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudWebSocketCloseInfo {
    pub code: Option<u16>,
    pub message: String,
}

/// Thin transport abstraction over a connected `/v1/sync/ws` WebSocket session, enabling
/// concurrent send/receive/close (half-open socket teardown) and deterministic unit testing.
pub trait CloudWebSocketSession: Send + Sync {
    /// Receives the next UTF-8 text frame, or `None` once the session closes or is aborted.
    fn receive_text(&self) -> BoxFuture<'_, Option<String>>;

    /// Sends one UTF-8 text frame over the socket.
    fn send_text<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), String>>;

    /// Closes the WebSocket and cancels any blocked `receive_text()` call. Idempotent.
    fn close<'a>(&'a self, code: u16, message: &'a str) -> BoxFuture<'a, ()>;

    /// Returns close frame metadata if the server closed the socket gracefully.
    fn close_info(&self) -> BoxFuture<'_, Option<CloudWebSocketCloseInfo>>;
}

/// Transport hook used by [`super::sync_api::HttpCloudSyncApi::open_sync_websocket`] to open
/// `/v1/sync/ws` with a Bearer JWT supplied by [`super::session::CloudSession::with_access_token`].
pub trait CloudWebSocketOpener: Send + Sync {
    fn open<'a>(
        &'a self,
        url: &'a str,
        access_token: &'a str,
    ) -> BoxFuture<'a, CloudResult<Arc<dyn CloudWebSocketSession>>>;
}

fn default_put_method() -> String {
    "PUT".to_owned()
}
