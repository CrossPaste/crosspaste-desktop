//! Authenticated HTTP + WebSocket client for CrossPaste Cloud clipboard sync routes:
//! - `GET /v1/account/content-key`
//! - `GET /v1/items?after=&limit=`
//! - `GET /v1/items/{itemId}`
//! - `PUT /v1/items/{itemId}` (supports `inlineCipher` + `blobs` coexistence)
//! - `PATCH /v1/items/{itemId}/manifest` (optimistic-lock `expectedSeq` update)
//! - `POST /v1/items/{itemId}/complete`
//! - `POST /v1/items/{itemId}/downloads`
//! - `DELETE /v1/items/{itemId}` (idempotent upsert tombstone)
//! - `GET /v1/sync/ws` (real-time WebSocket upgrade)
//!
//! Every authenticated call routes through [`CloudSession::with_access_token`] so cached JWTs are
//! reused and HTTP 401 triggers exactly one forced single-flight refresh and retry.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::codec::{base64_decode, base64_encode};
use crosspaste_core::paste::PasteItem;
use crosspaste_crypto::cloud_envelope::{
    CloudBlobKind, CloudItemPayloadV1, MAX_INLINE_CIPHER_BYTES, decrypt_payload_v1,
    encrypt_payload_v1,
};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{
    AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT,
};
use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};
use tracing::warn;

use crate::account::client::{BoxFuture, resolve_base_url};
use crate::account::content_key::CloudContentKey;
use crate::account::content_key_manager::ContentKeyResolution;
use crate::account::session::CloudSession;
use crate::account::sync_models::{
    CloudItem, CloudItemCompleteResponse, CloudItemDownloadsResponse, CloudItemKind, CloudItemPage,
    CloudItemUpsertRequest, CloudItemUpsertResponse, CloudManifestMergeResult,
    CloudManifestPatchRequest, CloudManifestPatchResponse, CloudWebSocketCloseInfo,
    CloudWebSocketOpener, CloudWebSocketSession,
};
use crate::account::types::{CloudFailure, CloudResult, ContentKeyResponse};
use crate::concurrency::lock;
use crate::config::{ConfigManager, ProxyType};

pub const DEFAULT_LIST_LIMIT: usize = 100;
pub const MAX_LIST_LIMIT: usize = 200;
pub const MAX_ITEM_ID_LENGTH: usize = 64;
pub const MAX_BLOBS_PER_ITEM: usize = 256;
pub const DEFAULT_MANIFEST_MERGE_MAX_ATTEMPTS: usize = 4;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WS_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const WS_MAX_FRAME_SIZE: usize = 1024 * 1024;
const MAX_CACHED_PROXY_CLIENTS: usize = 8;

/// Authenticated HTTP + WebSocket transport interface for CrossPaste Cloud clipboard sync.
pub trait CloudSyncApi: Send + Sync {
    fn base_url(&self) -> &str;

    fn sync_websocket_url(&self) -> String {
        build_sync_websocket_url(self.base_url())
    }

    fn get_content_key(&self) -> BoxFuture<'_, CloudResult<CloudContentKey>>;

    fn list_items(&self, after: i64, limit: usize) -> BoxFuture<'_, CloudResult<CloudItemPage>>;

    fn get_item<'a>(&'a self, item_id: &'a str) -> BoxFuture<'a, CloudResult<CloudItem>>;

    fn put_item<'a>(
        &'a self,
        item_id: &'a str,
        request: &'a CloudItemUpsertRequest,
    ) -> BoxFuture<'a, CloudResult<CloudItemUpsertResponse>>;

    fn patch_item_manifest<'a>(
        &'a self,
        item_id: &'a str,
        request: &'a CloudManifestPatchRequest,
    ) -> BoxFuture<'a, CloudResult<CloudManifestPatchResponse>>;

    fn complete_item<'a>(
        &'a self,
        item_id: &'a str,
    ) -> BoxFuture<'a, CloudResult<CloudItemCompleteResponse>>;

    fn get_item_downloads<'a>(
        &'a self,
        item_id: &'a str,
    ) -> BoxFuture<'a, CloudResult<CloudItemDownloadsResponse>>;

    fn delete_item<'a>(&'a self, item_id: &'a str) -> BoxFuture<'a, CloudResult<()>>;

    fn open_sync_websocket(&self) -> BoxFuture<'_, CloudResult<Arc<dyn CloudWebSocketSession>>>;
}

/// Converts an HTTP(S) cloud API base URL into its `/v1/sync/ws` WebSocket URL.
pub fn build_sync_websocket_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("HTTPS://"))
    {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("HTTP://"))
    {
        format!("ws://{rest}")
    } else {
        trimmed.to_owned()
    };
    format!("{ws_base}/v1/sync/ws")
}

/// Optimistic-lock read-merge-patch helper for expanding an existing cloud item's
/// [`CloudTargetScope`] (or updating its edited snapshot) without re-uploading any R2 blobs:
///
/// 1. `GET /v1/items/{itemId}` — stops immediately on `deleted == true`
///    ([`CloudManifestMergeResult::ItemDeleted`]) or `404`
///    ([`CloudManifestMergeResult::NotFound`]).
/// 2. Decrypts the existing `inlineCipher` manifest (`CloudItemPayloadV1`):
///    - If `local_snapshot` has a changed body (`paste_type`, `hash`, or HTML `background_color`),
///      binds the edited snapshot strictly to `additional_scope` rather than carrying pre-edit
///      recipients forward.
///    - Otherwise merges `current_payload.effective_target_scope().merge(&additional_scope)` while
///      preserving `blobs`, `thumbnail_base64`, `appear_item`, and `collection`.
/// 3. Re-encrypts as a v1 inline manifest (`<= 64 KiB`) and sends `PATCH /v1/items/{itemId}/manifest`
///    with `expectedSeq = item.seq`:
///    - `200 OK` -> [`CloudManifestMergeResult::Updated`]
///    - `409 item_deleted` -> terminal [`CloudManifestMergeResult::ItemDeleted`] (never retried)
///    - `409 seq_conflict` / `conflict` -> retries up to `max_attempts` by re-fetching & re-merging.
#[allow(clippy::too_many_arguments)]
pub async fn expand_item_target_scope<FD, FDfut, FE, FEfut>(
    api: &dyn CloudSyncApi,
    account_id: &str,
    item_id: &str,
    additional_scope: &CloudTargetScope,
    mut resolve_decrypt_key: FD,
    mut resolve_encrypt_key: FE,
    max_attempts: usize,
    local_snapshot: Option<&CloudItemPayloadV1>,
) -> CloudManifestMergeResult
where
    FD: FnMut(String) -> FDfut,
    FDfut: Future<Output = ContentKeyResolution>,
    FE: FnMut() -> FEfut,
    FEfut: Future<Output = ContentKeyResolution>,
{
    if account_id.trim().is_empty()
        || item_id.trim().is_empty()
        || item_id.len() > MAX_ITEM_ID_LENGTH
    {
        return CloudManifestMergeResult::Failed(CloudFailure::invalid_request(Some(
            "Invalid accountId or itemId for manifest patch".to_owned(),
        )));
    }
    let attempts_allowed = max_attempts.max(1);

    for attempt in 1..=attempts_allowed {
        let current_item = match api.get_item(item_id).await {
            CloudResult::Ok(item) => item,
            CloudResult::SignedOut { code } => return CloudManifestMergeResult::SignedOut { code },
            CloudResult::ClockSkew { .. } => {
                return CloudManifestMergeResult::Failed(CloudFailure {
                    status: Some(401),
                    code: Some("clock_skew".to_owned()),
                    ..CloudFailure::default()
                });
            }
            CloudResult::Failed(failure) => {
                return if failure.is_item_deleted() {
                    CloudManifestMergeResult::ItemDeleted {
                        item_id: item_id.to_owned(),
                    }
                } else if failure.is_not_found() {
                    CloudManifestMergeResult::NotFound {
                        item_id: item_id.to_owned(),
                    }
                } else {
                    CloudManifestMergeResult::Failed(failure)
                };
            }
        };

        if current_item.deleted {
            return CloudManifestMergeResult::ItemDeleted {
                item_id: item_id.to_owned(),
            };
        }

        let Some(raw_inline_cipher) = current_item
            .inline_cipher
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        else {
            return CloudManifestMergeResult::Failed(CloudFailure {
                status: None,
                code: Some("missing_inline_cipher".to_owned()),
                message: Some(format!(
                    "Item {item_id} has no inlineCipher manifest to merge"
                )),
                ..CloudFailure::default()
            });
        };

        let decrypt_key = match resolve_decrypt_key(current_item.key_id.clone()).await {
            ContentKeyResolution::Ready(key) if key.is_valid() => key,
            ContentKeyResolution::Ready(_) => {
                return CloudManifestMergeResult::Failed(CloudFailure {
                    status: None,
                    code: Some("invalid_content_key".to_owned()),
                    message: Some(format!(
                        "Resolved content key '{}' failed validation",
                        current_item.key_id
                    )),
                    ..CloudFailure::default()
                });
            }
            ContentKeyResolution::SignedOut { code } => {
                return CloudManifestMergeResult::SignedOut { code };
            }
            ContentKeyResolution::ClockSkew { .. } => {
                return CloudManifestMergeResult::Failed(CloudFailure {
                    status: Some(401),
                    code: Some("clock_skew".to_owned()),
                    ..CloudFailure::default()
                });
            }
            ContentKeyResolution::Failed(failure) => {
                return CloudManifestMergeResult::Failed(failure);
            }
            ContentKeyResolution::KeyMismatch {
                expected_key_id,
                actual_key_id,
            } => {
                return CloudManifestMergeResult::Failed(CloudFailure::content_key_id_mismatch(
                    &expected_key_id,
                    &actual_key_id,
                ));
            }
        };

        let cipher_bytes = match base64_decode(raw_inline_cipher.trim()) {
            Ok(bytes) => bytes,
            Err(err) => {
                return CloudManifestMergeResult::Failed(CloudFailure {
                    status: None,
                    code: Some("invalid_manifest".to_owned()),
                    message: Some(format!("Invalid base64 inlineCipher for {item_id}: {err}")),
                    ..CloudFailure::default()
                });
            }
        };

        let current_payload =
            match decrypt_payload_v1(decrypt_key.key_bytes(), account_id, item_id, &cipher_bytes) {
                Ok(payload) => payload,
                Err(err) => {
                    return CloudManifestMergeResult::Failed(CloudFailure {
                        status: None,
                        code: Some("invalid_manifest".to_owned()),
                        message: Some(err.to_string()),
                        ..CloudFailure::default()
                    });
                }
            };

        let html_bg_changed = match (
            current_payload.appear_item.as_ref(),
            local_snapshot.and_then(|s| s.appear_item.as_ref()),
        ) {
            (Some(PasteItem::Html(cur)), Some(PasteItem::Html(loc))) => {
                cur.background_color() != loc.background_color()
            }
            _ => false,
        };
        let has_payload_blob = current_payload
            .blobs
            .iter()
            .any(|blob| blob.kind == CloudBlobKind::Payload);
        let current_rev = current_payload.effective_content_revision();
        let local_rev = local_snapshot.map_or(0, CloudItemPayloadV1::effective_content_revision);
        // Every real in-place content edit (including stripping nativeFormats and reverting HTML
        // markup back to the same primary hash) increments `content_revision`, whereas local
        // display-metadata updates like `PasteService::update_paste_title` leave it unchanged.
        let rev_changed = if current_payload.appear_item.is_some()
            || current_payload.content_revision.is_some()
            || has_payload_blob
        {
            local_rev > current_rev
        } else {
            false
        };
        let content_changed = local_snapshot.is_some_and(|local| {
            current_payload.paste_type != local.paste_type
                || current_payload.hash != local.hash
                || html_bg_changed
                || rev_changed
        });
        let merged_payload = if content_changed {
            let mut next = local_snapshot
                .expect("content_changed implies local_snapshot is Some")
                .clone();
            next.target_scope = Some(additional_scope.clone());
            next
        } else {
            let merged_scope = current_payload
                .effective_target_scope()
                .merge(additional_scope);
            let mut next = current_payload;
            next.target_scope = Some(merged_scope);
            next
        };

        let encrypt_key = match resolve_encrypt_key().await {
            ContentKeyResolution::Ready(key) if key.is_valid() => key,
            ContentKeyResolution::Ready(_) => {
                return CloudManifestMergeResult::Failed(CloudFailure {
                    status: None,
                    code: Some("invalid_content_key".to_owned()),
                    message: Some(
                        "Resolved active content key failed validation for manifest encryption"
                            .to_owned(),
                    ),
                    ..CloudFailure::default()
                });
            }
            ContentKeyResolution::SignedOut { code } => {
                return CloudManifestMergeResult::SignedOut { code };
            }
            ContentKeyResolution::ClockSkew { .. } => {
                return CloudManifestMergeResult::Failed(CloudFailure {
                    status: Some(401),
                    code: Some("clock_skew".to_owned()),
                    ..CloudFailure::default()
                });
            }
            ContentKeyResolution::Failed(failure) => {
                return CloudManifestMergeResult::Failed(failure);
            }
            ContentKeyResolution::KeyMismatch {
                expected_key_id,
                actual_key_id,
            } => {
                return CloudManifestMergeResult::Failed(CloudFailure::content_key_id_mismatch(
                    &expected_key_id,
                    &actual_key_id,
                ));
            }
        };

        let encrypted_bytes = match encrypt_payload_v1(
            encrypt_key.key_bytes(),
            account_id,
            &merged_payload,
            item_id,
            false,
        ) {
            Ok(bytes) => bytes,
            Err(err) => {
                return CloudManifestMergeResult::Failed(CloudFailure {
                    status: None,
                    code: Some("invalid_manifest".to_owned()),
                    message: Some(err.to_string()),
                    ..CloudFailure::default()
                });
            }
        };

        if encrypted_bytes.len() > MAX_INLINE_CIPHER_BYTES {
            return CloudManifestMergeResult::Failed(CloudFailure {
                status: None,
                code: Some("inline_cipher_too_large".to_owned()),
                message: Some(format!(
                    "Encrypted manifest ({} bytes) exceeds {} byte limit",
                    encrypted_bytes.len(),
                    MAX_INLINE_CIPHER_BYTES
                )),
                ..CloudFailure::default()
            });
        }

        let patch_request = CloudManifestPatchRequest {
            expected_seq: current_item.seq,
            key_id: encrypt_key.key_id,
            inline_cipher: base64_encode(&encrypted_bytes),
        };

        match api.patch_item_manifest(item_id, &patch_request).await {
            CloudResult::Ok(patched) => {
                return CloudManifestMergeResult::Updated {
                    item_id: if patched.item_id.trim().is_empty() {
                        item_id.to_owned()
                    } else {
                        patched.item_id
                    },
                    seq: patched.seq,
                    payload: Box::new(merged_payload),
                    attempts: attempt,
                };
            }
            CloudResult::SignedOut { code } => return CloudManifestMergeResult::SignedOut { code },
            CloudResult::ClockSkew { .. } => {
                return CloudManifestMergeResult::Failed(CloudFailure {
                    status: Some(401),
                    code: Some("clock_skew".to_owned()),
                    ..CloudFailure::default()
                });
            }
            CloudResult::Failed(failure) => {
                if failure.is_item_deleted() {
                    return CloudManifestMergeResult::ItemDeleted {
                        item_id: item_id.to_owned(),
                    };
                }
                if failure.is_not_found() {
                    return CloudManifestMergeResult::NotFound {
                        item_id: item_id.to_owned(),
                    };
                }
                if failure.is_seq_conflict() && attempt < attempts_allowed {
                    continue;
                }
                return CloudManifestMergeResult::Failed(failure);
            }
        }
    }

    CloudManifestMergeResult::Failed(CloudFailure {
        status: Some(409),
        code: Some(CloudFailure::SEQ_CONFLICT.to_owned()),
        message: Some(format!(
            "Manifest optimistic-lock merge exceeded {attempts_allowed} attempts"
        )),
        ..CloudFailure::default()
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProxyKey {
    is_socks: bool,
    host: String,
    port: u16,
}

/// Production [`CloudSyncApi`] backed by `reqwest` + `tokio-tungstenite` + `rustls` and
/// [`CloudSession::with_access_token`].
pub struct HttpCloudSyncApi {
    cloud_session: Arc<CloudSession>,
    config_manager: Arc<ConfigManager>,
    base_url: String,
    direct_client: Result<reqwest::Client, String>,
    proxy_clients: Mutex<HashMap<ProxyKey, reqwest::Client>>,
    ws_opener: Option<Arc<dyn CloudWebSocketOpener>>,
}

impl HttpCloudSyncApi {
    pub fn new(cloud_session: Arc<CloudSession>, config_manager: Arc<ConfigManager>) -> Self {
        let base_url = cloud_session.client_base_url().to_owned();
        let resolved = if base_url.trim().is_empty() {
            resolve_base_url()
        } else {
            base_url
        };
        Self::with_base_url(cloud_session, config_manager, resolved)
    }

    pub fn with_base_url(
        cloud_session: Arc<CloudSession>,
        config_manager: Arc<ConfigManager>,
        base_url: impl Into<String>,
    ) -> Self {
        let base_url = base_url.into().trim().trim_end_matches('/').to_owned();
        let direct_client = build_http_client(None).map_err(|e| e.to_string());
        Self {
            cloud_session,
            config_manager,
            base_url,
            direct_client,
            proxy_clients: Mutex::new(HashMap::new()),
            ws_opener: None,
        }
    }

    pub fn with_websocket_opener(mut self, opener: Arc<dyn CloudWebSocketOpener>) -> Self {
        self.ws_opener = Some(opener);
        self
    }

    fn current_proxy_key(&self) -> Option<ProxyKey> {
        let cfg = self.config_manager.current();
        if !cfg.proxy.use_manual {
            return None;
        }
        let host = cfg.proxy.host.trim();
        if host.is_empty() {
            return None;
        }
        let port: u16 = cfg.proxy.port.trim().parse().ok()?;
        if port == 0 {
            return None;
        }
        Some(ProxyKey {
            is_socks: cfg.proxy.proxy_type == ProxyType::Socks,
            host: host.to_owned(),
            port,
        })
    }

    fn http_client(&self) -> Result<reqwest::Client, CloudFailure> {
        if let Some(key) = self.current_proxy_key() {
            let mut cache = lock(&self.proxy_clients);
            if let Some(existing) = cache.get(&key) {
                return Ok(existing.clone());
            }
            match build_http_client(Some(&key)) {
                Ok(built) => {
                    if cache.len() >= MAX_CACHED_PROXY_CLIENTS {
                        cache.clear();
                    }
                    cache.insert(key, built.clone());
                    return Ok(built);
                }
                Err(error) => {
                    warn!(%error, "Failed to build proxied cloud sync HTTP client; falling back to direct");
                }
            }
        }
        self.direct_client.clone().map_err(CloudFailure::network)
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        route: &'static str,
        builder: reqwest::RequestBuilder,
    ) -> CloudResult<T> {
        self.send_inner(route, builder, |body| {
            serde_json::from_str::<T>(body).map_err(|e| e.to_string())
        })
        .await
    }

    async fn send_empty(
        &self,
        route: &'static str,
        builder: reqwest::RequestBuilder,
    ) -> CloudResult<()> {
        self.send_inner(route, builder, |_| Ok(())).await
    }

    async fn send_inner<T, F>(
        &self,
        route: &'static str,
        builder: reqwest::RequestBuilder,
        parse: F,
    ) -> CloudResult<T>
    where
        F: FnOnce(&str) -> Result<T, String>,
    {
        let response = match builder.send().await {
            Ok(resp) => resp,
            Err(err) => {
                warn!(route, error = %err, "Cloud Sync API request failed with no response");
                return CloudResult::Failed(CloudFailure::network(err.to_string()));
            }
        };
        let status = response.status().as_u16();
        let retry_after_seconds = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&secs| secs > 0);
        let body = match response.text().await {
            Ok(text) => text,
            Err(err) => {
                return CloudResult::Failed(CloudFailure {
                    status: Some(status),
                    code: None,
                    message: Some(err.to_string()),
                    retry_after_seconds,
                    ..CloudFailure::default()
                });
            }
        };
        if (200..300).contains(&status) {
            match parse(&body) {
                Ok(value) => CloudResult::Ok(value),
                Err(err) => CloudResult::Failed(CloudFailure {
                    status: Some(status),
                    code: Some("bad_response".to_owned()),
                    message: Some(err),
                    retry_after_seconds: None,
                    ..CloudFailure::default()
                }),
            }
        } else {
            parse_sync_rejection(route, status, &body, retry_after_seconds)
        }
    }
}

impl CloudSyncApi for HttpCloudSyncApi {
    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn get_content_key(&self) -> BoxFuture<'_, CloudResult<CloudContentKey>> {
        Box::pin(async move {
            let url = format!("{}/v1/account/content-key", self.base_url);
            self.cloud_session
                .with_access_token(|access_token| {
                    let url = url.clone();
                    async move {
                        let client = match self.http_client() {
                            Ok(c) => c,
                            Err(f) => return CloudResult::Failed(f),
                        };
                        let builder = client
                            .get(url)
                            .header(AUTHORIZATION, format!("Bearer {access_token}"));
                        match self
                            .send_json::<ContentKeyResponse>("GET content-key", builder)
                            .await
                        {
                            CloudResult::Ok(resp) => match CloudContentKey::from_response(&resp) {
                                Some(key) => CloudResult::Ok(key),
                                None => CloudResult::Failed(CloudFailure {
                                    status: Some(200),
                                    code: Some("bad_response".to_owned()),
                                    message: Some(format!(
                                        "Invalid content key payload (keyId={})",
                                        resp.key_id
                                    )),
                                    ..CloudFailure::default()
                                }),
                            },
                            CloudResult::SignedOut { code } => CloudResult::SignedOut { code },
                            CloudResult::ClockSkew { server_time } => {
                                CloudResult::ClockSkew { server_time }
                            }
                            CloudResult::Failed(f) => CloudResult::Failed(f),
                        }
                    }
                })
                .await
        })
    }

    fn list_items(&self, after: i64, limit: usize) -> BoxFuture<'_, CloudResult<CloudItemPage>> {
        Box::pin(async move {
            if after < 0 || !(1..=MAX_LIST_LIMIT).contains(&limit) {
                return CloudResult::Failed(CloudFailure::invalid_request(Some(format!(
                    "Invalid list_items bounds: after={after}, limit={limit}"
                ))));
            }
            let url = format!("{}/v1/items?after={after}&limit={limit}", self.base_url);
            self.cloud_session
                .with_access_token(|access_token| {
                    let url = url.clone();
                    async move {
                        let client = match self.http_client() {
                            Ok(c) => c,
                            Err(f) => return CloudResult::Failed(f),
                        };
                        let builder = client
                            .get(url)
                            .header(AUTHORIZATION, format!("Bearer {access_token}"));
                        self.send_json("GET items", builder).await
                    }
                })
                .await
        })
    }

    fn get_item<'a>(&'a self, item_id: &'a str) -> BoxFuture<'a, CloudResult<CloudItem>> {
        Box::pin(async move {
            if let Some(failure) = validate_item_id(item_id) {
                return CloudResult::Failed(failure);
            }
            let encoded = encode_path_segment(item_id);
            let url = format!("{}/v1/items/{encoded}", self.base_url);
            self.cloud_session
                .with_access_token(|access_token| {
                    let url = url.clone();
                    async move {
                        let client = match self.http_client() {
                            Ok(c) => c,
                            Err(f) => return CloudResult::Failed(f),
                        };
                        let builder = client
                            .get(url)
                            .header(AUTHORIZATION, format!("Bearer {access_token}"));
                        self.send_json("GET item", builder).await
                    }
                })
                .await
        })
    }

    fn put_item<'a>(
        &'a self,
        item_id: &'a str,
        request: &'a CloudItemUpsertRequest,
    ) -> BoxFuture<'a, CloudResult<CloudItemUpsertResponse>> {
        Box::pin(async move {
            if let Some(failure) = validate_item_id(item_id) {
                return CloudResult::Failed(failure);
            }
            if let Some(failure) = validate_upsert_request(request) {
                return CloudResult::Failed(failure);
            }
            let encoded = encode_path_segment(item_id);
            let url = format!("{}/v1/items/{encoded}", self.base_url);
            self.cloud_session
                .with_access_token(|access_token| {
                    let url = url.clone();
                    async move {
                        let client = match self.http_client() {
                            Ok(c) => c,
                            Err(f) => return CloudResult::Failed(f),
                        };
                        let builder = client
                            .put(url)
                            .header(AUTHORIZATION, format!("Bearer {access_token}"))
                            .header(CONTENT_TYPE, "application/json")
                            .json(request);
                        self.send_json("PUT item", builder).await
                    }
                })
                .await
        })
    }

    fn patch_item_manifest<'a>(
        &'a self,
        item_id: &'a str,
        request: &'a CloudManifestPatchRequest,
    ) -> BoxFuture<'a, CloudResult<CloudManifestPatchResponse>> {
        Box::pin(async move {
            if let Some(failure) = validate_item_id(item_id) {
                return CloudResult::Failed(failure);
            }
            if request.expected_seq < 0
                || request.key_id.trim().is_empty()
                || request.inline_cipher.trim().is_empty()
            {
                return CloudResult::Failed(CloudFailure::invalid_request(Some(format!(
                    "Invalid manifest patch request for itemId={item_id}"
                ))));
            }
            let encoded = encode_path_segment(item_id);
            let url = format!("{}/v1/items/{encoded}/manifest", self.base_url);
            self.cloud_session
                .with_access_token(|access_token| {
                    let url = url.clone();
                    async move {
                        let client = match self.http_client() {
                            Ok(c) => c,
                            Err(f) => return CloudResult::Failed(f),
                        };
                        let builder = client
                            .patch(url)
                            .header(AUTHORIZATION, format!("Bearer {access_token}"))
                            .header(CONTENT_TYPE, "application/json")
                            .json(request);
                        self.send_json("PATCH item manifest", builder).await
                    }
                })
                .await
        })
    }

    fn complete_item<'a>(
        &'a self,
        item_id: &'a str,
    ) -> BoxFuture<'a, CloudResult<CloudItemCompleteResponse>> {
        Box::pin(async move {
            if let Some(failure) = validate_item_id(item_id) {
                return CloudResult::Failed(failure);
            }
            let encoded = encode_path_segment(item_id);
            let url = format!("{}/v1/items/{encoded}/complete", self.base_url);
            self.cloud_session
                .with_access_token(|access_token| {
                    let url = url.clone();
                    async move {
                        let client = match self.http_client() {
                            Ok(c) => c,
                            Err(f) => return CloudResult::Failed(f),
                        };
                        let builder = client
                            .post(url)
                            .header(AUTHORIZATION, format!("Bearer {access_token}"));
                        self.send_json("POST item complete", builder).await
                    }
                })
                .await
        })
    }

    fn get_item_downloads<'a>(
        &'a self,
        item_id: &'a str,
    ) -> BoxFuture<'a, CloudResult<CloudItemDownloadsResponse>> {
        Box::pin(async move {
            if let Some(failure) = validate_item_id(item_id) {
                return CloudResult::Failed(failure);
            }
            let encoded = encode_path_segment(item_id);
            let url = format!("{}/v1/items/{encoded}/downloads", self.base_url);
            self.cloud_session
                .with_access_token(|access_token| {
                    let url = url.clone();
                    async move {
                        let client = match self.http_client() {
                            Ok(c) => c,
                            Err(f) => return CloudResult::Failed(f),
                        };
                        let builder = client
                            .post(url)
                            .header(AUTHORIZATION, format!("Bearer {access_token}"));
                        self.send_json("POST item downloads", builder).await
                    }
                })
                .await
        })
    }

    fn delete_item<'a>(&'a self, item_id: &'a str) -> BoxFuture<'a, CloudResult<()>> {
        Box::pin(async move {
            if let Some(failure) = validate_item_id(item_id) {
                return CloudResult::Failed(failure);
            }
            let encoded = encode_path_segment(item_id);
            let url = format!("{}/v1/items/{encoded}", self.base_url);
            self.cloud_session
                .with_access_token(|access_token| {
                    let url = url.clone();
                    async move {
                        let client = match self.http_client() {
                            Ok(c) => c,
                            Err(f) => return CloudResult::Failed(f),
                        };
                        let builder = client
                            .delete(url)
                            .header(AUTHORIZATION, format!("Bearer {access_token}"));
                        self.send_empty("DELETE item", builder).await
                    }
                })
                .await
        })
    }

    fn open_sync_websocket(&self) -> BoxFuture<'_, CloudResult<Arc<dyn CloudWebSocketSession>>> {
        Box::pin(async move {
            let ws_url = self.sync_websocket_url();
            let proxy = self.current_proxy_key();
            let custom_opener = self.ws_opener.clone();
            self.cloud_session
                .with_access_token(|access_token| {
                    let ws_url = ws_url.clone();
                    let proxy = proxy.clone();
                    let custom_opener = custom_opener.clone();
                    async move {
                        if let Some(opener) = custom_opener {
                            opener.open(&ws_url, &access_token).await
                        } else {
                            open_tungstenite_websocket(&ws_url, &access_token, proxy.as_ref()).await
                        }
                    }
                })
                .await
        })
    }
}

fn validate_item_id(item_id: &str) -> Option<CloudFailure> {
    if item_id.trim().is_empty()
        || item_id.len() > MAX_ITEM_ID_LENGTH
        || item_id == "."
        || item_id == ".."
        || item_id
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '/' || c == '\\')
    {
        return Some(CloudFailure::invalid_request(Some(format!(
            "Invalid itemId length={}",
            item_id.len()
        ))));
    }
    None
}

fn validate_upsert_request(request: &CloudItemUpsertRequest) -> Option<CloudFailure> {
    if request.kind == CloudItemKind::Unknown || request.key_id.trim().is_empty() {
        return Some(CloudFailure::invalid_request(Some(format!(
            "Invalid upsert kind={:?} or blank keyId",
            request.kind
        ))));
    }
    let has_inline = request
        .inline_cipher
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_blobs = request.blobs.as_ref().is_some_and(|b| !b.is_empty());
    if !has_inline && !has_blobs {
        return Some(CloudFailure::invalid_request(Some(
            "ItemUpsertRequest must include inlineCipher, blobs, or both".to_owned(),
        )));
    }
    if let Some(blobs) = &request.blobs {
        if blobs.len() > MAX_BLOBS_PER_ITEM {
            return Some(CloudFailure::invalid_request(Some(format!(
                "ItemUpsertRequest exceeds max {MAX_BLOBS_PER_ITEM} blobs"
            ))));
        }
        let mut seen = HashSet::with_capacity(blobs.len());
        for blob in blobs {
            if blob.idx < 0 || blob.cipher_size < 1 || !seen.insert(blob.idx) {
                return Some(CloudFailure::invalid_request(Some(format!(
                    "Invalid blob declaration idx={}, cipherSize={}",
                    blob.idx, blob.cipher_size
                ))));
            }
        }
    }
    None
}

fn encode_path_segment(segment: &str) -> String {
    form_urlencoded::byte_serialize(segment.as_bytes()).collect()
}

#[derive(Deserialize)]
struct SyncErrorEnvelope {
    #[serde(default)]
    error: Option<SyncErrorBody>,
    #[serde(default)]
    missing: Vec<i32>,
}

#[derive(Deserialize)]
struct SyncErrorBody {
    code: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    missing: Vec<i32>,
}

fn parse_sync_rejection<T>(
    route: &'static str,
    status: u16,
    body: &str,
    retry_after_seconds: Option<u32>,
) -> CloudResult<T> {
    let envelope = serde_json::from_str::<SyncErrorEnvelope>(body).ok();
    let error = envelope.as_ref().and_then(|e| e.error.as_ref());
    let code = error.map(|e| e.code.clone());
    let message = error.and_then(|e| e.message.clone());
    let missing_blob_indices = match &envelope {
        Some(env) if !env.missing.is_empty() => env.missing.clone(),
        Some(env) => env
            .error
            .as_ref()
            .map(|e| e.missing.clone())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    warn!(route, status, code = ?code, "Cloud Sync API returned error status");
    CloudResult::Failed(CloudFailure {
        status: Some(status),
        code,
        message,
        retry_after_seconds,
        missing_blob_indices,
    })
}

fn build_http_client(proxy: Option<&ProxyKey>) -> Result<reqwest::Client, reqwest::Error> {
    let mut headers = HeaderMap::new();
    let user_agent = format!("CrossPaste-Desktop/{}", env!("CARGO_PKG_VERSION"));
    if let Ok(value) = HeaderValue::from_str(&user_agent) {
        headers.insert(USER_AGENT, value);
    }
    let mut builder = reqwest::Client::builder()
        .default_headers(headers)
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        // Never follow redirects automatically so Bearer tokens cannot leak across origins.
        .redirect(reqwest::redirect::Policy::none());

    if let Some(proxy) = proxy {
        let scheme = if proxy.is_socks { "socks5h" } else { "http" };
        let host = if proxy.host.contains(':') && !proxy.host.starts_with('[') {
            format!("[{}]", proxy.host)
        } else {
            proxy.host.clone()
        };
        let proxy_url = format!("{scheme}://{host}:{}", proxy.port);
        builder = builder.proxy(reqwest::Proxy::all(&proxy_url)?);
    }

    builder.build()
}

// ---------------------------------------------------------------------------
// Real-time WebSocket client transport (`GET /v1/sync/ws`)
// ---------------------------------------------------------------------------

enum CloudWsStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for CloudWsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for CloudWsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

type SplitWsSink = SplitSink<WebSocketStream<CloudWsStream>, Message>;
type SplitWsStream = SplitStream<WebSocketStream<CloudWsStream>>;

struct TungsteniteCloudWebSocketSession {
    sink: AsyncMutex<Option<SplitWsSink>>,
    stream: AsyncMutex<SplitWsStream>,
    closed_tx: watch::Sender<bool>,
    close_info: Mutex<Option<CloudWebSocketCloseInfo>>,
}

impl TungsteniteCloudWebSocketSession {
    fn new(ws: WebSocketStream<CloudWsStream>) -> Arc<Self> {
        let (sink, stream) = ws.split();
        let (closed_tx, _) = watch::channel(false);
        Arc::new(Self {
            sink: AsyncMutex::new(Some(sink)),
            stream: AsyncMutex::new(stream),
            closed_tx,
            close_info: Mutex::new(None),
        })
    }

    fn record_close_frame(&self, frame: Option<CloseFrame>) {
        let info = match frame {
            Some(frame) => CloudWebSocketCloseInfo {
                code: Some(u16::from(frame.code)),
                message: frame.reason.to_string(),
            },
            None => CloudWebSocketCloseInfo {
                code: None,
                message: String::new(),
            },
        };
        let mut slot = lock(&self.close_info);
        if slot.is_none() {
            *slot = Some(info);
        }
    }
}

impl CloudWebSocketSession for TungsteniteCloudWebSocketSession {
    fn receive_text(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move {
            let mut closed_rx = self.closed_tx.subscribe();
            if *closed_rx.borrow() {
                return None;
            }
            let mut stream = self.stream.lock().await;
            loop {
                let next = tokio::select! {
                    biased;
                    _ = closed_rx.wait_for(|closed| *closed) => return None,
                    item = stream.next() => item,
                };
                match next {
                    Some(Ok(Message::Text(text))) => return Some(text.to_string()),
                    Some(Ok(Message::Ping(payload))) => {
                        let mut sink_guard = self.sink.lock().await;
                        if let Some(sink) = sink_guard.as_mut() {
                            let _ = sink.send(Message::Pong(payload)).await;
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        self.record_close_frame(frame);
                        let _ = self.closed_tx.send_replace(true);
                        return None;
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(_)) | None => {
                        let _ = self.closed_tx.send_replace(true);
                        return None;
                    }
                }
            }
        })
    }

    fn send_text<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if *self.closed_tx.borrow() {
                return Err("websocket session closed".to_owned());
            }
            let mut sink_guard = self.sink.lock().await;
            let Some(sink) = sink_guard.as_mut() else {
                return Err("websocket session closed".to_owned());
            };
            sink.send(Message::Text(text.to_owned().into()))
                .await
                .map_err(|err| err.to_string())
        })
    }

    fn close<'a>(&'a self, code: u16, message: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // Wake any blocked `receive_text()` immediately so half-open TCP sockets tear down.
            let _ = self.closed_tx.send_replace(true);
            let mut sink = { self.sink.lock().await.take() };
            if let Some(ref mut sink) = sink {
                let frame = CloseFrame {
                    code: CloseCode::from(code),
                    reason: message.to_owned().into(),
                };
                let _ =
                    tokio::time::timeout(WS_CLOSE_TIMEOUT, sink.send(Message::Close(Some(frame))))
                        .await;
                let _ = tokio::time::timeout(WS_CLOSE_TIMEOUT, sink.close()).await;
            }
        })
    }

    fn close_info(&self) -> BoxFuture<'_, Option<CloudWebSocketCloseInfo>> {
        Box::pin(async move { lock(&self.close_info).clone() })
    }
}

async fn open_tungstenite_websocket(
    ws_url: &str,
    access_token: &str,
    proxy: Option<&ProxyKey>,
) -> CloudResult<Arc<dyn CloudWebSocketSession>> {
    let parsed = match url::Url::parse(ws_url) {
        Ok(u) => u,
        Err(err) => {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(format!(
                "Invalid WebSocket URL: {err}"
            ))));
        }
    };
    let is_tls = match parsed.scheme() {
        "wss" => true,
        "ws" => false,
        other => {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(format!(
                "Unsupported WebSocket scheme: {other}"
            ))));
        }
    };
    let Some(host) = parsed.host_str().map(str::to_owned) else {
        return CloudResult::Failed(CloudFailure::invalid_request(Some(
            "WebSocket URL missing host".to_owned(),
        )));
    };
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if is_tls { 443 } else { 80 });

    let tcp = match tokio::time::timeout(CONNECT_TIMEOUT, connect_tcp(&host, port, proxy)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => return CloudResult::Failed(CloudFailure::network(err)),
        Err(_) => {
            return CloudResult::Failed(CloudFailure::network(
                "WebSocket TCP connect timed out".to_owned(),
            ));
        }
    };
    let _ = tcp.set_nodelay(true);

    let stream = if is_tls {
        let tls_config = match build_cloud_tls_config() {
            Ok(cfg) => cfg,
            Err(err) => return CloudResult::Failed(CloudFailure::network(err)),
        };
        let server_name = match ServerName::try_from(host.clone()) {
            Ok(name) => name,
            Err(err) => {
                return CloudResult::Failed(CloudFailure::invalid_request(Some(format!(
                    "Invalid TLS server name '{host}': {err}"
                ))));
            }
        };
        let connector = TlsConnector::from(Arc::new(tls_config));
        match tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name, tcp)).await {
            Ok(Ok(tls_stream)) => CloudWsStream::Tls(Box::new(tls_stream)),
            Ok(Err(err)) => return CloudResult::Failed(CloudFailure::network(err.to_string())),
            Err(_) => {
                return CloudResult::Failed(CloudFailure::network(
                    "WebSocket TLS handshake timed out".to_owned(),
                ));
            }
        }
    } else {
        CloudWsStream::Plain(tcp)
    };

    let mut request = match ws_url.into_client_request() {
        Ok(req) => req,
        Err(err) => {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(err.to_string())));
        }
    };
    let auth_header = match HeaderValue::from_str(&format!("Bearer {access_token}")) {
        Ok(v) => v,
        Err(err) => {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(err.to_string())));
        }
    };
    request.headers_mut().insert(AUTHORIZATION, auth_header);
    let user_agent = format!("CrossPaste-Desktop/{}", env!("CARGO_PKG_VERSION"));
    if let Ok(ua) = HeaderValue::from_str(&user_agent) {
        request.headers_mut().insert(USER_AGENT, ua);
    }

    let mut ws_config = WebSocketConfig::default();
    ws_config.max_frame_size = Some(WS_MAX_FRAME_SIZE);
    ws_config.max_message_size = Some(WS_MAX_FRAME_SIZE);

    match tokio::time::timeout(
        CONNECT_TIMEOUT,
        client_async_with_config(request, stream, Some(ws_config)),
    )
    .await
    {
        Ok(Ok((ws_stream, _resp))) => {
            CloudResult::Ok(TungsteniteCloudWebSocketSession::new(ws_stream))
        }
        Ok(Err(tungstenite::Error::Http(resp))) => {
            let status = resp.status().as_u16();
            let retry_after = resp
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u32>().ok())
                .filter(|&secs| secs > 0);
            let body = resp
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            let mut result = parse_sync_rejection::<Arc<dyn CloudWebSocketSession>>(
                "WS /v1/sync/ws",
                status,
                &body,
                retry_after,
            );
            if let CloudResult::Failed(ref mut failure) = result
                && failure.code.is_none()
            {
                failure.code = match status {
                    401 => Some(CloudFailure::UNAUTHORIZED.to_owned()),
                    429 => Some(CloudFailure::RATE_LIMITED.to_owned()),
                    _ => None,
                };
            }
            result
        }
        Ok(Err(err)) => {
            warn!(error = %err, "WS /v1/sync/ws handshake failed");
            CloudResult::Failed(CloudFailure::network(err.to_string()))
        }
        Err(_) => {
            warn!("WS /v1/sync/ws handshake timed out");
            CloudResult::Failed(CloudFailure::network(
                "WebSocket handshake timed out".to_owned(),
            ))
        }
    }
}

fn build_cloud_tls_config() -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| format!("failed to configure TLS protocol versions: {err}"))?
        .with_platform_verifier()
        .map_err(|err| format!("failed to initialize platform TLS verifier: {err}"))
        .map(|builder| builder.with_no_client_auth())
}

async fn connect_tcp(
    target_host: &str,
    target_port: u16,
    proxy: Option<&ProxyKey>,
) -> Result<TcpStream, String> {
    let Some(proxy) = proxy else {
        return TcpStream::connect((target_host, target_port))
            .await
            .map_err(|err| err.to_string());
    };
    let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(|err| format!("proxy connect failed: {err}"))?;
    if proxy.is_socks {
        socks5_connect(&mut stream, target_host, target_port).await?;
    } else {
        http_connect_tunnel(&mut stream, target_host, target_port).await?;
    }
    Ok(stream)
}

async fn http_connect_tunnel(
    stream: &mut TcpStream,
    target_host: &str,
    target_port: u16,
) -> Result<(), String> {
    let authority = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };
    let req = format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: keep-alive\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|err| format!("HTTP proxy CONNECT write failed: {err}"))?;
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .await
        .map_err(|err| format!("HTTP proxy CONNECT read failed: {err}"))?;
    let ok = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .is_some_and(|code| (200..300).contains(&code));
    if !ok {
        return Err(format!(
            "HTTP proxy CONNECT rejected: {}",
            status_line.trim()
        ));
    }
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|err| format!("HTTP proxy CONNECT header read failed: {err}"))?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    Ok(())
}

async fn socks5_connect(
    stream: &mut TcpStream,
    target_host: &str,
    target_port: u16,
) -> Result<(), String> {
    stream
        .write_all(&[0x05, 0x01, 0x00])
        .await
        .map_err(|err| format!("SOCKS5 greeting failed: {err}"))?;
    let mut greeting_resp = [0u8; 2];
    stream
        .read_exact(&mut greeting_resp)
        .await
        .map_err(|err| format!("SOCKS5 greeting response failed: {err}"))?;
    if greeting_resp != [0x05, 0x00] {
        return Err(format!("SOCKS5 auth method rejected: {greeting_resp:?}"));
    }

    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > u8::MAX as usize {
        return Err("SOCKS5 target hostname exceeds 255 bytes".to_owned());
    }
    let mut req = Vec::with_capacity(7 + host_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    req.extend_from_slice(host_bytes);
    req.extend_from_slice(&target_port.to_be_bytes());
    stream
        .write_all(&req)
        .await
        .map_err(|err| format!("SOCKS5 connect write failed: {err}"))?;

    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|err| format!("SOCKS5 connect response failed: {err}"))?;
    if head[0] != 0x05 || head[1] != 0x00 {
        return Err(format!("SOCKS5 connect rejected with code {}", head[1]));
    }
    let skip = match head[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut len = [0u8; 1];
            stream
                .read_exact(&mut len)
                .await
                .map_err(|err| format!("SOCKS5 atyp len failed: {err}"))?;
            usize::from(len[0]) + 2
        }
        other => return Err(format!("SOCKS5 unknown atyp {other}")),
    };
    let mut discard = vec![0u8; skip];
    stream
        .read_exact(&mut discard)
        .await
        .map_err(|err| format!("SOCKS5 bound address read failed: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crosspaste_core::paste::{PasteCollection, PasteType, create};

    use super::*;

    struct ScriptedSyncApi {
        get_responses: Mutex<VecDeque<CloudResult<CloudItem>>>,
        patch_responses: Mutex<VecDeque<CloudResult<CloudManifestPatchResponse>>>,
        patched_requests: Mutex<Vec<CloudManifestPatchRequest>>,
    }

    impl ScriptedSyncApi {
        fn new(
            gets: Vec<CloudResult<CloudItem>>,
            patches: Vec<CloudResult<CloudManifestPatchResponse>>,
        ) -> Self {
            Self {
                get_responses: Mutex::new(gets.into()),
                patch_responses: Mutex::new(patches.into()),
                patched_requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl CloudSyncApi for ScriptedSyncApi {
        fn base_url(&self) -> &str {
            "http://mock"
        }
        fn get_content_key(&self) -> BoxFuture<'_, CloudResult<CloudContentKey>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn list_items(
            &self,
            _after: i64,
            _limit: usize,
        ) -> BoxFuture<'_, CloudResult<CloudItemPage>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<CloudItem>> {
            Box::pin(async move {
                self.get_responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| CloudResult::Failed(CloudFailure::network("empty get")))
            })
        }
        fn put_item<'a>(
            &'a self,
            _item_id: &'a str,
            _request: &'a CloudItemUpsertRequest,
        ) -> BoxFuture<'a, CloudResult<CloudItemUpsertResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn patch_item_manifest<'a>(
            &'a self,
            _item_id: &'a str,
            request: &'a CloudManifestPatchRequest,
        ) -> BoxFuture<'a, CloudResult<CloudManifestPatchResponse>> {
            self.patched_requests.lock().unwrap().push(request.clone());
            Box::pin(async move {
                self.patch_responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| CloudResult::Failed(CloudFailure::network("empty patch")))
            })
        }
        fn complete_item<'a>(
            &'a self,
            _item_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudItemCompleteResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_item_downloads<'a>(
            &'a self,
            _item_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudItemDownloadsResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn delete_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn open_sync_websocket(
            &self,
        ) -> BoxFuture<'_, CloudResult<Arc<dyn CloudWebSocketSession>>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
    }

    fn test_key() -> CloudContentKey {
        CloudContentKey::new("k1", CloudContentKey::ALGORITHM_AES_256_GCM, [7u8; 32], 100)
    }

    fn make_text_payload(uuid: &str, text: &str, scope: CloudTargetScope) -> CloudItemPayloadV1 {
        let item = PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None));
        CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: uuid.into(),
            paste_type: PasteType::TEXT.code,
            source: None,
            size: item.size(),
            hash: item.hash().to_owned(),
            origin_create_time: 1_700_000_000_000,
            target_scope: Some(scope),
            appear_item: Some(item),
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: Vec::new(),
            content_revision: None,
        }
    }

    fn make_cloud_item(
        key: &CloudContentKey,
        account: &str,
        seq: i64,
        payload: &CloudItemPayloadV1,
    ) -> CloudItem {
        let cipher =
            encrypt_payload_v1(key.key_bytes(), account, payload, &payload.paste_uuid, true)
                .unwrap();
        CloudItem {
            item_id: payload.paste_uuid.clone(),
            seq,
            kind: CloudItemKind::Text,
            origin_device_id: "dev-a".into(),
            origin_app_instance_id: Some("app-a".into()),
            key_id: key.key_id.clone(),
            cipher_size: cipher.len() as i64,
            inline_cipher: Some(base64_encode(&cipher)),
            blob_count: 0,
            created_at: 1_700_000_000,
            deleted: false,
        }
    }

    #[test]
    fn build_sync_websocket_url_converts_schemes_and_preserves_subpaths() {
        assert_eq!(
            build_sync_websocket_url("https://api.crosspastecloud.com"),
            "wss://api.crosspastecloud.com/v1/sync/ws"
        );
        assert_eq!(
            build_sync_websocket_url("http://127.0.0.1:8787/"),
            "ws://127.0.0.1:8787/v1/sync/ws"
        );
        assert_eq!(
            build_sync_websocket_url("https://example.com/cloud/"),
            "wss://example.com/cloud/v1/sync/ws"
        );
    }

    #[tokio::test]
    async fn expand_item_target_scope_retries_seq_conflict_and_merges_recipients() {
        let key = test_key();
        let uuid = "uuid-merge-1";
        let initial =
            make_text_payload(uuid, "hello", CloudTargetScope::include_devices(["dev-1"]));
        let concurrent = make_text_payload(
            uuid,
            "hello",
            CloudTargetScope::include_devices(["dev-1", "dev-2"]),
        );
        let api = ScriptedSyncApi::new(
            vec![
                CloudResult::Ok(make_cloud_item(&key, "acc-1", 10, &initial)),
                CloudResult::Ok(make_cloud_item(&key, "acc-1", 11, &concurrent)),
            ],
            vec![
                CloudResult::Failed(CloudFailure {
                    status: Some(409),
                    code: Some(CloudFailure::SEQ_CONFLICT.into()),
                    ..CloudFailure::default()
                }),
                CloudResult::Ok(CloudManifestPatchResponse {
                    item_id: uuid.into(),
                    seq: 12,
                }),
            ],
        );

        let result = expand_item_target_scope(
            &api,
            "acc-1",
            uuid,
            &CloudTargetScope::include_devices(["dev-3"]),
            {
                let key = key.clone();
                move |_| {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            {
                let key = key.clone();
                move || {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            3,
            Some(&initial),
        )
        .await;

        match result {
            CloudManifestMergeResult::Updated {
                seq,
                payload,
                attempts,
                ..
            } => {
                assert_eq!(seq, 12);
                assert_eq!(attempts, 2);
                assert_eq!(
                    payload.effective_target_scope(),
                    &CloudTargetScope::include_devices(["dev-1", "dev-2", "dev-3"])
                );
            }
            other => panic!("expected Updated, got {other:?}"),
        }
        let patches = api.patched_requests.lock().unwrap();
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].expected_seq, 10);
        assert_eq!(patches[1].expected_seq, 11);
    }

    #[tokio::test]
    async fn expand_item_target_scope_treats_item_deleted_as_terminal_and_replaces_on_edit() {
        let key = test_key();
        let uuid = "uuid-del-1";
        let initial = make_text_payload(uuid, "v1", CloudTargetScope::include_devices(["dev-1"]));
        let api_deleted = ScriptedSyncApi::new(
            vec![CloudResult::Ok(make_cloud_item(&key, "acc-1", 5, &initial))],
            vec![CloudResult::Failed(CloudFailure {
                status: Some(409),
                code: Some(CloudFailure::ITEM_DELETED.into()),
                ..CloudFailure::default()
            })],
        );
        let get_calls = Arc::new(AtomicUsize::new(0));
        let deleted_res = expand_item_target_scope(
            &api_deleted,
            "acc-1",
            uuid,
            &CloudTargetScope::include_devices(["dev-2"]),
            {
                let key = key.clone();
                let get_calls = get_calls.clone();
                move |_| {
                    get_calls.fetch_add(1, Ordering::Relaxed);
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            {
                let key = key.clone();
                move || {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            3,
            Some(&initial),
        )
        .await;
        assert!(matches!(
            deleted_res,
            CloudManifestMergeResult::ItemDeleted { .. }
        ));
        assert_eq!(
            get_calls.load(Ordering::Relaxed),
            1,
            "must not retry after 409 item_deleted"
        );

        // In-place content edit replaces targetScope instead of leaking new text to old recipients.
        let edited = make_text_payload(uuid, "v2-edited", CloudTargetScope::All);
        let api_edit = ScriptedSyncApi::new(
            vec![CloudResult::Ok(make_cloud_item(&key, "acc-1", 5, &initial))],
            vec![CloudResult::Ok(CloudManifestPatchResponse {
                item_id: uuid.into(),
                seq: 6,
            })],
        );
        let edit_res = expand_item_target_scope(
            &api_edit,
            "acc-1",
            uuid,
            &CloudTargetScope::include_devices(["dev-new"]),
            {
                let key = key.clone();
                move |_| {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            {
                let key = key.clone();
                move || {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            3,
            Some(&edited),
        )
        .await;
        match edit_res {
            CloudManifestMergeResult::Updated { payload, .. } => {
                assert_eq!(payload.hash, edited.hash);
                assert_eq!(
                    payload.effective_target_scope(),
                    &CloudTargetScope::include_devices(["dev-new"])
                );
            }
            other => panic!("expected Updated on content edit, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn expand_item_target_scope_detects_payload_blob_changes_even_with_same_primary_hash() {
        use crosspaste_core::paste::{PasteCollection, PasteType, create};
        use crosspaste_crypto::cloud_envelope::{
            CloudBlobDescriptor, CloudLargePayloadBodyV1, DEFAULT_CHUNK_SIZE_BYTES,
            compute_sha256_hex_and_size,
        };

        let key = test_key();
        let uuid = "uuid-payload-same-hash";
        let mut orig_html = PasteItem::Html(create::html(
            vec!["text/html".into()],
            "<p>table</p>".into(),
            None,
        ));
        orig_html.set_content_revision(1);
        let orig_hash = orig_html.hash().to_owned();
        let rich_collection = PasteCollection {
            paste_items: vec![PasteItem::Text(create::text(
                vec!["com.microsoft.Word".into()],
                "O".repeat(70 * 1024),
                None,
            ))],
        };

        let orig_body_json = CloudLargePayloadBodyV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            appear_item: orig_html.clone(),
            collection: rich_collection.clone(),
        }
        .encode_to_json()
        .unwrap();
        let mut cursor = std::io::Cursor::new(orig_body_json.as_bytes());
        let (orig_sha256, orig_plain_size) = compute_sha256_hex_and_size(&mut cursor).unwrap();
        let payload_blob = CloudBlobDescriptor {
            idx: 0,
            file_name: "payload.json".into(),
            relative_path: None,
            size: orig_plain_size as i64,
            sha256: orig_sha256,
            mime_type: Some("application/json".into()),
            kind: CloudBlobKind::Payload,
            chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
        };
        let remote_manifest = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: uuid.into(),
            paste_type: PasteType::HTML.code,
            source: Some("Excel".into()),
            size: orig_plain_size as i64,
            hash: orig_hash.clone(),
            origin_create_time: 1_700_000_000_000,
            target_scope: Some(CloudTargetScope::include_devices(["dev-b"])),
            appear_item: None,
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: vec![payload_blob.clone()],
            content_revision: Some(1),
        };

        // 1. Unchanged PAYLOAD-backed item (with content_revision = 1) sent to another device
        //    MUST preserve the PAYLOAD blob and merge targetScope {dev-b, dev-c}.
        let unchanged_local = CloudItemPayloadV1 {
            appear_item: Some(orig_html.clone()),
            collection: rich_collection.clone(),
            blobs: Vec::new(),
            content_revision: None,
            ..remote_manifest.clone()
        };
        let api_same = ScriptedSyncApi::new(
            vec![CloudResult::Ok(make_cloud_item(
                &key,
                "acc-1",
                10,
                &remote_manifest,
            ))],
            vec![CloudResult::Ok(CloudManifestPatchResponse {
                item_id: uuid.into(),
                seq: 11,
            })],
        );
        let same_res = expand_item_target_scope(
            &api_same,
            "acc-1",
            uuid,
            &CloudTargetScope::include_devices(["dev-c"]),
            {
                let key = key.clone();
                move |_| {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            {
                let key = key.clone();
                move || {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            3,
            Some(&unchanged_local),
        )
        .await;
        match same_res {
            CloudManifestMergeResult::Updated { payload, .. } => {
                assert_eq!(payload.blobs, vec![payload_blob.clone()]);
                assert!(payload.appear_item.is_none());
                assert_eq!(payload.content_revision, Some(1));
                assert_eq!(
                    payload.effective_target_scope(),
                    &CloudTargetScope::include_devices(["dev-b", "dev-c"])
                );
            }
            other => panic!("expected Updated preserving PAYLOAD blob, got {other:?}"),
        }

        // 1b. Renaming a PAYLOAD-backed card locally (`set_user_edit_name` only, content_revision
        //     unchanged) MUST NOT trigger content replacement or `inline_cipher_too_large`; it
        //     must keep reusing the PAYLOAD blob and merge targetScope {dev-b, dev-c}.
        let mut renamed_html = orig_html.clone();
        renamed_html.set_user_edit_name("Quarterly Revenue Table".into());
        let renamed_local = CloudItemPayloadV1 {
            appear_item: Some(renamed_html),
            collection: rich_collection,
            blobs: Vec::new(),
            content_revision: None,
            ..remote_manifest.clone()
        };
        let api_renamed = ScriptedSyncApi::new(
            vec![CloudResult::Ok(make_cloud_item(
                &key,
                "acc-1",
                10,
                &remote_manifest,
            ))],
            vec![CloudResult::Ok(CloudManifestPatchResponse {
                item_id: uuid.into(),
                seq: 11,
            })],
        );
        let renamed_res = expand_item_target_scope(
            &api_renamed,
            "acc-1",
            uuid,
            &CloudTargetScope::include_devices(["dev-c"]),
            {
                let key = key.clone();
                move |_| {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            {
                let key = key.clone();
                move || {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            3,
            Some(&renamed_local),
        )
        .await;
        match renamed_res {
            CloudManifestMergeResult::Updated { payload, .. } => {
                assert_eq!(payload.blobs, vec![payload_blob]);
                assert!(payload.appear_item.is_none());
                assert_eq!(
                    payload.effective_target_scope(),
                    &CloudTargetScope::include_devices(["dev-b", "dev-c"])
                );
            }
            other => panic!("expected Updated preserving PAYLOAD blob after rename, got {other:?}"),
        }

        // 2. Editor strips nativeFormats and bumps content_revision while primary HTML markup
        //    (and therefore `hash`) reverts to the original value: `local_rev > uploaded_rev`, so
        //    the stale PAYLOAD blob MUST NOT be reused; the small edited snapshot replaces it inline.
        let mut stripped_html = orig_html;
        stripped_html.set_content_revision(2);
        assert_eq!(stripped_html.hash(), orig_hash);
        let stripped_local = CloudItemPayloadV1 {
            appear_item: Some(stripped_html),
            collection: PasteCollection::default(),
            blobs: Vec::new(),
            size: 12,
            content_revision: None,
            ..remote_manifest.clone()
        };
        let api_stripped = ScriptedSyncApi::new(
            vec![CloudResult::Ok(make_cloud_item(
                &key,
                "acc-1",
                11,
                &remote_manifest,
            ))],
            vec![CloudResult::Ok(CloudManifestPatchResponse {
                item_id: uuid.into(),
                seq: 12,
            })],
        );
        let stripped_res = expand_item_target_scope(
            &api_stripped,
            "acc-1",
            uuid,
            &CloudTargetScope::include_devices(["dev-c"]),
            {
                let key = key.clone();
                move |_| {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            {
                let key = key.clone();
                move || {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            3,
            Some(&stripped_local),
        )
        .await;
        match stripped_res {
            CloudManifestMergeResult::Updated { payload, .. } => {
                assert!(
                    payload.blobs.is_empty(),
                    "edited item must not retain stale PAYLOAD blob with stripped nativeFormats"
                );
                assert!(payload.appear_item.is_some());
                assert_eq!(
                    payload.effective_target_scope(),
                    &CloudTargetScope::include_devices(["dev-c"])
                );
            }
            other => panic!("expected Updated replacing stale PAYLOAD blob, got {other:?}"),
        }

        // 3. Edited PAYLOAD-backed item that is still > 64 KiB fails cleanly with
        //    `inline_cipher_too_large` instead of reusing the stale PAYLOAD blob.
        let still_huge_collection = PasteCollection {
            paste_items: vec![PasteItem::Text(create::text(
                vec!["com.microsoft.Word".into()],
                "M".repeat(70 * 1024),
                None,
            ))],
        };
        let still_huge_local = CloudItemPayloadV1 {
            appear_item: stripped_local.appear_item.clone(),
            collection: still_huge_collection,
            blobs: Vec::new(),
            content_revision: None,
            ..remote_manifest.clone()
        };
        let api_huge = ScriptedSyncApi::new(
            vec![CloudResult::Ok(make_cloud_item(
                &key,
                "acc-1",
                12,
                &remote_manifest,
            ))],
            vec![],
        );
        let huge_res = expand_item_target_scope(
            &api_huge,
            "acc-1",
            uuid,
            &CloudTargetScope::include_devices(["dev-c"]),
            {
                let key = key.clone();
                move |_| {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            {
                let key = key.clone();
                move || {
                    let key = key.clone();
                    async move { ContentKeyResolution::Ready(key) }
                }
            },
            3,
            Some(&still_huge_local),
        )
        .await;
        match huge_res {
            CloudManifestMergeResult::Failed(failure) => {
                assert_eq!(failure.code.as_deref(), Some("inline_cipher_too_large"));
            }
            other => panic!(
                "expected Failed(inline_cipher_too_large) for >64 KiB edited PAYLOAD item, got {other:?}"
            ),
        }
    }
}
